import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';
import 'dart:ui' as ui;

import 'package:docintel_app/app.dart';
import 'package:docintel_app/core/ffi/docintel_ffi_service.dart';
import 'package:docintel_app/core/ffi/generated/api.dart';
import 'package:docintel_app/core/platform/file_picker_service.dart';
import 'package:docintel_app/features/library/library_controller.dart';
import 'package:docintel_app/features/viewer/document_viewer_controller.dart';
import 'package:docintel_app/features/viewer/document_viewer_screen.dart';
import 'package:docintel_app/features/viewer/rgba_image_decoder.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';

Future<ui.Image> _testSyncImageDecoder(
  Uint8List rgbaBytes,
  int width,
  int height,
) async {
  final ui.PictureRecorder recorder = ui.PictureRecorder();
  final Canvas canvas = Canvas(recorder);
  canvas.drawRect(
    Rect.fromLTWH(0, 0, width.toDouble(), height.toDouble()),
    Paint()..color = const Color(0xFFE0E6F8),
  );
  final ui.Picture picture = recorder.endRecording();
  final ui.Image image = picture.toImageSync(width, height);
  picture.dispose();
  return image;
}

class _TestPdfViewerBackend extends PdfViewerBackend {
  final List<int> renderedDpis = <int>[];
  bool ocrEngineReady = true;
  bool ocrIndexedInFts = true;
  String? lastSearchableDstPath;
  String? lastCancelledOcrJobId;
  int ocrPageCallCount = 0;
  int reconstructPreviewCalls = 0;
  FfiReconstructOptions? lastReconstructOptions;
  final List<(FfiReconstructFormat, String)> reconstructExportCalls =
      <(FfiReconstructFormat, String)>[];
  int analyzeLocalAiCalls = 0;
  (String?, String?)? lastTranslatePair;
  int? lastSummaryCount;
  (String, String, int)? lastSplitPdfCall;
  final List<String> searchQueries = <String>[];
  String? lastClosedDocId;
  final List<String> openedPaths = <String>[];
  Completer<void>? ocrPageGate;
  List<String>? lastImageOcrInputs;
  String? lastPdfOcrMode;
  List<int>? lastPdfOcrSelectedPages;
  bool? lastPreserveOriginalScan;
  int _nextAnnotNum = 1;
  final List<FfiPdfAnnotation> _storedAnnots = <FfiPdfAnnotation>[];
  final List<FfiPdfPageSizePt> _pageSizes = <FfiPdfPageSizePt>[
    const FfiPdfPageSizePt(widthPt: 595.0, heightPt: 842.0),
    const FfiPdfPageSizePt(widthPt: 595.0, heightPt: 842.0),
    const FfiPdfPageSizePt(widthPt: 595.0, heightPt: 842.0),
  ];
  FfiPdfMetadata _metadata = const FfiPdfMetadata(
    title: 'Viewer Handbook',
    author: 'DocIntel QA',
  );
  FfiPdfExportOptions? lastExportOptions;
  String? lastExportStem;
  (int, int, String)? lastExtractCall;
  (String, String, List<FfiPdfRedactionBox>, int?)? lastRedactionCall;
  Completer<void>? highResTileGate;
  List<FfiOcrBlock> ocrBlocksOverride = const <FfiOcrBlock>[];
  int enhancedRenderCalls = 0;
  int diagInspectCalls = 0;
  String? lastEnhancedDstPdfPath;
  bool? lastEnhancedRunOcrIfMissing;

  @override
  Future<FfiPdfRedactionResult> applyPdfRedactions({
    required String srcPath,
    required String dstPath,
    required List<FfiPdfRedactionBox> redactions,
    int? rasterDpi,
  }) async {
    lastRedactionCall = (
      srcPath,
      dstPath,
      List<FfiPdfRedactionBox>.from(redactions),
      rasterDpi,
    );
    return FfiPdfRedactionResult(
      pageCount: _pageSizes.length,
      redactedPages: Uint32List.fromList(
        redactions
            .map((FfiPdfRedactionBox r) => r.pageIndex)
            .toSet()
            .toList()
          ..sort(),
      ),
      appliedBoxes: redactions.length,
      strippedTextOperators: redactions.length * 3,
      removedAnnotations: 1,
      burnedPages: redactions.map((FfiPdfRedactionBox r) => r.pageIndex).toSet().length,
      preservedUnredactedSpans: 2,
    );
  }

  @override
  Future<FfiOpenedPdfDocument> openDocument(String path) async {
    openedPaths.add(path);
    return FfiOpenedPdfDocument(
      docId: 'test-doc-1',
      pageCount: _pageSizes.length,
      pageSizesPt: List<FfiPdfPageSizePt>.from(_pageSizes),
      metadata: _metadata,
      bookmarks: const <FfiPdfBookmark>[
        FfiPdfBookmark(title: 'Chapter 1', pageIndex: 0, depth: 0),
        FfiPdfBookmark(title: 'Section 3.1', pageIndex: 2, depth: 1),
      ],
    );
  }

  @override
  Future<bool> closeDocument(String docId) async {
    lastClosedDocId = docId;
    return true;
  }

  @override
  Future<FfiRenderedPdfBitmap> renderPreview({
    required String docId,
    required int pageIndex,
    required int dpi,
    int? maxWidthPx,
    int? maxHeightPx,
  }) async {
    return FfiRenderedPdfBitmap(
      width: 4,
      height: 4,
      rgbaBytes: Uint8List.fromList(List<int>.filled(4 * 4 * 4, 220)),
    );
  }

  @override
  Future<FfiViewportTileBatch> renderViewportTiles({
    required String docId,
    required int pageIndex,
    required int dpi,
    int tileSizePx = 512,
  }) async {
    renderedDpis.add(dpi);
    if (dpi >= 300 && highResTileGate != null) {
      await highResTileGate!.future;
    }
    return FfiViewportTileBatch(
      grid: FfiPdfGridInfo(
        cols: 1,
        rows: 1,
        fullWidthPx: 4,
        fullHeightPx: 4,
        tileSizePx: tileSizePx,
      ),
      tiles: <FfiRenderedPdfTile>[
        FfiRenderedPdfTile(
          col: 0,
          row: 0,
          x: 0,
          y: 0,
          width: 4,
          height: 4,
          cacheHit: false,
          rgbaBytes: Uint8List.fromList(List<int>.filled(4 * 4 * 4, 240)),
        ),
      ],
    );
  }

  @override
  Future<List<FfiPdfAnnotation>> listAnnotations({
    required String path,
    int? pageIndex,
  }) async {
    if (pageIndex == null) {
      return List<FfiPdfAnnotation>.from(_storedAnnots);
    }
    return _storedAnnots
        .where((FfiPdfAnnotation a) => a.pageIndex == pageIndex)
        .toList(growable: false);
  }

  @override
  Future<List<FfiPdfAnnotation>> addAnnotations({
    required String srcPath,
    required String dstPath,
    required List<FfiNewPdfAnnotation> annotations,
  }) async {
    for (final FfiNewPdfAnnotation req in annotations) {
      final int idx = _storedAnnots.length;
      _storedAnnots.add(
        FfiPdfAnnotation(
          id: 'test-annot-${_nextAnnotNum++}',
          pageIndex: req.pageIndex,
          annotIndex: idx,
          kind: req.kind,
          x0: req.x0,
          y0: req.y0,
          x1: req.x1,
          y1: req.y1,
          color: req.color,
          contents: req.contents,
          inkStrokes: req.inkStrokes,
        ),
      );
    }
    return List<FfiPdfAnnotation>.from(_storedAnnots);
  }

  @override
  Future<List<FfiPdfAnnotation>> deleteAnnotation({
    required String srcPath,
    required String dstPath,
    required int pageIndex,
    required String annotId,
  }) async {
    _storedAnnots.removeWhere(
      (FfiPdfAnnotation a) => a.pageIndex == pageIndex && a.id == annotId,
    );
    return List<FfiPdfAnnotation>.from(_storedAnnots);
  }

  @override
  Future<List<FfiExportedFile>> exportDocument({
    required String srcPath,
    required String dstPathOrDir,
    required String fileStem,
    required FfiPdfExportOptions options,
  }) async {
    lastExportOptions = options;
    lastExportStem = fileStem;
    return <FfiExportedFile>[
      FfiExportedFile(
        path: dstPathOrDir,
        format: options.format,
        pageIndex: null,
        byteLen: BigInt.from(4096),
        widthPx: null,
        heightPx: null,
      ),
    ];
  }

  @override
  Future<int> rotatePage({
    required String srcPath,
    required String dstPath,
    required int pageIndex,
    required int deltaDegrees,
  }) async {
    final FfiPdfPageSizePt cur = _pageSizes[pageIndex];
    if ((deltaDegrees ~/ 90).abs() % 2 == 1) {
      _pageSizes[pageIndex] =
          FfiPdfPageSizePt(widthPt: cur.heightPt, heightPt: cur.widthPt);
    }
    return _pageSizes.length;
  }

  @override
  Future<int> deletePage({
    required String srcPath,
    required String dstPath,
    required int pageIndex,
  }) async {
    _pageSizes.removeAt(pageIndex);
    return _pageSizes.length;
  }

  @override
  Future<int> reorderPages({
    required String srcPath,
    required String dstPath,
    required List<int> newOrder,
  }) async {
    final List<FfiPdfPageSizePt> reordered = <FfiPdfPageSizePt>[
      for (final int i in newOrder) _pageSizes[i],
    ];
    _pageSizes
      ..clear()
      ..addAll(reordered);
    return _pageSizes.length;
  }

  @override
  Future<int> extractPages({
    required String srcPath,
    required String dstPath,
    required int startPage,
    required int endPage,
  }) async {
    lastExtractCall = (startPage, endPage, dstPath);
    return (endPage - startPage) + 1;
  }

  @override
  Future<FfiPdfMetadata> updateMetadata({
    required String srcPath,
    required String dstPath,
    required FfiPdfMetadataPatch patch,
  }) async {
    String? applyPatch(String? prev, FfiMetadataFieldPatch directive) {
      return switch (directive) {
        FfiMetadataFieldPatch_Preserve() => prev,
        FfiMetadataFieldPatch_Set(:final field0) => field0,
        FfiMetadataFieldPatch_Clear() => null,
      };
    }

    _metadata = FfiPdfMetadata(
      title: applyPatch(_metadata.title, patch.title),
      author: applyPatch(_metadata.author, patch.author),
      subject: applyPatch(_metadata.subject, patch.subject),
      keywords: applyPatch(_metadata.keywords, patch.keywords),
    );
    return _metadata;
  }

  @override
  Future<FfiPdfMetadata> stripMetadata({
    required String srcPath,
    required String dstPath,
  }) async {
    _metadata = const FfiPdfMetadata();
    return _metadata;
  }

  final List<int> inspectedPages = <int>[];
  bool simulateScannedPendingOcr = false;

  @override
  Future<FfiPageProcessingInspection> inspectPageProcessing({
    required String path,
    required int pageIndex,
  }) async {
    inspectedPages.add(pageIndex);
    if (simulateScannedPendingOcr) {
      return FfiPageProcessingInspection(
        pageIndex: pageIndex,
        blocks: const <FfiInspectorOverlayBlock>[
          FfiInspectorOverlayBlock(
            readingOrder: 1,
            kind: FfiInspectorBlockKind.figure,
            provenance: FfiInspectorProvenance.recoveredDirect,
            confidence: 1.0,
            uncertain: false,
            isHandwritten: false,
            x0: 0.0,
            y0: 0.0,
            x1: 1.0,
            y1: 1.0,
            textPreview: 'Scanned page — OCR pending (no embedded text layer)',
          ),
        ],
        recoveredDirectCount: 1,
        recoveredOcrCount: 0,
        inferredCount: 0,
        uncertainCount: 0,
        handwritingCount: 0,
        meanConfidence: 1.0,
        uncertaintyReport: const FfiUncertaintyReport(
          totalWords: 0,
          uncertainWordCount: 0,
          handwrittenWordCount: 0,
          abstainedLineCount: 0,
          handwritingSuspected: false,
          indicators: <FfiUncertaintyIndicator>[],
        ),
      );
    }
    final List<FfiInspectorOverlayBlock> blocks = <FfiInspectorOverlayBlock>[
      FfiInspectorOverlayBlock(
        readingOrder: 1,
        kind: FfiInspectorBlockKind.heading,
        provenance: FfiInspectorProvenance.recoveredDirect,
        confidence: 0.97,
        uncertain: false,
        isHandwritten: false,
        x0: 0.10,
        y0: 0.08,
        x1: 0.85,
        y1: 0.16,
        textPreview: 'Section ${pageIndex + 1} Overview',
      ),
      const FfiInspectorOverlayBlock(
        readingOrder: 2,
        kind: FfiInspectorBlockKind.paragraph,
        provenance: FfiInspectorProvenance.inferredLayout,
        confidence: 0.48,
        uncertain: true,
        isHandwritten: false,
        x0: 0.10,
        y0: 0.25,
        x1: 0.90,
        y1: 0.45,
        textPreview: 'Low-contrast degraded paragraph span',
      ),
      const FfiInspectorOverlayBlock(
        readingOrder: 3,
        kind: FfiInspectorBlockKind.paragraph,
        provenance: FfiInspectorProvenance.recoveredOcr,
        confidence: 0.62,
        uncertain: true,
        isHandwritten: true,
        x0: 0.15,
        y0: 0.55,
        x1: 0.80,
        y1: 0.70,
        textPreview: 'Margin note annotation',
      ),
    ];
    return FfiPageProcessingInspection(
      pageIndex: pageIndex,
      blocks: blocks,
      recoveredDirectCount: 1,
      recoveredOcrCount: 1,
      inferredCount: 1,
      uncertainCount: 2,
      handwritingCount: 1,
      meanConfidence: 0.69,
      uncertaintyReport: const FfiUncertaintyReport(
        totalWords: 12,
        uncertainWordCount: 4,
        handwrittenWordCount: 3,
        abstainedLineCount: 0,
        handwritingSuspected: true,
        indicators: <FfiUncertaintyIndicator>[
          FfiUncertaintyIndicator(
            x0: 0.10,
            y0: 0.25,
            x1: 0.90,
            y1: 0.45,
            confidence: 0.48,
            handwritingScore: 0.10,
            handwritingSuspected: false,
            abstained: false,
            reason: FfiUncertaintyReason.lowContrastOrNoise,
          ),
        ],
      ),
    );
  }

  @override
  Future<FfiOcrEngineStatus> getOcrEngineStatus({
    required String modelsDir,
  }) async =>
      FfiOcrEngineStatus(
        ready: ocrEngineReady,
        ortAvailable: true,
        tesseractAvailable: false,
        readyPackIds:
            ocrEngineReady ? const <String>['ppocr-viewer'] : const <String>[],
        supportedLanguages:
            ocrEngineReady ? const <String>['en'] : const <String>[],
        activeBackend: ocrEngineReady ? 'paddle_ort_v1' : 'unavailable',
        diagnosticMessage: ocrEngineReady
            ? null
            : 'No verified OCR model bundle installed in Models.',
      );

  @override
  Future<FfiOcrPageResult> ocrPdfPage({
    required String path,
    String? workspaceDir,
    String? docId,
    required String modelsDir,
    required int pageIndex,
    List<String> languages = const <String>['en'],
    int dpi = 150,
  }) async {
    ocrPageCallCount += 1;
    if (ocrPageGate != null) {
      await ocrPageGate!.future;
    }
    return FfiOcrPageResult(
      pageIndex: pageIndex,
      engineId: 'paddle_ort_v1',
      languagesApplied: languages,
      fullText: 'Recovered Invoice Total USD 420.00',
      blocks: ocrBlocksOverride,
      meanConfidence: 0.93,
      uncertainWordCount: 0,
      handwrittenWordCount: 0,
      tableCount: 0,
      formulaCount: 0,
      uncertaintyReport: const FfiUncertaintyReport(
        totalWords: 5,
        uncertainWordCount: 0,
        handwrittenWordCount: 0,
        abstainedLineCount: 0,
        handwritingSuspected: false,
        indicators: <FfiUncertaintyIndicator>[],
      ),
      elapsedMs: 22.0,
      indexedInFts: ocrIndexedInFts && workspaceDir != null && docId != null,
    );
  }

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
    bool preserveOriginalScan = false,
    double dpi = 150.0,
  }) async {
    lastImageOcrInputs = List<String>.from(inputPaths);
    lastPreserveOriginalScan = preserveOriginalScan;
    final String outPdf = '$outputDir/${outputStem ?? 'image_searchable'}.pdf';
    return FfiImageOcrResult(
      searchablePdfPaths: <String>[outPdf],
      txtPath: null,
      docxPath: null,
      jsonPath: null,
      csvPaths: const <String>[],
      tsvPaths: const <String>[],
      xlsxPath: null,
      markdownPath: null,
      extractedFigurePaths: const <String>[],
      combinedText: 'Recovered scan text',
      totalPagesProcessed: inputPaths.length,
      cacheHits: 0,
      validationPassed: true,
      elapsedMs: 14.0,
    );
  }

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
    bool preserveOriginalScan = false,
    int renderDpi = 200,
  }) async {
    lastPdfOcrMode = mode;
    lastPdfOcrSelectedPages = List<int>.from(selectedPages);
    lastPreserveOriginalScan = preserveOriginalScan;
    final String outPdf = '$outputDir/${outputStem ?? 'pdf_searchable'}.pdf';
    lastSearchableDstPath = outPdf;
    final int outPages =
        selectedPages.isNotEmpty ? selectedPages.length : _pageSizes.length;
    return FfiPdfOcrResult(
      searchablePdfPath: outPdf,
      txtPath: null,
      docxPath: null,
      jsonPath: null,
      csvPaths: const <String>[],
      tsvPaths: const <String>[],
      xlsxPath: null,
      markdownPath: null,
      combinedText: 'Selected PDF OCR text',
      totalSourcePages: _pageSizes.length,
      outputPageCount: outPages,
      digitalPagesSkipped: 0,
      scannedPagesOcred: outPages,
      cacheHits: 0,
      validationPassed: true,
      elapsedMs: 18.0,
    );
  }

  @override
  Stream<FfiOcrStreamEvent> streamOcrDocument({
    required String jobId,
    required String workspaceDir,
    required String modelsDir,
    required String docId,
    List<String> languages = const <String>['en'],
    int dpi = 150,
    bool skipPagesWithEmbeddedText = true,
  }) async* {
    final int pages = _pageSizes.length;
    yield FfiOcrStreamEvent.started(
      jobId: jobId,
      docId: docId,
      totalPages: pages,
      engineId: 'paddle_ort_v1',
    );
    for (int i = 0; i < pages; i++) {
      yield FfiOcrStreamEvent.pageCompleted(
        jobId: jobId,
        completed: i + 1,
        totalPages: pages,
        page: FfiOcrPageProgress(
          pageIndex: i,
          succeeded: true,
          skipped: false,
          charCount: 32,
          meanConfidence: 0.93,
          uncertainWordCount: 0,
          handwrittenWordCount: 0,
          elapsedMs: 10.0,
        ),
      );
    }
    yield FfiOcrStreamEvent.finished(
      summary: FfiOcrDocumentSummary(
        jobId: jobId,
        docId: docId,
        totalPages: pages,
        processedPages: pages,
        skippedPages: 0,
        failedPages: 0,
        cancelled: false,
        totalChars: pages * 32,
        meanConfidence: 0.93,
        indexedPageCount: pages,
        totalElapsedMs: 30.0,
      ),
    );
  }

  @override
  Future<bool> cancelJob(String jobId) async {
    lastCancelledOcrJobId = jobId;
    return true;
  }

  @override
  Future<FfiSearchablePdfExportResult> exportSearchablePdf({
    required String srcPath,
    required String dstPath,
    required String modelsDir,
    List<String> languages = const <String>['en'],
    int dpi = 150,
    List<int>? pageIndices,
    bool preserveOriginalScan = false,
  }) async {
    lastSearchableDstPath = dstPath;
    lastPreserveOriginalScan = preserveOriginalScan;
    final int pages = _pageSizes.length;
    return FfiSearchablePdfExportResult(
      outputPath: dstPath,
      pageCount: pages,
      ocrPagesApplied: pages,
      outputBytes: BigInt.from(8192),
      engineId: 'paddle_ort_v1',
      elapsedMs: 25.0,
    );
  }

  FfiReconstructionReport _buildSampleReconstructReport() {
    return const FfiReconstructionReport(
      passed: true,
      failureReasons: <String>[],
      markdownPreview: '# Reconstructed Heading\n\nRecovered paragraph body.',
      jsonDiffReport: '{\n  "schema": "docintel.reconstruct_diff.v1",\n  "passed": true\n}',
      docxPackageValid: true,
      docxBodyElements: 6,
      docxEmbeddedMedia: 1,
      docxCommentsCount: 1,
      pdfPageCount: 2,
      pdfEmbeddedFonts: 2,
      pdfOutlinesCount: 2,
      meanPdfTextSimilarity: 0.962,
      docxTextSimilarity: 0.958,
      meanVisualSsim: 0.941,
      meanVisualPsnrDb: 28.4,
      directBlocksCount: 4,
      ocrBlocksCount: 1,
      inferredBlocksCount: 1,
      uncertainSpansCount: 1,
      tableCount: 1,
      pages: <FfiReconstructPageDiff>[
        FfiReconstructPageDiff(
          pageIndex: 0,
          pdfTextSimilarity: 0.985,
          visualSsim: 0.955,
          visualPsnrDb: 29.8,
          missingTokensCount: 0,
          highlightedSpansCount: 0,
        ),
        FfiReconstructPageDiff(
          pageIndex: 1,
          pdfTextSimilarity: 0.939,
          visualSsim: 0.927,
          visualPsnrDb: 27.0,
          missingTokensCount: 1,
          highlightedSpansCount: 1,
        ),
      ],
      highlightedSpans: <FfiReconstructHighlightSpan>[
        FfiReconstructHighlightSpan(
          pageIndex: 1,
          readingOrder: 2,
          bbox: FfiNormalizedBox(x0: 0.12, y0: 0.25, x1: 0.72, y1: 0.36),
          textExcerpt: 'Handwritten Total USD 420.00',
          confidence: 0.61,
          provenance: 'ocr_recovered',
          reasons: <String>['below_confidence_threshold'],
        ),
      ],
      elapsedMs: 18.5,
    );
  }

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
  }) async {
    reconstructPreviewCalls += 1;
    lastReconstructOptions = options;
    return _buildSampleReconstructReport();
  }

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
  }) async {
    reconstructExportCalls.add((format, dstPath));
    lastReconstructOptions = options;
    return FfiReconstructExportResult(
      outputPath: dstPath,
      format: format,
      outputBytes: BigInt.from(16384),
      report: _buildSampleReconstructReport(),
    );
  }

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
  }) async {
    analyzeLocalAiCalls += 1;
    lastSummaryCount = maxSummarySentences;
    lastTranslatePair = (translateSourceLang, translateTargetLang);
    final bool withTr =
        translateSourceLang != null && translateTargetLang != null;
    return FfiLocalAiReport(
      primaryCategorySlug: 'invoice_or_receipt',
      primaryCategoryLabel: 'Invoice / Receipt',
      categoryConfidence: 0.89,
      categoryUncertain: false,
      topCategories: const <FfiCategoryScore>[
        FfiCategoryScore(
          categorySlug: 'invoice_or_receipt',
          categoryLabel: 'Invoice / Receipt',
          probability: 0.89,
        ),
      ],
      matchedCues: const <String>['invoice', 'subtotal', 'total due'],
      summaryText:
          'Quarterly cloud billing invoice total USD 2640.00 due 2026-03-15.',
      summarySentences: const <FfiSummarySentence>[
        FfiSummarySentence(
          text: 'Quarterly cloud billing invoice total USD 2640.00.',
          pageIndex: 1,
          salienceScore: 0.92,
          provenance: 'recovered_direct',
        ),
      ],
      keyPhrases: const <String>['invoice', 'billing', 'quarterly'],
      sourceSentenceCount: 6,
      backendMode: 'offline_deterministic',
      keyValues: const <FfiExtractedKeyValue>[
        FfiExtractedKeyValue(
          key: 'total_amount',
          rawLabel: 'Total Due',
          value: 'USD 2640.00',
          normalizedValue: '2640.00 USD',
          valueKind: 'currency_amount',
          pageIndex: 1,
          confidence: 0.94,
          uncertain: false,
          provenance: 'recovered_direct',
          extractorId: 'builtin_structured_kv',
        ),
      ],
      uncertainKvCount: 0,
      translation: withTr
          ? FfiTranslationReport(
              sourceLang: translateSourceLang,
              targetLang: translateTargetLang,
              overallConfidence: 0.84,
              uncertain: false,
              translatorId: 'offline_glossary',
              segments: const <FfiTranslatedSegment>[
                FfiTranslatedSegment(
                  segmentId: 'p1_b0',
                  pageIndex: 1,
                  sourceText: 'Factura total y fecha.',
                  translatedText: 'Total invoice and date.',
                  confidence: 0.84,
                  uncertain: false,
                  coverageRatio: 1.0,
                ),
              ],
            )
          : null,
      supportedTranslationPairs: const <String>['es->en', 'fr->en', 'de->en'],
      extractedChars: BigInt.from(420),
      analyzedPages: 3,
      elapsedMs: 12.0,
    );
  }

  @override
  Future<FfiPdfSplitResult> splitPdfDocument({
    required String srcPath,
    required String dstDir,
    required String fileStem,
    required int pagesPerChunk,
  }) async {
    lastSplitPdfCall = (dstDir, fileStem, pagesPerChunk);
    return FfiPdfSplitResult(
      outputDir: dstDir,
      totalParts: 2,
      parts: <FfiPdfSplitChunk>[
        FfiPdfSplitChunk(
          partIndex: 1,
          outputPath: '$dstDir/${fileStem}_part_001.pdf',
          pageCount: pagesPerChunk,
          outputBytes: BigInt.from(2048),
        ),
        FfiPdfSplitChunk(
          partIndex: 2,
          outputPath: '$dstDir/${fileStem}_part_002.pdf',
          pageCount: 1,
          outputBytes: BigInt.from(1024),
        ),
      ],
    );
  }

  @override
  Future<List<FfiDocumentSearchHit>> searchDocumentText({
    required String srcPath,
    String? workspaceDir,
    String? docId,
    required String query,
    int limit = 200,
  }) async {
    searchQueries.add(query);
    if (query.toLowerCase().contains('quarterly')) {
      return const <FfiDocumentSearchHit>[
        FfiDocumentSearchHit(
          pageIndex: 1,
          matchCount: 2,
          snippet: '...quarterly cloud invoice summary...',
        ),
        FfiDocumentSearchHit(
          pageIndex: 2,
          matchCount: 1,
          snippet: '...final quarterly signoff...',
        ),
      ];
    }
    return const <FfiDocumentSearchHit>[];
  }

  @override
  Future<String> inspectOcrPipelineDiagnostics({
    required String path,
    String? workspaceDir,
    required String modelsDir,
    required int pageIndex,
    List<String> languages = const <String>['en'],
    int dpi = 150,
    bool includeDocumentIrSnapshot = false,
  }) async {
    diagInspectCalls += 1;
    // Projective scale+offset matrix simulating a 5% crop on each side:
    // post_deskew [0.05..0.95] -> crop [0..1]: x' = (x - 0.05) / 0.90 = 1.1111*x - 0.05556
    return jsonEncode(<String, Object?>{
      'page_index': pageIndex,
      'coordinate_space': 'post_deskew_pre_crop_norm',
      'round_trip_max_error_px': 0.42,
      'preprocessing_stages': <String>[
        'exif_auto_orient',
        'projection_deskew',
        'van_herk_shadow_removal',
        'sauvola_stream_b_ocr',
      ],
      'geometry_transform': <String, Object?>{
        'coarse_rotation_deg': 0,
        'deskew_angle_deg': -0.85,
        'crop_bounds': <String, double>{
          'x0': 0.05,
          'y0': 0.05,
          'x1': 0.95,
          'y1': 0.95,
        },
        'post_deskew_to_source_norm': <String, Object?>{
          'entries': <double>[1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0],
        },
        'post_deskew_to_crop_norm': <String, Object?>{
          'entries': <double>[
            1.1111111111,
            0.0,
            -0.0555555556,
            0.0,
            1.1111111111,
            -0.0555555556,
            0.0,
            0.0,
            1.0,
          ],
        },
      },
      'visual_overlays': <Map<String, Object?>>[
        <String, Object?>{
          'label': 'Invoice Total Line',
          'role': 'ocr_line',
          'reading_order': 0,
          'x0': 0.14,
          'y0': 0.14,
          'x1': 0.50,
          'y1': 0.23,
          'confidence': 0.97,
          'tag': 'OCR #1',
        },
        <String, Object?>{
          'label': 'Summary Heading',
          'role': 'layout_block',
          'reading_order': 1,
          'x0': 0.14,
          'y0': 0.275,
          'x1': 0.77,
          'y1': 0.41,
          'confidence': 0.94,
          'tag': 'Heading',
        },
        <String, Object?>{
          'label': 'Architecture Diagram',
          'role': 'figure',
          'reading_order': 2,
          'x0': 0.14,
          'y0': 0.455,
          'x1': 0.59,
          'y1': 0.68,
          'confidence': 0.91,
          'tag': 'Figure',
        },
        <String, Object?>{
          'label': 'Cost Table',
          'role': 'table',
          'reading_order': 3,
          'x0': 0.14,
          'y0': 0.725,
          'x1': 0.86,
          'y1': 0.905,
          'confidence': 0.93,
          'tag': 'Table',
        },
      ],
    });
  }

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
  }) async {
    enhancedRenderCalls += 1;
    lastEnhancedDstPdfPath = dstSearchablePdfPath;
    lastEnhancedRunOcrIfMissing = runOcrIfMissing;
    const int w = 64;
    const int h = 90;
    final Uint8List whiteRgba = Uint8List.fromList(
      List<int>.filled(w * h * 4, 255),
    );
    return FfiEnhancedScanPageResult(
      pageIndex: pageIndex,
      width: w,
      height: h,
      rgbaBytes: whiteRgba,
      hasSelectableTextLayer: true,
      coarseRotationDeg: 0,
      deskewAngleDeg: -0.85,
      roundTripMaxErrorPx: 0.42,
      stagesExecuted: const <String>[
        'exif_auto_orient',
        'projection_deskew',
        'van_herk_shadow_removal',
      ],
      cropBounds: const FfiNormalizedBox(x0: 0.05, y0: 0.05, x1: 0.95, y1: 0.95),
      selectableWords: const <FfiEnhancedWordOverlay>[
        FfiEnhancedWordOverlay(
          text: 'EnhancedWordAlpha',
          x0: 0.10,
          y0: 0.12,
          x1: 0.35,
          y1: 0.16,
          confidence: 0.98,
        ),
        FfiEnhancedWordOverlay(
          text: 'EnhancedWordBeta',
          x0: 0.38,
          y0: 0.12,
          x1: 0.62,
          y1: 0.16,
          confidence: 0.96,
        ),
      ],
      searchablePdfPath: dstSearchablePdfPath,
    );
  }
}

class _FakeFilePickerService extends FilePickerService {
  const _FakeFilePickerService(
    this.files, {
    this.savePath,
    this.useSuggestedName = false,
  }) : super(const NativeFileSelectorBackend());
  final List<SelectedDocumentFile> files;
  final String? savePath;
  final bool useSuggestedName;

  @override
  Future<List<SelectedDocumentFile>> pickDocuments() async => files;

  @override
  Future<String?> pickExportSavePath({
    required String suggestedName,
    required String extension,
  }) async =>
      useSuggestedName ? 'C:/tmp/$suggestedName' : savePath;
}

void main() {
  testWidgets(
      'DocumentViewerScreen navigates pages, jumps via bookmarks, zooms, and toggles panels without overflow',
      (WidgetTester tester) async {
    final _TestPdfViewerBackend backend = _TestPdfViewerBackend();
    tester.view.physicalSize = const Size(1280, 800);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.reset);

    await tester.pumpWidget(
      ProviderScope(
        key: const ValueKey<String>('viewer-image-scope'),
        overrides: [
          pdfViewerBackendProvider.overrideWithValue(backend),
          rgbaImageDecoderProvider.overrideWithValue(_testSyncImageDecoder),
        ],
        child: const MaterialApp(
          home: Scaffold(
            body: DocumentViewerScreen(
              filePath: 'C:/docs/handbook.pdf',
              displayName: 'handbook.pdf',
            ),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    expect(find.text('handbook.pdf'), findsOneWidget);
    expect(find.text('Viewer Handbook'), findsOneWidget);
    expect(find.text('Page 1 / 3'), findsOneWidget);
    expect(find.byKey(const Key('viewer-outline-panel')), findsOneWidget);
    expect(find.byKey(const Key('viewer-thumbnail-list')), findsOneWidget);
    expect(tester.takeException(), isNull);

    // Next page button
    await tester.tap(find.byKey(const Key('viewer-next-page-button')));
    await tester.pumpAndSettle();
    expect(find.text('Page 2 / 3'), findsOneWidget);

    // Bookmark tap jumps straight to page 3
    await tester.tap(find.byKey(const Key('viewer-bookmark-1')));
    await tester.pumpAndSettle();
    expect(find.text('Page 3 / 3'), findsOneWidget);

    // Thumbnail tap jumps back to page 1
    await tester.tap(find.byKey(const Key('viewer-thumb-0')));
    await tester.pumpAndSettle();
    expect(find.text('Page 1 / 3'), findsOneWidget);

    // Zoom in crosses 1.75x threshold -> triggers 300 DPI re-render
    await tester.tap(find.byKey(const Key('viewer-zoom-in-button')));
    await tester.tap(find.byKey(const Key('viewer-zoom-in-button')));
    await tester.tap(find.byKey(const Key('viewer-zoom-in-button')));
    await tester.pumpAndSettle();
    expect(find.text('175%'), findsOneWidget);
    expect(backend.renderedDpis, containsAll(<int>[150, 300]));

    // Reset zoom returns to 100%
    await tester.tap(find.byKey(const Key('viewer-zoom-reset-button')));
    await tester.pumpAndSettle();
    expect(find.text('100%'), findsOneWidget);

    // Toggle outline panel
    await tester.tap(find.byKey(const Key('viewer-toggle-outline-button')));
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('viewer-outline-panel')), findsNothing);
    expect(tester.takeException(), isNull);
  });

  testWidgets('DocumentViewerScreen renders cleanly on compact mobile viewport without overflow',
      (WidgetTester tester) async {
    final _TestPdfViewerBackend backend = _TestPdfViewerBackend();
    tester.view.physicalSize = const Size(390, 844);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.reset);

    await tester.pumpWidget(
      ProviderScope(
        key: const ValueKey<String>('viewer-image-scope'),
        overrides: [
          pdfViewerBackendProvider.overrideWithValue(backend),
          rgbaImageDecoderProvider.overrideWithValue(_testSyncImageDecoder),
        ],
        child: const MaterialApp(
          home: Scaffold(
            body: DocumentViewerScreen(
              filePath: 'C:/docs/mobile.pdf',
              displayName: 'mobile.pdf',
            ),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    expect(find.text('mobile.pdf'), findsOneWidget);
    expect(find.text('Page 1 / 3'), findsOneWidget);
    expect(tester.takeException(), isNull);
  });

  testWidgets('LibraryScreen Open Viewer button navigates into DocumentViewerScreen and back',
      (WidgetTester tester) async {
    final _TestPdfViewerBackend backend = _TestPdfViewerBackend();
    tester.view.physicalSize = const Size(1280, 800);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.reset);

    await tester.pumpWidget(
      ProviderScope(
        key: const ValueKey<String>('viewer-image-scope'),
        overrides: [
          pdfViewerBackendProvider.overrideWithValue(backend),
          rgbaImageDecoderProvider.overrideWithValue(_testSyncImageDecoder),
          filePickerServiceProvider.overrideWithValue(
            const _FakeFilePickerService(<SelectedDocumentFile>[
              SelectedDocumentFile(
                name: 'contract.pdf',
                path: 'C:/docs/contract.pdf',
                sizeBytes: 4096,
              ),
            ]),
          ),
        ],
        child: const DocIntelApp(),
      ),
    );
    await tester.pumpAndSettle();

    await tester.tap(find.byKey(const Key('library-select-document-button')));
    await tester.pumpAndSettle();

    // Shell rail is extended on Library root.
    expect(
      tester.widget<NavigationRail>(find.byKey(const Key('adaptive-nav-rail'))).extended,
      isTrue,
    );

    await tester.tap(find.byKey(const Key('open-viewer-contract.pdf')));
    await tester.pumpAndSettle();

    expect(find.byKey(const Key('viewer-interactive-canvas')), findsOneWidget);
    expect(find.text('contract.pdf'), findsOneWidget);
    // Shell AppBar 'Library' must NOT stack above DocumentViewerScreen (`v2-1.3.1`).
    expect(find.widgetWithText(AppBar, 'Library'), findsNothing);
    // Compact NavigationRail in Viewer frees horizontal canvas/toolbar width (`v2-5.1.1`).
    expect(
      tester.widget<NavigationRail>(find.byKey(const Key('adaptive-nav-rail'))).extended,
      isFalse,
    );

    await tester.tap(find.byKey(const Key('viewer-back-button')));
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('library-select-document-button')), findsOneWidget);
    expect(tester.takeException(), isNull);
  });

  testWidgets('Annotations panel supports creating Highlight, Note, Ink and deleting cleanly',
      (WidgetTester tester) async {
    final _TestPdfViewerBackend backend = _TestPdfViewerBackend();
    tester.view.physicalSize = const Size(1280, 800);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.reset);

    await tester.pumpWidget(
      ProviderScope(
        key: const ValueKey<String>('viewer-image-scope'),
        overrides: [
          pdfViewerBackendProvider.overrideWithValue(backend),
          rgbaImageDecoderProvider.overrideWithValue(_testSyncImageDecoder),
        ],
        child: const MaterialApp(
          home: Scaffold(
            body: DocumentViewerScreen(
              filePath: 'C:/docs/annotated.pdf',
              displayName: 'annotated.pdf',
            ),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    // Open annotations panel
    await tester.tap(find.byKey(const Key('viewer-toggle-annotations-button')));
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('viewer-annotations-panel')), findsOneWidget);
    expect(find.text('Annotations (0)'), findsOneWidget);

    // Select Highlight tool and drag across paper to persist Highlight
    await tester.tap(find.byKey(const Key('viewer-tool-highlight')));
    await tester.pumpAndSettle();
    await tester.drag(
      find.byKey(const Key('viewer-annotation-gesture-layer')),
      const Offset(120, 60),
    );
    await tester.pumpAndSettle();
    expect(find.text('Annotations (1)'), findsOneWidget);
    expect(find.text('Highlight · p.1'), findsOneWidget);

    // Switch to Note tool, tap paper, enter comment & save
    await tester.tap(find.byKey(const Key('viewer-tool-note')));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const Key('viewer-annotation-gesture-layer')));
    await tester.pumpAndSettle();
    await tester.enterText(
      find.byKey(const Key('viewer-note-text-field')),
      'Verify invoice total',
    );
    await tester.tap(find.byKey(const Key('viewer-note-save-button')));
    await tester.pumpAndSettle();
    expect(find.text('Annotations (2)'), findsOneWidget);
    expect(find.text('Verify invoice total'), findsOneWidget);

    // Switch to Ink tool and drag freehand path
    await tester.tap(find.byKey(const Key('viewer-tool-ink')));
    await tester.pumpAndSettle();
    await tester.drag(
      find.byKey(const Key('viewer-annotation-gesture-layer')),
      const Offset(80, 40),
    );
    await tester.pumpAndSettle();
    expect(find.text('Annotations (3)'), findsOneWidget);
    expect(find.text('Ink · p.1'), findsOneWidget);

    // Delete first annotation and verify count drops & session reloaded cleanly
    await tester.tap(find.byKey(const Key('viewer-delete-annot-test-annot-1')));
    await tester.pumpAndSettle();
    expect(find.text('Annotations (2)'), findsOneWidget);
    expect(find.text('Highlight · p.1'), findsNothing);
    expect(tester.takeException(), isNull);
  });

  testWidgets('Annotations panel fits compact mobile layout without overflow',
      (WidgetTester tester) async {
    final _TestPdfViewerBackend backend = _TestPdfViewerBackend();
    tester.view.physicalSize = const Size(390, 844);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.reset);

    await tester.pumpWidget(
      ProviderScope(
        key: const ValueKey<String>('viewer-image-scope'),
        overrides: [
          pdfViewerBackendProvider.overrideWithValue(backend),
          rgbaImageDecoderProvider.overrideWithValue(_testSyncImageDecoder),
        ],
        child: const MaterialApp(
          home: Scaffold(
            body: DocumentViewerScreen(
              filePath: 'C:/docs/mobile_annot.pdf',
              displayName: 'mobile_annot.pdf',
            ),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    await tester.tap(find.byKey(const Key('viewer-toggle-annotations-button')));
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('viewer-annotations-panel')), findsOneWidget);
    expect(tester.takeException(), isNull);
  });

  testWidgets('DocumentViewerScreen Export dialog triggers FFI backend export cleanly',
      (WidgetTester tester) async {
    final _TestPdfViewerBackend backend = _TestPdfViewerBackend();
    tester.view.physicalSize = const Size(1280, 800);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.reset);

    await tester.pumpWidget(
      ProviderScope(
        key: const ValueKey<String>('viewer-image-scope'),
        overrides: [
          pdfViewerBackendProvider.overrideWithValue(backend),
          rgbaImageDecoderProvider.overrideWithValue(_testSyncImageDecoder),
          filePickerServiceProvider.overrideWithValue(
            const _FakeFilePickerService(
              <SelectedDocumentFile>[],
              savePath: 'C:/exports/custom_export.json',
            ),
          ),
        ],
        child: const MaterialApp(
          home: Scaffold(
            body: DocumentViewerScreen(
              filePath: 'C:/docs/export_sample.pdf',
              displayName: 'export_sample.pdf',
            ),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    await tester.tap(find.byKey(const Key('viewer-export-button')));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const Key('viewer-export-format-json')));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const Key('viewer-export-confirm-button')));
    await tester.pumpAndSettle();

    expect(backend.lastExportOptions?.format, FfiPdfExportFormat.json);
    expect(backend.lastExportStem, 'export_sample');
    expect(find.textContaining('Exported 1 file(s)'), findsOneWidget);
    expect(tester.takeException(), isNull);
  });

  testWidgets(
      'DocumentViewerScreen page ops (rotate, reorder, extract, delete) & metadata edit/strip reload cleanly',
      (WidgetTester tester) async {
    final _TestPdfViewerBackend backend = _TestPdfViewerBackend();
    tester.view.physicalSize = const Size(1280, 800);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.reset);

    await tester.pumpWidget(
      ProviderScope(
        key: const ValueKey<String>('viewer-image-scope'),
        overrides: [
          pdfViewerBackendProvider.overrideWithValue(backend),
          rgbaImageDecoderProvider.overrideWithValue(_testSyncImageDecoder),
          filePickerServiceProvider.overrideWithValue(
            const _FakeFilePickerService(
              <SelectedDocumentFile>[],
              savePath: 'C:/exports/extracted_sample_pages.pdf',
            ),
          ),
        ],
        child: const MaterialApp(
          home: Scaffold(
            body: DocumentViewerScreen(
              filePath: 'C:/docs/editor_sample.pdf',
              displayName: 'editor_sample.pdf',
            ),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    // 1. Rotate page 0 -> swapped dimensions & reload
    await tester.tap(find.byKey(const Key('viewer-page-tools-menu-button')));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const Key('viewer-rotate-right-button')));
    await tester.pumpAndSettle();
    expect(backend._pageSizes[0].widthPt, 842.0);

    // 2. Move page 0 down -> swaps into page index 1
    await tester.tap(find.byKey(const Key('viewer-page-tools-menu-button')));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const Key('viewer-move-page-down-button')));
    await tester.pumpAndSettle();
    expect(find.text('Page 2 / 3'), findsOneWidget);
    expect(backend._pageSizes[1].widthPt, 842.0);

    // 3. Edit metadata via modal dialog & reload updated title/author
    await tester.tap(find.byKey(const Key('viewer-page-tools-menu-button')));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const Key('viewer-edit-metadata-button')));
    await tester.pumpAndSettle();
    await tester.enterText(
      find.byKey(const Key('viewer-meta-title-field')),
      'Updated Editor Title',
    );
    await tester.enterText(
      find.byKey(const Key('viewer-meta-author-field')),
      'Stage 7 Engineer',
    );
    await tester.tap(find.byKey(const Key('viewer-meta-save-button')));
    await tester.pumpAndSettle();
    expect(find.text('Title: Updated Editor Title'), findsOneWidget);
    expect(find.text('Author: Stage 7 Engineer'), findsOneWidget);

    // 4. Strip privacy metadata from Outline & Info panel
    await tester.tap(find.byKey(const Key('viewer-strip-metadata-button')));
    await tester.pumpAndSettle();
    expect(find.text('Title: Updated Editor Title'), findsNothing);

    // 5. Extract pages 1..=2
    await tester.tap(find.byKey(const Key('viewer-page-tools-menu-button')));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const Key('viewer-extract-pages-button')));
    await tester.pumpAndSettle();
    await tester.enterText(
      find.byKey(const Key('viewer-extract-start-field')),
      '1',
    );
    await tester.enterText(
      find.byKey(const Key('viewer-extract-end-field')),
      '2',
    );
    await tester.tap(find.byKey(const Key('viewer-extract-confirm-button')));
    await tester.pumpAndSettle();
    expect(backend.lastExtractCall?.$1, 0);
    expect(backend.lastExtractCall?.$2, 1);

    // 6. Delete current page -> 2 pages remain
    await tester.tap(find.byKey(const Key('viewer-page-tools-menu-button')));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const Key('viewer-delete-page-button')));
    await tester.pumpAndSettle();
    expect(find.text('Page 2 / 2'), findsOneWidget);
    expect(tester.takeException(), isNull);
  });

  testWidgets(
      'Processing inspector aligns bounding boxes, reading order, and uncertainty highlights accurately (REQ-UX-004)',
      (WidgetTester tester) async {
    final _TestPdfViewerBackend backend = _TestPdfViewerBackend();
    tester.view.physicalSize = const Size(1280, 800);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.reset);

    await tester.pumpWidget(
      ProviderScope(
        key: const ValueKey<String>('viewer-image-scope'),
        overrides: [
          pdfViewerBackendProvider.overrideWithValue(backend),
          rgbaImageDecoderProvider.overrideWithValue(_testSyncImageDecoder),
        ],
        child: const MaterialApp(
          home: Scaffold(
            body: DocumentViewerScreen(
              filePath: 'C:/docs/inspector_sample.pdf',
              displayName: 'inspector_sample.pdf',
            ),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    // Open Processing Inspector from toolbar.
    await tester.tap(find.byKey(const Key('viewer-toggle-inspector-button')));
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('viewer-inspector-panel')), findsOneWidget);
    expect(backend.inspectedPages, <int>[0]);

    // Verify pixel-level alignment between normalized FFI coordinates and page paper Rect.
    final Rect paperRect =
        tester.getRect(find.byKey(const Key('viewer-page-paper')));
    expect(paperRect.width, greaterThan(100));
    expect(paperRect.height, greaterThan(100));

    final Rect blk1Rect =
        tester.getRect(find.byKey(const Key('viewer-overlay-block-1')));
    expect(blk1Rect.left, closeTo(paperRect.left + 0.10 * paperRect.width, 0.5));
    expect(blk1Rect.top, closeTo(paperRect.top + 0.08 * paperRect.height, 0.5));
    expect(blk1Rect.width, closeTo(0.75 * paperRect.width, 0.5));
    expect(blk1Rect.height, closeTo(0.08 * paperRect.height, 0.5));

    final Rect blk2Rect =
        tester.getRect(find.byKey(const Key('viewer-overlay-block-2')));
    expect(blk2Rect.left, closeTo(paperRect.left + 0.10 * paperRect.width, 0.5));
    expect(blk2Rect.top, closeTo(paperRect.top + 0.25 * paperRect.height, 0.5));
    expect(blk2Rect.width, closeTo(0.80 * paperRect.width, 0.5));
    expect(blk2Rect.height, closeTo(0.20 * paperRect.height, 0.5));

    // Reading-order badges are visible and toggle cleanly from Blocks & Diagnostics tab.
    expect(find.byKey(const Key('viewer-overlay-order-1')), findsOneWidget);
    expect(find.byKey(const Key('viewer-overlay-order-2')), findsOneWidget);
    await tester.tap(find.byKey(const Key('inspector-tab-blocks')));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const Key('inspector-reading-order-toggle')));
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('viewer-overlay-order-1')), findsNothing);
    await tester.tap(find.byKey(const Key('inspector-reading-order-toggle')));
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('viewer-overlay-order-1')), findsOneWidget);

    // Filtering "Uncertain only" hides high-confidence block #1 while keeping uncertain blocks #2 & #3.
    await tester.tap(find.byKey(const Key('inspector-uncertain-only-toggle')));
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('viewer-overlay-block-1')), findsNothing);
    expect(find.byKey(const Key('viewer-overlay-block-2')), findsOneWidget);
    expect(find.byKey(const Key('viewer-overlay-block-3')), findsOneWidget);

    // Selecting block #2 highlights overlay border to 2.5px.
    await tester.tap(find.byKey(const Key('inspector-block-item-2')));
    await tester.pumpAndSettle();
    final Container selectedBox = tester.widget<Container>(
      find.byKey(const Key('viewer-overlay-block-2')),
    );
    final BoxDecoration deco = selectedBox.decoration! as BoxDecoration;
    expect((deco.border! as Border).top.width, 2.5);

    // Navigating to page 2 triggers inspection for pageIndex 1.
    await tester.tap(find.byKey(const Key('viewer-next-page-button')));
    await tester.pumpAndSettle();
    expect(backend.inspectedPages, <int>[0, 1]);
    expect(tester.takeException(), isNull);
  });

  testWidgets(
      'Processing inspector renders cleanly at compact mobile width without overflow',
      (WidgetTester tester) async {
    final _TestPdfViewerBackend backend = _TestPdfViewerBackend();
    tester.view.physicalSize = const Size(390, 844);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.reset);

    await tester.pumpWidget(
      ProviderScope(
        key: const ValueKey<String>('viewer-image-scope'),
        overrides: [
          pdfViewerBackendProvider.overrideWithValue(backend),
          rgbaImageDecoderProvider.overrideWithValue(_testSyncImageDecoder),
        ],
        child: const MaterialApp(
          home: Scaffold(
            body: DocumentViewerScreen(
              filePath: 'C:/docs/inspector_mobile.pdf',
              displayName: 'inspector_mobile.pdf',
            ),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    await tester.tap(find.byKey(const Key('viewer-toggle-inspector-button')));
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('viewer-inspector-panel')), findsOneWidget);
    expect(find.byKey(const Key('viewer-overlay-block-1')), findsOneWidget);
    expect(tester.takeException(), isNull);
  });

  testWidgets(
      'Processing inspector shows scanned-page OCR pending banner without false handwriting (v2-1.1.1)',
      (WidgetTester tester) async {
    final _TestPdfViewerBackend backend = _TestPdfViewerBackend()
      ..simulateScannedPendingOcr = true;
    tester.view.physicalSize = const Size(1280, 800);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.reset);

    await tester.pumpWidget(
      ProviderScope(
        key: const ValueKey<String>('viewer-image-scope'),
        overrides: [
          pdfViewerBackendProvider.overrideWithValue(backend),
          rgbaImageDecoderProvider.overrideWithValue(_testSyncImageDecoder),
        ],
        child: const MaterialApp(
          home: Scaffold(
            body: DocumentViewerScreen(
              filePath: 'C:/docs/scanned_book.pdf',
              displayName: 'scanned_book.pdf',
            ),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    await tester.tap(find.byKey(const Key('viewer-toggle-inspector-button')));
    await tester.pumpAndSettle();

    expect(
      find.byKey(const Key('inspector-scanned-pending-ocr-banner')),
      findsOneWidget,
    );
    expect(find.text('Scanned page — OCR pending'), findsOneWidget);
    expect(find.textContaining('Handwriting suspected'), findsNothing);
    expect(tester.takeException(), isNull);
  });

  testWidgets(
      'DocumentViewerScreen opens at search hit initialPageIndex and renders image docs cleanly (v2-1.3.1)',
      (WidgetTester tester) async {
    final _TestPdfViewerBackend backend = _TestPdfViewerBackend();
    tester.view.physicalSize = const Size(1280, 800);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.reset);

    // 1. Opening PDF with initialPageIndex: 1 starts on Page 2 / 3 (search hit jump).
    await tester.pumpWidget(
      ProviderScope(
        key: const ValueKey<String>('viewer-search-hit-scope'),
        overrides: [
          pdfViewerBackendProvider.overrideWithValue(backend),
          rgbaImageDecoderProvider.overrideWithValue(_testSyncImageDecoder),
        ],
        child: const MaterialApp(
          home: Scaffold(
            body: DocumentViewerScreen(
              filePath: 'C:/docs/search_hit.pdf',
              displayName: 'search_hit.pdf',
              initialPageIndex: 1,
            ),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();
    expect(find.text('Page 2 / 3'), findsOneWidget);

    // 2. Opening a valid PNG image document decodes natively without PDF errors & surfaces Batch action.
    final Directory imgTmp =
        Directory.systemTemp.createTempSync('docintel_viewer_img_test_');
    addTearDown(() {
      if (imgTmp.existsSync()) {
        imgTmp.deleteSync(recursive: true);
      }
    });
    final File pngFile = File('${imgTmp.path}${Platform.pathSeparator}scan.blob');
    // Valid 1x1 RGBA PNG bytes
    pngFile.writeAsBytesSync(<int>[
      0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D,
      0x49, 0x48, 0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01,
      0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0x15, 0xC4, 0x89, 0x00, 0x00, 0x00,
      0x0A, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x00, 0x01, 0x00, 0x00,
      0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, 0x49,
      0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ]);

    await tester.pumpWidget(
      ProviderScope(
        key: const ValueKey<String>('viewer-image-scope'),
        overrides: [
          pdfViewerBackendProvider.overrideWithValue(backend),
          rgbaImageDecoderProvider.overrideWithValue(_testSyncImageDecoder),
          encodedImageFileDecoderProvider.overrideWithValue((String path) {
            final Uint8List bytes = File(path).readAsBytesSync();
            expect(bytes.take(4), orderedEquals(<int>[0x89, 0x50, 0x4E, 0x47]));
            return _testSyncImageDecoder(
              Uint8List.fromList(<int>[0xFF, 0xFF, 0xFF, 0xFF]),
              1,
              1,
            );
          }),
        ],
        child: MaterialApp(
          home: Scaffold(
            body: DocumentViewerScreen(
              filePath: pngFile.path,
              displayName: 'scan.png',
              mimeType: 'image/png',
            ),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    expect(find.text('Page 1 / 1'), findsOneWidget);
    expect(find.byKey(const Key('viewer-queue-image-batch-button')), findsOneWidget);
    expect(find.textContaining('Unable to open PDF safely'), findsNothing);
    expect(tester.takeException(), isNull);
  });

  testWidgets(
      'DocumentViewerScreen Export and Extract abort cleanly when save-path picker returns null (v2-1.3.1)',
      (WidgetTester tester) async {
    final _TestPdfViewerBackend backend = _TestPdfViewerBackend();
    tester.view.physicalSize = const Size(1280, 800);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.reset);

    await tester.pumpWidget(
      ProviderScope(
        key: const ValueKey<String>('viewer-image-scope'),
        overrides: [
          pdfViewerBackendProvider.overrideWithValue(backend),
          rgbaImageDecoderProvider.overrideWithValue(_testSyncImageDecoder),
          filePickerServiceProvider.overrideWithValue(
            const _FakeFilePickerService(<SelectedDocumentFile>[], savePath: null),
          ),
        ],
        child: const MaterialApp(
          home: Scaffold(
            body: DocumentViewerScreen(
              filePath: 'C:/docs/cancel_export.pdf',
              displayName: 'cancel_export.pdf',
            ),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    await tester.tap(find.byKey(const Key('viewer-export-button')));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const Key('viewer-export-confirm-button')));
    await tester.pumpAndSettle();
    expect(backend.lastExportOptions, isNull);

    await tester.tap(find.byKey(const Key('viewer-page-tools-menu-button')));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const Key('viewer-extract-pages-button')));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const Key('viewer-extract-confirm-button')));
    await tester.pumpAndSettle();
    expect(backend.lastExtractCall, isNull);
    expect(tester.takeException(), isNull);
  });

  testWidgets(
      'DocumentViewerScreen OCR Page recovers text + FTS5 status, surfaces missing-model warning, and exports Searchable PDF (v2-2.2.1)',
      (WidgetTester tester) async {
    final _TestPdfViewerBackend backend = _TestPdfViewerBackend()
      ..ocrEngineReady = true
      ..simulateScannedPendingOcr = true;
    tester.view.physicalSize = const Size(1280, 800);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.reset);

    await tester.pumpWidget(
      ProviderScope(
        key: const ValueKey<String>('viewer-ocr-scope'),
        overrides: [
          pdfViewerBackendProvider.overrideWithValue(backend),
          rgbaImageDecoderProvider.overrideWithValue(_testSyncImageDecoder),
          libraryWorkspaceDirOverrideProvider.overrideWithValue('C:/tmp/ws'),
          modelsDirOverrideProvider.overrideWithValue('C:/tmp/models'),
          filePickerServiceProvider.overrideWithValue(
            const _FakeFilePickerService(
              <SelectedDocumentFile>[],
              savePath: 'C:/tmp/out_searchable.pdf',
            ),
          ),
        ],
        child: const MaterialApp(
          home: Scaffold(
            body: DocumentViewerScreen(
              filePath: 'C:/docs/scanned_book.pdf',
              displayName: 'scanned_book.pdf',
              docId: 'doc-scanned-1',
              workspaceDirPath: 'C:/tmp/ws',
            ),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    // Open Processing Inspector -> see scanned pending banner + OCR Page button.
    await tester.tap(find.byKey(const Key('viewer-toggle-inspector-button')));
    await tester.pumpAndSettle();
    expect(
      find.byKey(const Key('inspector-scanned-pending-ocr-banner')),
      findsOneWidget,
    );

    final Finder ocrPageBtn =
        find.byKey(const Key('inspector-ocr-page-button'));
    await tester.ensureVisible(ocrPageBtn);
    await tester.tap(ocrPageBtn);
    await tester.pumpAndSettle();

    expect(backend.ocrPageCallCount, 1);
    // Scanned PDFs default into Enhanced Scan (MRC #FFFFFF + selectable 3 Tr layer).
    expect(
      find.byKey(const Key('viewer-enhanced-scan-page-image')),
      findsOneWidget,
    );
    expect(
      find.byKey(const Key('viewer-enhanced-3tr-text-layer')),
      findsOneWidget,
    );
    expect(find.text('EnhancedWordAlpha'), findsOneWidget);
    expect(find.text('EnhancedWordBeta'), findsOneWidget);
    expect(
      find.byKey(const Key('viewer-clean-digital-page-image')),
      findsNothing,
    );
    expect(
      find.byKey(const Key('inspector-scanned-pending-ocr-banner')),
      findsNothing,
    );

    // Toggling to Clean Digital renders Clean #FFFFFF Digital View; Original Scan hides it; Clean Digital restores it.
    await tester.tap(find.byKey(const Key('viewer-canvas-mode-clean')));
    await tester.pumpAndSettle();
    expect(
      find.byKey(const Key('viewer-clean-digital-page-image')),
      findsOneWidget,
    );
    expect(find.byKey(const Key('viewer-clean-digital-banner')), findsOneWidget);
    expect(
      find.byKey(const Key('inspector-clean-digital-ready-banner')),
      findsOneWidget,
    );

    await tester.tap(find.byKey(const Key('viewer-canvas-mode-original')));
    await tester.pumpAndSettle();
    expect(
      find.byKey(const Key('viewer-clean-digital-page-image')),
      findsNothing,
    );
    // Scroll back up to cleanChip with centered alignment before tapping.
    await tester.ensureVisible(
      find.byKey(const Key('inspector-clean-digital-ready-banner')),
    );
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const Key('viewer-canvas-mode-clean')));
    await tester.pumpAndSettle();
    expect(
      find.byKey(const Key('viewer-clean-digital-page-image')),
      findsOneWidget,
    );

    expect(find.byKey(const Key('inspector-ocr-result-card')), findsOneWidget);
    expect(
      find.textContaining('Recovered Invoice Total USD 420.00'),
      findsOneWidget,
    );
    expect(find.textContaining('FTS5'), findsWidgets);

    // Clean Digital PDF export (default) + Preserve Original Scan overlay from Inspector.
    final Finder exportSearchableBtn =
        find.byKey(const Key('inspector-export-searchable-button'));
    await tester.ensureVisible(exportSearchableBtn);
    await tester.tap(exportSearchableBtn);
    await tester.pumpAndSettle();
    expect(backend.lastSearchableDstPath, 'C:/tmp/out_searchable.pdf');
    expect(backend.lastPreserveOriginalScan, isFalse);

    final Finder exportPreserveScanBtn =
        find.byKey(const Key('inspector-export-preserve-scan-button'));
    await tester.ensureVisible(exportPreserveScanBtn);
    await tester.tap(exportPreserveScanBtn);
    await tester.pumpAndSettle();
    expect(backend.lastPreserveOriginalScan, isTrue);

    // Missing OCR model diagnostic surfaces cleanly when engine not ready.
    backend.ocrEngineReady = false;
    await tester.ensureVisible(ocrPageBtn);
    await tester.tap(ocrPageBtn);
    await tester.pumpAndSettle();
    expect(
      find.byKey(const Key('inspector-ocr-status-banner')),
      findsOneWidget,
    );
    expect(
      find.textContaining('No verified OCR model bundle installed in Models.'),
      findsOneWidget,
    );
    expect(tester.takeException(), isNull);
  });

  testWidgets(
      'DocumentViewerScreen Reconstruct & Diff inspects metrics, switches subviews, highlights overlays, and exports DOCX/PDF/MD/JSON (v2-4.1.1)',
      (WidgetTester tester) async {
    final _TestPdfViewerBackend backend = _TestPdfViewerBackend();
    tester.view.physicalSize = const Size(1280, 800);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.reset);

    await tester.pumpWidget(
      ProviderScope(
        key: const ValueKey<String>('viewer-reconstruct-scope'),
        overrides: [
          pdfViewerBackendProvider.overrideWithValue(backend),
          rgbaImageDecoderProvider.overrideWithValue(_testSyncImageDecoder),
          libraryWorkspaceDirOverrideProvider.overrideWithValue('C:/tmp/ws'),
          modelsDirOverrideProvider.overrideWithValue('C:/tmp/models'),
          filePickerServiceProvider.overrideWithValue(
            const _FakeFilePickerService(
              <SelectedDocumentFile>[],
              useSuggestedName: true,
            ),
          ),
        ],
        child: const MaterialApp(
          home: Scaffold(
            body: DocumentViewerScreen(
              filePath: 'C:/docs/annual_report.pdf',
              displayName: 'annual_report.pdf',
              docId: 'doc-reconstruct-1',
              workspaceDirPath: 'C:/tmp/ws',
            ),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    // Open Reconstruct & Diff panel -> auto-runs preview diff.
    await tester.tap(find.byKey(const Key('viewer-toggle-reconstruct-button')));
    await tester.pumpAndSettle();

    expect(backend.reconstructPreviewCalls, 1);
    expect(find.byKey(const Key('viewer-reconstruct-panel')), findsOneWidget);
    expect(find.byKey(const Key('reconstruct-metrics-summary')), findsOneWidget);
    expect(find.text('Gate Passed'), findsOneWidget);
    expect(find.text('PDF 96.2%'), findsOneWidget);
    expect(find.text('DOCX 95.8%'), findsOneWidget);
    expect(find.text('SSIM 0.941'), findsOneWidget);
    expect(find.text('Direct 4'), findsOneWidget);
    expect(find.text('OCR 1'), findsOneWidget);
    expect(find.text('Inferred 1'), findsOneWidget);
    expect(find.text('Tables 1'), findsOneWidget);
    expect(find.text('Uncertain 1'), findsOneWidget);

    // Clicking highlighted diff span jumps from Page 1 to Page 2 and shows canvas overlay.
    final Finder spanItem = find.byKey(const Key('reconstruct-span-item-2'));
    await tester.ensureVisible(spanItem);
    await tester.tap(spanItem);
    await tester.pumpAndSettle();
    expect(find.text('Page 2 / 3'), findsOneWidget);
    expect(find.byKey(const Key('viewer-diff-overlay-2')), findsOneWidget);

    // Switch subviews: Markdown and JSON.
    final Finder mdChip = find.byKey(const Key('reconstruct-subview-markdown'));
    await tester.ensureVisible(mdChip);
    await tester.tap(mdChip);
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('reconstruct-markdown-view')), findsOneWidget);
    expect(find.textContaining('# Reconstructed Heading'), findsOneWidget);

    final Finder jsonChip = find.byKey(const Key('reconstruct-subview-json'));
    await tester.ensureVisible(jsonChip);
    await tester.tap(jsonChip);
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('reconstruct-json-view')), findsOneWidget);
    expect(find.textContaining('docintel.reconstruct_diff.v1'), findsOneWidget);

    // Toggle Comments and OFL Fonts chips and refresh preview -> passed via options.
    final Finder commentsChip =
        find.byKey(const Key('reconstruct-toggle-comments'));
    await tester.ensureVisible(commentsChip);
    await tester.tap(commentsChip);
    await tester.pumpAndSettle();
    final Finder oflChip = find.byKey(const Key('reconstruct-toggle-ofl'));
    await tester.ensureVisible(oflChip);
    await tester.tap(oflChip);
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const Key('reconstruct-refresh-button')));
    await tester.pumpAndSettle();
    expect(backend.reconstructPreviewCalls, 2);
    expect(backend.lastReconstructOptions?.includeProvenanceComments, isFalse);
    expect(backend.lastReconstructOptions?.embedOflFonts, isFalse);

    // Export DOCX, Editable PDF, Markdown, Diff JSON via save-path picker.
    for (final (Key btnKey, FfiReconstructFormat fmt, String expectedSuffix)
        in <(Key, FfiReconstructFormat, String)>[
      (
        const Key('reconstruct-export-docx-btn'),
        FfiReconstructFormat.docx,
        'annual_report_reconstructed.docx',
      ),
      (
        const Key('reconstruct-export-pdf-btn'),
        FfiReconstructFormat.reconstructedPdf,
        'annual_report_editable.pdf',
      ),
      (
        const Key('reconstruct-export-md-btn'),
        FfiReconstructFormat.markdown,
        'annual_report_reconstructed.md',
      ),
      (
        const Key('reconstruct-export-html-btn'),
        FfiReconstructFormat.html,
        'annual_report_reconstructed.html',
      ),
      (
        const Key('reconstruct-export-json-btn'),
        FfiReconstructFormat.diffJson,
        'annual_report_diff.json',
      ),
      (
        const Key('reconstruct-export-csv-btn'),
        FfiReconstructFormat.csvTables,
        'annual_report_tables.csv',
      ),
      (
        const Key('reconstruct-export-tsv-btn'),
        FfiReconstructFormat.tsvTables,
        'annual_report_tables.tsv',
      ),
      (
        const Key('reconstruct-export-xlsx-btn'),
        FfiReconstructFormat.xlsxTables,
        'annual_report_tables.xlsx',
      ),
    ]) {
      final Finder btn = find.byKey(btnKey);
      await tester.ensureVisible(btn);
      await tester.tap(btn);
      await tester.pumpAndSettle();
      expect(
        backend.reconstructExportCalls,
        contains((fmt, 'C:/tmp/$expectedSuffix')),
      );
    }

    // Verify compact mobile layout (390x844) renders Reconstruct & Diff without overflow.
    tester.view.physicalSize = const Size(390, 844);
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('viewer-reconstruct-panel')), findsOneWidget);
    expect(tester.takeException(), isNull);
  });

  testWidgets(
      'DocumentViewerScreen Local AI & Split inspects category/summary/KVs/translation, jumps page citations, and splits PDF (v2-4.2.1)',
      (WidgetTester tester) async {
    final _TestPdfViewerBackend backend = _TestPdfViewerBackend();
    tester.view.physicalSize = const Size(1280, 800);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.reset);

    await tester.pumpWidget(
      ProviderScope(
        key: const ValueKey<String>('viewer-local-ai-scope'),
        overrides: [
          pdfViewerBackendProvider.overrideWithValue(backend),
          rgbaImageDecoderProvider.overrideWithValue(_testSyncImageDecoder),
          libraryWorkspaceDirOverrideProvider.overrideWithValue('C:/tmp/ws'),
          modelsDirOverrideProvider.overrideWithValue('C:/tmp/models'),
          filePickerServiceProvider.overrideWithValue(
            const _FakeFilePickerService(
              <SelectedDocumentFile>[],
              useSuggestedName: true,
            ),
          ),
        ],
        child: const MaterialApp(
          home: Scaffold(
            body: DocumentViewerScreen(
              filePath: 'C:/docs/vendor_invoice.pdf',
              displayName: 'vendor_invoice.pdf',
              docId: 'doc-ai-1',
              workspaceDirPath: 'C:/tmp/ws',
            ),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    await tester.tap(find.byKey(const Key('viewer-toggle-local-ai-button')));
    await tester.pumpAndSettle();

    expect(backend.analyzeLocalAiCalls, 1);
    expect(find.byKey(const Key('viewer-local-ai-panel')), findsOneWidget);
    expect(find.byKey(const Key('local-ai-category-card')), findsOneWidget);
    expect(find.textContaining('Invoice / Receipt (89%)'), findsOneWidget);
    expect(find.byKey(const Key('local-ai-summary-card')), findsOneWidget);
    expect(find.byKey(const Key('local-ai-kv-card')), findsOneWidget);
    expect(find.textContaining('2640.00 USD'), findsOneWidget);

    // Click grounded summary citation to jump from Page 1 to Page 2.
    final Finder citation = find.byKey(const Key('local-ai-summary-page-1'));
    await tester.ensureVisible(citation);
    await tester.tap(citation);
    await tester.pumpAndSettle();
    expect(find.text('Page 2 / 3'), findsOneWidget);

    // Select 5 sentences + ES->EN translation pair and re-analyze.
    await tester.ensureVisible(find.byKey(const Key('local-ai-sentences-5')));
    await tester.tap(find.byKey(const Key('local-ai-sentences-5')));
    await tester.pumpAndSettle();
    await tester.ensureVisible(find.byKey(const Key('local-ai-translate-es->en')));
    await tester.tap(find.byKey(const Key('local-ai-translate-es->en')));
    await tester.pumpAndSettle();
    await tester.ensureVisible(find.byKey(const Key('local-ai-analyze-action')));
    await tester.tap(find.byKey(const Key('local-ai-analyze-action')));
    await tester.pumpAndSettle();

    expect(backend.analyzeLocalAiCalls, 2);
    expect(backend.lastSummaryCount, 5);
    expect(backend.lastTranslatePair, ('es', 'en'));
    expect(find.byKey(const Key('local-ai-translation-card')), findsOneWidget);
    expect(find.textContaining('Total invoice and date.'), findsOneWidget);

    // Trigger Split PDF tool in panel.
    final Finder splitBtn = find.byKey(const Key('viewer-split-pdf-button'));
    await tester.ensureVisible(splitBtn);
    await tester.tap(splitBtn);
    await tester.pumpAndSettle();
    expect(backend.lastSplitPdfCall?.$2, 'vendor_invoice');
    expect(backend.lastSplitPdfCall?.$3, 2);

    // Compact mobile viewport check (390x844).
    tester.view.physicalSize = const Size(390, 844);
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('viewer-local-ai-panel')), findsOneWidget);
    expect(tester.takeException(), isNull);
  });

  testWidgets(
      'DocumentViewerScreen grouped single-row toolbar, editable page jump, Fit Width/Page & in-doc Find work cleanly (v2-5.1.1)',
      (WidgetTester tester) async {
    final _TestPdfViewerBackend backend = _TestPdfViewerBackend();
    tester.view.physicalSize = const Size(1280, 800);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.reset);

    await tester.pumpWidget(
      ProviderScope(
        key: const ValueKey<String>('viewer-ux-modern-scope'),
        overrides: [
          pdfViewerBackendProvider.overrideWithValue(backend),
          rgbaImageDecoderProvider.overrideWithValue(_testSyncImageDecoder),
        ],
        child: const MaterialApp(
          home: Scaffold(
            body: DocumentViewerScreen(
              filePath: 'C:/docs/annual_plan.pdf',
              displayName: 'annual_plan.pdf',
            ),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    // 1. Single-row grouped desktop toolbar at 1280px (`viewer-toolbar-single-row`).
    expect(find.byKey(const Key('viewer-toolbar-single-row')), findsOneWidget);
    final double navY = tester
        .getRect(find.byKey(const Key('viewer-prev-page-button')))
        .center
        .dy;
    final double zoomY = tester
        .getRect(find.byKey(const Key('viewer-fit-width-button')))
        .center
        .dy;
    final double panelsY = tester
        .getRect(find.byKey(const Key('viewer-toggle-find-button')))
        .center
        .dy;
    final double exportY =
        tester.getRect(find.byKey(const Key('viewer-export-button'))).center.dy;
    expect((navY - zoomY).abs(), lessThan(1.0));
    expect((navY - panelsY).abs(), lessThan(1.0));
    expect((navY - exportY).abs(), lessThan(1.0));

    // 2. Editable [Page]/N jump: tap indicator -> enter "3" -> submit -> Page 3 / 3.
    await tester.tap(find.byKey(const Key('viewer-page-indicator')));
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('viewer-page-jump-input')), findsOneWidget);
    await tester.enterText(
      find.byKey(const Key('viewer-page-jump-input')),
      '3',
    );
    await tester.testTextInput.receiveAction(TextInputAction.done);
    await tester.pumpAndSettle();
    expect(find.text('Page 3 / 3'), findsOneWidget);

    // 3. Fit Width computes >100% zoom cleanly, Fit Page restores 100%.
    await tester.tap(find.byKey(const Key('viewer-fit-width-button')));
    await tester.pumpAndSettle();
    expect(find.text('100%'), findsNothing);
    await tester.tap(find.byKey(const Key('viewer-fit-page-button')));
    await tester.pumpAndSettle();
    expect(find.text('100%'), findsOneWidget);

    // 4. Ctrl+F opens in-doc Find bar, jumps across page hits, and Esc closes cleanly.
    await tester.sendKeyDownEvent(LogicalKeyboardKey.controlLeft);
    await tester.sendKeyEvent(LogicalKeyboardKey.keyF);
    await tester.sendKeyUpEvent(LogicalKeyboardKey.controlLeft);
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('viewer-find-bar')), findsOneWidget);

    await tester.enterText(
      find.byKey(const Key('viewer-find-input')),
      'quarterly',
    );
    await tester.testTextInput.receiveAction(TextInputAction.done);
    await tester.pumpAndSettle();
    expect(backend.searchQueries, <String>['quarterly']);
    expect(find.text('1 / 2 page(s)'), findsOneWidget);
    expect(find.text('Page 2 / 3'), findsOneWidget);

    await tester.tap(find.byKey(const Key('viewer-find-next-button')));
    await tester.pumpAndSettle();
    expect(find.text('2 / 2 page(s)'), findsOneWidget);
    expect(find.text('Page 3 / 3'), findsOneWidget);

    await tester.tap(find.byKey(const Key('viewer-find-close-button')));
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('viewer-find-bar')), findsNothing);
    expect(tester.takeException(), isNull);
  });

  testWidgets(
      'DocumentViewerScreen Redact Brush stages regions, supports removal/cancel, and burns permanently on confirm (v1.1-2.1.1)',
      (WidgetTester tester) async {
    final _TestPdfViewerBackend backend = _TestPdfViewerBackend();
    tester.view.physicalSize = const Size(1280, 820);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.reset);

    await tester.pumpWidget(
      ProviderScope(
        key: const ValueKey<String>('viewer-redact-scope'),
        overrides: [
          pdfViewerBackendProvider.overrideWithValue(backend),
          rgbaImageDecoderProvider.overrideWithValue(_testSyncImageDecoder),
        ],
        child: const MaterialApp(
          home: Scaffold(
            body: DocumentViewerScreen(
              filePath: 'C:/docs/pii_contract.pdf',
              displayName: 'pii_contract.pdf',
            ),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    await tester.tap(find.byKey(const Key('viewer-toggle-annotations-button')));
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('viewer-tool-redact')), findsOneWidget);

    await tester.tap(find.byKey(const Key('viewer-tool-redact')));
    await tester.pumpAndSettle();
    expect(find.text('Permanent Redaction (0 staged)'), findsOneWidget);

    // Stage 2 redaction boxes via canvas drag.
    await tester.drag(
      find.byKey(const Key('viewer-annotation-gesture-layer')),
      const Offset(110, 45),
    );
    await tester.pumpAndSettle();
    await tester.dragFrom(
      tester.getTopLeft(find.byKey(const Key('viewer-annotation-gesture-layer'))) +
          const Offset(80, 120),
      const Offset(100, 40),
    );
    await tester.pumpAndSettle();

    expect(find.text('Permanent Redaction (2 staged)'), findsOneWidget);
    expect(find.byKey(const Key('viewer-staged-redaction-box-0')), findsOneWidget);
    expect(find.byKey(const Key('viewer-staged-redaction-box-1')), findsOneWidget);

    // Remove the 2nd staged redaction cleanly.
    await tester.tap(find.byKey(const Key('viewer-remove-redaction-1')));
    await tester.pumpAndSettle();
    expect(find.text('Permanent Redaction (1 staged)'), findsOneWidget);
    expect(find.byKey(const Key('viewer-staged-redaction-box-1')), findsNothing);

    // Cancel confirmation preserves staged region and makes zero backend calls.
    await tester.tap(find.byKey(const Key('viewer-apply-redactions-button')));
    await tester.pumpAndSettle();
    expect(find.text('Apply Permanent Redaction?'), findsOneWidget);
    await tester.tap(find.byKey(const Key('viewer-confirm-redact-cancel-button')));
    await tester.pumpAndSettle();
    expect(backend.lastRedactionCall, isNull);
    expect(find.text('Permanent Redaction (1 staged)'), findsOneWidget);

    // Confirm Burn Permanently executes applyPdfRedactions and clears staged overlay.
    await tester.tap(find.byKey(const Key('viewer-apply-redactions-button')));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const Key('viewer-confirm-redact-inplace-button')));
    await tester.pumpAndSettle();

    expect(backend.lastRedactionCall, isNotNull);
    expect(backend.lastRedactionCall!.$1, 'C:/docs/pii_contract.pdf');
    expect(backend.lastRedactionCall!.$2, 'C:/docs/pii_contract.pdf');
    expect(backend.lastRedactionCall!.$3, hasLength(1));
    expect(backend.lastRedactionCall!.$3.first.pageIndex, 0);
    expect(find.byKey(const Key('viewer-staged-redaction-box-0')), findsNothing);
    expect(find.byKey(const Key('viewer-redaction-status')), findsOneWidget);
    expect(tester.takeException(), isNull);
  });

  testWidgets(
      'DocumentViewerScreen Local AI panel exposes Structured Table CSV and XLSX exports cleanly (v1.1-2.2.1)',
      (WidgetTester tester) async {
    final _TestPdfViewerBackend backend = _TestPdfViewerBackend();
    tester.view.physicalSize = const Size(1280, 800);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.reset);

    await tester.pumpWidget(
      ProviderScope(
        key: const ValueKey<String>('viewer-local-ai-table-export-scope'),
        overrides: [
          pdfViewerBackendProvider.overrideWithValue(backend),
          rgbaImageDecoderProvider.overrideWithValue(_testSyncImageDecoder),
          libraryWorkspaceDirOverrideProvider.overrideWithValue('C:/tmp/ws'),
          modelsDirOverrideProvider.overrideWithValue('C:/tmp/models'),
          filePickerServiceProvider.overrideWithValue(
            const _FakeFilePickerService(
              <SelectedDocumentFile>[],
              useSuggestedName: true,
            ),
          ),
        ],
        child: const MaterialApp(
          home: Scaffold(
            body: DocumentViewerScreen(
              filePath: 'C:/docs/annual_ledger.pdf',
              displayName: 'annual_ledger.pdf',
              docId: 'doc-ledger-1',
              workspaceDirPath: 'C:/tmp/ws',
            ),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    await tester.tap(find.byKey(const Key('viewer-toggle-local-ai-button')));
    await tester.pumpAndSettle();

    expect(find.byKey(const Key('local-ai-table-export-card')), findsOneWidget);

    final Finder csvBtn = find.byKey(const Key('local-ai-export-csv-btn'));
    await tester.ensureVisible(csvBtn);
    await tester.tap(csvBtn);
    await tester.pumpAndSettle();
    expect(
      backend.reconstructExportCalls,
      contains((FfiReconstructFormat.csvTables, 'C:/tmp/annual_ledger_tables.csv')),
    );

    final Finder xlsxBtn = find.byKey(const Key('local-ai-export-xlsx-btn'));
    await tester.ensureVisible(xlsxBtn);
    await tester.tap(xlsxBtn);
    await tester.pumpAndSettle();
    expect(
      backend.reconstructExportCalls,
      contains((FfiReconstructFormat.xlsxTables, 'C:/tmp/annual_ledger_tables.xlsx')),
    );
    expect(tester.takeException(), isNull);
  });

  testWidgets(
      'DocumentViewerScreen unified right icon-rail drawer switches panels, syncs hover across canvas/markdown, and renders Split Diff Canvas cleanly (v1.1-3.2.1)',
      (WidgetTester tester) async {
    final _TestPdfViewerBackend backend = _TestPdfViewerBackend();
    tester.view.physicalSize = const Size(1280, 820);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.reset);

    await tester.pumpWidget(
      ProviderScope(
        key: const ValueKey<String>('viewer-unified-drawer-split-scope'),
        overrides: [
          pdfViewerBackendProvider.overrideWithValue(backend),
          rgbaImageDecoderProvider.overrideWithValue(_testSyncImageDecoder),
          libraryWorkspaceDirOverrideProvider.overrideWithValue('C:/tmp/ws'),
          modelsDirOverrideProvider.overrideWithValue('C:/tmp/models'),
        ],
        child: const MaterialApp(
          home: Scaffold(
            body: DocumentViewerScreen(
              filePath: 'C:/docs/annual_report.pdf',
              displayName: 'annual_report.pdf',
              docId: 'doc-split-diff-1',
              workspaceDirPath: 'C:/tmp/ws',
            ),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    // 1. Unified right-edge icon rail renders cleanly on desktop.
    expect(find.byKey(const Key('viewer-right-icon-rail')), findsOneWidget);
    expect(find.byKey(const Key('viewer-rail-tab-inspector')), findsOneWidget);
    expect(find.byKey(const Key('viewer-rail-tab-reconstruct')), findsOneWidget);
    expect(find.byKey(const Key('viewer-rail-tab-local-ai')), findsOneWidget);
    expect(find.byKey(const Key('viewer-rail-tab-annotations')), findsOneWidget);
    expect(find.byKey(const Key('viewer-rail-tab-outline')), findsOneWidget);

    // 2. Tap Inspector tab -> Reconstruct & Diff tab -> auto-runs preview diff.
    await tester.tap(find.byKey(const Key('viewer-rail-tab-inspector')));
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('viewer-inspector-panel')), findsOneWidget);

    await tester.tap(find.byKey(const Key('viewer-rail-tab-reconstruct')));
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('viewer-reconstruct-panel')), findsOneWidget);

    // Move to Page 2 where the sample highlighted span (pageIndex: 1, readingOrder: 2) resides.
    await tester.tap(find.byKey(const Key('viewer-next-page-button')));
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('viewer-diff-overlay-2')), findsOneWidget);

    // 3. Mouse hover on span #2 inside Reconstruct list emphasizes overlay #2 on original canvas.
    final Container overlayBeforeHover = tester.widget<Container>(
      find.byKey(const Key('viewer-diff-overlay-2')),
    );
    final BorderSide sideBefore =
        (overlayBeforeHover.decoration! as BoxDecoration).border!.top;
    expect(sideBefore.width, equals(1.5));

    final TestGesture mouse = await tester.createGesture(
      kind: ui.PointerDeviceKind.mouse,
    );
    await mouse.addPointer(location: Offset.zero);
    addTearDown(mouse.removePointer);
    final Finder span2Item = find.byKey(const Key('reconstruct-span-item-2'));
    await tester.ensureVisible(span2Item);
    await mouse.moveTo(tester.getCenter(span2Item));
    await tester.pumpAndSettle();

    final Container overlayAfterHover = tester.widget<Container>(
      find.byKey(const Key('viewer-diff-overlay-2')),
    );
    final BorderSide sideAfter =
        (overlayAfterHover.decoration! as BoxDecoration).border!.top;
    expect(sideAfter.width, equals(2.5));

    // Switch to Markdown subview -> synced span chip visible cleanly.
    final Finder mdChip = find.byKey(const Key('reconstruct-subview-markdown'));
    await tester.ensureVisible(mdChip);
    await tester.tap(mdChip);
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('reconstruct-md-sync-span-2')), findsOneWidget);

    // 4. Activate Split Diff Canvas -> renders SynchronizedComparisonView + mode switches + close.
    final Finder splitToggle =
        find.byKey(const Key('reconstruct-split-diff-toggle'));
    await tester.ensureVisible(splitToggle);
    await tester.tap(splitToggle);
    await tester.pumpAndSettle();

    expect(find.byKey(const Key('viewer-split-diff-canvas')), findsOneWidget);
    expect(find.byKey(const Key('comparison-viewer-before')), findsOneWidget);
    expect(find.byKey(const Key('comparison-viewer-after')), findsOneWidget);
    expect(find.byKey(const Key('split-diff-span-chip-2')), findsOneWidget);

    await tester.tap(find.byKey(const Key('split-diff-mode-split')));
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('comparison-split-viewer')), findsOneWidget);

    await tester.tap(find.byKey(const Key('split-diff-mode-side-by-side')));
    await tester.pumpAndSettle();

    // 5. Compact mobile viewport (390x844) shows compact drawer tab strip + split diff without overflow.
    tester.view.physicalSize = const Size(390, 844);
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('viewer-compact-drawer-strip')), findsOneWidget);
    expect(find.byKey(const Key('viewer-split-diff-canvas')), findsOneWidget);

    await tester.tap(find.byKey(const Key('viewer-close-split-diff-btn')));
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('viewer-split-diff-canvas')), findsNothing);
    expect(find.byKey(const Key('viewer-interactive-canvas')), findsOneWidget);
    expect(tester.takeException(), isNull);
  });

  testWidgets(
      'DocumentViewerScreen Warm Paper Sepia toolbar toggle applies optical sepia paper tint and updates settings (v1.1-3.3.1)',
      (WidgetTester tester) async {
    final _TestPdfViewerBackend backend = _TestPdfViewerBackend();
    tester.view.physicalSize = const Size(1280, 820);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.reset);

    await tester.pumpWidget(
      ProviderScope(
        key: const ValueKey<String>('viewer-sepia-reader-scope'),
        overrides: [
          pdfViewerBackendProvider.overrideWithValue(backend),
          rgbaImageDecoderProvider.overrideWithValue(_testSyncImageDecoder),
          libraryWorkspaceDirOverrideProvider.overrideWithValue('C:/tmp/ws'),
          modelsDirOverrideProvider.overrideWithValue('C:/tmp/models'),
        ],
        child: const MaterialApp(
          home: Scaffold(
            body: DocumentViewerScreen(
              filePath: 'C:/docs/annual_report.pdf',
              displayName: 'annual_report.pdf',
              docId: 'doc-sepia-reader-1',
              workspaceDirPath: 'C:/tmp/ws',
            ),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    expect(find.byKey(const Key('viewer-reader-sepia-toggle')), findsOneWidget);
    expect(find.byKey(const Key('viewer-page-paper-sepia-filter')), findsNothing);
    final Container paperBefore =
        tester.widget<Container>(find.byKey(const Key('viewer-page-paper')));
    expect((paperBefore.decoration! as BoxDecoration).color, Colors.white);

    final Finder sepiaBtn = find.byKey(const Key('viewer-reader-sepia-toggle'));
    await tester.ensureVisible(sepiaBtn);
    await tester.tap(sepiaBtn);
    await tester.pumpAndSettle();

    expect(
      find.byKey(const Key('viewer-page-paper-sepia-filter')),
      findsOneWidget,
    );
    final Container paperAfter =
        tester.widget<Container>(find.byKey(const Key('viewer-page-paper')));
    expect(
      (paperAfter.decoration! as BoxDecoration).color,
      const Color(0xFFFAF3E4),
    );
    expect(tester.takeException(), isNull);
  });

  testWidgets(
      'DocumentViewerScreen supports OCR Selected Pages and View Extracted Text dialog (v1.2-3.3.1)',
      (WidgetTester tester) async {
    tester.view.physicalSize = const Size(1280, 900);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);

    final _TestPdfViewerBackend backend = _TestPdfViewerBackend();
    await tester.pumpWidget(
      ProviderScope(
        key: const ValueKey<String>('viewer-ocr-selected-scope'),
        overrides: [
          pdfViewerBackendProvider.overrideWithValue(backend),
          rgbaImageDecoderProvider.overrideWithValue(_testSyncImageDecoder),
          libraryWorkspaceDirOverrideProvider.overrideWithValue('C:/tmp/ws'),
          modelsDirOverrideProvider.overrideWithValue('C:/tmp/models'),
          filePickerServiceProvider.overrideWithValue(
            const _FakeFilePickerService(
              <SelectedDocumentFile>[],
              savePath: 'C:/tmp/selected_out.pdf',
            ),
          ),
        ],
        child: const MaterialApp(
          home: Scaffold(
            body: DocumentViewerScreen(
              filePath: 'C:/docs/annual_report.pdf',
              displayName: 'annual_report.pdf',
              docId: 'doc-ocr-selected-1',
              workspaceDirPath: 'C:/tmp/ws',
            ),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    // Open OCR menu -> OCR Selected Pages -> enter "1, 2" -> confirm -> exports searchable PDF.
    await tester.tap(find.byKey(const Key('viewer-ocr-menu-button')));
    await tester.pumpAndSettle();
    expect(
      find.byKey(const Key('viewer-ocr-selected-menuitem')),
      findsOneWidget,
    );
    expect(
      find.byKey(const Key('viewer-view-extracted-text-menuitem')),
      findsOneWidget,
    );
    await tester.tap(find.byKey(const Key('viewer-ocr-selected-menuitem')));
    await tester.pumpAndSettle();
    await tester.enterText(
      find.byKey(const Key('viewer-ocr-selected-pages-input')),
      '1, 2',
    );
    await tester.tap(find.byKey(const Key('viewer-ocr-selected-pages-confirm')));
    await tester.pumpAndSettle();
    expect(backend.lastSearchableDstPath, 'C:/tmp/selected_out.pdf');
    expect(backend.lastPdfOcrMode, 'selected');
    expect(backend.lastPdfOcrSelectedPages, <int>[0, 1]);

    // Open View Extracted Text from OCR menu.
    await tester.tap(find.byKey(const Key('viewer-ocr-menu-button')));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const Key('viewer-view-extracted-text-menuitem')));
    await tester.pumpAndSettle();
    expect(find.textContaining('Extracted Text — Page 1'), findsOneWidget);
    await tester.tap(find.text('Close'));
    await tester.pumpAndSettle();
    expect(tester.takeException(), isNull);
  });

  test(
      'DocumentViewerController routes image searchable PDF via PdfViewerBackend, clears isRunningOcr on mid-OCR page switch, and rasterizes exported reconstructed PDF (v1.2.1-1.1.1)',
      () async {
    final _TestPdfViewerBackend backend = _TestPdfViewerBackend();
    final Directory tempDir = Directory.systemTemp.createTempSync('docintel_v121_');
    addTearDown(() {
      if (tempDir.existsSync()) {
        tempDir.deleteSync(recursive: true);
      }
    });
    final File fakeImg = File('${tempDir.path}/scan.png')
      ..writeAsBytesSync(<int>[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A]);
    final File reconPdf = File('${tempDir.path}/reconstructed.pdf')
      ..writeAsStringSync('%PDF-1.4\n%%EOF\n');

    final ProviderContainer container = ProviderContainer(
      overrides: [
        pdfViewerBackendProvider.overrideWithValue(backend),
        rgbaImageDecoderProvider.overrideWithValue(_testSyncImageDecoder),
        encodedImageFileDecoderProvider.overrideWithValue(
          (String path) async => _testSyncImageDecoder(
            Uint8List.fromList(List<int>.filled(4 * 4 * 4, 200)),
            4,
            4,
          ),
        ),
      ],
    );
    addTearDown(container.dispose);

    final DocumentViewerController ctrl =
        container.read(documentViewerProvider.notifier);

    // 1. Image document searchable PDF export routes through PdfViewerBackend (no direct FFI provider).
    await ctrl.openDocument(
      path: fakeImg.path,
      displayName: 'scan.png',
      mimeType: 'image/png',
    );
    final FfiSearchablePdfExportResult? imgExport =
        await ctrl.exportAsSearchablePdf(
      dstPath: '${tempDir.path}/scan_searchable.pdf',
      modelsDir: tempDir.path,
    );
    expect(imgExport, isNotNull);
    expect(backend.lastImageOcrInputs, <String>[fakeImg.path]);

    // 2. Switching pages mid-OCR clears isRunningOcr so OCR controls never stick disabled.
    await ctrl.openDocument(
      path: '${tempDir.path}/source.pdf',
      displayName: 'source.pdf',
    );
    backend.ocrPageGate = Completer<void>();
    final Future<FfiOcrPageResult?> pendingOcr =
        ctrl.runOcrCurrentPage(modelsDir: tempDir.path);
    await Future<void>.delayed(Duration.zero);
    expect(container.read(documentViewerProvider).isRunningOcr, isTrue);
    await ctrl.goToPage(1);
    backend.ocrPageGate!.complete();
    final FfiOcrPageResult? staleRes = await pendingOcr;
    expect(staleRes, isNull);
    expect(container.read(documentViewerProvider).isRunningOcr, isFalse);

    // 3. Toggling Split Diff materializes real reconstructed PDF when available & cleans up temp files on dispose,
    //    and explicit Export Editable PDF switches Split Diff to the user-saved artifact.
    await ctrl.runReconstructionPreview(modelsDir: tempDir.path);
    await ctrl.toggleSplitDiffCanvas(enabled: true);
    expect(
      backend.reconstructExportCalls.any(
        ((FfiReconstructFormat, String) call) =>
            call.$1 == FfiReconstructFormat.reconstructedPdf,
      ),
      isTrue,
    );
    backend.openedPaths.clear();
    await ctrl.exportReconstructedArtifact(
      dstPath: reconPdf.path,
      format: FfiReconstructFormat.reconstructedPdf,
      modelsDir: tempDir.path,
    );
    expect(backend.openedPaths, contains(reconPdf.path));
    expect(
      container.read(documentViewerProvider).splitDiffAfterImage,
      isNotNull,
    );
  });

  testWidgets(
      'DocumentViewerScreen compact inspector preset dropdown updates active ProcessingProfile cleanly without overflow (4.1.2)',
      (WidgetTester tester) async {
    final _TestPdfViewerBackend backend = _TestPdfViewerBackend();
    tester.view.physicalSize = const Size(1280, 900);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.reset);

    await tester.pumpWidget(
      ProviderScope(
        key: const ValueKey<String>('viewer-profile-preset-test'),
        overrides: [
          pdfViewerBackendProvider.overrideWithValue(backend),
          rgbaImageDecoderProvider.overrideWithValue(_testSyncImageDecoder),
        ],
        child: const MaterialApp(
          home: Scaffold(
            body: DocumentViewerScreen(
              filePath: 'C:/docs/profile_viewer.pdf',
              displayName: 'profile_viewer.pdf',
              docId: 'doc-prof-1',
            ),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    await tester.tap(find.byKey(const Key('viewer-toggle-inspector-button')));
    await tester.pumpAndSettle();

    final Finder compactDropdown =
        find.byKey(const Key('processing-profile-compact-dropdown'));
    await tester.ensureVisible(compactDropdown);
    expect(compactDropdown, findsOneWidget);

    await tester.tap(compactDropdown);
    await tester.pumpAndSettle();
    await tester.tap(find.text('Archival High-Accuracy').last);
    await tester.pumpAndSettle();

    expect(find.text('Archival High-Accuracy'), findsWidgets);
    expect(tester.takeException(), isNull);
  });

  testWidgets(
      'DocumentViewerScreen keeps page centered at 400% zoom, retains tiles during pending tile reload, and updates Inspector metrics live after OCR (5.1.3)',
      (WidgetTester tester) async {
    final Completer<void> tileGate = Completer<void>();
    final _TestPdfViewerBackend backend = _TestPdfViewerBackend()
      ..ocrEngineReady = true
      ..simulateScannedPendingOcr = true
      ..highResTileGate = tileGate
      ..ocrBlocksOverride = <FfiOcrBlock>[
        const FfiOcrBlock(
          blockId: 'blk_0',
          kind: 'Heading',
          text: 'Introduction and Overview',
          bbox: FfiNormalizedBox(x0: 0.10, y0: 0.12, x1: 0.80, y1: 0.18),
          confidence: 0.97,
          readingOrder: 0,
          columnIndex: 0,
          words: <FfiOcrWord>[],
        ),
        const FfiOcrBlock(
          blockId: 'blk_1',
          kind: 'Text',
          text: 'Recovered Invoice Total USD 420.00',
          bbox: FfiNormalizedBox(x0: 0.10, y0: 0.24, x1: 0.90, y1: 0.34),
          confidence: 0.95,
          readingOrder: 1,
          columnIndex: 0,
          words: <FfiOcrWord>[],
        ),
      ];
    tester.view.physicalSize = const Size(1280, 900);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.reset);

    late ProviderContainer containerRef;
    await tester.pumpWidget(
      ProviderScope(
        key: const ValueKey<String>('viewer-def004-regression'),
        overrides: [
          pdfViewerBackendProvider.overrideWithValue(backend),
          rgbaImageDecoderProvider.overrideWithValue(_testSyncImageDecoder),
          libraryWorkspaceDirOverrideProvider.overrideWithValue('C:/tmp/ws'),
          modelsDirOverrideProvider.overrideWithValue('C:/tmp/models'),
        ],
        child: MaterialApp(
          home: Scaffold(
            body: Consumer(
              builder: (BuildContext context, WidgetRef ref, _) {
                containerRef = ProviderScope.containerOf(context);
                return const DocumentViewerScreen(
                  filePath: 'C:/docs/book_p2.pdf',
                  displayName: 'book_p2.pdf',
                  docId: 'doc-p2-1',
                  workspaceDirPath: 'C:/tmp/ws',
                );
              },
            ),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    // 1. Open Inspector and confirm stale un-OCR'd metrics initially show Mean 100% / Direct 1.
    await tester.tap(find.byKey(const Key('viewer-toggle-inspector-button')));
    await tester.pumpAndSettle();
    expect(find.text('Mean 100%'), findsOneWidget);
    expect(find.text('Direct 1'), findsOneWidget);

    // 2. Run OCR Page -> Inspector metrics must update live to Mean 93%, Direct 0, OCR 2, Uncertain 0.
    final Finder ocrPageBtn = find.byKey(const Key('inspector-ocr-page-button'));
    await tester.ensureVisible(ocrPageBtn);
    await tester.tap(ocrPageBtn);
    await tester.pumpAndSettle();

    expect(find.text('Mean 93%'), findsOneWidget);
    expect(find.text('Direct 0'), findsOneWidget);
    expect(find.text('OCR 2'), findsOneWidget);
    expect(find.text('Uncertain 0'), findsOneWidget);
    expect(find.text('Mean 100%'), findsNothing);

    // Switch back to Original Scan so tile retention across 1.75x -> 400% zoom can be verified.
    await tester.tap(find.byKey(const Key('viewer-canvas-mode-original')));
    await tester.pumpAndSettle();

    // 3. Cross 1.75x threshold while 300 DPI tiles are blocked: existing tiles must remain visible (never cleared to blank).
    final Finder zoomInBtn = find.byKey(const Key('viewer-zoom-in-button'));
    await tester.tap(zoomInBtn); // 125%
    await tester.pump();
    await tester.tap(zoomInBtn); // 150%
    await tester.pump();
    await tester.tap(zoomInBtn); // 175% -> starts 300 DPI gated reload
    await tester.pump();

    final DocumentViewerState midReload = containerRef.read(documentViewerProvider);
    expect(midReload.isRenderingPage, isTrue);
    expect(midReload.previewImage, isNotNull);
    expect(midReload.renderedTiles, isNotEmpty);

    // Continue tapping up to 400% zoom and complete delayed high-res tile load.
    for (int i = 0; i < 9; i++) {
      await tester.tap(zoomInBtn);
      await tester.pump();
    }
    tileGate.complete();
    await tester.pumpAndSettle();

    expect(find.text('400%'), findsOneWidget);
    final Rect viewportRect =
        tester.getRect(find.byKey(const Key('viewer-interactive-canvas')));
    final Rect paperRect =
        tester.getRect(find.byKey(const Key('viewer-page-paper')));
    // Paper center must remain inside viewport bounds at 400% (never tossed off-screen into dark void).
    expect(paperRect.overlaps(viewportRect), isTrue);
    expect(viewportRect.contains(viewportRect.center), isTrue);
    expect(paperRect.contains(viewportRect.center), isTrue);
    expect(tester.takeException(), isNull);
  });

  testWidgets(
      'DocumentViewerScreen 3-mode viewer (Original/Enhanced/Clean), 3 Tr selectable words, inactive bitmap disposal on page switch, and Enhanced 3 Tr PDF export (13.2.1)',
      (WidgetTester tester) async {
    final _TestPdfViewerBackend backend = _TestPdfViewerBackend()
      ..ocrEngineReady = true
      ..simulateScannedPendingOcr = true;
    final _FakeFilePickerService fakePicker = _FakeFilePickerService(
      const <SelectedDocumentFile>[],
      savePath: 'C:/tmp/out_enhanced_p1.pdf',
    );
    tester.view.physicalSize = const Size(1440, 960);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.reset);

    late WidgetRef containerRef;
    await tester.pumpWidget(
      ProviderScope(
        key: const ValueKey<String>('viewer-stage-13-2-1-modes'),
        overrides: [
          pdfViewerBackendProvider.overrideWithValue(backend),
          filePickerServiceProvider.overrideWithValue(fakePicker),
          rgbaImageDecoderProvider.overrideWithValue(_testSyncImageDecoder),
          libraryWorkspaceDirOverrideProvider.overrideWithValue('C:/tmp/ws'),
          modelsDirOverrideProvider.overrideWithValue('C:/tmp/models'),
        ],
        child: Consumer(
          builder: (BuildContext context, WidgetRef ref, Widget? _) {
            containerRef = ref;
            return const MaterialApp(
              home: Scaffold(
                body: DocumentViewerScreen(
                  filePath: 'C:/docs/scanned_3mode.pdf',
                  displayName: 'scanned_3mode.pdf',
                  docId: 'doc-3mode-1',
                  workspaceDirPath: 'C:/tmp/ws',
                ),
              ),
            );
          },
        ),
      ),
    );
    await tester.pumpAndSettle();

    // All 3 viewer mode chips visible immediately on page 1.
    expect(find.byKey(const Key('viewer-canvas-mode-original')), findsOneWidget);
    expect(find.byKey(const Key('viewer-canvas-mode-enhanced')), findsOneWidget);
    expect(find.byKey(const Key('viewer-canvas-mode-clean')), findsOneWidget);

    // Switch to Enhanced Scan -> renders Stream A white raster + 3 Tr selectable word overlay.
    await tester.tap(find.byKey(const Key('viewer-canvas-mode-enhanced')));
    await tester.pumpAndSettle();
    expect(backend.enhancedRenderCalls, 1);
    expect(
      find.byKey(const Key('viewer-enhanced-scan-page-image')),
      findsOneWidget,
    );
    expect(
      find.byKey(const Key('viewer-enhanced-3tr-text-layer')),
      findsOneWidget,
    );
    expect(find.text('EnhancedWordAlpha'), findsOneWidget);
    expect(find.text('EnhancedWordBeta'), findsOneWidget);
    expect(
      find.text('Enhanced #FFFFFF Scan · Deskewed Stream A (3 Tr)'),
      findsOneWidget,
    );

    // Switch to Clean Digital -> renders Clean Digital view; also test page transition cleanup.
    await tester.tap(find.byKey(const Key('viewer-canvas-mode-clean')));
    await tester.pumpAndSettle();
    expect(
      find.byKey(const Key('viewer-clean-digital-page-image')),
      findsOneWidget,
    );
    expect(
      find.byKey(const Key('viewer-enhanced-scan-page-image')),
      findsNothing,
    );

    final DocumentViewerState beforePageChange =
        containerRef.read(documentViewerProvider);
    expect(beforePageChange.enhancedScanPageImage, isNotNull);
    expect(beforePageChange.cleanDigitalPageImage, isNotNull);

    // Page navigation while in Clean Digital releases the inactive Enhanced Scan bitmap
    // immediately and re-renders page 2 cleanly without blackout.
    await tester.tap(find.byKey(const Key('viewer-next-page-button')));
    await tester.pumpAndSettle();
    final DocumentViewerState afterPageChange =
        containerRef.read(documentViewerProvider);
    expect(afterPageChange.currentPageIndex, 1);
    expect(afterPageChange.previewImage, isNotNull);
    expect(afterPageChange.enhancedScanPageImage, isNull);
    expect(afterPageChange.cleanDigitalPageImage, isNotNull);
    expect(afterPageChange.cleanDigitalPageIndex, 1);

    // Export Enhanced 3 Tr PDF from Processing Inspector.
    await tester.tap(find.byKey(const Key('viewer-toggle-inspector-button')));
    await tester.pumpAndSettle();
    final Finder exportEnhBtn =
        find.byKey(const Key('inspector-export-enhanced-button'));
    await tester.ensureVisible(exportEnhBtn);
    await tester.tap(exportEnhBtn);
    await tester.pumpAndSettle();
    expect(backend.lastEnhancedDstPdfPath, 'C:/tmp/out_enhanced_p1.pdf');
    expect(backend.lastEnhancedRunOcrIfMissing, isTrue);
    expect(tester.takeException(), isNull);
  });

  testWidgets(
      'DocumentViewerScreen diagnostic overlays (OCR lines, layout, figures, tables, HUD) project accurately (<2px) across canvas modes (13.2.1)',
      (WidgetTester tester) async {
    final _TestPdfViewerBackend backend = _TestPdfViewerBackend();
    tester.view.physicalSize = const Size(1440, 960);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.reset);

    await tester.pumpWidget(
      ProviderScope(
        key: const ValueKey<String>('viewer-stage-13-2-1-diagnostics'),
        overrides: [
          pdfViewerBackendProvider.overrideWithValue(backend),
          rgbaImageDecoderProvider.overrideWithValue(_testSyncImageDecoder),
          libraryWorkspaceDirOverrideProvider.overrideWithValue('C:/tmp/ws'),
          modelsDirOverrideProvider.overrideWithValue('C:/tmp/models'),
        ],
        child: const MaterialApp(
          home: Scaffold(
            body: DocumentViewerScreen(
              filePath: 'C:/docs/diag_test.pdf',
              displayName: 'diag_test.pdf',
              docId: 'doc-diag-1',
            ),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    await tester.tap(find.byKey(const Key('viewer-toggle-inspector-button')));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const Key('inspector-tab-blocks')));
    await tester.pumpAndSettle();

    for (final Key toggleKey in <Key>[
      const Key('inspector-diag-ocr-lines-toggle'),
      const Key('inspector-diag-layout-toggle'),
      const Key('inspector-diag-figures-toggle'),
      const Key('inspector-diag-tables-toggle'),
      const Key('inspector-diag-transform-toggle'),
    ]) {
      final Finder sw = find.byKey(toggleKey);
      await tester.ensureVisible(sw);
      await tester.tap(sw);
      await tester.pumpAndSettle();
    }

    expect(backend.diagInspectCalls, greaterThanOrEqualTo(1));
    expect(find.byKey(const Key('viewer-diag-transform-hud')), findsOneWidget);
    expect(find.textContaining('Rot 0° · Deskew -0.85° · RT err 0.42px'), findsOneWidget);

    final Finder ocrBox = find.byKey(const Key('viewer-diag-overlay-ocr_line-0'));
    final Finder layoutBox =
        find.byKey(const Key('viewer-diag-overlay-layout_block-1'));
    final Finder figureBox = find.byKey(const Key('viewer-diag-overlay-figure-2'));
    final Finder tableBox = find.byKey(const Key('viewer-diag-overlay-table-3'));
    expect(ocrBox, findsOneWidget);
    expect(layoutBox, findsOneWidget);
    expect(figureBox, findsOneWidget);
    expect(tableBox, findsOneWidget);

    final Rect paperOrig =
        tester.getRect(find.byKey(const Key('viewer-page-paper')));
    final Rect figureOrig = tester.getRect(figureBox);
    // In Original Scan (identity to source), x0=0.14 -> left offset ~ 0.14 * paperWidth.
    final double expectedOrigLeftPx = paperOrig.left + 0.14 * paperOrig.width;
    expect((figureOrig.left - expectedOrigLeftPx).abs(), lessThan(2.0));

    // Switch to Enhanced Scan -> projective matrix maps crop x0=0.05..0.95 to 0..1:
    // (0.14 - 0.05) / 0.90 = 0.10 -> verify on-screen pixel error < 2.0 px!
    await tester.tap(find.byKey(const Key('viewer-canvas-mode-enhanced')));
    await tester.pumpAndSettle();

    final Rect paperEnh =
        tester.getRect(find.byKey(const Key('viewer-page-paper')));
    final Rect figureEnh = tester.getRect(figureBox);
    final double expectedEnhLeftPx = paperEnh.left + 0.10 * paperEnh.width;
    expect((figureEnh.left - expectedEnhLeftPx).abs(), lessThan(2.0));

    // Switch back to Original Scan & disable HUD toggle cleanly.
    await tester.tap(find.byKey(const Key('viewer-canvas-mode-original')));
    await tester.pumpAndSettle();
    await tester.ensureVisible(
      find.byKey(const Key('inspector-diag-transform-toggle')),
    );
    await tester.tap(find.byKey(const Key('inspector-diag-transform-toggle')));
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('viewer-diag-transform-hud')), findsNothing);
    expect(tester.takeException(), isNull);
  });

  testWidgets(
      'DocumentViewerScreen reconciles accurate figure/paragraph/line counts and preserves Enhanced Scan (MRC) vs Clean Digital parity (18.2.1)',
      (WidgetTester tester) async {
    final _TestPdfViewerBackend backend = _TestPdfViewerBackend()
      ..ocrEngineReady = true
      ..simulateScannedPendingOcr = true
      ..ocrBlocksOverride = <FfiOcrBlock>[
        const FfiOcrBlock(
          blockId: 'blk_inside_venn',
          kind: 'Text',
          text: 'Artificial Intelligence',
          bbox: FfiNormalizedBox(x0: 0.22, y0: 0.50, x1: 0.48, y1: 0.58),
          confidence: 0.96,
          readingOrder: 0,
          columnIndex: 0,
          words: <FfiOcrWord>[],
        ),
        const FfiOcrBlock(
          blockId: 'blk_caption',
          kind: 'Caption',
          text: 'Figure 1.1: The relationship between AI and ML',
          bbox: FfiNormalizedBox(x0: 0.20, y0: 0.70, x1: 0.72, y1: 0.74),
          confidence: 0.98,
          readingOrder: 1,
          columnIndex: 0,
          words: <FfiOcrWord>[],
        ),
        const FfiOcrBlock(
          blockId: 'blk_body',
          kind: 'Text',
          text: 'Discriminative models classify data.\nSecond line of paragraph.',
          bbox: FfiNormalizedBox(x0: 0.12, y0: 0.77, x1: 0.88, y1: 0.87),
          confidence: 0.97,
          readingOrder: 2,
          columnIndex: 0,
          words: <FfiOcrWord>[],
        ),
      ];
    tester.view.physicalSize = const Size(1440, 960);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.reset);

    late ProviderContainer containerRef;
    await tester.pumpWidget(
      ProviderScope(
        key: const ValueKey<String>('viewer-stage-18-2-1-parity'),
        overrides: [
          pdfViewerBackendProvider.overrideWithValue(backend),
          rgbaImageDecoderProvider.overrideWithValue(_testSyncImageDecoder),
          libraryWorkspaceDirOverrideProvider.overrideWithValue('C:/tmp/ws'),
          modelsDirOverrideProvider.overrideWithValue('C:/tmp/models'),
        ],
        child: MaterialApp(
          home: Scaffold(
            body: Consumer(
              builder: (BuildContext context, WidgetRef ref, Widget? _) {
                containerRef = ProviderScope.containerOf(context);
                return const DocumentViewerScreen(
                  filePath: 'C:/docs/page2_parity.pdf',
                  displayName: 'page2_parity.pdf',
                  docId: 'doc-1821-1',
                  workspaceDirPath: 'C:/tmp/ws',
                );
              },
            ),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    // Switch to Enhanced Scan (MRC) first and open Inspector + Figures toggle so diagnostics load.
    await tester.tap(find.byKey(const Key('viewer-canvas-mode-enhanced')));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const Key('viewer-toggle-inspector-button')));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const Key('inspector-tab-blocks')));
    await tester.pumpAndSettle();

    final Finder figToggle =
        find.byKey(const Key('inspector-diag-figures-toggle'));
    await tester.ensureVisible(figToggle);
    await tester.tap(figToggle);
    await tester.pumpAndSettle();

    // Run OCR Page while Enhanced Scan is active -> stays on Enhanced Scan (MRC) and shows accurate counts!
    await tester.tap(find.byKey(const Key('inspector-tab-actions')));
    await tester.pumpAndSettle();
    final Finder ocrBtn = find.byKey(const Key('inspector-ocr-page-button'));
    await tester.ensureVisible(ocrBtn);
    await tester.tap(ocrBtn);
    await tester.pumpAndSettle();

    final DocumentViewerState afterOcrEnh =
        containerRef.read(documentViewerProvider);
    expect(afterOcrEnh.canvasMode, ViewerCanvasMode.enhancedScan);
    expect(find.text('Enhanced #FFFFFF (MRC) active'), findsOneWidget);

    // Internal Venn label `Artificial Intelligence` is deduplicated against diagnostic Figure (0.14..0.72),
    // leaving 1 Figure (`Fig 1`), 2 Paragraphs (caption + body), and 3 non-empty Lines!
    await tester.tap(find.byKey(const Key('inspector-tab-blocks')));
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('inspector-figure-count-chip')), findsOneWidget);
    expect(find.text('Figures 1'), findsOneWidget);
    expect(find.text('Paragraphs 2'), findsOneWidget);
    expect(find.text('Lines 3'), findsOneWidget);
    expect(find.textContaining('Artificial Intelligence'), findsNothing);
    expect(find.textContaining('Figure 1.1:'), findsWidgets);

    // Switch cleanly between Enhanced Scan (MRC) and Clean Digital; counts remain invariant.
    await tester.tap(find.byKey(const Key('viewer-canvas-mode-clean')));
    await tester.pumpAndSettle();
    expect(
      containerRef.read(documentViewerProvider).canvasMode,
      ViewerCanvasMode.cleanDigital,
    );
    expect(find.text('Clean #FFFFFF Digital View active'), findsOneWidget);
    expect(find.text('Figures 1'), findsOneWidget);
    expect(find.text('Paragraphs 2'), findsOneWidget);
    expect(find.text('Lines 3'), findsOneWidget);
    expect(tester.takeException(), isNull);
  });

  testWidgets(
      'DocumentViewerScreen determinate progress banner displays StreamSink<FfiJobEvent> Page X / N (YY%), stage, ETA, and cancels cleanly (22.1.1)',
      (WidgetTester tester) async {
    final _TestPdfViewerBackend backend = _TestPdfViewerBackend();
    tester.view.physicalSize = const Size(1280, 800);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.reset);

    late ProviderContainer containerRef;
    await tester.pumpWidget(
      ProviderScope(
        overrides: [
          pdfViewerBackendProvider.overrideWithValue(backend),
          rgbaImageDecoderProvider.overrideWithValue(_testSyncImageDecoder),
          libraryWorkspaceDirOverrideProvider.overrideWithValue('C:/tmp/ws'),
          modelsDirOverrideProvider.overrideWithValue('C:/tmp/models'),
        ],
        child: MaterialApp(
          home: Scaffold(
            body: Consumer(
              builder: (BuildContext context, WidgetRef ref, _) {
                containerRef = ProviderScope.containerOf(context);
                return const DocumentViewerScreen(
                  filePath: 'C:/docs/progress_probe.pdf',
                  displayName: 'progress_probe.pdf',
                  docId: 'doc-progress-1',
                );
              },
            ),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    expect(find.byKey(const Key('viewer-progress-banner')), findsNothing);

    final StreamController<FfiJobEvent> jobEvents =
        StreamController<FfiJobEvent>();
    addTearDown(jobEvents.close);
    final DocumentViewerController ctrl =
        containerRef.read(documentViewerProvider.notifier);

    final Future<void> boundFuture = ctrl.bindJobEventStream(
      jobEvents.stream,
      initialStage: 'Initializing OCR...',
    );
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 20));

    expect(find.byKey(const Key('viewer-progress-banner')), findsOneWidget);

    jobEvents.add(const FfiJobEvent.started(jobId: 'job-22-1', totalSteps: 4));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 20));
    expect(find.text('Page 0 / 4 (0%)'), findsOneWidget);
    expect(find.byKey(const Key('viewer-progress-stage')), findsOneWidget);
    expect(find.byKey(const Key('viewer-progress-eta')), findsOneWidget);

    jobEvents.add(
      const FfiJobEvent.progress(
        jobId: 'job-22-1',
        completedSteps: 2,
        totalSteps: 4,
        stageLabel: 'Decoding SVTR lines (2/4)',
      ),
    );
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 20));

    expect(find.text('Page 2 / 4 (50%)'), findsOneWidget);
    expect(find.text('Decoding SVTR lines (2/4)'), findsOneWidget);
    final LinearProgressIndicator progressBar =
        tester.widget<LinearProgressIndicator>(
      find.byKey(const Key('viewer-progress-bar')),
    );
    expect(progressBar.value, closeTo(0.5, 0.01));

    // Clicking Cancel requests backend cancellation, tears down banner cleanly, and surfaces message.
    await tester.tap(find.byKey(const Key('viewer-progress-cancel-button')));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 50));
    await boundFuture.timeout(const Duration(seconds: 2));
    await tester.pumpAndSettle();

    expect(backend.lastCancelledOcrJobId, 'job-22-1');
    expect(find.byKey(const Key('viewer-progress-banner')), findsNothing);
    expect(
      containerRef.read(documentViewerProvider).ocrStatusMessage,
      'Operation cancelled.',
    );
    expect(tester.takeException(), isNull);
  });

  testWidgets(
      'DocumentViewerScreen top toolbar groups Navigation, Zoom/Fit, and Primary Actions (OCR, Export, More v) with tooltips cleanly (22.1.2)',
      (WidgetTester tester) async {
    final _TestPdfViewerBackend backend = _TestPdfViewerBackend();
    tester.view.physicalSize = const Size(1280, 800);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.reset);

    await tester.pumpWidget(
      ProviderScope(
        overrides: [
          pdfViewerBackendProvider.overrideWithValue(backend),
          rgbaImageDecoderProvider.overrideWithValue(_testSyncImageDecoder),
          libraryWorkspaceDirOverrideProvider.overrideWithValue('C:/tmp/ws'),
          modelsDirOverrideProvider.overrideWithValue('C:/tmp/models'),
        ],
        child: const MaterialApp(
          home: Scaffold(
            body: DocumentViewerScreen(
              filePath: 'C:/docs/toolbar_clusters.pdf',
              displayName: 'toolbar_clusters.pdf',
            ),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    expect(
      find.byKey(const Key('viewer-toolbar-cluster-navigation')),
      findsOneWidget,
    );
    expect(
      find.byKey(const Key('viewer-toolbar-cluster-zoom')),
      findsOneWidget,
    );
    expect(
      find.byKey(const Key('viewer-toolbar-cluster-actions')),
      findsOneWidget,
    );
    expect(find.byTooltip('Navigation (Page X / Y)'), findsOneWidget);
    expect(find.byTooltip('Zoom & Fit'), findsOneWidget);
    expect(find.byTooltip('Primary Actions (OCR, Export, More)'), findsOneWidget);

    expect(find.text('OCR'), findsOneWidget);
    expect(find.text('Export'), findsOneWidget);
    expect(find.text('More'), findsOneWidget);

    // Verify More menu opens cleanly and triggers Find in Document without error.
    await tester.tap(find.byKey(const Key('viewer-more-actions-menu-button')));
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('viewer-more-find-menuitem')), findsOneWidget);
    expect(
      find.byKey(const Key('viewer-more-thumbnails-menuitem')),
      findsOneWidget,
    );
    await tester.tap(find.byKey(const Key('viewer-more-find-menuitem')));
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('viewer-find-bar')), findsOneWidget);
    expect(tester.takeException(), isNull);
  });

  testWidgets(
      'DocumentViewerScreen removes duplicate mode toggle from Inspector and switches between Actions & Profile and Blocks & Diagnostics tabs cleanly (22.2.1)',
      (WidgetTester tester) async {
    final _TestPdfViewerBackend backend = _TestPdfViewerBackend();
    tester.view.physicalSize = const Size(1280, 800);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.reset);

    await tester.pumpWidget(
      ProviderScope(
        overrides: [
          pdfViewerBackendProvider.overrideWithValue(backend),
          rgbaImageDecoderProvider.overrideWithValue(_testSyncImageDecoder),
          libraryWorkspaceDirOverrideProvider.overrideWithValue('C:/tmp/ws'),
          modelsDirOverrideProvider.overrideWithValue('C:/tmp/models'),
        ],
        child: const MaterialApp(
          home: Scaffold(
            body: DocumentViewerScreen(
              filePath: 'C:/docs/inspector_tabs.pdf',
              displayName: 'inspector_tabs.pdf',
            ),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    // Open Processing Inspector.
    await tester.tap(find.byKey(const Key('viewer-toggle-inspector-button')));
    await tester.pumpAndSettle();

    // Zero duplicate canvas-mode chips exist inside Inspector; mode toggle lives in canvas header only.
    expect(find.byKey(const Key('viewer-canvas-mode-original')), findsOneWidget);
    expect(find.byKey(const Key('viewer-canvas-mode-enhanced')), findsOneWidget);
    expect(find.byKey(const Key('viewer-canvas-mode-clean')), findsOneWidget);
    expect(find.byKey(const Key('viewer-view-mode-original-chip')), findsNothing);
    expect(find.byKey(const Key('viewer-view-mode-enhanced-chip')), findsNothing);
    expect(find.byKey(const Key('viewer-view-mode-clean-chip')), findsNothing);

    // Default tab: Actions & Profile.
    expect(find.byKey(const Key('inspector-tab-actions')), findsOneWidget);
    expect(find.byKey(const Key('inspector-tab-blocks')), findsOneWidget);
    expect(find.byKey(const Key('inspector-actions-tab-view')), findsOneWidget);
    expect(find.byKey(const Key('inspector-blocks-tab-view')), findsNothing);
    expect(find.byKey(const Key('inspector-ocr-page-button')), findsOneWidget);

    // Switch to Blocks & Diagnostics tab and back cleanly.
    await tester.tap(find.byKey(const Key('inspector-tab-blocks')));
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('inspector-blocks-tab-view')), findsOneWidget);
    expect(find.byKey(const Key('inspector-actions-tab-view')), findsNothing);
    expect(find.byKey(const Key('inspector-reading-order-toggle')), findsOneWidget);
    expect(
      find.byKey(const Key('viewer-inspector-diagnostics-section')),
      findsOneWidget,
    );

    await tester.tap(find.byKey(const Key('inspector-tab-actions')));
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('inspector-actions-tab-view')), findsOneWidget);
    expect(find.byKey(const Key('inspector-blocks-tab-view')), findsNothing);
    expect(tester.takeException(), isNull);
  });
}
