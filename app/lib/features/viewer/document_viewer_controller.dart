import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:math' as math;
import 'dart:typed_data';
import 'dart:ui' as ui;

import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../core/ffi/docintel_ffi_service.dart';
import '../../core/settings/processing_profile_controller.dart';
import 'rgba_image_decoder.dart';

/// Decoded RGBA tile texture positioned within the active PDF page grid.
class DecodedPdfTile {
  const DecodedPdfTile({
    required this.col,
    required this.row,
    required this.x,
    required this.y,
    required this.width,
    required this.height,
    required this.cacheHit,
    required this.image,
  });

  final int col;
  final int row;
  final int x;
  final int y;
  final int width;
  final int height;
  final bool cacheHit;
  final ui.Image image;
}

/// Active authoring tool in [DocumentViewerScreen].
enum ViewerAnnotationTool {
  pan,
  highlight,
  note,
  ink,
  box,
  redact,
}

/// Active canvas display mode in [DocumentViewerScreen] (`Stage 13.2.1`).
enum ViewerCanvasMode {
  originalScan,
  enhancedScan,
  cleanDigital,
}

/// Row-major 3x3 projective matrix mapping `[0..1]` page coordinates (`Stage 13.2.1`).
class ViewerProjectiveMatrix {
  const ViewerProjectiveMatrix(this.entries);

  final List<double> entries;

  static const ViewerProjectiveMatrix identity = ViewerProjectiveMatrix(<double>[
    1.0,
    0.0,
    0.0,
    0.0,
    1.0,
    0.0,
    0.0,
    0.0,
    1.0,
  ]);

  static ViewerProjectiveMatrix? fromJson(Object? raw) {
    if (raw is Map<String, dynamic>) {
      final Object? rawEntries = raw['entries'];
      if (rawEntries is List<dynamic> && rawEntries.length == 9) {
        final List<double> parsed = rawEntries
            .map((Object? e) => e is num ? e.toDouble() : double.nan)
            .toList(growable: false);
        if (parsed.every((double v) => v.isFinite)) {
          return ViewerProjectiveMatrix(parsed);
        }
      }
    }
    return null;
  }

  ui.Offset transformPoint(double x, double y) {
    if (entries.length != 9) {
      return ui.Offset(x.clamp(0.0, 1.0), y.clamp(0.0, 1.0));
    }
    final double w = entries[6] * x + entries[7] * y + entries[8];
    if (!w.isFinite || w.abs() < 1e-9) {
      return ui.Offset(x.clamp(0.0, 1.0), y.clamp(0.0, 1.0));
    }
    final double px = (entries[0] * x + entries[1] * y + entries[2]) / w;
    final double py = (entries[3] * x + entries[4] * y + entries[5]) / w;
    return ui.Offset(
      px.isFinite ? px.clamp(0.0, 1.0) : x.clamp(0.0, 1.0),
      py.isFinite ? py.clamp(0.0, 1.0) : y.clamp(0.0, 1.0),
    );
  }

  /// Maps an axis-aligned normalized `[0..1]` box across coordinate spaces.
  ui.Rect projectNormBox({
    required double x0,
    required double y0,
    required double x1,
    required double y1,
  }) {
    final List<ui.Offset> corners = <ui.Offset>[
      transformPoint(x0, y0),
      transformPoint(x1, y0),
      transformPoint(x0, y1),
      transformPoint(x1, y1),
    ];
    double minX = corners.first.dx;
    double maxX = corners.first.dx;
    double minY = corners.first.dy;
    double maxY = corners.first.dy;
    for (final ui.Offset pt in corners.skip(1)) {
      minX = math.min(minX, pt.dx);
      maxX = math.max(maxX, pt.dx);
      minY = math.min(minY, pt.dy);
      maxY = math.max(maxY, pt.dy);
    }
    return ui.Rect.fromLTRB(
      minX.clamp(0.0, 1.0),
      minY.clamp(0.0, 1.0),
      math.max(minX, maxX).clamp(0.0, 1.0),
      math.max(minY, maxY).clamp(0.0, 1.0),
    );
  }
}

/// Normalized `[0..1]` diagnostic overlay box returned by Rust OCR/layout diagnostics.
class ViewerDiagnosticOverlay {
  const ViewerDiagnosticOverlay({
    required this.label,
    required this.role,
    required this.readingOrder,
    required this.x0,
    required this.y0,
    required this.x1,
    required this.y1,
    required this.confidence,
    required this.tag,
  });

  final String label;
  final String role;
  final int readingOrder;
  final double x0;
  final double y0;
  final double x1;
  final double y1;
  final double confidence;
  final String tag;

  bool get isOcrLineRole => role == 'ocr_line' || role == 'dbnet_polygon';
  bool get isLayoutRegionRole => role == 'layout_block';
  bool get isFigureRole => role == 'figure';
  bool get isTableRole => role == 'table';

  static ViewerDiagnosticOverlay? fromJson(Object? raw) {
    if (raw is! Map<String, dynamic>) {
      return null;
    }
    final num? x0 = raw['x0'] as num?;
    final num? y0 = raw['y0'] as num?;
    final num? x1 = raw['x1'] as num?;
    final num? y1 = raw['y1'] as num?;
    if (x0 == null || y0 == null || x1 == null || y1 == null) {
      return null;
    }
    return ViewerDiagnosticOverlay(
      label: (raw['label'] as String?) ?? '',
      role: (raw['role'] as String?) ?? 'ocr_line',
      readingOrder: (raw['reading_order'] as num?)?.toInt() ?? 0,
      x0: x0.toDouble(),
      y0: y0.toDouble(),
      x1: x1.toDouble(),
      y1: y1.toDouble(),
      confidence: (raw['confidence'] as num?)?.toDouble() ?? 1.0,
      tag: (raw['tag'] as String?) ?? '',
    );
  }
}

/// Parsed page-level OCR, layout, visual, and projective coordinate diagnostics.
class ViewerOcrDiagnostics {
  const ViewerOcrDiagnostics({
    required this.pageIndex,
    required this.coordinateSpace,
    required this.roundTripMaxErrorPx,
    required this.coarseRotationDeg,
    required this.deskewAngleDeg,
    required this.stagesExecuted,
    this.cropBounds,
    this.postDeskewToCrop,
    this.postDeskewToSource,
    this.overlays = const <ViewerDiagnosticOverlay>[],
  });

  final int pageIndex;
  final String coordinateSpace;
  final double roundTripMaxErrorPx;
  final int coarseRotationDeg;
  final double deskewAngleDeg;
  final List<String> stagesExecuted;
  final FfiNormalizedBox? cropBounds;
  final ViewerProjectiveMatrix? postDeskewToCrop;
  final ViewerProjectiveMatrix? postDeskewToSource;
  final List<ViewerDiagnosticOverlay> overlays;

  /// Projects a diagnostic box (already in `post_deskew_pre_crop_norm`) into [mode] space.
  ui.Rect projectBoxForMode(
    ViewerDiagnosticOverlay overlay,
    ViewerCanvasMode mode,
  ) {
    final ViewerProjectiveMatrix matrix = switch (mode) {
      ViewerCanvasMode.originalScan =>
        postDeskewToSource ?? ViewerProjectiveMatrix.identity,
      ViewerCanvasMode.enhancedScan || ViewerCanvasMode.cleanDigital =>
        postDeskewToCrop ?? ViewerProjectiveMatrix.identity,
    };
    return matrix.projectNormBox(
      x0: overlay.x0,
      y0: overlay.y0,
      x1: overlay.x1,
      y1: overlay.y1,
    );
  }

  static ViewerOcrDiagnostics? tryParseJson(
    String rawJson, {
    required int fallbackPageIndex,
  }) {
    final String trimmed = rawJson.trim();
    if (trimmed.isEmpty || trimmed == '{}') {
      return null;
    }
    try {
      final Object? decoded = jsonDecode(trimmed);
      if (decoded is! Map<String, dynamic>) {
        return null;
      }
      final Map<String, dynamic>? geom =
          decoded['geometry_transform'] as Map<String, dynamic>?;
      final Map<String, dynamic>? cropJson =
          geom?['crop_bounds'] as Map<String, dynamic>?;
      FfiNormalizedBox? cropBounds;
      if (cropJson != null &&
          cropJson['x0'] is num &&
          cropJson['y0'] is num &&
          cropJson['x1'] is num &&
          cropJson['y1'] is num) {
        cropBounds = FfiNormalizedBox(
          x0: (cropJson['x0'] as num).toDouble(),
          y0: (cropJson['y0'] as num).toDouble(),
          x1: (cropJson['x1'] as num).toDouble(),
          y1: (cropJson['y1'] as num).toDouble(),
        );
      }
      final List<ViewerDiagnosticOverlay> overlays = <ViewerDiagnosticOverlay>[];
      final Object? rawOverlays = decoded['visual_overlays'];
      if (rawOverlays is List<dynamic>) {
        for (final Object? item in rawOverlays) {
          final ViewerDiagnosticOverlay? parsed =
              ViewerDiagnosticOverlay.fromJson(item);
          if (parsed != null) {
            overlays.add(parsed);
          }
        }
      }
      final List<String> stages = <String>[];
      final Object? rawStages = decoded['preprocessing_stages'];
      if (rawStages is List<dynamic>) {
        for (final Object? item in rawStages) {
          if (item is String && item.isNotEmpty) {
            stages.add(item);
          }
        }
      }
      return ViewerOcrDiagnostics(
        pageIndex: (decoded['page_index'] as num?)?.toInt() ?? fallbackPageIndex,
        coordinateSpace:
            (decoded['coordinate_space'] as String?) ?? 'post_deskew_pre_crop_norm',
        roundTripMaxErrorPx:
            (decoded['round_trip_max_error_px'] as num?)?.toDouble() ?? 0.0,
        coarseRotationDeg: (geom?['coarse_rotation_deg'] as num?)?.toInt() ?? 0,
        deskewAngleDeg: (geom?['deskew_angle_deg'] as num?)?.toDouble() ?? 0.0,
        stagesExecuted: stages,
        cropBounds: cropBounds,
        postDeskewToCrop:
            ViewerProjectiveMatrix.fromJson(geom?['post_deskew_to_crop_norm']),
        postDeskewToSource:
            ViewerProjectiveMatrix.fromJson(geom?['post_deskew_to_source_norm']),
        overlays: overlays,
      );
    } catch (_) {
      return null;
    }
  }
}

/// Abstract backend interface decouples [DocumentViewerController] for FFI and unit testing.
abstract class PdfViewerBackend {
  Future<FfiOpenedPdfDocument> openDocument(String path);
  Future<bool> closeDocument(String docId);
  Future<FfiRenderedPdfBitmap> renderPreview({
    required String docId,
    required int pageIndex,
    required int dpi,
    int? maxWidthPx,
    int? maxHeightPx,
  });
  Future<FfiViewportTileBatch> renderViewportTiles({
    required String docId,
    required int pageIndex,
    required int dpi,
    int tileSizePx = 512,
  });
  Future<List<FfiPdfAnnotation>> listAnnotations({
    required String path,
    int? pageIndex,
  });
  Future<List<FfiPdfAnnotation>> addAnnotations({
    required String srcPath,
    required String dstPath,
    required List<FfiNewPdfAnnotation> annotations,
  });
  Future<List<FfiPdfAnnotation>> deleteAnnotation({
    required String srcPath,
    required String dstPath,
    required int pageIndex,
    required String annotId,
  });
  Future<List<FfiExportedFile>> exportDocument({
    required String srcPath,
    required String dstPathOrDir,
    required String fileStem,
    required FfiPdfExportOptions options,
  });
  Future<int> rotatePage({
    required String srcPath,
    required String dstPath,
    required int pageIndex,
    required int deltaDegrees,
  });
  Future<int> deletePage({
    required String srcPath,
    required String dstPath,
    required int pageIndex,
  });
  Future<int> reorderPages({
    required String srcPath,
    required String dstPath,
    required List<int> newOrder,
  });
  Future<int> extractPages({
    required String srcPath,
    required String dstPath,
    required int startPage,
    required int endPage,
  });
  Future<FfiPdfMetadata> updateMetadata({
    required String srcPath,
    required String dstPath,
    required FfiPdfMetadataPatch patch,
  });
  Future<FfiPdfMetadata> stripMetadata({
    required String srcPath,
    required String dstPath,
  });
  Future<FfiPageProcessingInspection> inspectPageProcessing({
    required String path,
    required int pageIndex,
  });
  Future<String> inspectOcrPipelineDiagnostics({
    required String path,
    String? workspaceDir,
    required String modelsDir,
    required int pageIndex,
    List<String> languages = const <String>['en'],
    int dpi = 150,
    bool includeDocumentIrSnapshot = false,
  }) async =>
      '{}';
  Future<FfiEnhancedScanPageResult?> renderEnhancedScanPage({
    required String path,
    String? workspaceDir,
    String? modelsDir,
    required int pageIndex,
    List<String> languages = const <String>['en'],
    int dpi = 150,
    int maxWidthPx = 1240,
    int maxHeightPx = 2200,
    bool runOcrIfMissing = false,
    String? dstSearchablePdfPath,
  }) async =>
      null;
  Future<FfiOcrEngineStatus> getOcrEngineStatus({
    required String modelsDir,
  });
  Future<FfiOcrPageResult> ocrPdfPage({
    required String path,
    String? workspaceDir,
    String? docId,
    required String modelsDir,
    required int pageIndex,
    List<String> languages,
    int dpi,
  });
  Stream<FfiOcrStreamEvent> streamOcrDocument({
    required String jobId,
    required String workspaceDir,
    required String modelsDir,
    required String docId,
    List<String> languages,
    int dpi,
    bool skipPagesWithEmbeddedText,
  });
  Future<bool> cancelJob(String jobId);

  /// Streams structured `FfiJobEvent` progress updates (`StreamSink<FfiJobEvent>`).
  Stream<FfiJobEvent> runCancellableProbeStream({
    required String jobId,
    required int totalSteps,
    int stepDelayMs = 10,
  }) async* {
    yield FfiJobEvent.started(jobId: jobId, totalSteps: totalSteps);
    for (int step = 1; step <= totalSteps; step++) {
      yield FfiJobEvent.progress(
        jobId: jobId,
        completedSteps: step,
        totalSteps: totalSteps,
        stageLabel: 'Processing step $step of $totalSteps',
      );
    }
    yield FfiJobEvent.completed(jobId: jobId, outputRef: jobId);
  }
  Future<FfiSearchablePdfExportResult> exportSearchablePdf({
    required String srcPath,
    required String dstPath,
    required String modelsDir,
    List<String> languages,
    int dpi,
    List<int>? pageIndices,
    bool preserveOriginalScan = false,
  });

  /// Runs universal image OCR and writes a clean digital or original-scan searchable PDF (`[POST-V1.2-L2]`).
  Future<FfiImageOcrResult> ocrImagesToSearchablePdf({
    required String workspaceDir,
    required String modelsDir,
    required List<String> inputPaths,
    required String outputDir,
    String? outputStem,
    bool combineIntoSinglePdf = true,
    List<String> languages = const <String>['en'],
    List<String> additionalExports = const <String>[],
    bool enablePreprocess = true,
    double dpi = 150.0,
    bool preserveOriginalScan = false,
  }) {
    throw UnimplementedError();
  }

  /// Runs universal PDF OCR (`"full"`, `"single"`, or `"selected"` mode) (`1.2.1`).
  Future<FfiPdfOcrResult> ocrPdfToSearchablePdf({
    required String workspaceDir,
    required String modelsDir,
    required String inputPdfPath,
    required String outputDir,
    String? outputStem,
    String mode = 'full',
    List<int> selectedPages = const <int>[],
    List<String> languages = const <String>['en'],
    List<String> additionalExports = const <String>[],
    bool enablePreprocess = true,
    bool forceOcrAllPages = false,
    int renderDpi = 200,
    bool preserveOriginalScan = false,
  }) {
    throw UnimplementedError();
  }

  /// Runs image OCR using unified [FfiProcessingProfile] (`4.1.2`).
  Future<FfiImageOcrResult> ocrImagesWithProfile({
    required String workspaceDir,
    required String modelsDir,
    required List<String> inputPaths,
    required String outputDir,
    String? outputStem,
    required FfiProcessingProfile profile,
  }) =>
      ocrImagesToSearchablePdf(
        workspaceDir: workspaceDir,
        modelsDir: modelsDir,
        inputPaths: inputPaths,
        outputDir: outputDir,
        outputStem: outputStem,
        combineIntoSinglePdf: profile.combineImagesIntoPdf,
        languages: profile.languages,
        additionalExports: profile.companionExportKeys.toList()..sort(),
        enablePreprocess: profile.hasAnyRestorationEnabled,
        dpi: profile.renderDpi.toDouble(),
        preserveOriginalScan:
            profile.outputMode == FfiProfileOutputMode.preserveOriginalScan,
      );

  /// Runs PDF OCR using unified [FfiProcessingProfile] (`4.1.2`).
  Future<FfiPdfOcrResult> ocrPdfWithProfile({
    required String workspaceDir,
    required String modelsDir,
    required String inputPdfPath,
    required String outputDir,
    String? outputStem,
    String mode = 'full',
    List<int> selectedPages = const <int>[],
    required FfiProcessingProfile profile,
  }) =>
      ocrPdfToSearchablePdf(
        workspaceDir: workspaceDir,
        modelsDir: modelsDir,
        inputPdfPath: inputPdfPath,
        outputDir: outputDir,
        outputStem: outputStem,
        mode: mode,
        selectedPages: selectedPages,
        languages: profile.languages,
        additionalExports: profile.companionExportKeys.toList()..sort(),
        enablePreprocess: profile.hasAnyRestorationEnabled,
        forceOcrAllPages: profile.forceOcrAllPages,
        renderDpi: profile.renderDpi,
        preserveOriginalScan:
            profile.outputMode == FfiProfileOutputMode.preserveOriginalScan,
      );

  Future<FfiReconstructionReport> reconstructDocumentPreview({
    required String srcPath,
    String? modelsDir,
    List<int>? pageIndices,
    List<String> languages = const <String>['en'],
    FfiReconstructOptions options = const FfiReconstructOptions(
      includeProvenanceComments: true,
      embedFigures: true,
      embedOflFonts: true,
      drawTableRules: true,
      emitOutlines: true,
      uncertaintyThreshold: 0.72,
      renderDpi: 96,
    ),
  }) {
    throw UnimplementedError();
  }

  Future<FfiReconstructExportResult> exportReconstructedDocument({
    required String srcPath,
    required String dstPath,
    required FfiReconstructFormat format,
    String? modelsDir,
    List<int>? pageIndices,
    List<String> languages = const <String>['en'],
    FfiReconstructOptions options = const FfiReconstructOptions(
      includeProvenanceComments: true,
      embedFigures: true,
      embedOflFonts: true,
      drawTableRules: true,
      emitOutlines: true,
      uncertaintyThreshold: 0.72,
      renderDpi: 96,
    ),
  }) {
    throw UnimplementedError();
  }

  Future<FfiLocalAiReport> analyzeLocalAi({
    required String srcPath,
    String? workspaceDir,
    String? docId,
    String? modelsDir,
    List<int>? pageIndices,
    int maxSummarySentences = 4,
    String? translateSourceLang,
    String? translateTargetLang,
  }) {
    throw UnimplementedError();
  }

  Future<FfiPdfSplitResult> splitPdfDocument({
    required String srcPath,
    required String dstDir,
    required String fileStem,
    required int pagesPerChunk,
  }) {
    throw UnimplementedError();
  }

  Future<List<FfiDocumentSearchHit>> searchDocumentText({
    required String srcPath,
    String? workspaceDir,
    String? docId,
    required String query,
    int limit = 200,
  }) async =>
      const <FfiDocumentSearchHit>[];

  Future<FfiPdfRedactionResult> applyPdfRedactions({
    required String srcPath,
    required String dstPath,
    required List<FfiPdfRedactionBox> redactions,
    int? rasterDpi,
  }) {
    throw UnimplementedError();
  }
}

/// Page-fit mode tracked alongside custom zoom level (`v2-5.1.1`).
enum ViewerFitMode {
  custom,
  fitPage,
  fitWidth,
}

/// Production FFI backend wired to [DocIntelFfiService] + PDFium.
class FfiPdfViewerBackend implements PdfViewerBackend {
  FfiPdfViewerBackend(this._ffi);

  final DocIntelFfiService _ffi;

  @override
  Future<FfiOpenedPdfDocument> openDocument(String path) =>
      _ffi.openPdfDocument(path: path);

  @override
  Future<bool> closeDocument(String docId) => _ffi.closePdfDocument(docId);

  @override
  Future<FfiRenderedPdfBitmap> renderPreview({
    required String docId,
    required int pageIndex,
    required int dpi,
    int? maxWidthPx,
    int? maxHeightPx,
  }) =>
      _ffi.renderPdfPagePreview(
        docId: docId,
        pageIndex: pageIndex,
        dpi: dpi,
        maxWidthPx: maxWidthPx,
        maxHeightPx: maxHeightPx,
      );

  @override
  Future<FfiViewportTileBatch> renderViewportTiles({
    required String docId,
    required int pageIndex,
    required int dpi,
    int tileSizePx = 512,
  }) =>
      _ffi.renderPdfViewportTiles(
        docId: docId,
        pageIndex: pageIndex,
        dpi: dpi,
        tileSizePx: tileSizePx,
      );

  @override
  Future<List<FfiPdfAnnotation>> listAnnotations({
    required String path,
    int? pageIndex,
  }) =>
      _ffi.listPdfAnnotations(path: path, pageIndex: pageIndex);

  @override
  Future<List<FfiPdfAnnotation>> addAnnotations({
    required String srcPath,
    required String dstPath,
    required List<FfiNewPdfAnnotation> annotations,
  }) =>
      _ffi.addPdfAnnotations(
        srcPath: srcPath,
        dstPath: dstPath,
        annotations: annotations,
      );

  @override
  Future<List<FfiPdfAnnotation>> deleteAnnotation({
    required String srcPath,
    required String dstPath,
    required int pageIndex,
    required String annotId,
  }) =>
      _ffi.deletePdfAnnotation(
        srcPath: srcPath,
        dstPath: dstPath,
        pageIndex: pageIndex,
        annotId: annotId,
      );

  @override
  Future<List<FfiExportedFile>> exportDocument({
    required String srcPath,
    required String dstPathOrDir,
    required String fileStem,
    required FfiPdfExportOptions options,
  }) =>
      _ffi.exportPdfDocument(
        srcPath: srcPath,
        dstPathOrDir: dstPathOrDir,
        fileStem: fileStem,
        options: options,
      );

  @override
  Future<int> rotatePage({
    required String srcPath,
    required String dstPath,
    required int pageIndex,
    required int deltaDegrees,
  }) =>
      _ffi.rotatePdfPage(
        srcPath: srcPath,
        dstPath: dstPath,
        pageIndex: pageIndex,
        deltaDegrees: deltaDegrees,
      );

  @override
  Future<int> deletePage({
    required String srcPath,
    required String dstPath,
    required int pageIndex,
  }) =>
      _ffi.deletePdfPage(
        srcPath: srcPath,
        dstPath: dstPath,
        pageIndex: pageIndex,
      );

  @override
  Future<int> reorderPages({
    required String srcPath,
    required String dstPath,
    required List<int> newOrder,
  }) =>
      _ffi.reorderPdfPages(
        srcPath: srcPath,
        dstPath: dstPath,
        newOrder: newOrder,
      );

  @override
  Future<int> extractPages({
    required String srcPath,
    required String dstPath,
    required int startPage,
    required int endPage,
  }) =>
      _ffi.extractPdfPages(
        srcPath: srcPath,
        dstPath: dstPath,
        startPage: startPage,
        endPage: endPage,
      );

  @override
  Future<FfiPdfMetadata> updateMetadata({
    required String srcPath,
    required String dstPath,
    required FfiPdfMetadataPatch patch,
  }) =>
      _ffi.updatePdfMetadata(
        srcPath: srcPath,
        dstPath: dstPath,
        patch: patch,
      );

  @override
  Future<FfiPdfMetadata> stripMetadata({
    required String srcPath,
    required String dstPath,
  }) =>
      _ffi.stripPdfMetadata(
        srcPath: srcPath,
        dstPath: dstPath,
      );

  @override
  Future<FfiPageProcessingInspection> inspectPageProcessing({
    required String path,
    required int pageIndex,
  }) =>
      _ffi.inspectPdfPageProcessing(
        path: path,
        pageIndex: pageIndex,
      );

  @override
  Future<String> inspectOcrPipelineDiagnostics({
    required String path,
    String? workspaceDir,
    required String modelsDir,
    required int pageIndex,
    List<String> languages = const <String>['en'],
    int dpi = 150,
    bool includeDocumentIrSnapshot = false,
  }) =>
      _ffi.inspectOcrPipelineDiagnostics(
        path: path,
        workspaceDir: workspaceDir,
        modelsDir: modelsDir,
        pageIndex: pageIndex,
        languages: languages,
        dpi: dpi,
        includeDocumentIrSnapshot: includeDocumentIrSnapshot,
      );

  @override
  Future<FfiEnhancedScanPageResult?> renderEnhancedScanPage({
    required String path,
    String? workspaceDir,
    String? modelsDir,
    required int pageIndex,
    List<String> languages = const <String>['en'],
    int dpi = 150,
    int maxWidthPx = 1240,
    int maxHeightPx = 2200,
    bool runOcrIfMissing = false,
    String? dstSearchablePdfPath,
  }) =>
      _ffi.renderEnhancedScanPage(
        path: path,
        workspaceDir: workspaceDir,
        modelsDir: modelsDir,
        pageIndex: pageIndex,
        languages: languages,
        dpi: dpi,
        maxWidthPx: maxWidthPx,
        maxHeightPx: maxHeightPx,
        runOcrIfMissing: runOcrIfMissing,
        dstSearchablePdfPath: dstSearchablePdfPath,
      );

  @override
  Future<FfiPdfRedactionResult> applyPdfRedactions({
    required String srcPath,
    required String dstPath,
    required List<FfiPdfRedactionBox> redactions,
    int? rasterDpi,
  }) =>
      _ffi.applyPdfRedactions(
        srcPath: srcPath,
        dstPath: dstPath,
        redactions: redactions,
        rasterDpi: rasterDpi,
      );

  @override
  Future<FfiOcrEngineStatus> getOcrEngineStatus({
    required String modelsDir,
  }) =>
      _ffi.getOcrEngineStatus(modelsDir: modelsDir);

  @override
  Future<FfiOcrPageResult> ocrPdfPage({
    required String path,
    String? workspaceDir,
    String? docId,
    required String modelsDir,
    required int pageIndex,
    List<String> languages = const <String>['en'],
    int dpi = 150,
  }) =>
      _ffi.ocrPdfPage(
        path: path,
        workspaceDir: workspaceDir,
        docId: docId,
        modelsDir: modelsDir,
        pageIndex: pageIndex,
        languages: languages,
        dpi: dpi,
      );

  @override
  Stream<FfiOcrStreamEvent> streamOcrDocument({
    required String jobId,
    required String workspaceDir,
    required String modelsDir,
    required String docId,
    List<String> languages = const <String>['en'],
    int dpi = 150,
    bool skipPagesWithEmbeddedText = true,
  }) =>
      _ffi.streamOcrLibraryDocument(
        jobId: jobId,
        workspaceDir: workspaceDir,
        modelsDir: modelsDir,
        docId: docId,
        languages: languages,
        dpi: dpi,
        skipPagesWithEmbeddedText: skipPagesWithEmbeddedText,
      );

  @override
  Future<bool> cancelJob(String jobId) => _ffi.cancelJob(jobId);

  @override
  Stream<FfiJobEvent> runCancellableProbeStream({
    required String jobId,
    required int totalSteps,
    int stepDelayMs = 10,
  }) =>
      _ffi.runCancellableProbeStream(
        jobId: jobId,
        totalSteps: totalSteps,
        stepDelayMs: stepDelayMs,
      );

  @override
  Future<FfiSearchablePdfExportResult> exportSearchablePdf({
    required String srcPath,
    required String dstPath,
    required String modelsDir,
    List<String> languages = const <String>['en'],
    int dpi = 150,
    List<int>? pageIndices,
    bool preserveOriginalScan = false,
  }) =>
      _ffi.exportSearchablePdf(
        srcPath: srcPath,
        dstPath: dstPath,
        modelsDir: modelsDir,
        languages: languages,
        dpi: dpi,
        pageIndices: pageIndices,
        preserveOriginalScan: preserveOriginalScan,
      );

  @override
  Future<FfiImageOcrResult> ocrImagesToSearchablePdf({
    required String workspaceDir,
    required String modelsDir,
    required List<String> inputPaths,
    required String outputDir,
    String? outputStem,
    bool combineIntoSinglePdf = true,
    List<String> languages = const <String>['en'],
    List<String> additionalExports = const <String>[],
    bool enablePreprocess = true,
    double dpi = 150.0,
    bool preserveOriginalScan = false,
  }) =>
      _ffi.ocrImagesToSearchablePdf(
        workspaceDir: workspaceDir,
        modelsDir: modelsDir,
        inputPaths: inputPaths,
        outputDir: outputDir,
        outputStem: outputStem,
        combineIntoSinglePdf: combineIntoSinglePdf,
        languages: languages,
        additionalExports: additionalExports,
        enablePreprocess: enablePreprocess,
        dpi: dpi,
        preserveOriginalScan: preserveOriginalScan,
      );

  @override
  Future<FfiPdfOcrResult> ocrPdfToSearchablePdf({
    required String workspaceDir,
    required String modelsDir,
    required String inputPdfPath,
    required String outputDir,
    String? outputStem,
    String mode = 'full',
    List<int> selectedPages = const <int>[],
    List<String> languages = const <String>['en'],
    List<String> additionalExports = const <String>[],
    bool enablePreprocess = true,
    bool forceOcrAllPages = false,
    int renderDpi = 200,
    bool preserveOriginalScan = false,
  }) =>
      _ffi.ocrPdfToSearchablePdf(
        workspaceDir: workspaceDir,
        modelsDir: modelsDir,
        inputPdfPath: inputPdfPath,
        outputDir: outputDir,
        outputStem: outputStem,
        mode: mode,
        selectedPages: selectedPages,
        languages: languages,
        additionalExports: additionalExports,
        enablePreprocess: enablePreprocess,
        forceOcrAllPages: forceOcrAllPages,
        renderDpi: renderDpi,
        preserveOriginalScan: preserveOriginalScan,
      );

  @override
  Future<FfiImageOcrResult> ocrImagesWithProfile({
    required String workspaceDir,
    required String modelsDir,
    required List<String> inputPaths,
    required String outputDir,
    String? outputStem,
    required FfiProcessingProfile profile,
  }) =>
      _ffi.ocrImagesWithProfile(
        workspaceDir: workspaceDir,
        modelsDir: modelsDir,
        inputPaths: inputPaths,
        outputDir: outputDir,
        outputStem: outputStem,
        profile: profile,
      );

  @override
  Future<FfiPdfOcrResult> ocrPdfWithProfile({
    required String workspaceDir,
    required String modelsDir,
    required String inputPdfPath,
    required String outputDir,
    String? outputStem,
    String mode = 'full',
    List<int> selectedPages = const <int>[],
    required FfiProcessingProfile profile,
  }) =>
      _ffi.ocrPdfWithProfile(
        workspaceDir: workspaceDir,
        modelsDir: modelsDir,
        inputPdfPath: inputPdfPath,
        outputDir: outputDir,
        outputStem: outputStem,
        mode: mode,
        selectedPages: selectedPages,
        profile: profile,
      );

  @override
  Future<FfiReconstructionReport> reconstructDocumentPreview({
    required String srcPath,
    String? modelsDir,
    List<int>? pageIndices,
    List<String> languages = const <String>['en'],
    FfiReconstructOptions options = const FfiReconstructOptions(
      includeProvenanceComments: true,
      embedFigures: true,
      embedOflFonts: true,
      drawTableRules: true,
      emitOutlines: true,
      uncertaintyThreshold: 0.72,
      renderDpi: 96,
    ),
  }) =>
      _ffi.reconstructDocumentPreview(
        srcPath: srcPath,
        modelsDir: modelsDir,
        pageIndices: pageIndices,
        languages: languages,
        options: options,
      );

  @override
  Future<FfiReconstructExportResult> exportReconstructedDocument({
    required String srcPath,
    required String dstPath,
    required FfiReconstructFormat format,
    String? modelsDir,
    List<int>? pageIndices,
    List<String> languages = const <String>['en'],
    FfiReconstructOptions options = const FfiReconstructOptions(
      includeProvenanceComments: true,
      embedFigures: true,
      embedOflFonts: true,
      drawTableRules: true,
      emitOutlines: true,
      uncertaintyThreshold: 0.72,
      renderDpi: 96,
    ),
  }) =>
      _ffi.exportReconstructedDocument(
        srcPath: srcPath,
        dstPath: dstPath,
        format: format,
        modelsDir: modelsDir,
        pageIndices: pageIndices,
        languages: languages,
        options: options,
      );

  @override
  Future<FfiLocalAiReport> analyzeLocalAi({
    required String srcPath,
    String? workspaceDir,
    String? docId,
    String? modelsDir,
    List<int>? pageIndices,
    int maxSummarySentences = 4,
    String? translateSourceLang,
    String? translateTargetLang,
  }) =>
      _ffi.analyzeDocumentLocalAi(
        srcPath: srcPath,
        workspaceDir: workspaceDir,
        docId: docId,
        modelsDir: modelsDir,
        pageIndices: pageIndices,
        maxSummarySentences: maxSummarySentences,
        translateSourceLang: translateSourceLang,
        translateTargetLang: translateTargetLang,
      );

  @override
  Future<FfiPdfSplitResult> splitPdfDocument({
    required String srcPath,
    required String dstDir,
    required String fileStem,
    required int pagesPerChunk,
  }) =>
      _ffi.splitPdfDocumentFfi(
        srcPath: srcPath,
        dstDir: dstDir,
        fileStem: fileStem,
        pagesPerChunk: pagesPerChunk,
      );

  @override
  Future<List<FfiDocumentSearchHit>> searchDocumentText({
    required String srcPath,
    String? workspaceDir,
    String? docId,
    required String query,
    int limit = 200,
  }) =>
      _ffi.searchPdfDocumentText(
        srcPath: srcPath,
        workspaceDir: workspaceDir,
        docId: docId,
        query: query,
        limit: limit,
      );
}

final Provider<PdfViewerBackend> pdfViewerBackendProvider =
    Provider<PdfViewerBackend>(
  (Ref ref) => FfiPdfViewerBackend(ref.watch(docIntelFfiProvider)),
);

/// Default annotation color swatches shown in [DocumentViewerScreen].
const FfiPdfAnnotationColor kDefaultHighlightColor =
    FfiPdfAnnotationColor(r: 255, g: 229, b: 72, a: 110);

/// Unified right-pane inspector tab identifiers (`v1.1-3.2.1`).
enum ViewerInspectorTab {
  outline,
  inspector,
  reconstruct,
  localAi,
  annotations,
}

/// Accurate page-level structural counts reconciled across emitted blocks and diagnostics (`18.2.1`).
class ViewerPageStructureCounts {
  const ViewerPageStructureCounts({
    required this.figureCount,
    required this.paragraphCount,
    required this.lineCount,
  });

  final int figureCount;
  final int paragraphCount;
  final int lineCount;
}

/// Immutable UI state for [DocumentViewerScreen].
class DocumentViewerState {
  const DocumentViewerState({
    this.filePath,
    this.displayName = 'Document Viewer',
    this.workspaceDocId,
    this.workspaceDirPath,
    this.isLoading = false,
    this.isRenderingPage = false,
    this.isSavingAnnotation = false,
    this.errorMessage,
    this.document,
    this.isImageDocument = false,
    this.imagePixelSize,
    this.currentPageIndex = 0,
    this.zoom = 1.0,
    this.fitMode = ViewerFitMode.fitPage,
    this.showSearchBar = false,
    this.isSearchingDoc = false,
    this.docSearchQuery = '',
    this.docSearchHits = const <FfiDocumentSearchHit>[],
    this.activeSearchHitIndex = -1,
    this.docSearchStatusMessage,
    this.showThumbnails = true,
    this.showOutline = false,
    this.showAnnotationsPanel = false,
    this.showInspector = false,
    this.showReconstructPanel = false,
    this.showLocalAiPanel = false,
    this.isInspectingPage = false,
    this.isReconstructing = false,
    this.isAnalyzingLocalAi = false,
    this.reconstructIncludeComments = true,
    this.reconstructEmbedOflFonts = true,
    this.reconstructReport,
    this.reconstructStatusMessage,
    this.highlightedDiffOrder,
    this.hoveredDiffOrder,
    this.showSplitDiffCanvas = false,
    this.splitDiffAfterImage,
    this.showCleanDigitalView = false,
    this.cleanDigitalPageImage,
    this.cleanDigitalPageIndex,
    this.canvasMode = ViewerCanvasMode.originalScan,
    this.enhancedScanPageImage,
    this.enhancedScanPageIndex,
    this.enhancedScanMeta,
    this.pipelineDiagnostics,
    this.isLoadingDiagnostics = false,
    this.showDiagOcrLines = false,
    this.showDiagLayoutRegions = false,
    this.showDiagFigures = false,
    this.showDiagTables = false,
    this.showDiagTransformHud = false,
    this.localAiReport,
    this.localAiStatusMessage,
    this.localAiTranslateSource,
    this.localAiTranslateTarget,
    this.localAiSummarySentences = 4,
    this.isRunningOcr = false,
    this.activeOcrJobId,
    this.ocrCompletedPages = 0,
    this.ocrTotalPages = 0,
    this.isJobBannerActive = false,
    this.jobStageLabel,
    this.jobStartedAt,
    this.isCancellingJob = false,
    this.lastOcrPageResult,
    this.ocrEngineStatus,
    this.ocrStatusMessage,
    this.showReadingOrderOverlay = true,
    this.showUncertaintyOnly = false,
    this.highlightedBlockOrder,
    this.pageInspection,
    this.activeTool = ViewerAnnotationTool.pan,
    this.annotationColor = kDefaultHighlightColor,
    this.annotations = const <FfiPdfAnnotation>[],
    this.stagedRedactions = const <FfiPdfRedactionBox>[],
    this.redactionStatusMessage,
    this.previewImage,
    this.renderedTiles = const <DecodedPdfTile>[],
    this.activeGrid,
    this.thumbnails = const <int, ui.Image>{},
  });

  final String? filePath;
  final String displayName;
  final String? workspaceDocId;
  final String? workspaceDirPath;
  final bool isLoading;
  final bool isRenderingPage;
  final bool isSavingAnnotation;
  final String? errorMessage;
  final FfiOpenedPdfDocument? document;
  final bool isImageDocument;
  final ui.Size? imagePixelSize;
  final int currentPageIndex;
  final double zoom;
  final ViewerFitMode fitMode;
  final bool showSearchBar;
  final bool isSearchingDoc;
  final String docSearchQuery;
  final List<FfiDocumentSearchHit> docSearchHits;
  final int activeSearchHitIndex;
  final String? docSearchStatusMessage;
  final bool showThumbnails;
  final bool showOutline;
  final bool showAnnotationsPanel;
  final bool showInspector;
  final bool showReconstructPanel;
  final bool showLocalAiPanel;
  final bool isInspectingPage;
  final bool isReconstructing;
  final bool isAnalyzingLocalAi;
  final bool reconstructIncludeComments;
  final bool reconstructEmbedOflFonts;
  final FfiReconstructionReport? reconstructReport;
  final String? reconstructStatusMessage;
  final int? highlightedDiffOrder;
  final int? hoveredDiffOrder;
  final bool showSplitDiffCanvas;
  final ui.Image? splitDiffAfterImage;
  final bool showCleanDigitalView;
  final ui.Image? cleanDigitalPageImage;
  final int? cleanDigitalPageIndex;
  final ViewerCanvasMode canvasMode;
  final ui.Image? enhancedScanPageImage;
  final int? enhancedScanPageIndex;
  final FfiEnhancedScanPageResult? enhancedScanMeta;
  final ViewerOcrDiagnostics? pipelineDiagnostics;
  final bool isLoadingDiagnostics;
  final bool showDiagOcrLines;
  final bool showDiagLayoutRegions;
  final bool showDiagFigures;
  final bool showDiagTables;
  final bool showDiagTransformHud;

  bool get hasActiveCleanDigitalPage =>
      (canvasMode == ViewerCanvasMode.cleanDigital || showCleanDigitalView) &&
      cleanDigitalPageImage != null &&
      cleanDigitalPageIndex == currentPageIndex;

  bool get hasActiveEnhancedScanPage =>
      canvasMode == ViewerCanvasMode.enhancedScan &&
      enhancedScanPageImage != null &&
      enhancedScanPageIndex == currentPageIndex;

  bool get hasAnyDiagOverlayEnabled =>
      showDiagOcrLines ||
      showDiagLayoutRegions ||
      showDiagFigures ||
      showDiagTables;
  final FfiLocalAiReport? localAiReport;
  final String? localAiStatusMessage;
  final String? localAiTranslateSource;
  final String? localAiTranslateTarget;
  final int localAiSummarySentences;
  final bool isRunningOcr;
  final String? activeOcrJobId;
  final int ocrCompletedPages;
  final int ocrTotalPages;
  final bool isJobBannerActive;
  final String? jobStageLabel;
  final DateTime? jobStartedAt;
  final bool isCancellingJob;
  final FfiOcrPageResult? lastOcrPageResult;
  final FfiOcrEngineStatus? ocrEngineStatus;
  final String? ocrStatusMessage;
  final bool showReadingOrderOverlay;
  final bool showUncertaintyOnly;
  final int? highlightedBlockOrder;
  final FfiPageProcessingInspection? pageInspection;
  final ViewerAnnotationTool activeTool;
  final FfiPdfAnnotationColor annotationColor;
  final List<FfiPdfAnnotation> annotations;
  final List<FfiPdfRedactionBox> stagedRedactions;
  final String? redactionStatusMessage;
  final ui.Image? previewImage;
  final List<DecodedPdfTile> renderedTiles;
  final FfiPdfGridInfo? activeGrid;
  final Map<int, ui.Image> thumbnails;

  int get pageCount =>
      isImageDocument ? (previewImage != null ? 1 : 0) : (document?.pageCount ?? 0);

  bool get hasActiveProgressBanner =>
      isJobBannerActive ||
      (isRunningOcr &&
          (ocrTotalPages > 0 || (activeOcrJobId?.isNotEmpty ?? false)));

  int get effectiveJobTotalSteps {
    if (ocrTotalPages > 0) {
      return ocrTotalPages;
    }
    return pageCount > 0 ? pageCount : 1;
  }

  int get effectiveJobCompletedSteps {
    final int total = effectiveJobTotalSteps;
    return ocrCompletedPages.clamp(0, total);
  }

  double? get jobProgressRatio {
    final int total = effectiveJobTotalSteps;
    if (total <= 0) {
      return null;
    }
    return (effectiveJobCompletedSteps / total).clamp(0.0, 1.0);
  }

  int get jobProgressPercent =>
      ((jobProgressRatio ?? 0.0) * 100.0).round().clamp(0, 100);

  String get jobProgressPageLabel =>
      'Page $effectiveJobCompletedSteps / $effectiveJobTotalSteps ($jobProgressPercent%)';

  String get jobEtaLabel {
    if (isCancellingJob) {
      return 'Cancelling...';
    }
    final int total = effectiveJobTotalSteps;
    final int done = effectiveJobCompletedSteps;
    final DateTime? startedAt = jobStartedAt;
    if (startedAt == null || done <= 0 || total <= 0) {
      return 'Calculating ETA...';
    }
    final int remaining = total - done;
    if (remaining <= 0) {
      return 'ETA ~0s';
    }
    final int elapsedMs = DateTime.now().difference(startedAt).inMilliseconds;
    if (elapsedMs <= 0) {
      return 'Calculating ETA...';
    }
    final double msPerStep = elapsedMs / done;
    final int remSec = ((msPerStep * remaining) / 1000.0).ceil().clamp(1, 359999);
    if (remSec < 60) {
      return 'ETA ~${remSec}s';
    }
    final int mins = remSec ~/ 60;
    final int secs = remSec % 60;
    return 'ETA ~${mins}m ${secs}s';
  }

  /// Reconciled `Figures`, `Paragraphs`, and `Lines` counts matching emitted inspector/diagnostic blocks (`18.2.1`).
  ViewerPageStructureCounts get structureCounts {
    final FfiPageProcessingInspection? inspection = pageInspection;
    final ViewerOcrDiagnostics? diag = pipelineDiagnostics;
    final FfiOcrPageResult? ocr = lastOcrPageResult;

    int figCount = 0;
    int paraCount = 0;
    int inspectionLineSum = 0;
    if (inspection != null) {
      for (final FfiInspectorOverlayBlock blk in inspection.blocks) {
        final bool isPendingScan = blk.kind == FfiInspectorBlockKind.figure &&
            (blk.textPreview.startsWith('Scanned page') ||
                blk.textPreview.startsWith('Raster/scan'));
        if (isPendingScan) {
          continue;
        }
        if (blk.kind == FfiInspectorBlockKind.figure) {
          figCount += 1;
        } else {
          paraCount += 1;
          final int splitLines = blk.textPreview
              .split('\n')
              .where((String s) => s.trim().isNotEmpty)
              .length;
          inspectionLineSum += splitLines > 0 ? splitLines : 1;
        }
      }
    }
    if (diag != null) {
      final int diagFigs = diag.overlays
          .where((ViewerDiagnosticOverlay ov) => ov.isFigureRole)
          .length;
      if (diagFigs > figCount) {
        figCount = diagFigs;
      }
    }

    int ocrLineSum = 0;
    if (ocr != null &&
        ocr.pageIndex == currentPageIndex &&
        ocr.blocks.isNotEmpty) {
      for (final FfiOcrBlock blk in ocr.blocks) {
        if (DocumentViewerController.isOcrBlockInsideFigure(blk, diag)) {
          continue;
        }
        final int blkLines = blk.text
            .split('\n')
            .where((String s) => s.trim().isNotEmpty)
            .length;
        ocrLineSum += blkLines > 0 ? blkLines : 1;
      }
    }
    final int diagOcrLines = diag == null
        ? 0
        : diag.overlays
            .where((ViewerDiagnosticOverlay ov) => ov.isOcrLineRole)
            .length;

    int lineCount = inspectionLineSum;
    if (ocrLineSum > lineCount) {
      lineCount = ocrLineSum;
    }
    if (diagOcrLines > lineCount) {
      lineCount = diagOcrLines;
    }
    return ViewerPageStructureCounts(
      figureCount: figCount,
      paragraphCount: paraCount,
      lineCount: lineCount,
    );
  }

  ViewerInspectorTab? get activeRightTab {
    if (showAnnotationsPanel) {
      return ViewerInspectorTab.annotations;
    }
    if (showOutline) {
      return ViewerInspectorTab.outline;
    }
    if (showInspector) {
      return ViewerInspectorTab.inspector;
    }
    if (showReconstructPanel) {
      return ViewerInspectorTab.reconstruct;
    }
    if (showLocalAiPanel) {
      return ViewerInspectorTab.localAi;
    }
    return null;
  }

  List<FfiPdfAnnotation> get currentPageAnnotations => annotations
      .where((FfiPdfAnnotation a) => a.pageIndex == currentPageIndex)
      .toList(growable: false);

  FfiPdfPageSizePt get currentPageSizePt {
    if (isImageDocument && imagePixelSize != null) {
      return FfiPdfPageSizePt(
        widthPt: imagePixelSize!.width,
        heightPt: imagePixelSize!.height,
      );
    }
    final List<FfiPdfPageSizePt>? sizes = document?.pageSizesPt;
    if (sizes == null ||
        sizes.isEmpty ||
        currentPageIndex < 0 ||
        currentPageIndex >= sizes.length) {
      return const FfiPdfPageSizePt(widthPt: 595.0, heightPt: 842.0);
    }
    return sizes[currentPageIndex];
  }

  DocumentViewerState copyWith({
    String? filePath,
    String? displayName,
    String? workspaceDocId,
    String? workspaceDirPath,
    bool? isLoading,
    bool? isRenderingPage,
    bool? isSavingAnnotation,
    String? errorMessage,
    bool clearError = false,
    FfiOpenedPdfDocument? document,
    bool clearDocument = false,
    bool? isImageDocument,
    ui.Size? imagePixelSize,
    bool clearImagePixelSize = false,
    int? currentPageIndex,
    double? zoom,
    ViewerFitMode? fitMode,
    bool? showSearchBar,
    bool? isSearchingDoc,
    String? docSearchQuery,
    List<FfiDocumentSearchHit>? docSearchHits,
    int? activeSearchHitIndex,
    String? docSearchStatusMessage,
    bool clearDocSearchStatusMessage = false,
    bool? showThumbnails,
    bool? showOutline,
    bool? showAnnotationsPanel,
    bool? showInspector,
    bool? showReconstructPanel,
    bool? showLocalAiPanel,
    bool? isInspectingPage,
    bool? isReconstructing,
    bool? isAnalyzingLocalAi,
    bool? reconstructIncludeComments,
    bool? reconstructEmbedOflFonts,
    FfiReconstructionReport? reconstructReport,
    bool clearReconstructReport = false,
    String? reconstructStatusMessage,
    bool clearReconstructStatusMessage = false,
    int? highlightedDiffOrder,
    bool clearHighlightedDiff = false,
    int? hoveredDiffOrder,
    bool clearHoveredDiff = false,
    bool? showSplitDiffCanvas,
    ui.Image? splitDiffAfterImage,
    bool clearSplitDiffAfterImage = false,
    bool? showCleanDigitalView,
    ui.Image? cleanDigitalPageImage,
    int? cleanDigitalPageIndex,
    bool clearCleanDigitalPage = false,
    ViewerCanvasMode? canvasMode,
    ui.Image? enhancedScanPageImage,
    int? enhancedScanPageIndex,
    bool clearEnhancedScanPage = false,
    FfiEnhancedScanPageResult? enhancedScanMeta,
    ViewerOcrDiagnostics? pipelineDiagnostics,
    bool clearPipelineDiagnostics = false,
    bool? isLoadingDiagnostics,
    bool? showDiagOcrLines,
    bool? showDiagLayoutRegions,
    bool? showDiagFigures,
    bool? showDiagTables,
    bool? showDiagTransformHud,
    FfiLocalAiReport? localAiReport,
    bool clearLocalAiReport = false,
    String? localAiStatusMessage,
    bool clearLocalAiStatusMessage = false,
    String? localAiTranslateSource,
    String? localAiTranslateTarget,
    bool clearLocalAiTranslation = false,
    int? localAiSummarySentences,
    bool? isRunningOcr,
    String? activeOcrJobId,
    bool clearActiveOcrJob = false,
    int? ocrCompletedPages,
    int? ocrTotalPages,
    bool? isJobBannerActive,
    String? jobStageLabel,
    DateTime? jobStartedAt,
    bool? isCancellingJob,
    FfiOcrPageResult? lastOcrPageResult,
    bool clearLastOcrPageResult = false,
    FfiOcrEngineStatus? ocrEngineStatus,
    String? ocrStatusMessage,
    bool clearOcrStatusMessage = false,
    bool? showReadingOrderOverlay,
    bool? showUncertaintyOnly,
    int? highlightedBlockOrder,
    bool clearHighlightedBlock = false,
    FfiPageProcessingInspection? pageInspection,
    bool clearInspection = false,
    ViewerAnnotationTool? activeTool,
    FfiPdfAnnotationColor? annotationColor,
    List<FfiPdfAnnotation>? annotations,
    List<FfiPdfRedactionBox>? stagedRedactions,
    String? redactionStatusMessage,
    bool clearRedactionStatusMessage = false,
    ui.Image? previewImage,
    bool clearPreview = false,
    List<DecodedPdfTile>? renderedTiles,
    FfiPdfGridInfo? activeGrid,
    bool clearGrid = false,
    Map<int, ui.Image>? thumbnails,
  }) {
    return DocumentViewerState(
      filePath: filePath ?? this.filePath,
      displayName: displayName ?? this.displayName,
      workspaceDocId: workspaceDocId ?? this.workspaceDocId,
      workspaceDirPath: workspaceDirPath ?? this.workspaceDirPath,
      isLoading: isLoading ?? this.isLoading,
      isRenderingPage: isRenderingPage ?? this.isRenderingPage,
      isSavingAnnotation: isSavingAnnotation ?? this.isSavingAnnotation,
      errorMessage: clearError ? null : (errorMessage ?? this.errorMessage),
      document: clearDocument ? null : (document ?? this.document),
      isImageDocument: isImageDocument ?? this.isImageDocument,
      imagePixelSize: clearImagePixelSize
          ? null
          : (imagePixelSize ?? this.imagePixelSize),
      currentPageIndex: currentPageIndex ?? this.currentPageIndex,
      zoom: zoom ?? this.zoom,
      fitMode: fitMode ?? this.fitMode,
      showSearchBar: showSearchBar ?? this.showSearchBar,
      isSearchingDoc: isSearchingDoc ?? this.isSearchingDoc,
      docSearchQuery: docSearchQuery ?? this.docSearchQuery,
      docSearchHits: docSearchHits ?? this.docSearchHits,
      activeSearchHitIndex: activeSearchHitIndex ?? this.activeSearchHitIndex,
      docSearchStatusMessage: clearDocSearchStatusMessage
          ? null
          : (docSearchStatusMessage ?? this.docSearchStatusMessage),
      showThumbnails: showThumbnails ?? this.showThumbnails,
      showOutline: showOutline ?? this.showOutline,
      showAnnotationsPanel: showAnnotationsPanel ?? this.showAnnotationsPanel,
      showInspector: showInspector ?? this.showInspector,
      showReconstructPanel: showReconstructPanel ?? this.showReconstructPanel,
      showLocalAiPanel: showLocalAiPanel ?? this.showLocalAiPanel,
      isInspectingPage: isInspectingPage ?? this.isInspectingPage,
      isReconstructing: isReconstructing ?? this.isReconstructing,
      isAnalyzingLocalAi: isAnalyzingLocalAi ?? this.isAnalyzingLocalAi,
      reconstructIncludeComments:
          reconstructIncludeComments ?? this.reconstructIncludeComments,
      reconstructEmbedOflFonts:
          reconstructEmbedOflFonts ?? this.reconstructEmbedOflFonts,
      reconstructReport: clearReconstructReport
          ? null
          : (reconstructReport ?? this.reconstructReport),
      reconstructStatusMessage: clearReconstructStatusMessage
          ? null
          : (reconstructStatusMessage ?? this.reconstructStatusMessage),
      highlightedDiffOrder: clearHighlightedDiff
          ? null
          : (highlightedDiffOrder ?? this.highlightedDiffOrder),
      hoveredDiffOrder:
          clearHoveredDiff ? null : (hoveredDiffOrder ?? this.hoveredDiffOrder),
      showSplitDiffCanvas: showSplitDiffCanvas ?? this.showSplitDiffCanvas,
      splitDiffAfterImage: clearSplitDiffAfterImage
          ? null
          : (splitDiffAfterImage ?? this.splitDiffAfterImage),
      showCleanDigitalView: showCleanDigitalView ?? this.showCleanDigitalView,
      cleanDigitalPageImage: clearCleanDigitalPage
          ? null
          : (cleanDigitalPageImage ?? this.cleanDigitalPageImage),
      cleanDigitalPageIndex: clearCleanDigitalPage
          ? null
          : (cleanDigitalPageIndex ?? this.cleanDigitalPageIndex),
      canvasMode: canvasMode ?? this.canvasMode,
      enhancedScanPageImage: clearEnhancedScanPage
          ? null
          : (enhancedScanPageImage ?? this.enhancedScanPageImage),
      enhancedScanPageIndex: clearEnhancedScanPage
          ? null
          : (enhancedScanPageIndex ?? this.enhancedScanPageIndex),
      enhancedScanMeta: clearEnhancedScanPage
          ? null
          : (enhancedScanMeta ?? this.enhancedScanMeta),
      pipelineDiagnostics: clearPipelineDiagnostics
          ? null
          : (pipelineDiagnostics ?? this.pipelineDiagnostics),
      isLoadingDiagnostics: isLoadingDiagnostics ?? this.isLoadingDiagnostics,
      showDiagOcrLines: showDiagOcrLines ?? this.showDiagOcrLines,
      showDiagLayoutRegions: showDiagLayoutRegions ?? this.showDiagLayoutRegions,
      showDiagFigures: showDiagFigures ?? this.showDiagFigures,
      showDiagTables: showDiagTables ?? this.showDiagTables,
      showDiagTransformHud: showDiagTransformHud ?? this.showDiagTransformHud,
      localAiReport:
          clearLocalAiReport ? null : (localAiReport ?? this.localAiReport),
      localAiStatusMessage: clearLocalAiStatusMessage
          ? null
          : (localAiStatusMessage ?? this.localAiStatusMessage),
      localAiTranslateSource: clearLocalAiTranslation
          ? null
          : (localAiTranslateSource ?? this.localAiTranslateSource),
      localAiTranslateTarget: clearLocalAiTranslation
          ? null
          : (localAiTranslateTarget ?? this.localAiTranslateTarget),
      localAiSummarySentences:
          localAiSummarySentences ?? this.localAiSummarySentences,
      isRunningOcr: isRunningOcr ?? this.isRunningOcr,
      activeOcrJobId:
          clearActiveOcrJob ? null : (activeOcrJobId ?? this.activeOcrJobId),
      ocrCompletedPages:
          clearActiveOcrJob ? 0 : (ocrCompletedPages ?? this.ocrCompletedPages),
      ocrTotalPages:
          clearActiveOcrJob ? 0 : (ocrTotalPages ?? this.ocrTotalPages),
      isJobBannerActive:
          clearActiveOcrJob ? false : (isJobBannerActive ?? this.isJobBannerActive),
      jobStageLabel:
          clearActiveOcrJob ? null : (jobStageLabel ?? this.jobStageLabel),
      jobStartedAt:
          clearActiveOcrJob ? null : (jobStartedAt ?? this.jobStartedAt),
      isCancellingJob:
          clearActiveOcrJob ? false : (isCancellingJob ?? this.isCancellingJob),
      lastOcrPageResult: clearLastOcrPageResult
          ? null
          : (lastOcrPageResult ?? this.lastOcrPageResult),
      ocrEngineStatus: ocrEngineStatus ?? this.ocrEngineStatus,
      ocrStatusMessage: clearOcrStatusMessage
          ? null
          : (ocrStatusMessage ?? this.ocrStatusMessage),
      showReadingOrderOverlay:
          showReadingOrderOverlay ?? this.showReadingOrderOverlay,
      showUncertaintyOnly: showUncertaintyOnly ?? this.showUncertaintyOnly,
      highlightedBlockOrder: clearHighlightedBlock
          ? null
          : (highlightedBlockOrder ?? this.highlightedBlockOrder),
      pageInspection:
          clearInspection ? null : (pageInspection ?? this.pageInspection),
      activeTool: activeTool ?? this.activeTool,
      annotationColor: annotationColor ?? this.annotationColor,
      annotations: annotations ?? this.annotations,
      stagedRedactions: stagedRedactions ?? this.stagedRedactions,
      redactionStatusMessage: clearRedactionStatusMessage
          ? null
          : (redactionStatusMessage ?? this.redactionStatusMessage),
      previewImage: clearPreview ? null : (previewImage ?? this.previewImage),
      renderedTiles: renderedTiles ?? this.renderedTiles,
      activeGrid: clearGrid ? null : (activeGrid ?? this.activeGrid),
      thumbnails: thumbnails ?? this.thumbnails,
    );
  }
}

/// Manages open PDF session, progressive viewport rendering, zoom, thumbnails, and outlines.
class DocumentViewerController extends Notifier<DocumentViewerState> {
  static const double minZoom = 0.5;
  static const double maxZoom = 4.0;

  int _renderEpoch = 0;
  late PdfViewerBackend _backend;
  late RgbaImageDecoder _decodeImage;
  late EncodedImageFileDecoder _decodeEncodedImage;
  String? _openDocId;
  String? _lastReconstructedPdfPath;
  String? _tempReconstructedPdfPath;
  String? _lastReconstructModelsDir;
  List<String> _lastReconstructLanguages = const <String>['en'];
  bool _attemptedTempPdfPreview = false;
  StreamSubscription<FfiOcrStreamEvent>? _ocrSub;
  StreamSubscription<FfiJobEvent>? _jobEventSub;
  Completer<void>? _activeJobCompleter;
  final Set<ui.Image> _liveImages = <ui.Image>{};

  @override
  DocumentViewerState build() {
    final PdfViewerBackend backend = ref.watch(pdfViewerBackendProvider);
    final RgbaImageDecoder decoder = ref.watch(rgbaImageDecoderProvider);
    final EncodedImageFileDecoder encodedDecoder =
        ref.watch(encodedImageFileDecoderProvider);
    _backend = backend;
    _decodeImage = decoder;
    _decodeEncodedImage = encodedDecoder;
    ref.onDispose(() {
      unawaited(_ocrSub?.cancel());
      _ocrSub = null;
      unawaited(_jobEventSub?.cancel());
      _jobEventSub = null;
      if (_activeJobCompleter != null && !_activeJobCompleter!.isCompleted) {
        _activeJobCompleter!.complete();
      }
      _activeJobCompleter = null;
      _disposeAllOwned(backend);
    });
    return const DocumentViewerState();
  }

  T _trackImage<T extends ui.Image>(T image) {
    _liveImages.add(image);
    return image;
  }

  void _releaseImage(ui.Image? image) {
    if (image == null) {
      return;
    }
    _liveImages.remove(image);
    image.dispose();
  }

  void _disposePageImages({
    ui.Image? preview,
    List<DecodedPdfTile>? tiles,
  }) {
    _releaseImage(preview);
    if (tiles != null) {
      for (final DecodedPdfTile tile in tiles) {
        _releaseImage(tile.image);
      }
    }
  }

  void _cleanupTempReconstructedPdf() {
    final String? tempPath = _tempReconstructedPdfPath;
    _tempReconstructedPdfPath = null;
    _attemptedTempPdfPreview = false;
    if (tempPath != null && tempPath.isNotEmpty) {
      try {
        final File f = File(tempPath);
        if (f.existsSync()) {
          f.deleteSync();
        }
      } catch (_) {}
    }
  }

  void _disposeAllOwned(PdfViewerBackend backend) {
    _renderEpoch += 1;
    for (final ui.Image img in _liveImages) {
      img.dispose();
    }
    _liveImages.clear();
    final String? docId = _openDocId;
    _openDocId = null;
    _lastReconstructedPdfPath = null;
    _cleanupTempReconstructedPdf();
    if (docId != null) {
      backend.closeDocument(docId);
    }
  }

  static bool _isImageDocument({
    required String path,
    required String displayName,
    String? mimeType,
  }) {
    final String? mime = mimeType?.toLowerCase().trim();
    if (mime != null && mime.isNotEmpty) {
      if (mime == 'application/pdf') {
        return false;
      }
      if (mime.startsWith('image/')) {
        return true;
      }
    }
    final String lowerPath = path.toLowerCase();
    final String lowerName = displayName.toLowerCase();
    const List<String> imgExts = <String>[
      '.png',
      '.jpg',
      '.jpeg',
      '.webp',
      '.tif',
      '.tiff',
      '.bmp',
    ];
    if (imgExts.any((String ext) => lowerPath.endsWith(ext) || lowerName.endsWith(ext))) {
      return true;
    }
    // Check file magic bytes so content-addressed `.blob` files resolve accurately.
    try {
      final File f = File(path);
      if (f.existsSync()) {
        final RandomAccessFile raf = f.openSync(mode: FileMode.read);
        try {
          final Uint8List head = raf.readSync(12);
          if (head.length >= 5 &&
              head[0] == 0x25 &&
              head[1] == 0x50 &&
              head[2] == 0x44 &&
              head[3] == 0x46 &&
              head[4] == 0x2D) {
            return false; // %PDF-
          }
          if (head.length >= 4 &&
              head[0] == 0x89 &&
              head[1] == 0x50 &&
              head[2] == 0x4E &&
              head[3] == 0x47) {
            return true; // PNG
          }
          if (head.length >= 3 &&
              head[0] == 0xFF &&
              head[1] == 0xD8 &&
              head[2] == 0xFF) {
            return true; // JPEG
          }
          if (head.length >= 12 &&
              head[0] == 0x52 &&
              head[1] == 0x49 &&
              head[2] == 0x46 &&
              head[3] == 0x46 &&
              head[8] == 0x57 &&
              head[9] == 0x45 &&
              head[10] == 0x42 &&
              head[11] == 0x50) {
            return true; // WebP
          }
          if (head.length >= 4 &&
              ((head[0] == 0x49 && head[1] == 0x49 && head[2] == 0x2A && head[3] == 0x00) ||
                  (head[0] == 0x4D && head[1] == 0x4D && head[2] == 0x00 && head[3] == 0x2A))) {
            return true; // TIFF
          }
        } finally {
          raf.closeSync();
        }
      }
    } catch (_) {
      // Fallback to PDF open path if unreadable.
    }
    return false;
  }

  Future<void> openDocument({
    required String path,
    required String displayName,
    int initialPageIndex = 0,
    String? mimeType,
    String? docId,
    String? workspaceDirPath,
  }) async {
    final int epoch = ++_renderEpoch;
    final String? previousDocId = _openDocId;
    _openDocId = null;
    _lastReconstructedPdfPath = null;
    _lastReconstructModelsDir = null;
    _lastReconstructLanguages = const <String>['en'];
    _cleanupTempReconstructedPdf();
    await _ocrSub?.cancel();
    _ocrSub = null;
    await _jobEventSub?.cancel();
    _jobEventSub = null;
    if (_activeJobCompleter != null && !_activeJobCompleter!.isCompleted) {
      _activeJobCompleter!.complete();
    }
    _activeJobCompleter = null;
    for (final ui.Image img in _liveImages) {
      img.dispose();
    }
    _liveImages.clear();

    state = DocumentViewerState(
      filePath: path,
      displayName: displayName,
      workspaceDocId: docId,
      workspaceDirPath: workspaceDirPath,
      isLoading: true,
      showThumbnails: state.showThumbnails,
      showOutline: state.showOutline,
    );

    if (previousDocId != null) {
      await _backend.closeDocument(previousDocId);
    }

    if (_isImageDocument(
      path: path,
      displayName: displayName,
      mimeType: mimeType,
    )) {
      try {
        final ui.Image img = _trackImage(await _decodeEncodedImage(path));
        if (epoch != _renderEpoch) {
          _releaseImage(img);
          return;
        }
        state = state.copyWith(
          isLoading: false,
          isRenderingPage: false,
          isImageDocument: true,
          imagePixelSize: ui.Size(img.width.toDouble(), img.height.toDouble()),
          previewImage: img,
          renderedTiles: const <DecodedPdfTile>[],
          clearDocument: true,
          clearGrid: true,
          currentPageIndex: 0,
          zoom: 1.0,
          fitMode: ViewerFitMode.fitPage,
          showSearchBar: false,
          docSearchQuery: '',
          docSearchHits: const <FfiDocumentSearchHit>[],
          activeSearchHitIndex: -1,
          clearDocSearchStatusMessage: true,
          showThumbnails: false,
          showOutline: false,
          showAnnotationsPanel: false,
          showInspector: false,
          showReconstructPanel: false,
          showLocalAiPanel: false,
          clearReconstructReport: true,
          clearReconstructStatusMessage: true,
          clearHighlightedDiff: true,
          clearLocalAiReport: true,
          clearLocalAiStatusMessage: true,
          showCleanDigitalView: false,
          clearCleanDigitalPage: true,
          canvasMode: ViewerCanvasMode.originalScan,
          clearEnhancedScanPage: true,
          clearPipelineDiagnostics: true,
          clearError: true,
        );
      } catch (err) {
        if (epoch != _renderEpoch) {
          return;
        }
        state = state.copyWith(
          isLoading: false,
          isImageDocument: true,
          errorMessage: 'Unable to open image safely: $err',
        );
      }
      return;
    }

    try {
      final FfiOpenedPdfDocument opened = await _backend.openDocument(path);
      if (epoch != _renderEpoch) {
        await _backend.closeDocument(opened.docId);
        return;
      }
      _openDocId = opened.docId;
      List<FfiPdfAnnotation> loadedAnnots = const <FfiPdfAnnotation>[];
      try {
        loadedAnnots = await _backend.listAnnotations(path: path);
      } catch (_) {
        // Non-fatal fallback leaves annotation list empty if unreadable.
      }
      if (epoch != _renderEpoch) {
        return;
      }
      final int startPage = opened.pageCount <= 0
          ? 0
          : initialPageIndex.clamp(0, opened.pageCount - 1);
      state = state.copyWith(
        isLoading: false,
        document: opened,
        isImageDocument: false,
        clearImagePixelSize: true,
        currentPageIndex: startPage,
        zoom: 1.0,
        fitMode: ViewerFitMode.fitPage,
        showSearchBar: false,
        docSearchQuery: '',
        docSearchHits: const <FfiDocumentSearchHit>[],
        activeSearchHitIndex: -1,
        clearDocSearchStatusMessage: true,
        clearError: true,
        clearInspection: true,
        clearHighlightedBlock: true,
        showOutline: opened.bookmarks.isNotEmpty &&
            !state.showAnnotationsPanel &&
            !state.showInspector,
        annotations: loadedAnnots,
      );
      await _renderActivePage(epoch);
      if (epoch == _renderEpoch && state.showInspector) {
        await refreshPageInspection();
      }
    } catch (err) {
      if (epoch != _renderEpoch) {
        return;
      }
      state = state.copyWith(
        isLoading: false,
        errorMessage: 'Unable to open PDF safely: $err',
      );
    }
  }

  Future<void> goToPage(int pageIndex) async {
    final FfiOpenedPdfDocument? doc = state.document;
    if (doc == null || pageIndex < 0 || pageIndex >= doc.pageCount) {
      return;
    }
    if (pageIndex == state.currentPageIndex && state.previewImage != null) {
      return;
    }
    final int epoch = ++_renderEpoch;
    final ViewerCanvasMode activeMode = state.canvasMode;
    // Release inactive & stale page bitmaps on page navigation while keeping
    // previewImage onscreen until the new page swaps in (zero blackout).
    _releaseImage(state.cleanDigitalPageImage);
    _releaseImage(state.enhancedScanPageImage);
    state = state.copyWith(
      currentPageIndex: pageIndex,
      isRenderingPage: true,
      showCleanDigitalView: activeMode == ViewerCanvasMode.cleanDigital,
      clearCleanDigitalPage: true,
      clearEnhancedScanPage: true,
      clearPipelineDiagnostics: true,
      clearError: true,
      clearInspection: true,
      clearHighlightedBlock: true,
      clearOcrStatusMessage: !state.isRunningOcr,
    );
    await _renderActivePage(epoch);
    if (epoch == _renderEpoch && activeMode == ViewerCanvasMode.enhancedScan) {
      await _refreshEnhancedScanPageImage(
        epoch: epoch,
        pageIndex: pageIndex,
        modelsDir: _lastReconstructModelsDir,
        languages: _lastReconstructLanguages,
        activateView: true,
      );
    } else if (epoch == _renderEpoch &&
        activeMode == ViewerCanvasMode.cleanDigital) {
      await _refreshCleanDigitalPageImage(
        epoch: epoch,
        pageIndex: pageIndex,
        modelsDir: _lastReconstructModelsDir,
        languages: _lastReconstructLanguages,
        activateView: true,
      );
    }
    if (epoch == _renderEpoch && state.showInspector) {
      await refreshPageInspection();
    }
    if (epoch == _renderEpoch &&
        (state.hasAnyDiagOverlayEnabled || state.showDiagTransformHud)) {
      await refreshPipelineDiagnostics(modelsDir: _lastReconstructModelsDir ?? '');
    }
    if (epoch == _renderEpoch && state.showSplitDiffCanvas) {
      await _refreshSplitDiffAfterImage();
    }
  }

  Future<void> nextPage() => goToPage(state.currentPageIndex + 1);

  Future<void> previousPage() => goToPage(state.currentPageIndex - 1);

  Future<void> setZoom(
    double nextZoom, {
    ViewerFitMode fitMode = ViewerFitMode.custom,
  }) async {
    final double clamped = nextZoom.clamp(minZoom, maxZoom);
    final bool crossedHighResThreshold =
        (state.zoom < 1.75 && clamped >= 1.75) ||
            (state.zoom >= 1.75 && clamped < 1.75);
    state = state.copyWith(zoom: clamped, fitMode: fitMode);
    if (crossedHighResThreshold && state.document != null) {
      final int epoch = ++_renderEpoch;
      await _renderActivePage(
        epoch,
        preserveExistingLayers: state.previewImage != null,
      );
    }
  }

  Future<void> zoomIn() => setZoom(state.zoom + 0.25);

  Future<void> zoomOut() => setZoom(state.zoom - 0.25);

  Future<void> resetZoom() =>
      setZoom(1.0, fitMode: ViewerFitMode.fitPage);

  Future<void> jumpToOneBasedPage(int oneBasedPage) async {
    if (state.pageCount <= 0) {
      return;
    }
    final int target = (oneBasedPage - 1).clamp(0, state.pageCount - 1);
    await goToPage(target);
  }

  void toggleDocSearchBar() {
    final bool next = !state.showSearchBar;
    state = state.copyWith(showSearchBar: next);
  }

  void openDocSearchBar() {
    if (!state.showSearchBar) {
      state = state.copyWith(showSearchBar: true);
    }
  }

  void closeDocSearchBar() {
    state = state.copyWith(
      showSearchBar: false,
      docSearchQuery: '',
      docSearchHits: const <FfiDocumentSearchHit>[],
      activeSearchHitIndex: -1,
      clearDocSearchStatusMessage: true,
    );
  }

  Future<void> searchInDocument(String query) async {
    final String trimmed = query.trim();
    final String? path = state.filePath;
    if (trimmed.isEmpty || path == null) {
      state = state.copyWith(
        docSearchQuery: trimmed,
        docSearchHits: const <FfiDocumentSearchHit>[],
        activeSearchHitIndex: -1,
        clearDocSearchStatusMessage: true,
      );
      return;
    }
    final int epoch = _renderEpoch;
    state = state.copyWith(
      isSearchingDoc: true,
      docSearchQuery: trimmed,
      clearDocSearchStatusMessage: true,
    );
    try {
      final List<FfiDocumentSearchHit> hits = await _backend.searchDocumentText(
        srcPath: path,
        workspaceDir: state.workspaceDirPath,
        docId: state.workspaceDocId,
        query: trimmed,
      );
      if (epoch != _renderEpoch) {
        return;
      }
      if (hits.isEmpty) {
        state = state.copyWith(
          isSearchingDoc: false,
          docSearchHits: const <FfiDocumentSearchHit>[],
          activeSearchHitIndex: -1,
          docSearchStatusMessage: 'No matches for "$trimmed"',
        );
        return;
      }
      final int firstIdx = 0;
      state = state.copyWith(
        isSearchingDoc: false,
        docSearchHits: hits,
        activeSearchHitIndex: firstIdx,
        clearDocSearchStatusMessage: true,
      );
      await goToPage(hits[firstIdx].pageIndex);
    } catch (err) {
      if (epoch != _renderEpoch) {
        return;
      }
      state = state.copyWith(
        isSearchingDoc: false,
        docSearchHits: const <FfiDocumentSearchHit>[],
        activeSearchHitIndex: -1,
        docSearchStatusMessage: 'Document search failed: $err',
      );
    }
  }

  Future<void> jumpToSearchHit(int index) async {
    if (state.docSearchHits.isEmpty) {
      return;
    }
    final int wrapped =
        ((index % state.docSearchHits.length) + state.docSearchHits.length) %
            state.docSearchHits.length;
    state = state.copyWith(activeSearchHitIndex: wrapped);
    await goToPage(state.docSearchHits[wrapped].pageIndex);
  }

  Future<void> nextSearchHit() =>
      jumpToSearchHit(state.activeSearchHitIndex + 1);

  Future<void> previousSearchHit() =>
      jumpToSearchHit(state.activeSearchHitIndex - 1);

  void toggleThumbnails() {
    state = state.copyWith(showThumbnails: !state.showThumbnails);
  }

  void toggleOutline() {
    final bool next = !state.showOutline;
    state = state.copyWith(
      showOutline: next,
      showAnnotationsPanel: next ? false : state.showAnnotationsPanel,
      showInspector: next ? false : state.showInspector,
      showReconstructPanel: next ? false : state.showReconstructPanel,
      showLocalAiPanel: next ? false : state.showLocalAiPanel,
    );
  }

  void toggleAnnotationsPanel() {
    final bool next = !state.showAnnotationsPanel;
    state = state.copyWith(
      showAnnotationsPanel: next,
      showOutline: next ? false : state.showOutline,
      showInspector: next ? false : state.showInspector,
      showReconstructPanel: next ? false : state.showReconstructPanel,
      showLocalAiPanel: next ? false : state.showLocalAiPanel,
    );
  }

  /// Toggles the Processing Inspector panel and OCR/layout overlay boxes (`REQ-UX-004`).
  void toggleInspector() {
    final bool next = !state.showInspector;
    state = state.copyWith(
      showInspector: next,
      showOutline: next ? false : state.showOutline,
      showAnnotationsPanel: next ? false : state.showAnnotationsPanel,
      showReconstructPanel: next ? false : state.showReconstructPanel,
      showLocalAiPanel: next ? false : state.showLocalAiPanel,
      clearHighlightedBlock: !next,
    );
    if (next &&
        state.filePath != null &&
        state.document != null &&
        state.pageInspection?.pageIndex != state.currentPageIndex) {
      unawaited(refreshPageInspection());
    }
  }

  /// Toggles the Reconstruct & Diff panel and diff provenance overlays (`v2-4.1.1`).
  void toggleReconstructPanel() {
    final bool next = !state.showReconstructPanel;
    state = state.copyWith(
      showReconstructPanel: next,
      showOutline: next ? false : state.showOutline,
      showAnnotationsPanel: next ? false : state.showAnnotationsPanel,
      showInspector: next ? false : state.showInspector,
      showLocalAiPanel: next ? false : state.showLocalAiPanel,
      clearHighlightedDiff: !next,
      clearHoveredDiff: !next,
      showSplitDiffCanvas: next ? state.showSplitDiffCanvas : false,
    );
  }

  /// Toggles the Local AI & Split PDF panel (`v2-4.2.1`).
  void toggleLocalAiPanel() {
    final bool next = !state.showLocalAiPanel;
    state = state.copyWith(
      showLocalAiPanel: next,
      showOutline: next ? false : state.showOutline,
      showAnnotationsPanel: next ? false : state.showAnnotationsPanel,
      showInspector: next ? false : state.showInspector,
      showReconstructPanel: next ? false : state.showReconstructPanel,
    );
  }

  void setLocalAiTranslationPair(String? sourceLang, String? targetLang) {
    if (sourceLang == null || targetLang == null || sourceLang.isEmpty) {
      state = state.copyWith(clearLocalAiTranslation: true);
      return;
    }
    state = state.copyWith(
      localAiTranslateSource: sourceLang,
      localAiTranslateTarget: targetLang,
    );
  }

  void setLocalAiSummarySentences(int count) {
    state = state.copyWith(localAiSummarySentences: count.clamp(1, 10));
  }

  /// Runs offline Local AI classification, summary, KV extraction, and glossary translation (`v2-4.2.1`).
  Future<FfiLocalAiReport?> runLocalAiAnalysis({String? modelsDir}) async {
    final String? path = state.filePath;
    if (path == null || (state.document == null && !state.isImageDocument)) {
      return null;
    }
    final int epoch = _renderEpoch;
    state = state.copyWith(
      isAnalyzingLocalAi: true,
      clearError: true,
      clearLocalAiStatusMessage: true,
    );
    try {
      final FfiLocalAiReport report = await _backend.analyzeLocalAi(
        srcPath: path,
        workspaceDir: state.workspaceDirPath,
        docId: state.workspaceDocId,
        modelsDir: modelsDir,
        maxSummarySentences: state.localAiSummarySentences,
        translateSourceLang: state.localAiTranslateSource,
        translateTargetLang: state.localAiTranslateTarget,
      );
      if (epoch != _renderEpoch) {
        return null;
      }
      state = state.copyWith(
        isAnalyzingLocalAi: false,
        localAiReport: report,
        localAiStatusMessage:
            'Analyzed ${report.analyzedPages} page(s) in ${report.elapsedMs.round()} ms.',
      );
      return report;
    } catch (err) {
      if (epoch != _renderEpoch) {
        return null;
      }
      state = state.copyWith(
        isAnalyzingLocalAi: false,
        localAiStatusMessage: 'Local AI analysis failed: $err',
      );
      return null;
    }
  }

  /// Splits the currently open PDF into [pagesPerChunk]-page files inside [dstDir] (`v2-4.2.1`).
  Future<FfiPdfSplitResult?> splitCurrentPdf({
    required String dstDir,
    required String fileStem,
    required int pagesPerChunk,
  }) async {
    final String? path = state.filePath;
    if (path == null || state.isImageDocument || state.document == null) {
      return null;
    }
    final int epoch = _renderEpoch;
    state = state.copyWith(
      isAnalyzingLocalAi: true,
      clearError: true,
      clearLocalAiStatusMessage: true,
    );
    try {
      final FfiPdfSplitResult split = await _backend.splitPdfDocument(
        srcPath: path,
        dstDir: dstDir,
        fileStem: fileStem,
        pagesPerChunk: pagesPerChunk,
      );
      if (epoch != _renderEpoch) {
        return null;
      }
      state = state.copyWith(
        isAnalyzingLocalAi: false,
        localAiStatusMessage:
            'Split PDF into ${split.totalParts} chunk file(s).',
      );
      return split;
    } catch (err) {
      if (epoch != _renderEpoch) {
        return null;
      }
      state = state.copyWith(
        isAnalyzingLocalAi: false,
        localAiStatusMessage: 'PDF split failed: $err',
      );
      return null;
    }
  }

  void setReconstructIncludeComments(bool value) {
    state = state.copyWith(reconstructIncludeComments: value);
  }

  void setReconstructEmbedOflFonts(bool value) {
    state = state.copyWith(reconstructEmbedOflFonts: value);
  }

  void selectDiffHighlight(int? readingOrder) {
    if (readingOrder == null) {
      state = state.copyWith(clearHighlightedDiff: true);
      return;
    }
    state = state.copyWith(highlightedDiffOrder: readingOrder);
    if (state.showSplitDiffCanvas) {
      unawaited(_refreshSplitDiffAfterImage());
    }
  }

  /// Synchronizes hover highlight state across PDF canvas, diff list, Markdown, and split canvas (`v1.1-3.2.1`).
  void setHoveredDiffHighlight(int? readingOrder) {
    if (state.hoveredDiffOrder == readingOrder) {
      return;
    }
    if (readingOrder == null) {
      state = state.copyWith(clearHoveredDiff: true);
    } else {
      state = state.copyWith(hoveredDiffOrder: readingOrder);
    }
    if (state.showSplitDiffCanvas) {
      unawaited(_refreshSplitDiffAfterImage());
    }
  }

  /// Toggles interactive Split-Screen Side-by-Side Diff Canvas (`SynchronizedComparisonView`, `v1.1-3.2.1`).
  Future<void> toggleSplitDiffCanvas({bool? enabled}) async {
    final bool next = enabled ?? !state.showSplitDiffCanvas;
    if (!next) {
      _releaseImage(state.splitDiffAfterImage);
      state = state.copyWith(
        showSplitDiffCanvas: false,
        clearSplitDiffAfterImage: true,
      );
      return;
    }
    state = state.copyWith(showSplitDiffCanvas: true);
    await _refreshSplitDiffAfterImage();
  }

  Future<void> _refreshSplitDiffAfterImage() async {
    final ui.Image? beforeImg = state.previewImage;
    final FfiReconstructionReport? report = state.reconstructReport;
    if (beforeImg == null || report == null) {
      return;
    }
    final int epoch = _renderEpoch;
    final int targetW = beforeImg.width.clamp(240, 1280);
    final int targetH = beforeImg.height.clamp(320, 1600);

    // Prefer rasterizing the real exported (or scoped temp) clean-white reconstructed PDF page,
    // falling back to a crisp #FFFFFF layout sheet only if the PDF artifact is unavailable.
    if ((_lastReconstructedPdfPath == null || _lastReconstructedPdfPath!.isEmpty) &&
        !_attemptedTempPdfPreview &&
        state.filePath != null &&
        !state.isImageDocument &&
        state.document != null) {
      _attemptedTempPdfPreview = true;
      try {
        final String tempPath =
            '${Directory.systemTemp.path}${Platform.pathSeparator}'
            'docintel_split_recon_${DateTime.now().microsecondsSinceEpoch}.pdf';
        final FfiReconstructExportResult res =
            await _backend.exportReconstructedDocument(
          srcPath: state.filePath!,
          dstPath: tempPath,
          format: FfiReconstructFormat.reconstructedPdf,
          modelsDir: _lastReconstructModelsDir,
          languages: _lastReconstructLanguages,
          options: _activeReconstructOptions,
        );
        if (epoch != _renderEpoch || !state.showSplitDiffCanvas) {
          try {
            final File f = File(res.outputPath);
            if (f.existsSync()) {
              f.deleteSync();
            }
          } catch (_) {}
          return;
        }
        _tempReconstructedPdfPath = res.outputPath;
      } catch (_) {
        // Fallback to clean layout preview canvas cleanly on transient preview error.
      }
    }

    ui.Image? rasterizedReconstructed;
    final String? reconstructedPath =
        (_lastReconstructedPdfPath != null && _lastReconstructedPdfPath!.isNotEmpty)
            ? _lastReconstructedPdfPath
            : _tempReconstructedPdfPath;
    if (reconstructedPath != null &&
        reconstructedPath.isNotEmpty &&
        File(reconstructedPath).existsSync()) {
      String? tempDocId;
      try {
        final FfiOpenedPdfDocument reconDoc =
            await _backend.openDocument(reconstructedPath);
        tempDocId = reconDoc.docId;
        if (reconDoc.pageCount > 0) {
          final int pageIdx =
              state.currentPageIndex.clamp(0, reconDoc.pageCount - 1);
          final FfiRenderedPdfBitmap bmp = await _backend.renderPreview(
            docId: reconDoc.docId,
            pageIndex: pageIdx,
            dpi: 96,
            maxWidthPx: targetW,
            maxHeightPx: targetH,
          );
          if (epoch == _renderEpoch) {
            rasterizedReconstructed = await _decodeImage(
              bmp.rgbaBytes,
              bmp.width,
              bmp.height,
            );
          }
        }
      } catch (_) {
        rasterizedReconstructed = null;
      } finally {
        if (tempDocId != null) {
          await _backend.closeDocument(tempDocId);
        }
      }
    }
    if (epoch != _renderEpoch) {
      rasterizedReconstructed?.dispose();
      return;
    }

    final ui.PictureRecorder recorder = ui.PictureRecorder();
    final ui.Canvas canvas = ui.Canvas(recorder);

    if (rasterizedReconstructed != null) {
      canvas.drawImageRect(
        rasterizedReconstructed,
        ui.Rect.fromLTWH(
          0,
          0,
          rasterizedReconstructed.width.toDouble(),
          rasterizedReconstructed.height.toDouble(),
        ),
        ui.Rect.fromLTWH(0, 0, targetW.toDouble(), targetH.toDouble()),
        ui.Paint()..filterQuality = ui.FilterQuality.medium,
      );
      rasterizedReconstructed.dispose();
    } else {
      // Paint crisp #FFFFFF clean digital paper canvas background.
      canvas.drawRect(
        ui.Rect.fromLTWH(0, 0, targetW.toDouble(), targetH.toDouble()),
        ui.Paint()..color = const ui.Color(0xFFFFFFFF),
      );
      canvas.drawRect(
        ui.Rect.fromLTWH(0, 0, targetW.toDouble(), 34),
        ui.Paint()..color = const ui.Color(0xFFE8EDF6),
      );

      final List<String> lines = report.markdownPreview
          .split('\n')
          .where((String l) => l.trim().isNotEmpty)
          .take(22)
          .toList(growable: false);

      final ui.ParagraphBuilder headerPb = ui.ParagraphBuilder(
        ui.ParagraphStyle(fontSize: 13, fontWeight: ui.FontWeight.w700),
      )
        ..pushStyle(ui.TextStyle(color: const ui.Color(0xFF1E3A8A)))
        ..addText(
          'Reconstructed Sheet · Page ${state.currentPageIndex + 1} · ${report.directBlocksCount + report.ocrBlocksCount + report.inferredBlocksCount} blocks',
        );
      final ui.Paragraph headerPara = headerPb.build()
        ..layout(ui.ParagraphConstraints(width: (targetW - 24).toDouble()));
      canvas.drawParagraph(headerPara, const ui.Offset(12, 8));

      final ui.ParagraphBuilder bodyPb = ui.ParagraphBuilder(
        ui.ParagraphStyle(fontSize: 11, height: 1.35),
      )..pushStyle(ui.TextStyle(color: const ui.Color(0xFF1F2937)));
      for (final String line in lines) {
        bodyPb.addText('${line.trim()}\n');
      }
      final ui.Paragraph bodyPara = bodyPb.build()
        ..layout(ui.ParagraphConstraints(width: (targetW - 32).toDouble()));
      canvas.drawParagraph(bodyPara, const ui.Offset(16, 46));
    }

    // Overlay matching page diff span highlights synchronized with selected/hovered order.
    for (final FfiReconstructHighlightSpan span in report.highlightedSpans) {
      if (span.pageIndex != state.currentPageIndex) {
        continue;
      }
      final double nx0 = span.bbox.x0.clamp(0.0, 1.0);
      final double ny0 = span.bbox.y0.clamp(0.0, 1.0);
      final double nx1 = span.bbox.x1.clamp(nx0, 1.0);
      final double ny1 = span.bbox.y1.clamp(ny0, 1.0);
      final ui.Rect r = ui.Rect.fromLTRB(
        nx0 * targetW,
        ny0 * targetH,
        nx1 * targetW,
        ny1 * targetH,
      );
      final bool active = state.highlightedDiffOrder == span.readingOrder ||
          state.hoveredDiffOrder == span.readingOrder;
      canvas.drawRect(
        r,
        ui.Paint()
          ..color = active
              ? const ui.Color(0x552563EB)
              : const ui.Color(0x33D97706),
      );
      canvas.drawRect(
        r,
        ui.Paint()
          ..style = ui.PaintingStyle.stroke
          ..strokeWidth = active ? 3.0 : 1.5
          ..color = active
              ? const ui.Color(0xFF1D4ED8)
              : const ui.Color(0xFFD97706),
      );
    }

    final ui.Picture picture = recorder.endRecording();
    final ui.Image rendered =
        _trackImage(picture.toImageSync(targetW, targetH));
    picture.dispose();
    if (epoch != _renderEpoch) {
      _releaseImage(rendered);
      return;
    }
    final ui.Image? prev = state.splitDiffAfterImage;
    state = state.copyWith(splitDiffAfterImage: rendered);
    _releaseImage(prev);
  }

  /// Switches the viewer canvas across Original Scan, Enhanced Scan (#FFFFFF Stream A),
  /// and Clean Digital (#FFFFFF reconstructed) without canvas blackout (`Stage 13.2.1`).
  Future<void> setCanvasMode(
    ViewerCanvasMode mode, {
    String? modelsDir,
    List<String> languages = const <String>['en'],
    int dpi = 150,
    bool runOcrIfMissing = false,
  }) async {
    if (modelsDir != null && modelsDir.trim().isNotEmpty) {
      _lastReconstructModelsDir = modelsDir;
    }
    if (languages.isNotEmpty) {
      _lastReconstructLanguages = List<String>.from(languages);
    }
    switch (mode) {
      case ViewerCanvasMode.originalScan:
        state = state.copyWith(
          canvasMode: ViewerCanvasMode.originalScan,
          showCleanDigitalView: false,
        );
        return;
      case ViewerCanvasMode.enhancedScan:
        if (state.enhancedScanPageImage != null &&
            state.enhancedScanPageIndex == state.currentPageIndex) {
          state = state.copyWith(
            canvasMode: ViewerCanvasMode.enhancedScan,
            showCleanDigitalView: false,
            showSplitDiffCanvas: false,
          );
          return;
        }
        state = state.copyWith(
          canvasMode: ViewerCanvasMode.enhancedScan,
          showCleanDigitalView: false,
          showSplitDiffCanvas: false,
        );
        await _refreshEnhancedScanPageImage(
          epoch: _renderEpoch,
          pageIndex: state.currentPageIndex,
          modelsDir: _lastReconstructModelsDir,
          languages: _lastReconstructLanguages,
          dpi: dpi,
          runOcrIfMissing: runOcrIfMissing,
          activateView: true,
        );
        return;
      case ViewerCanvasMode.cleanDigital:
        if (state.cleanDigitalPageImage != null &&
            state.cleanDigitalPageIndex == state.currentPageIndex) {
          state = state.copyWith(
            canvasMode: ViewerCanvasMode.cleanDigital,
            showCleanDigitalView: true,
            showSplitDiffCanvas: false,
          );
          return;
        }
        state = state.copyWith(
          canvasMode: ViewerCanvasMode.cleanDigital,
          showCleanDigitalView: true,
          showSplitDiffCanvas: false,
        );
        await _refreshCleanDigitalPageImage(
          epoch: _renderEpoch,
          pageIndex: state.currentPageIndex,
          modelsDir: _lastReconstructModelsDir,
          languages: _lastReconstructLanguages,
          activateView: true,
        );
        return;
    }
  }

  /// Switches between the clean #FFFFFF reconstructed digital page view and original scan.
  Future<void> toggleCleanDigitalView({
    bool? enabled,
    String? modelsDir,
    List<String> languages = const <String>['en'],
  }) async {
    final bool next = enabled ??
        !(state.canvasMode == ViewerCanvasMode.cleanDigital ||
            state.showCleanDigitalView);
    await setCanvasMode(
      next ? ViewerCanvasMode.cleanDigital : ViewerCanvasMode.originalScan,
      modelsDir: modelsDir,
      languages: languages,
    );
  }

  Future<void> _refreshEnhancedScanPageImage({
    required int epoch,
    required int pageIndex,
    String? modelsDir,
    List<String> languages = const <String>['en'],
    int dpi = 150,
    bool runOcrIfMissing = false,
    String? dstSearchablePdfPath,
    bool activateView = true,
  }) async {
    final String? srcPath = state.filePath;
    if (srcPath == null || epoch != _renderEpoch) {
      return;
    }
    state = state.copyWith(isRenderingPage: true);
    ui.Image? enhancedBitmap;
    FfiEnhancedScanPageResult? result;
    try {
      final FfiPdfPageSizePt sizePt = state.currentPageSizePt;
      final double aspect =
          sizePt.heightPt > 0 ? sizePt.widthPt / sizePt.heightPt : 595.0 / 842.0;
      const int targetW = 1240;
      final int targetH = (targetW / aspect).round().clamp(320, 2200);
      result = await _backend.renderEnhancedScanPage(
        path: srcPath,
        workspaceDir: state.workspaceDirPath,
        modelsDir: modelsDir,
        pageIndex: pageIndex,
        languages: languages.isNotEmpty ? languages : const <String>['en'],
        dpi: dpi.clamp(72, 300),
        maxWidthPx: targetW,
        maxHeightPx: targetH,
        runOcrIfMissing: runOcrIfMissing,
        dstSearchablePdfPath: dstSearchablePdfPath,
      );
      if (result != null &&
          result.width > 0 &&
          result.height > 0 &&
          epoch == _renderEpoch) {
        enhancedBitmap = _trackImage(
          await _decodeImage(result.rgbaBytes, result.width, result.height),
        );
      }
    } catch (_) {
      // Fall back cleanly to previewImage if Stream A decode fails.
    }

    if (epoch != _renderEpoch) {
      _releaseImage(enhancedBitmap);
      return;
    }

    if (enhancedBitmap == null || result == null) {
      state = state.copyWith(isRenderingPage: false);
      return;
    }

    final ui.Image? prevEnhanced = state.enhancedScanPageImage;
    final String? baseStatus = state.ocrStatusMessage;
    final String enhancedBadge = result.hasSelectableTextLayer
        ? 'Enhanced #FFFFFF Scan ready (${result.selectableWords.length} selectable words).'
        : 'Enhanced #FFFFFF Scan ready (Stream A deskewed).';
    state = state.copyWith(
      isRenderingPage: false,
      enhancedScanPageImage: enhancedBitmap,
      enhancedScanPageIndex: pageIndex,
      enhancedScanMeta: result,
      canvasMode:
          activateView ? ViewerCanvasMode.enhancedScan : state.canvasMode,
      showCleanDigitalView: activateView ? false : state.showCleanDigitalView,
      showSplitDiffCanvas: activateView ? false : state.showSplitDiffCanvas,
      ocrStatusMessage:
          (baseStatus == null || baseStatus.isEmpty) ? enhancedBadge : baseStatus,
    );
    _releaseImage(prevEnhanced);
  }

  Future<void> _refreshCleanDigitalPageImage({
    required int epoch,
    required int pageIndex,
    String? modelsDir,
    List<String> languages = const <String>['en'],
    bool activateView = true,
  }) async {
    final String? srcPath = state.filePath;
    if (srcPath == null || epoch != _renderEpoch) {
      return;
    }
    state = state.copyWith(isRenderingPage: true);
    Directory? tempDir;
    String? tempDocId;
    ui.Image? cleanBitmap;
    try {
      tempDir =
          Directory.systemTemp.createTempSync('docintel_clean_digital_page_');
      final String tempPdfPath = '${tempDir.path}/clean_page_$pageIndex.pdf';
      final FfiReconstructOptions opts = FfiReconstructOptions(
        includeProvenanceComments: state.reconstructIncludeComments,
        embedFigures: true,
        embedOflFonts: state.reconstructEmbedOflFonts,
        drawTableRules: true,
        emitOutlines: false,
        uncertaintyThreshold: 0.72,
        renderDpi: 150,
      );
      await _backend.exportReconstructedDocument(
        srcPath: srcPath,
        dstPath: tempPdfPath,
        format: FfiReconstructFormat.reconstructedPdf,
        modelsDir: modelsDir,
        pageIndices: state.isImageDocument ? null : <int>[pageIndex],
        languages: languages.isNotEmpty ? languages : const <String>['en'],
        options: opts,
      );
      if (epoch != _renderEpoch) {
        return;
      }
      final FfiPdfPageSizePt sizePt = state.currentPageSizePt;
      final double aspect =
          sizePt.heightPt > 0 ? sizePt.widthPt / sizePt.heightPt : 595.0 / 842.0;
      const int targetW = 1240;
      final int targetH = (targetW / aspect).round().clamp(320, 2200);
      final FfiOpenedPdfDocument opened = await _backend.openDocument(tempPdfPath);
      tempDocId = opened.docId;
      if (epoch != _renderEpoch) {
        return;
      }
      final FfiRenderedPdfBitmap bmp = await _backend.renderPreview(
        docId: opened.docId,
        pageIndex: 0,
        dpi: 150,
        maxWidthPx: targetW,
        maxHeightPx: targetH,
      );
      if (bmp.width > 0 && bmp.height > 0 && epoch == _renderEpoch) {
        cleanBitmap = _trackImage(
          await _decodeImage(bmp.rgbaBytes, bmp.width, bmp.height),
        );
      }
    } catch (_) {
      // Keep original view cleanly if single-page clean reconstruction fails.
    } finally {
      if (tempDocId != null) {
        try {
          await _backend.closeDocument(tempDocId);
        } catch (_) {}
      }
      if (tempDir != null) {
        try {
          if (tempDir.existsSync()) {
            tempDir.deleteSync(recursive: true);
          }
        } catch (_) {}
      }
    }

    if (epoch != _renderEpoch) {
      _releaseImage(cleanBitmap);
      return;
    }

    if (cleanBitmap == null) {
      state = state.copyWith(isRenderingPage: false);
      return;
    }

    final ui.Image? prevClean = state.cleanDigitalPageImage;
    final String? baseStatus = state.ocrStatusMessage;
    final String nextStatus = baseStatus != null &&
            baseStatus.isNotEmpty &&
            !baseStatus.contains('Clean #FFFFFF view ready')
        ? '$baseStatus Clean #FFFFFF view ready.'
        : (baseStatus ?? 'Clean #FFFFFF digital page ready.');
    state = state.copyWith(
      isRenderingPage: false,
      cleanDigitalPageImage: cleanBitmap,
      cleanDigitalPageIndex: pageIndex,
      canvasMode:
          activateView ? ViewerCanvasMode.cleanDigital : state.canvasMode,
      showCleanDigitalView: activateView ? true : state.showCleanDigitalView,
      showSplitDiffCanvas: activateView ? false : state.showSplitDiffCanvas,
      ocrStatusMessage: nextStatus,
    );
    _releaseImage(prevClean);
  }

  FfiReconstructOptions get _activeReconstructOptions => FfiReconstructOptions(
        includeProvenanceComments: state.reconstructIncludeComments,
        embedFigures: true,
        embedOflFonts: state.reconstructEmbedOflFonts,
        drawTableRules: true,
        emitOutlines: true,
        uncertaintyThreshold: 0.72,
        renderDpi: 96,
      );

  /// Applies preset defaults from [FfiProcessingProfile] onto Viewer reconstruction state (`4.1.2`).
  void applyProcessingProfile(FfiProcessingProfile profile) {
    state = state.copyWith(
      reconstructIncludeComments: profile.includeProvenanceComments,
      reconstructEmbedOflFonts: profile.embedOflFonts,
    );
  }

  /// Runs offline semantic reconstruction + visual/text/provenance diff preview (`v2-4.1.1`).
  Future<FfiReconstructionReport?> runReconstructionPreview({
    String? modelsDir,
    List<String> languages = const <String>['en'],
    FfiProcessingProfile? profile,
  }) async {
    final String? path = state.filePath;
    if (path == null || state.isImageDocument || state.document == null) {
      return null;
    }
    final int epoch = _renderEpoch;
    _lastReconstructModelsDir = modelsDir;
    final List<String> effectiveLanguages =
        profile != null && profile.languages.isNotEmpty
            ? List<String>.from(profile.languages)
            : List<String>.from(languages);
    _lastReconstructLanguages = effectiveLanguages;
    final FfiReconstructOptions effectiveOptions = profile == null
        ? _activeReconstructOptions
        : FfiReconstructOptions(
            includeProvenanceComments: state.reconstructIncludeComments,
            embedFigures: profile.isolateFigures,
            embedOflFonts: state.reconstructEmbedOflFonts,
            drawTableRules: profile.drawTableRules,
            emitOutlines: profile.emitOutlines,
            uncertaintyThreshold: profile.uncertaintyThreshold,
            renderDpi: 96,
          );
    _cleanupTempReconstructedPdf();
    state = state.copyWith(
      isReconstructing: true,
      clearError: true,
      clearReconstructStatusMessage: true,
    );
    try {
      final FfiReconstructionReport report =
          await _backend.reconstructDocumentPreview(
        srcPath: path,
        modelsDir: modelsDir,
        languages: effectiveLanguages,
        options: effectiveOptions,
      );
      if (epoch != _renderEpoch) {
        return null;
      }
      state = state.copyWith(
        isReconstructing: false,
        reconstructReport: report,
        reconstructStatusMessage: report.passed
            ? 'Reconstruction verified (${report.pdfPageCount} pages in ${report.elapsedMs.round()} ms).'
            : 'Reconstruction completed with ${report.failureReasons.length} diff warning(s).',
      );
      if (state.showSplitDiffCanvas) {
        await _refreshSplitDiffAfterImage();
      }
      return report;
    } catch (err) {
      if (epoch != _renderEpoch) {
        return null;
      }
      state = state.copyWith(
        isReconstructing: false,
        reconstructStatusMessage: 'Reconstruction preview failed: $err',
      );
      return null;
    }
  }

  /// Exports reconstructed `.docx`, editable `.pdf`, `.md`, or `.json` diff artifact (`v2-4.1.1`).
  Future<FfiReconstructExportResult?> exportReconstructedArtifact({
    required String dstPath,
    required FfiReconstructFormat format,
    String? modelsDir,
    List<String> languages = const <String>['en'],
    FfiProcessingProfile? profile,
  }) async {
    final String? path = state.filePath;
    if (path == null || state.isImageDocument || state.document == null) {
      return null;
    }
    final int epoch = _renderEpoch;
    _lastReconstructModelsDir = modelsDir;
    final List<String> effectiveLanguages =
        profile != null && profile.languages.isNotEmpty
            ? List<String>.from(profile.languages)
            : List<String>.from(languages);
    _lastReconstructLanguages = effectiveLanguages;
    final FfiReconstructOptions effectiveOptions = profile == null
        ? _activeReconstructOptions
        : FfiReconstructOptions(
            includeProvenanceComments: state.reconstructIncludeComments,
            embedFigures: profile.isolateFigures,
            embedOflFonts: state.reconstructEmbedOflFonts,
            drawTableRules: profile.drawTableRules,
            emitOutlines: profile.emitOutlines,
            uncertaintyThreshold: profile.uncertaintyThreshold,
            renderDpi: 96,
          );
    state = state.copyWith(
      isReconstructing: true,
      clearError: true,
      clearReconstructStatusMessage: true,
    );
    try {
      final FfiReconstructExportResult res =
          await _backend.exportReconstructedDocument(
        srcPath: path,
        dstPath: dstPath,
        format: format,
        modelsDir: modelsDir,
        languages: effectiveLanguages,
        options: effectiveOptions,
      );
      if (epoch != _renderEpoch) {
        return null;
      }
      final String fmtLabel = switch (res.format) {
        FfiReconstructFormat.docx => 'DOCX',
        FfiReconstructFormat.reconstructedPdf => 'Editable PDF',
        FfiReconstructFormat.markdown => 'Markdown',
        FfiReconstructFormat.html => 'HTML5',
        FfiReconstructFormat.diffJson => 'Diff JSON',
        FfiReconstructFormat.csvTables => 'CSV Tables',
        FfiReconstructFormat.tsvTables => 'TSV Tables',
        FfiReconstructFormat.xlsxTables => 'XLSX Workbook',
      };
      if (res.format == FfiReconstructFormat.reconstructedPdf) {
        _lastReconstructedPdfPath = res.outputPath;
        _cleanupTempReconstructedPdf();
      }
      state = state.copyWith(
        isReconstructing: false,
        reconstructReport: res.report,
        reconstructStatusMessage:
            'Exported $fmtLabel (${(res.outputBytes.toInt() / 1024).ceil()} KB).',
      );
      if (res.format == FfiReconstructFormat.reconstructedPdf &&
          state.showSplitDiffCanvas) {
        await _refreshSplitDiffAfterImage();
      }
      return res;
    } catch (err) {
      if (epoch != _renderEpoch) {
        return null;
      }
      state = state.copyWith(
        isReconstructing: false,
        reconstructStatusMessage: 'Reconstruction export failed: $err',
      );
      return null;
    }
  }

  /// Toggles diagnostic overlay layers and lazily loads page transform + OCR/layout/figure/table boxes (`Stage 13.2.1`).
  Future<void> toggleDiagnosticOverlay({
    bool? ocrLines,
    bool? layoutRegions,
    bool? figures,
    bool? tables,
    bool? transformHud,
    String? modelsDir,
    List<String> languages = const <String>['en'],
    int dpi = 150,
  }) async {
    if (modelsDir != null && modelsDir.trim().isNotEmpty) {
      _lastReconstructModelsDir = modelsDir;
    }
    state = state.copyWith(
      showDiagOcrLines: ocrLines ?? state.showDiagOcrLines,
      showDiagLayoutRegions: layoutRegions ?? state.showDiagLayoutRegions,
      showDiagFigures: figures ?? state.showDiagFigures,
      showDiagTables: tables ?? state.showDiagTables,
      showDiagTransformHud: transformHud ?? state.showDiagTransformHud,
    );
    final bool needsDiagnostics = state.hasAnyDiagOverlayEnabled ||
        state.showDiagTransformHud;
    if (needsDiagnostics &&
        state.pipelineDiagnostics?.pageIndex != state.currentPageIndex) {
      await refreshPipelineDiagnostics(
        modelsDir: _lastReconstructModelsDir ?? '',
        languages: languages,
        dpi: dpi,
      );
    }
  }

  /// Loads `OcrPipelineDiagnostics` JSON for the active page from Rust FFI (`Stage 13.2.1`).
  Future<ViewerOcrDiagnostics?> refreshPipelineDiagnostics({
    String modelsDir = '',
    List<String> languages = const <String>['en'],
    int dpi = 150,
  }) async {
    final String? path = state.filePath;
    if (path == null || (state.document == null && !state.isImageDocument)) {
      return null;
    }
    if (modelsDir.trim().isNotEmpty) {
      _lastReconstructModelsDir = modelsDir;
    }
    final int targetPage = state.currentPageIndex;
    state = state.copyWith(isLoadingDiagnostics: true);
    try {
      final String rawJson = await _backend.inspectOcrPipelineDiagnostics(
        path: path,
        workspaceDir: state.workspaceDirPath,
        modelsDir: modelsDir.isNotEmpty
            ? modelsDir
            : (_lastReconstructModelsDir ?? ''),
        pageIndex: targetPage,
        languages: languages.isNotEmpty ? languages : _lastReconstructLanguages,
        dpi: dpi,
        includeDocumentIrSnapshot: false,
      );
      if (state.filePath != path || state.currentPageIndex != targetPage) {
        return null;
      }
      final ViewerOcrDiagnostics? parsed = ViewerOcrDiagnostics.tryParseJson(
        rawJson,
        fallbackPageIndex: targetPage,
      );
      final FfiOcrPageResult? ocrForPage = state.lastOcrPageResult;
      final FfiPageProcessingInspection? syncedInspection =
          (parsed != null &&
                  ocrForPage != null &&
                  ocrForPage.pageIndex == targetPage &&
                  state.pageInspection != null)
              ? buildLiveInspectionFromOcr(ocrForPage, diagnostics: parsed)
              : state.pageInspection;
      state = state.copyWith(
        isLoadingDiagnostics: false,
        pipelineDiagnostics: parsed,
        pageInspection: syncedInspection,
      );
      return parsed;
    } catch (_) {
      if (state.filePath == path && state.currentPageIndex == targetPage) {
        state = state.copyWith(isLoadingDiagnostics: false);
      }
      return null;
    }
  }

  /// Exports the active page as an Enhanced Scan #FFFFFF 1-page Searchable `3 Tr` PDF (`Stage 13.2.1`).
  Future<FfiEnhancedScanPageResult?> exportEnhancedScanSearchablePdf({
    required String dstPath,
    String? modelsDir,
    List<String> languages = const <String>['en'],
    int dpi = 150,
  }) async {
    final String? srcPath = state.filePath;
    if (srcPath == null || (state.document == null && !state.isImageDocument)) {
      return null;
    }
    final int targetPage = state.currentPageIndex;
    final String exportJobId =
        'viewer-enhanced-export-${DateTime.now().microsecondsSinceEpoch}';
    state = state.copyWith(
      isRunningOcr: true,
      clearError: true,
      clearOcrStatusMessage: true,
    );
    handleJobEvent(
      FfiJobEvent.started(jobId: exportJobId, totalSteps: 1),
    );
    handleJobEvent(
      FfiJobEvent.progress(
        jobId: exportJobId,
        completedSteps: 0,
        totalSteps: 1,
        stageLabel:
            'Exporting Enhanced #FFFFFF PDF (Page ${targetPage + 1})...',
      ),
    );
    try {
      final FfiEnhancedScanPageResult? res =
          await _backend.renderEnhancedScanPage(
        path: srcPath,
        workspaceDir: state.workspaceDirPath,
        modelsDir: (modelsDir != null && modelsDir.trim().isNotEmpty)
            ? modelsDir
            : _lastReconstructModelsDir,
        pageIndex: targetPage,
        languages: languages,
        dpi: dpi.clamp(72, 300),
        maxWidthPx: 1240,
        maxHeightPx: 2200,
        runOcrIfMissing: true,
        dstSearchablePdfPath: dstPath,
      );
      state = state.copyWith(
        isRunningOcr: false,
        clearActiveOcrJob: true,
        enhancedScanMeta: res ?? state.enhancedScanMeta,
        ocrStatusMessage: res?.searchablePdfPath != null
            ? 'Exported Enhanced #FFFFFF 3 Tr Searchable PDF (${res!.selectableWords.length} word spans).'
            : 'Enhanced PDF export completed.',
      );
      return res;
    } catch (err) {
      state = state.copyWith(
        isRunningOcr: false,
        clearActiveOcrJob: true,
        ocrStatusMessage: 'Enhanced PDF export failed: $err',
      );
      return null;
    }
  }

  /// Toggles reading-order badge badges on inspector bounding-box overlays.
  void setShowReadingOrderOverlay(bool show) {
    state = state.copyWith(showReadingOrderOverlay: show);
  }

  /// Filters overlays & block list to uncertain / handwritten blocks when enabled.
  void setShowUncertaintyOnly(bool uncertainOnly) {
    state = state.copyWith(
      showUncertaintyOnly: uncertainOnly,
      clearHighlightedBlock: true,
    );
  }

  /// Highlights a specific reading-order block on both the canvas overlay and list.
  void selectInspectorBlock(int? readingOrder) {
    if (readingOrder == null || readingOrder == state.highlightedBlockOrder) {
      state = state.copyWith(clearHighlightedBlock: true);
    } else {
      state = state.copyWith(highlightedBlockOrder: readingOrder);
    }
  }

  /// Runs Rust OCR/layout/handwriting inspection on the active PDF page (`REQ-UX-004`).
  Future<void> refreshPageInspection() async {
    final String? path = state.filePath;
    if (path == null || state.document == null) {
      return;
    }
    final int targetPage = state.currentPageIndex;
    state = state.copyWith(isInspectingPage: true, clearError: true);
    try {
      final FfiPageProcessingInspection inspection =
          await _backend.inspectPageProcessing(
        path: path,
        pageIndex: targetPage,
      );
      if (state.filePath != path || state.currentPageIndex != targetPage) {
        return;
      }
      state = state.copyWith(
        isInspectingPage: false,
        pageInspection: inspection,
      );
    } catch (err) {
      if (state.filePath != path || state.currentPageIndex != targetPage) {
        return;
      }
      state = state.copyWith(
        isInspectingPage: false,
        errorMessage: 'Processing inspection failed: $err',
      );
    }
  }

  /// Runs local offline OCR on the active page (PDF or raster image), updating FTS5 when open
  /// from a persisted workspace document and surfacing recovered text + confidence in the Inspector.
  Future<FfiOcrPageResult?> runOcrCurrentPage({
    required String modelsDir,
    List<String> languages = const <String>['en'],
    int dpi = 150,
  }) async {
    final String? path = state.filePath;
    if (path == null || (state.document == null && !state.isImageDocument)) {
      return null;
    }
    if (state.isRunningOcr) {
      return null;
    }
    final int targetPage = state.currentPageIndex;
    final ViewerCanvasMode preOcrMode = state.canvasMode;
    final String jobId =
        'viewer-page-ocr-$targetPage-${DateTime.now().microsecondsSinceEpoch}';
    state = state.copyWith(
      isRunningOcr: true,
      showInspector: true,
      showOutline: false,
      showAnnotationsPanel: false,
      clearError: true,
      clearOcrStatusMessage: true,
    );
    handleJobEvent(
      FfiJobEvent.started(
        jobId: jobId,
        totalSteps: 1,
      ),
    );
    handleJobEvent(
      FfiJobEvent.progress(
        jobId: jobId,
        completedSteps: 0,
        totalSteps: 1,
        stageLabel: 'Running local OCR on Page ${targetPage + 1}...',
      ),
    );

    try {
      final FfiOcrEngineStatus status =
          await _backend.getOcrEngineStatus(modelsDir: modelsDir);
      state = state.copyWith(ocrEngineStatus: status);
      if (!status.ready) {
        state = state.copyWith(
          isRunningOcr: false,
          clearActiveOcrJob: true,
          ocrStatusMessage: status.diagnosticMessage ??
              'No verified OCR model bundle installed. Import an OCR bundle in Models or install Tesseract.',
        );
        return null;
      }

      final FfiOcrPageResult res = await _backend.ocrPdfPage(
        path: path,
        workspaceDir: state.workspaceDirPath,
        docId: state.workspaceDocId,
        modelsDir: modelsDir,
        pageIndex: targetPage,
        languages: languages,
        dpi: dpi,
      );
      if (state.filePath != path || state.currentPageIndex != targetPage) {
        if (state.filePath == path) {
          state = state.copyWith(
            isRunningOcr: false,
            clearActiveOcrJob: true,
          );
        }
        return null;
      }
      final int chars = res.fullText.trim().length;
      final int completedEpoch = _renderEpoch;
      final int completedPage = state.currentPageIndex;
      if (modelsDir.trim().isNotEmpty) {
        _lastReconstructModelsDir = modelsDir;
      }
      final FfiPageProcessingInspection liveInspection =
          buildLiveInspectionFromOcr(
        res,
        diagnostics: state.pipelineDiagnostics,
      );
      state = state.copyWith(
        isRunningOcr: false,
        lastOcrPageResult: res,
        pageInspection: liveInspection,
        ocrStatusMessage: chars > 0
            ? 'OCR recovered $chars char(s) (${res.engineId})${res.indexedInFts ? ' · indexed in FTS5' : ''}.'
            : 'OCR completed with 0 text blocks (${res.engineId}).',
      );
      if (chars > 0) {
        final bool keepCleanDigital =
            preOcrMode == ViewerCanvasMode.cleanDigital;
        handleJobEvent(
          FfiJobEvent.progress(
            jobId: jobId,
            completedSteps: 1,
            totalSteps: 1,
            stageLabel: keepCleanDigital
                ? 'Reconstructing Clean Digital page...'
                : 'Rendering Enhanced Scan...',
          ),
        );
        if (keepCleanDigital) {
          await _refreshCleanDigitalPageImage(
            epoch: completedEpoch,
            pageIndex: completedPage,
            modelsDir: modelsDir,
            languages: _lastReconstructLanguages,
            activateView: true,
          );
        } else {
          // Default scanned PDFs into Enhanced Scan (MRC #FFFFFF + selectable 3 Tr layer).
          await _refreshEnhancedScanPageImage(
            epoch: completedEpoch,
            pageIndex: completedPage,
            modelsDir: modelsDir,
            languages: _lastReconstructLanguages,
            dpi: dpi,
            activateView: true,
          );
        }
      }
      if (completedEpoch == _renderEpoch &&
          (state.hasAnyDiagOverlayEnabled || state.showDiagTransformHud)) {
        await refreshPipelineDiagnostics(
          modelsDir: modelsDir,
          languages: languages,
          dpi: dpi,
        );
      }
      state = state.copyWith(clearActiveOcrJob: true);
      return res;
    } catch (err) {
      if (state.filePath == path) {
        state = state.copyWith(
          isRunningOcr: false,
          clearActiveOcrJob: true,
          ocrStatusMessage: 'OCR failed: $err',
        );
      }
      return null;
    }
  }

  /// Streams full-document local OCR with incremental per-page FTS5 indexing and cancellation.
  Future<FfiOcrDocumentSummary?> runOcrFullDocument({
    required String modelsDir,
    List<String> languages = const <String>['en'],
    int dpi = 150,
    bool skipPagesWithEmbeddedText = true,
  }) async {
    final String? wsDir = state.workspaceDirPath;
    final String? docId = state.workspaceDocId;
    if (wsDir == null ||
        wsDir.trim().isEmpty ||
        docId == null ||
        docId.trim().isEmpty) {
      state = state.copyWith(
        ocrStatusMessage:
            'Import this document into the Library workspace to run full-document FTS5 OCR.',
      );
      return null;
    }
    if (state.isRunningOcr) {
      return null;
    }

    final String jobId = 'viewer-ocr-$docId-${DateTime.now().microsecondsSinceEpoch}';
    state = state.copyWith(
      isRunningOcr: true,
      activeOcrJobId: jobId,
      ocrCompletedPages: 0,
      ocrTotalPages: state.pageCount,
      showInspector: true,
      showOutline: false,
      showAnnotationsPanel: false,
      clearError: true,
      clearOcrStatusMessage: true,
    );
    handleJobEvent(
      FfiJobEvent.started(
        jobId: jobId,
        totalSteps: state.pageCount > 0 ? state.pageCount : 1,
      ),
    );
    handleJobEvent(
      FfiJobEvent.progress(
        jobId: jobId,
        completedSteps: 0,
        totalSteps: state.pageCount > 0 ? state.pageCount : 1,
        stageLabel: 'Preparing OCR pipeline...',
      ),
    );

    try {
      final FfiOcrEngineStatus status =
          await _backend.getOcrEngineStatus(modelsDir: modelsDir);
      state = state.copyWith(ocrEngineStatus: status);
      if (!status.ready) {
        state = state.copyWith(
          isRunningOcr: false,
          clearActiveOcrJob: true,
          ocrStatusMessage: status.diagnosticMessage ??
              'No verified OCR model bundle installed. Import an OCR bundle in Models or install Tesseract.',
        );
        return null;
      }

      final Completer<void> done = Completer<void>();
      FfiOcrDocumentSummary? terminal;
      Object? streamErr;
      await _ocrSub?.cancel();
      _ocrSub = _backend
          .streamOcrDocument(
            jobId: jobId,
            workspaceDir: wsDir,
            modelsDir: modelsDir,
            docId: docId,
            languages: languages,
            dpi: dpi,
            skipPagesWithEmbeddedText: skipPagesWithEmbeddedText,
          )
          .listen(
            (FfiOcrStreamEvent ev) {
              switch (ev) {
                case FfiOcrStreamEvent_Started(:final int totalPages):
                  handleJobEvent(
                    FfiJobEvent.started(jobId: jobId, totalSteps: totalPages),
                  );
                  handleJobEvent(
                    FfiJobEvent.progress(
                      jobId: jobId,
                      completedSteps: 0,
                      totalSteps: totalPages,
                      stageLabel: 'OCR & FTS5 indexing...',
                    ),
                  );
                case FfiOcrStreamEvent_PageCompleted(:final int completed, :final int totalPages):
                  handleJobEvent(
                    FfiJobEvent.progress(
                      jobId: jobId,
                      completedSteps: completed,
                      totalSteps: totalPages,
                      stageLabel: 'OCR & indexing page $completed/$totalPages',
                    ),
                  );
                case FfiOcrStreamEvent_Paused():
                  state = state.copyWith(
                    jobStageLabel: 'Paused',
                    ocrStatusMessage:
                        'OCR paused (${state.ocrCompletedPages}/${state.ocrTotalPages})...',
                  );
                case FfiOcrStreamEvent_Resumed():
                  state = state.copyWith(
                    jobStageLabel: 'Resumed OCR & FTS5 indexing',
                    ocrStatusMessage: 'Resumed document OCR...',
                  );
                case FfiOcrStreamEvent_Finished(:final FfiOcrDocumentSummary summary):
                  terminal = summary;
              }
            },
            onError: (Object err) {
              _ocrSub = null;
              streamErr = err;
              if (!done.isCompleted) {
                done.complete();
              }
            },
            onDone: () {
              _ocrSub = null;
              if (!done.isCompleted) {
                done.complete();
              }
            },
          );
      await done.future;
      if (streamErr != null) {
        state = state.copyWith(
          isRunningOcr: false,
          clearActiveOcrJob: true,
          ocrStatusMessage: 'Full-document OCR failed: $streamErr',
        );
        return null;
      }
      final FfiOcrDocumentSummary? s = terminal;
      state = state.copyWith(
        isRunningOcr: false,
        clearActiveOcrJob: true,
        ocrStatusMessage: s == null
            ? 'Document OCR completed.'
            : (s.cancelled
                ? 'OCR cancelled after ${s.processedPages} OCR’d page(s) (${s.indexedPageCount} indexed).'
                : 'OCR completed: ${s.processedPages} OCR’d, ${s.skippedPages} preserved (${s.indexedPageCount} total indexed pages).'),
      );
      return s;
    } catch (err) {
      state = state.copyWith(
        isRunningOcr: false,
        clearActiveOcrJob: true,
        ocrStatusMessage: 'Full-document OCR failed: $err',
      );
      return null;
    }
  }

  /// Processes a single `FfiJobEvent` emitted from a Rust `StreamSink<FfiJobEvent>` (`22.1.1`).
  void handleJobEvent(FfiJobEvent event, {DateTime? now}) {
    final DateTime timestamp = now ?? DateTime.now();
    switch (event) {
      case FfiJobEvent_Started(:final String jobId, :final int totalSteps):
        state = state.copyWith(
          isJobBannerActive: true,
          activeOcrJobId: jobId,
          ocrCompletedPages: 0,
          ocrTotalPages: totalSteps,
          jobStageLabel: 'Starting job...',
          jobStartedAt: state.jobStartedAt ?? timestamp,
          isCancellingJob: false,
        );
      case FfiJobEvent_Progress(
          :final String jobId,
          :final int completedSteps,
          :final int totalSteps,
          :final String stageLabel,
        ):
        state = state.copyWith(
          isJobBannerActive: true,
          activeOcrJobId: jobId,
          ocrCompletedPages: completedSteps,
          ocrTotalPages: totalSteps,
          jobStageLabel: stageLabel.trim().isEmpty
              ? 'Processing...'
              : stageLabel.trim(),
          jobStartedAt: state.jobStartedAt ?? timestamp,
        );
      case FfiJobEvent_Completed(:final String jobId, :final String outputRef):
        if (state.activeOcrJobId == null || state.activeOcrJobId == jobId) {
          state = state.copyWith(
            clearActiveOcrJob: true,
            ocrStatusMessage: state.ocrStatusMessage ??
                (outputRef.isNotEmpty
                    ? 'Completed ($outputRef).'
                    : 'Job completed.'),
          );
        }
      case FfiJobEvent_Cancelled(:final String jobId):
        if (state.activeOcrJobId == null || state.activeOcrJobId == jobId) {
          state = state.copyWith(
            clearActiveOcrJob: true,
            isRunningOcr: false,
            isReconstructing: false,
            ocrStatusMessage: 'Operation cancelled.',
          );
        }
    }
  }

  /// Binds a live `Stream<FfiJobEvent>` (`StreamSink<FfiJobEvent>` on Rust side)
  /// to the non-blocking viewer progress banner (`22.1.1`).
  Future<void> bindJobEventStream(
    Stream<FfiJobEvent> events, {
    String? initialStage,
  }) async {
    await _jobEventSub?.cancel();
    _jobEventSub = null;
    if (_activeJobCompleter != null && !_activeJobCompleter!.isCompleted) {
      _activeJobCompleter!.complete();
    }
    final Completer<void> done = Completer<void>();
    _activeJobCompleter = done;
    if (initialStage != null && initialStage.trim().isNotEmpty) {
      state = state.copyWith(
        isJobBannerActive: true,
        jobStageLabel: initialStage.trim(),
        jobStartedAt: state.jobStartedAt ?? DateTime.now(),
        isCancellingJob: false,
      );
    }
    _jobEventSub = events.listen(
      handleJobEvent,
      onError: (Object err) {
        _jobEventSub = null;
        state = state.copyWith(
          clearActiveOcrJob: true,
          ocrStatusMessage: 'Job failed: $err',
        );
        if (!done.isCompleted) {
          done.complete();
        }
      },
      onDone: () {
        _jobEventSub = null;
        if (state.isJobBannerActive) {
          state = state.copyWith(clearActiveOcrJob: true);
        }
        if (!done.isCompleted) {
          done.complete();
        }
      },
    );
    await done.future;
    if (identical(_activeJobCompleter, done)) {
      _activeJobCompleter = null;
    }
  }

  /// Runs a backend `StreamSink<FfiJobEvent>` cancellable job stream bound to the viewer banner.
  Future<void> startCancellableJobProbe({
    String? jobId,
    int totalSteps = 10,
    int stepDelayMs = 20,
  }) async {
    final String effectiveJobId =
        jobId ?? 'viewer-job-${DateTime.now().microsecondsSinceEpoch}';
    await bindJobEventStream(
      _backend.runCancellableProbeStream(
        jobId: effectiveJobId,
        totalSteps: totalSteps,
        stepDelayMs: stepDelayMs,
      ),
      initialStage: 'Starting job...',
    );
  }

  /// Cancels the active background viewer job (`FfiJobEvent` stream or streaming OCR) cleanly.
  Future<void> cancelActiveJob() async {
    final String? jobId = state.activeOcrJobId;
    state = state.copyWith(
      isCancellingJob: true,
      jobStageLabel: 'Cancelling...',
    );
    if (jobId != null && jobId.isNotEmpty) {
      try {
        await _backend.cancelJob(jobId);
      } catch (_) {
        // Cooperative cancel best-effort.
      }
    }
    if (_jobEventSub != null) {
      final StreamSubscription<FfiJobEvent>? sub = _jobEventSub;
      _jobEventSub = null;
      handleJobEvent(FfiJobEvent.cancelled(jobId: jobId ?? ''));
      if (_activeJobCompleter != null && !_activeJobCompleter!.isCompleted) {
        _activeJobCompleter!.complete();
      }
      _activeJobCompleter = null;
      unawaited(sub?.cancel());
    } else if (_ocrSub == null) {
      // Single-shot or local job without active stream subscription: dismiss cleanly.
      state = state.copyWith(
        clearActiveOcrJob: true,
        isRunningOcr: false,
        ocrStatusMessage: 'Operation cancelled.',
      );
    }
  }

  /// Requests cooperative cancellation of the viewer's active streaming OCR job.
  Future<void> cancelOcrJob() => cancelActiveJob();

  /// Exports the currently open PDF (full or [pageIndices] subset) or single image with aligned
  /// hidden `3 Tr` OCR text layers atomically (`v1.2-3.3.1`, `4.1.2`).
  Future<FfiSearchablePdfExportResult?> exportAsSearchablePdf({
    required String dstPath,
    required String modelsDir,
    List<String> languages = const <String>['en'],
    int dpi = 150,
    List<int>? pageIndices,
    bool preserveOriginalScan = false,
    FfiProcessingProfile? profile,
  }) async {
    final String? path = state.filePath;
    if (path == null || (!state.isImageDocument && state.document == null)) {
      return null;
    }
    final int exportTotal = (pageIndices != null && pageIndices.isNotEmpty)
        ? pageIndices.length
        : (state.pageCount > 0 ? state.pageCount : 1);
    final String exportJobId =
        'viewer-export-${DateTime.now().microsecondsSinceEpoch}';
    state = state.copyWith(
      isRunningOcr: true,
      clearError: true,
      clearOcrStatusMessage: true,
    );
    handleJobEvent(
      FfiJobEvent.started(jobId: exportJobId, totalSteps: exportTotal),
    );
    handleJobEvent(
      FfiJobEvent.progress(
        jobId: exportJobId,
        completedSteps: 0,
        totalSteps: exportTotal,
        stageLabel: preserveOriginalScan
            ? 'Exporting Searchable Overlay PDF...'
            : 'Exporting Clean Digital PDF...',
      ),
    );
    try {
      final FfiOcrEngineStatus knownStatus = state.ocrEngineStatus ??
          await _backend
              .getOcrEngineStatus(modelsDir: modelsDir)
              .catchError((_) => const FfiOcrEngineStatus(
                    ready: true,
                    ortAvailable: true,
                    ortLibraryPath: null,
                    tesseractAvailable: false,
                    tesseractBinaryPath: null,
                    readyPackIds: <String>[],
                    supportedLanguages: <String>[],
                    activeBackend: 'paddle_ort_v1',
                    diagnosticMessage: null,
                  ));
      final String activeEngine = knownStatus.activeBackend.isNotEmpty
          ? knownStatus.activeBackend
          : 'paddle_ort_v1';
      final File dstFile = File(dstPath);
      final String outDir = dstFile.parent.path;
      final String fileName = dstPath.split(RegExp(r'[/\\]')).last;
      final String stem = fileName
          .replaceAll(RegExp(r'\.pdf$', caseSensitive: false), '')
          .trim();
      final FfiProcessingProfile? effectiveProfile = profile?.copyWith(
        outputMode: preserveOriginalScan
            ? FfiProfileOutputMode.preserveOriginalScan
            : FfiProfileOutputMode.cleanDigitalReconstructed,
      );

      if (state.isImageDocument) {
        final res = effectiveProfile != null
            ? await _backend.ocrImagesWithProfile(
                workspaceDir: state.workspaceDirPath ?? '',
                modelsDir: modelsDir,
                inputPaths: <String>[path],
                outputDir: outDir,
                outputStem: stem.isEmpty
                    ? (preserveOriginalScan
                        ? 'image_searchable'
                        : 'image_digital')
                    : stem,
                profile: effectiveProfile,
              )
            : await _backend.ocrImagesToSearchablePdf(
                workspaceDir: state.workspaceDirPath ?? '',
                modelsDir: modelsDir,
                inputPaths: <String>[path],
                outputDir: outDir,
                outputStem: stem.isEmpty
                    ? (preserveOriginalScan
                        ? 'image_searchable'
                        : 'image_digital')
                    : stem,
                combineIntoSinglePdf: true,
                languages: languages,
                dpi: dpi.toDouble(),
                preserveOriginalScan: preserveOriginalScan,
              );
        String outPath = res.searchablePdfPaths.isNotEmpty
            ? res.searchablePdfPaths.first
            : dstPath;
        if (outPath != dstPath &&
            outPath.toLowerCase() != path.toLowerCase() &&
            File(outPath).existsSync()) {
          File(outPath).copySync(dstPath);
          outPath = dstPath;
        }
        final int outLen =
            File(outPath).existsSync() ? File(outPath).lengthSync() : 0;
        final FfiSearchablePdfExportResult wrapped = FfiSearchablePdfExportResult(
          outputPath: outPath,
          pageCount: res.totalPagesProcessed,
          ocrPagesApplied: res.totalPagesProcessed,
          outputBytes: BigInt.from(outLen),
          engineId: activeEngine,
          elapsedMs: res.elapsedMs,
        );
        state = state.copyWith(
          isRunningOcr: false,
          clearActiveOcrJob: true,
          ocrStatusMessage:
              'Exported Image Searchable PDF (${wrapped.ocrPagesApplied}/${wrapped.pageCount} pages).',
        );
        return wrapped;
      }

      if (pageIndices != null && pageIndices.isNotEmpty) {
        final res = effectiveProfile != null
            ? await _backend.ocrPdfWithProfile(
                workspaceDir: state.workspaceDirPath ?? '',
                modelsDir: modelsDir,
                inputPdfPath: path,
                outputDir: outDir,
                outputStem: stem.isEmpty
                    ? (preserveOriginalScan
                        ? 'selected_searchable'
                        : 'selected_digital')
                    : stem,
                mode: pageIndices.length == 1 ? 'single' : 'selected',
                selectedPages: pageIndices,
                profile: effectiveProfile,
              )
            : await _backend.ocrPdfToSearchablePdf(
                workspaceDir: state.workspaceDirPath ?? '',
                modelsDir: modelsDir,
                inputPdfPath: path,
                outputDir: outDir,
                outputStem: stem.isEmpty
                    ? (preserveOriginalScan
                        ? 'selected_searchable'
                        : 'selected_digital')
                    : stem,
                mode: pageIndices.length == 1 ? 'single' : 'selected',
                selectedPages: pageIndices,
                languages: languages,
                renderDpi: dpi,
                preserveOriginalScan: preserveOriginalScan,
              );
        String outPath = res.searchablePdfPath;
        if (outPath != dstPath &&
            outPath.toLowerCase() != path.toLowerCase() &&
            File(outPath).existsSync()) {
          File(outPath).copySync(dstPath);
          outPath = dstPath;
        }
        final int outLen =
            File(outPath).existsSync() ? File(outPath).lengthSync() : 0;
        final FfiSearchablePdfExportResult wrapped = FfiSearchablePdfExportResult(
          outputPath: outPath,
          pageCount: res.outputPageCount,
          ocrPagesApplied: res.scannedPagesOcred,
          outputBytes: BigInt.from(outLen),
          engineId: activeEngine,
          elapsedMs: res.elapsedMs,
        );
        state = state.copyWith(
          isRunningOcr: false,
          clearActiveOcrJob: true,
          ocrStatusMessage:
              'Exported Selected Searchable PDF (${wrapped.ocrPagesApplied}/${wrapped.pageCount} OCR pages).',
        );
        return wrapped;
      }

      final FfiSearchablePdfExportResult res = await _backend.exportSearchablePdf(
        srcPath: path,
        dstPath: dstPath,
        modelsDir: modelsDir,
        languages: effectiveProfile?.languages ?? languages,
        dpi: effectiveProfile?.renderDpi ?? dpi,
        pageIndices: pageIndices,
        preserveOriginalScan: preserveOriginalScan,
      );
      final String modeLabel = preserveOriginalScan
          ? 'Searchable Overlay PDF'
          : 'Clean Digital PDF';
      state = state.copyWith(
        isRunningOcr: false,
        clearActiveOcrJob: true,
        ocrStatusMessage:
            'Exported $modeLabel (${res.ocrPagesApplied}/${res.pageCount} OCR pages, ${(res.outputBytes.toInt() / 1024).ceil()} KB).',
      );
      return res;
    } catch (err) {
      state = state.copyWith(
        isRunningOcr: false,
        clearActiveOcrJob: true,
        ocrStatusMessage: 'Searchable PDF export failed: $err',
      );
      return null;
    }
  }

  void setAnnotationTool(ViewerAnnotationTool tool) {
    final FfiPdfAnnotationColor suggested = switch (tool) {
      ViewerAnnotationTool.pan => state.annotationColor,
      ViewerAnnotationTool.highlight =>
        const FfiPdfAnnotationColor(r: 255, g: 229, b: 72, a: 110),
      ViewerAnnotationTool.note =>
        const FfiPdfAnnotationColor(r: 245, g: 158, b: 11, a: 240),
      ViewerAnnotationTool.ink =>
        const FfiPdfAnnotationColor(r: 37, g: 99, b: 235, a: 255),
      ViewerAnnotationTool.box =>
        const FfiPdfAnnotationColor(r: 220, g: 38, b: 38, a: 255),
      ViewerAnnotationTool.redact =>
        const FfiPdfAnnotationColor(r: 17, g: 17, b: 17, a: 235),
    };
    state = state.copyWith(
      activeTool: tool,
      annotationColor: suggested,
      showAnnotationsPanel:
          tool == ViewerAnnotationTool.pan ? state.showAnnotationsPanel : true,
      showOutline:
          tool == ViewerAnnotationTool.pan ? state.showOutline : false,
      showInspector:
          tool == ViewerAnnotationTool.pan ? state.showInspector : false,
      showReconstructPanel:
          tool == ViewerAnnotationTool.pan ? state.showReconstructPanel : false,
      showLocalAiPanel:
          tool == ViewerAnnotationTool.pan ? state.showLocalAiPanel : false,
    );
  }

  void setAnnotationColor(FfiPdfAnnotationColor color) {
    state = state.copyWith(annotationColor: color);
  }

  Future<void> addRectAnnotation({
    required FfiPdfAnnotationKind kind,
    required double x0,
    required double y0,
    required double x1,
    required double y1,
    String? contents,
  }) async {
    final String? path = state.filePath;
    if (path == null || state.document == null) {
      return;
    }
    final double lx0 = x0 < x1 ? x0 : x1;
    final double lx1 = x0 < x1 ? x1 : x0;
    final double ly0 = y0 < y1 ? y0 : y1;
    final double ly1 = y0 < y1 ? y1 : y0;
    await _persistAnnotations(
      path,
      <FfiNewPdfAnnotation>[
        FfiNewPdfAnnotation(
          pageIndex: state.currentPageIndex,
          kind: kind,
          x0: lx0.clamp(0.0, 1.0),
          y0: ly0.clamp(0.0, 1.0),
          x1: lx1.clamp(0.0, 1.0),
          y1: ly1.clamp(0.0, 1.0),
          color: state.annotationColor,
          contents: contents,
          inkStrokes: const <FfiPdfInkStroke>[],
          strokeWidthPt: 2.0,
        ),
      ],
    );
  }

  Future<void> addNoteAnnotation({
    required double x,
    required double y,
    required String contents,
  }) async {
    final String? path = state.filePath;
    if (path == null || state.document == null || contents.trim().isEmpty) {
      return;
    }
    final double nx0 = x.clamp(0.02, 0.94);
    final double ny0 = y.clamp(0.02, 0.94);
    await _persistAnnotations(
      path,
      <FfiNewPdfAnnotation>[
        FfiNewPdfAnnotation(
          pageIndex: state.currentPageIndex,
          kind: FfiPdfAnnotationKind.note,
          x0: nx0,
          y0: ny0,
          x1: (nx0 + 0.04).clamp(0.0, 1.0),
          y1: (ny0 + 0.04).clamp(0.0, 1.0),
          color: state.annotationColor,
          contents: contents.trim(),
          inkStrokes: const <FfiPdfInkStroke>[],
          strokeWidthPt: 2.0,
        ),
      ],
    );
  }

  Future<void> addInkAnnotation({
    required List<FfiNormalizedPoint> points,
    String? contents,
  }) async {
    final String? path = state.filePath;
    if (path == null || state.document == null || points.isEmpty) {
      return;
    }
    double minX = 1.0;
    double minY = 1.0;
    double maxX = 0.0;
    double maxY = 0.0;
    for (final FfiNormalizedPoint pt in points) {
      if (pt.x < minX) minX = pt.x;
      if (pt.y < minY) minY = pt.y;
      if (pt.x > maxX) maxX = pt.x;
      if (pt.y > maxY) maxY = pt.y;
    }
    await _persistAnnotations(
      path,
      <FfiNewPdfAnnotation>[
        FfiNewPdfAnnotation(
          pageIndex: state.currentPageIndex,
          kind: FfiPdfAnnotationKind.ink,
          x0: minX.clamp(0.0, 1.0),
          y0: minY.clamp(0.0, 1.0),
          x1: maxX.clamp(0.0, 1.0),
          y1: maxY.clamp(0.0, 1.0),
          color: state.annotationColor,
          contents: contents,
          inkStrokes: <FfiPdfInkStroke>[FfiPdfInkStroke(points: points)],
          strokeWidthPt: 2.5,
        ),
      ],
    );
  }

  Future<void> deleteAnnotation(FfiPdfAnnotation annotation) async {
    final String? path = state.filePath;
    if (path == null || state.document == null) {
      return;
    }
    state = state.copyWith(isSavingAnnotation: true, clearError: true);
    try {
      final List<FfiPdfAnnotation> remaining = await _backend.deleteAnnotation(
        srcPath: path,
        dstPath: path,
        pageIndex: annotation.pageIndex,
        annotId: annotation.id,
      );
      await _reloadPdfSessionAfterMutation(path, remaining);
    } catch (err) {
      state = state.copyWith(
        isSavingAnnotation: false,
        errorMessage: 'Unable to delete annotation: $err',
      );
    }
  }

  /// Stages a normalized black-box PII redaction on the current page (`v1.1-2.1.1`).
  void stageRedactionBox({
    required double x0,
    required double y0,
    required double x1,
    required double y1,
  }) {
    if (state.filePath == null || state.document == null) {
      return;
    }
    final double lx0 = (x0 < x1 ? x0 : x1).clamp(0.0, 1.0);
    final double lx1 = (x0 < x1 ? x1 : x0).clamp(0.0, 1.0);
    final double ly0 = (y0 < y1 ? y0 : y1).clamp(0.0, 1.0);
    final double ly1 = (y0 < y1 ? y1 : y0).clamp(0.0, 1.0);
    if (lx1 <= lx0 || ly1 <= ly0) {
      return;
    }
    state = state.copyWith(
      stagedRedactions: <FfiPdfRedactionBox>[
        ...state.stagedRedactions,
        FfiPdfRedactionBox(
          pageIndex: state.currentPageIndex,
          x0: lx0,
          y0: ly0,
          x1: lx1,
          y1: ly1,
        ),
      ],
      clearError: true,
      clearRedactionStatusMessage: true,
    );
  }

  /// Removes a staged redaction box prior to permanent burn-in.
  void removeStagedRedactionAt(int index) {
    if (index < 0 || index >= state.stagedRedactions.length) {
      return;
    }
    final List<FfiPdfRedactionBox> updated =
        List<FfiPdfRedactionBox>.from(state.stagedRedactions)..removeAt(index);
    state = state.copyWith(stagedRedactions: updated);
  }

  /// Discards all unapplied staged redaction boxes.
  void clearStagedRedactions() {
    state = state.copyWith(
      stagedRedactions: const <FfiPdfRedactionBox>[],
      clearRedactionStatusMessage: true,
    );
  }

  /// Permanently burns staged black-box redactions into [dstPath] (defaulting to
  /// in-place atomic overwrite), strips underlying PDF text operators/annotations,
  /// and reloads the active viewer session when modified in-place (`v1.1-2.1.1`).
  Future<FfiPdfRedactionResult?> commitStagedRedactions({
    String? dstPath,
    int rasterDpi = 200,
  }) async {
    final String? path = state.filePath;
    final List<FfiPdfRedactionBox> staged = state.stagedRedactions;
    if (path == null || state.document == null || staged.isEmpty) {
      return null;
    }
    final String target =
        (dstPath != null && dstPath.trim().isNotEmpty) ? dstPath.trim() : path;
    state = state.copyWith(
      isSavingAnnotation: true,
      clearError: true,
      clearRedactionStatusMessage: true,
    );
    try {
      final FfiPdfRedactionResult report = await _backend.applyPdfRedactions(
        srcPath: path,
        dstPath: target,
        redactions: staged,
        rasterDpi: rasterDpi,
      );
      final String msg =
          'Permanently redacted ${report.appliedBoxes} region(s) across '
          '${report.burnedPages} page(s) '
          '(${report.strippedTextOperators} text ops, '
          '${report.removedAnnotations} annots stripped).';
      if (target == path) {
        final List<FfiPdfAnnotation> refreshedAnnots =
            await _backend.listAnnotations(path: path);
        await _reloadPdfSessionAfterMutation(path, refreshedAnnots);
      } else {
        state = state.copyWith(isSavingAnnotation: false);
      }
      state = state.copyWith(
        stagedRedactions: const <FfiPdfRedactionBox>[],
        activeTool: ViewerAnnotationTool.pan,
        redactionStatusMessage: msg,
      );
      return report;
    } catch (err) {
      state = state.copyWith(
        isSavingAnnotation: false,
        errorMessage: 'Permanent redaction failed: $err',
      );
      return null;
    }
  }

  Future<List<FfiExportedFile>> exportDocument({
    required String dstPathOrDir,
    required String fileStem,
    required FfiPdfExportOptions options,
  }) async {
    final String? path = state.filePath;
    if (path == null || state.document == null) {
      return const <FfiExportedFile>[];
    }
    state = state.copyWith(isSavingAnnotation: true, clearError: true);
    try {
      final List<FfiExportedFile> files = await _backend.exportDocument(
        srcPath: path,
        dstPathOrDir: dstPathOrDir,
        fileStem: fileStem,
        options: options,
      );
      state = state.copyWith(isSavingAnnotation: false);
      return files;
    } catch (err) {
      state = state.copyWith(
        isSavingAnnotation: false,
        errorMessage: 'Unable to export document: $err',
      );
      return const <FfiExportedFile>[];
    }
  }

  /// Rotates the active page clockwise by `deltaDegrees` (`-90` or `90`), persists atomically,
  /// and reloads the document session.
  Future<void> rotateCurrentPage(int deltaDegrees) async {
    final String? path = state.filePath;
    if (path == null || state.document == null) {
      return;
    }
    state = state.copyWith(isSavingAnnotation: true, clearError: true);
    try {
      await _backend.rotatePage(
        srcPath: path,
        dstPath: path,
        pageIndex: state.currentPageIndex,
        deltaDegrees: deltaDegrees,
      );
      final List<FfiPdfAnnotation> refreshedAnnots =
          await _backend.listAnnotations(path: path);
      await _reloadPdfSessionAfterMutation(path, refreshedAnnots);
    } catch (err) {
      state = state.copyWith(
        isSavingAnnotation: false,
        errorMessage: 'Unable to rotate page: $err',
      );
    }
  }

  /// Moves the active page earlier (`delta == -1`) or later (`delta == 1`) and reloads.
  Future<void> moveCurrentPage(int delta) async {
    final String? path = state.filePath;
    final FfiOpenedPdfDocument? doc = state.document;
    if (path == null || doc == null || doc.pageCount < 2) {
      return;
    }
    final int cur = state.currentPageIndex;
    final int target = cur + delta;
    if (target < 0 || target >= doc.pageCount) {
      return;
    }
    final List<int> order = List<int>.generate(doc.pageCount, (int i) => i);
    final int moved = order.removeAt(cur);
    order.insert(target, moved);

    state = state.copyWith(isSavingAnnotation: true, clearError: true);
    try {
      await _backend.reorderPages(
        srcPath: path,
        dstPath: path,
        newOrder: order,
      );
      final List<FfiPdfAnnotation> refreshedAnnots =
          await _backend.listAnnotations(path: path);
      await _reloadPdfSessionAfterMutation(
        path,
        refreshedAnnots,
        targetPageIndex: target,
      );
    } catch (err) {
      state = state.copyWith(
        isSavingAnnotation: false,
        errorMessage: 'Unable to reorder pages: $err',
      );
    }
  }

  /// Deletes the active page from the multi-page PDF atomically and reloads on adjacent page.
  Future<void> deleteCurrentPage() async {
    final String? path = state.filePath;
    final FfiOpenedPdfDocument? doc = state.document;
    if (path == null || doc == null || doc.pageCount <= 1) {
      return;
    }
    final int cur = state.currentPageIndex;
    final int nextIdx = cur >= doc.pageCount - 1 ? doc.pageCount - 2 : cur;
    state = state.copyWith(isSavingAnnotation: true, clearError: true);
    try {
      await _backend.deletePage(
        srcPath: path,
        dstPath: path,
        pageIndex: cur,
      );
      final List<FfiPdfAnnotation> refreshedAnnots =
          await _backend.listAnnotations(path: path);
      await _reloadPdfSessionAfterMutation(
        path,
        refreshedAnnots,
        targetPageIndex: nextIdx,
      );
    } catch (err) {
      state = state.copyWith(
        isSavingAnnotation: false,
        errorMessage: 'Unable to delete page: $err',
      );
    }
  }

  /// Extracts an inclusive zero-based page range into `dstPath` atomically.
  Future<int> extractPageRange({
    required String dstPath,
    required int startPage,
    required int endPage,
  }) async {
    final String? path = state.filePath;
    if (path == null || state.document == null) {
      return 0;
    }
    state = state.copyWith(isSavingAnnotation: true, clearError: true);
    try {
      final int extractedPages = await _backend.extractPages(
        srcPath: path,
        dstPath: dstPath,
        startPage: startPage,
        endPage: endPage,
      );
      state = state.copyWith(isSavingAnnotation: false);
      return extractedPages;
    } catch (err) {
      state = state.copyWith(
        isSavingAnnotation: false,
        errorMessage: 'Unable to extract pages: $err',
      );
      return 0;
    }
  }

  /// Applies PDF `/Info` + XMP metadata edits atomically and reloads the viewer session.
  Future<void> updateMetadata(FfiPdfMetadataPatch patch) async {
    final String? path = state.filePath;
    if (path == null || state.document == null) {
      return;
    }
    state = state.copyWith(isSavingAnnotation: true, clearError: true);
    try {
      await _backend.updateMetadata(srcPath: path, dstPath: path, patch: patch);
      final List<FfiPdfAnnotation> refreshedAnnots =
          await _backend.listAnnotations(path: path);
      await _reloadPdfSessionAfterMutation(path, refreshedAnnots);
    } catch (err) {
      state = state.copyWith(
        isSavingAnnotation: false,
        errorMessage: 'Unable to update metadata: $err',
      );
    }
  }

  /// Strips PDF `/Info` and XMP metadata atomically for privacy-safe sharing and reloads.
  Future<void> stripMetadata() async {
    final String? path = state.filePath;
    if (path == null || state.document == null) {
      return;
    }
    state = state.copyWith(isSavingAnnotation: true, clearError: true);
    try {
      await _backend.stripMetadata(srcPath: path, dstPath: path);
      final List<FfiPdfAnnotation> refreshedAnnots =
          await _backend.listAnnotations(path: path);
      await _reloadPdfSessionAfterMutation(path, refreshedAnnots);
    } catch (err) {
      state = state.copyWith(
        isSavingAnnotation: false,
        errorMessage: 'Unable to strip metadata: $err',
      );
    }
  }

  Future<void> _persistAnnotations(
    String path,
    List<FfiNewPdfAnnotation> batch,
  ) async {
    state = state.copyWith(isSavingAnnotation: true, clearError: true);
    try {
      final List<FfiPdfAnnotation> updated = await _backend.addAnnotations(
        srcPath: path,
        dstPath: path,
        annotations: batch,
      );
      await _reloadPdfSessionAfterMutation(path, updated);
    } catch (err) {
      state = state.copyWith(
        isSavingAnnotation: false,
        errorMessage: 'Unable to save annotation: $err',
      );
    }
  }

  Future<void> _reloadPdfSessionAfterMutation(
    String path,
    List<FfiPdfAnnotation> updatedAnnotations, {
    int? targetPageIndex,
  }) async {
    final int epoch = ++_renderEpoch;
    final int preservedPage = targetPageIndex ?? state.currentPageIndex;
    final String? prevDocId = _openDocId;
    _openDocId = null;
    for (final ui.Image img in _liveImages) {
      img.dispose();
    }
    _liveImages.clear();

    if (prevDocId != null) {
      await _backend.closeDocument(prevDocId);
    }
    final FfiOpenedPdfDocument reopened = await _backend.openDocument(path);
    if (epoch != _renderEpoch) {
      await _backend.closeDocument(reopened.docId);
      return;
    }
    _openDocId = reopened.docId;
    final int clampedPage = preservedPage.clamp(
      0,
      reopened.pageCount > 0 ? reopened.pageCount - 1 : 0,
    );
    state = state.copyWith(
      isSavingAnnotation: false,
      document: reopened,
      currentPageIndex: clampedPage,
      annotations: updatedAnnotations,
      thumbnails: const <int, ui.Image>{},
      clearPreview: true,
      renderedTiles: const <DecodedPdfTile>[],
      clearGrid: true,
      clearInspection: true,
      clearHighlightedBlock: true,
    );
    await _renderActivePage(epoch);
    if (epoch == _renderEpoch && state.showInspector) {
      await refreshPageInspection();
    }
    if (epoch == _renderEpoch && state.showSplitDiffCanvas) {
      await _refreshSplitDiffAfterImage();
    }
  }

  Future<void> ensureThumbnail(int pageIndex) async {
    final FfiOpenedPdfDocument? doc = state.document;
    if (doc == null ||
        pageIndex < 0 ||
        pageIndex >= doc.pageCount ||
        state.thumbnails.containsKey(pageIndex)) {
      return;
    }
    try {
      final FfiRenderedPdfBitmap thumbBmp = await _backend.renderPreview(
        docId: doc.docId,
        pageIndex: pageIndex,
        dpi: 72,
        maxWidthPx: 144,
        maxHeightPx: 200,
      );
      if (state.document?.docId != doc.docId) {
        return;
      }
      final ui.Image image = _trackImage(
        await _decodeImage(
          thumbBmp.rgbaBytes,
          thumbBmp.width,
          thumbBmp.height,
        ),
      );
      if (state.document?.docId != doc.docId ||
          state.thumbnails.containsKey(pageIndex)) {
        _releaseImage(image);
        return;
      }
      state = state.copyWith(
        thumbnails: <int, ui.Image>{
          ...state.thumbnails,
          pageIndex: image,
        },
      );
    } catch (_) {
      // Non-fatal thumbnail decode failure leaves numbered placeholder intact.
    }
  }

  /// Returns true when [blk]'s center lies inside an emitted diagnostic `figure` overlay
  /// and is not an explicit figure/table caption (`18.2.1`).
  static bool isOcrBlockInsideFigure(
    FfiOcrBlock blk,
    ViewerOcrDiagnostics? diagnostics,
  ) {
    if (diagnostics == null) {
      return false;
    }
    final List<ViewerDiagnosticOverlay> figOverlays = diagnostics.overlays
        .where((ViewerDiagnosticOverlay ov) => ov.isFigureRole)
        .toList(growable: false);
    if (figOverlays.isEmpty) {
      return false;
    }
    final String lower = blk.text.trim().toLowerCase();
    if (lower.startsWith('figure ') ||
        lower.startsWith('fig.') ||
        lower.startsWith('fig ') ||
        lower.startsWith('diagram ') ||
        lower.startsWith('chart ') ||
        lower.startsWith('table ')) {
      return false;
    }
    final double cx = (blk.bbox.x0 + blk.bbox.x1) * 0.5;
    final double cy = (blk.bbox.y0 + blk.bbox.y1) * 0.5;
    return figOverlays.any((ViewerDiagnosticOverlay ov) {
      return cx >= ov.x0 - 0.004 &&
          cx <= ov.x1 + 0.004 &&
          cy >= ov.y0 - 0.004 &&
          cy <= ov.y1 + 0.004;
    });
  }

  /// Builds a live [FfiPageProcessingInspection] directly from an executed [FfiOcrPageResult]
  /// reconciled with optional [ViewerOcrDiagnostics] figure overlays (`5.1.3`, `18.2.1`).
  static FfiPageProcessingInspection buildLiveInspectionFromOcr(
    FfiOcrPageResult ocr, {
    ViewerOcrDiagnostics? diagnostics,
  }) {
    final List<ViewerDiagnosticOverlay> figOverlays = diagnostics == null
        ? const <ViewerDiagnosticOverlay>[]
        : diagnostics.overlays
            .where((ViewerDiagnosticOverlay ov) => ov.isFigureRole)
            .toList(growable: false);

    final List<FfiInspectorOverlayBlock> overlayBlocks =
        <FfiInspectorOverlayBlock>[];
    int uncertainCount = 0;
    int handwritingCount = 0;
    for (int i = 0; i < ocr.blocks.length; i++) {
      final FfiOcrBlock blk = ocr.blocks[i];
      if (isOcrBlockInsideFigure(blk, diagnostics)) {
        continue;
      }
      final String kLower = blk.kind.trim().toLowerCase();
      final FfiInspectorBlockKind kind = switch (kLower) {
        'heading' || 'title' => FfiInspectorBlockKind.heading,
        'listitem' || 'list_item' || 'list' => FfiInspectorBlockKind.listItem,
        'table' || 'tablecell' || 'table_cell' => FfiInspectorBlockKind.table,
        'formula' => FfiInspectorBlockKind.formula,
        'headerfooter' || 'header_footer' => FfiInspectorBlockKind.headerFooter,
        'figure' => FfiInspectorBlockKind.figure,
        _ => FfiInspectorBlockKind.paragraph,
      };
      final bool isHw = blk.words.any((FfiOcrWord w) => w.handwritingSuspected);
      final bool isUncertain =
          blk.confidence < 0.72 || blk.words.any((FfiOcrWord w) => w.uncertain);
      if (isHw) {
        handwritingCount += 1;
      }
      if (isUncertain) {
        uncertainCount += 1;
      }
      final String preview = blk.text.trim();
      overlayBlocks.add(
        FfiInspectorOverlayBlock(
          readingOrder: overlayBlocks.length,
          kind: kind,
          provenance: FfiInspectorProvenance.recoveredOcr,
          confidence: blk.confidence,
          uncertain: isUncertain,
          isHandwritten: isHw,
          x0: blk.bbox.x0,
          y0: blk.bbox.y0,
          x1: blk.bbox.x1,
          y1: blk.bbox.y1,
          textPreview:
              preview.length > 96 ? '${preview.substring(0, 96)}…' : preview,
        ),
      );
    }
    for (final ViewerDiagnosticOverlay fig in figOverlays) {
      final bool alreadyPresent = overlayBlocks.any(
        (FfiInspectorOverlayBlock b) =>
            b.kind == FfiInspectorBlockKind.figure &&
            (b.x0 - fig.x0).abs() < 0.05 &&
            (b.y0 - fig.y0).abs() < 0.05,
      );
      if (!alreadyPresent) {
        overlayBlocks.add(
          FfiInspectorOverlayBlock(
            readingOrder: overlayBlocks.length,
            kind: FfiInspectorBlockKind.figure,
            provenance: FfiInspectorProvenance.recoveredDirect,
            confidence: fig.confidence,
            uncertain: false,
            isHandwritten: false,
            x0: fig.x0,
            y0: fig.y0,
            x1: fig.x1,
            y1: fig.y1,
            textPreview: fig.tag.isNotEmpty
                ? '${fig.label} (${fig.tag})'
                : 'Isolated figure (${fig.label})',
          ),
        );
      }
    }
    if (uncertainCount == 0 && ocr.uncertainWordCount > 0) {
      uncertainCount = ocr.uncertainWordCount;
    }
    if (handwritingCount == 0 && ocr.handwrittenWordCount > 0) {
      handwritingCount = ocr.handwrittenWordCount;
    }
    return FfiPageProcessingInspection(
      pageIndex: ocr.pageIndex,
      blocks: overlayBlocks,
      recoveredDirectCount: 0,
      recoveredOcrCount: overlayBlocks.length,
      inferredCount: 0,
      uncertainCount: uncertainCount,
      handwritingCount: handwritingCount,
      meanConfidence: ocr.meanConfidence,
      uncertaintyReport: ocr.uncertaintyReport,
    );
  }

  Future<void> _renderActivePage(
    int epoch, {
    bool preserveExistingLayers = false,
  }) async {
    final FfiOpenedPdfDocument? doc = state.document;
    if (doc == null) {
      return;
    }
    final int pageIndex = state.currentPageIndex;
    state = state.copyWith(isRenderingPage: true);

    try {
      // Stage 1: Fast 72 DPI preview paint (skipped on same-page zoom reload so sharp layers stay intact).
      if (!preserveExistingLayers || state.previewImage == null) {
        final FfiRenderedPdfBitmap previewBmp = await _backend.renderPreview(
          docId: doc.docId,
          pageIndex: pageIndex,
          dpi: 72,
          maxWidthPx: 1200,
        );
        if (epoch != _renderEpoch) {
          return;
        }
        final ui.Image previewImg = _trackImage(
          await _decodeImage(
            previewBmp.rgbaBytes,
            previewBmp.width,
            previewBmp.height,
          ),
        );
        if (epoch != _renderEpoch) {
          _releaseImage(previewImg);
          return;
        }
        final ui.Image? oldPreview = state.previewImage;
        final List<DecodedPdfTile> oldTiles = state.renderedTiles;
        state = state.copyWith(
          previewImage: previewImg,
          renderedTiles: const <DecodedPdfTile>[],
          clearGrid: true,
        );
        _disposePageImages(preview: oldPreview, tiles: oldTiles);
      }

      // Stage 2: Sharp tiled layer (150 DPI default, 300 DPI when zoomed in >= 1.75x)
      final int targetDpi = state.zoom >= 1.75 ? 300 : 150;
      final FfiViewportTileBatch batch = await _backend.renderViewportTiles(
        docId: doc.docId,
        pageIndex: pageIndex,
        dpi: targetDpi,
        tileSizePx: 512,
      );
      if (epoch != _renderEpoch) {
        return;
      }
      final List<DecodedPdfTile> decodedTiles = <DecodedPdfTile>[];
      for (final FfiRenderedPdfTile tile in batch.tiles) {
        final ui.Image tileImg = _trackImage(
          await _decodeImage(
            tile.rgbaBytes,
            tile.width,
            tile.height,
          ),
        );
        if (epoch != _renderEpoch) {
          _releaseImage(tileImg);
          for (final DecodedPdfTile built in decodedTiles) {
            _releaseImage(built.image);
          }
          return;
        }
        decodedTiles.add(
          DecodedPdfTile(
            col: tile.col,
            row: tile.row,
            x: tile.x,
            y: tile.y,
            width: tile.width,
            height: tile.height,
            cacheHit: tile.cacheHit,
            image: tileImg,
          ),
        );
      }

      final List<DecodedPdfTile> prevTiles = state.renderedTiles;
      state = state.copyWith(
        isRenderingPage: false,
        activeGrid: batch.grid,
        renderedTiles: decodedTiles,
      );
      _disposePageImages(tiles: prevTiles);
    } catch (err) {
      if (epoch != _renderEpoch) {
        return;
      }
      state = state.copyWith(
        isRenderingPage: false,
        errorMessage: preserveExistingLayers && state.previewImage != null
            ? state.errorMessage
            : 'Page rendering failed: $err',
      );
    }
  }
}

final NotifierProvider<DocumentViewerController, DocumentViewerState>
    documentViewerProvider =
    NotifierProvider<DocumentViewerController, DocumentViewerState>(
  DocumentViewerController.new,
);
