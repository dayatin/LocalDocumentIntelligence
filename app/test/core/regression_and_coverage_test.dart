import 'dart:async';
import 'dart:io';
import 'dart:ui' as ui;

import 'package:docintel_app/app.dart';
import 'package:docintel_app/core/ffi/docintel_ffi_service.dart';
import 'package:docintel_app/core/layout/breakpoints.dart';
import 'package:docintel_app/core/platform/app_paths.dart';
import 'package:docintel_app/core/platform/file_picker_service.dart';
import 'package:docintel_app/core/settings/app_settings_controller.dart';
import 'package:docintel_app/core/theme/app_tokens.dart';
import 'package:docintel_app/core/widgets/synchronized_comparison_view.dart';
import 'package:docintel_app/features/batch/batch_restoration_controller.dart';
import 'package:docintel_app/features/library/library_controller.dart';
import 'package:docintel_app/features/models/models_controller.dart';
import 'package:docintel_app/features/models/models_screen.dart';
import 'package:docintel_app/features/viewer/document_viewer_controller.dart';
import 'package:docintel_app/features/viewer/rgba_image_decoder.dart';
import 'package:file_selector/file_selector.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart';
import 'package:flutter_test/flutter_test.dart';

Future<ui.Image> _syncTestImageDecoder(
  Uint8List rgbaBytes,
  int width,
  int height,
) async {
  final ui.PictureRecorder recorder = ui.PictureRecorder();
  final Canvas canvas = Canvas(recorder);
  canvas.drawRect(
    Rect.fromLTWH(0, 0, width.toDouble(), height.toDouble()),
    Paint()..color = const Color(0xFFDDE7F5),
  );
  final ui.Picture picture = recorder.endRecording();
  final ui.Image image = picture.toImageSync(width, height);
  picture.dispose();
  return image;
}

class _MutableLibraryFfi extends DocIntelFfiService {
  bool throwOnNextCall = false;
  bool throwMissingLib = false;
  final List<FfiLibraryDocument> docs = <FfiLibraryDocument>[
    FfiLibraryDocument(
      id: 'doc-1',
      title: 'Audit Spec',
      sourceHashSha256: 'abc123def4567890' * 4,
      blobPath: 'sha256/ab/blob1',
      absoluteBlobPath: '/tmp/blob1',
      pageCount: 3,
      mimeType: 'application/pdf',
      createdAt: PlatformInt64Util.from(100),
      updatedAt: PlatformInt64Util.from(200),
      tags: const <String>['finance', 'q4'],
    ),
  ];

  Never _fail(String op) {
    if (throwMissingLib) {
      throwMissingLib = false;
      throw StateError('Failed to load dynamic library docintel_ffi.dll');
    }
    throwOnNextCall = false;
    throw StateError('Simulated FFI failure in $op');
  }

  @override
  Future<void> ensureInitialized({ExternalLibrary? externalLibrary}) async {}

  @override
  Future<FfiAppSettings> getAppSettings({required String workspaceDir}) async =>
      const FfiAppSettings(
        offlineLockEnabled: true,
        themeMode: 'system',
        highContrastEnabled: false,
        accentPalette: 'slate_indigo',
        readerSepiaEnabled: false,
      );

  @override
  Future<FfiAppSettings> saveAppSettings({
    required String workspaceDir,
    required FfiAppSettings settings,
  }) async =>
      settings;

  @override
  Future<FfiLibraryWorkspaceOverview> getLibraryWorkspace({
    required String workspaceDir,
    String? tagFilter,
  }) async {
    if (throwOnNextCall || throwMissingLib) _fail('getLibraryWorkspace');
    final List<FfiLibraryDocument> filtered = tagFilter == null
        ? List<FfiLibraryDocument>.from(docs)
        : docs.where((FfiLibraryDocument d) => d.tags.contains(tagFilter)).toList();
    return FfiLibraryWorkspaceOverview(
      documents: filtered,
      availableTags: const <String>['finance', 'q4'],
      indexedPageCount: filtered.fold<int>(0, (int a, FfiLibraryDocument d) => a + d.pageCount),
    );
  }

  @override
  Future<List<FfiLibrarySearchHit>> searchLibraryFts({
    required String workspaceDir,
    required String query,
    String? tagFilter,
    int limit = 50,
  }) async {
    if (throwOnNextCall || throwMissingLib) _fail('searchLibraryFts');
    return const <FfiLibrarySearchHit>[
      FfiLibrarySearchHit(
        docId: 'doc-1',
        title: 'Audit Spec',
        pageIndex: 0,
        snippet: 'matched local FTS5 text',
        bm25Score: -1.5,
        tags: <String>['finance'],
      ),
    ];
  }

  @override
  Future<FfiLibraryDocument> importLibraryDocument({
    required String workspaceDir,
    required String srcPath,
    String? title,
    List<String> tags = const <String>[],
  }) async {
    if (throwOnNextCall || throwMissingLib) _fail('importLibraryDocument');
    final FfiLibraryDocument added = FfiLibraryDocument(
      id: 'doc-${docs.length + 1}',
      title: title ?? 'Imported PDF',
      sourceHashSha256: 'hash_${docs.length + 1}'.padRight(64, '0'),
      blobPath: 'sha256/00/blob_${docs.length + 1}',
      absoluteBlobPath: srcPath,
      pageCount: 2,
      mimeType: 'application/pdf',
      createdAt: PlatformInt64Util.from(300),
      updatedAt: PlatformInt64Util.from(300),
      tags: List<String>.from(tags),
    );
    docs.add(added);
    return added;
  }

  @override
  Future<FfiLibraryDocument> updateLibraryDocumentTags({
    required String workspaceDir,
    required String docId,
    required List<String> tags,
  }) async {
    if (throwOnNextCall) _fail('updateLibraryDocumentTags');
    final int idx = docs.indexWhere((FfiLibraryDocument d) => d.id == docId);
    final FfiLibraryDocument cur = docs[idx];
    final FfiLibraryDocument updated = FfiLibraryDocument(
      id: cur.id,
      title: cur.title,
      sourceHashSha256: cur.sourceHashSha256,
      blobPath: cur.blobPath,
      absoluteBlobPath: cur.absoluteBlobPath,
      pageCount: cur.pageCount,
      mimeType: cur.mimeType,
      createdAt: cur.createdAt,
      updatedAt: PlatformInt64Util.from(400),
      tags: tags,
    );
    docs[idx] = updated;
    return updated;
  }

  @override
  Future<bool> deleteLibraryDocument({
    required String workspaceDir,
    required String docId,
  }) async {
    if (throwOnNextCall) _fail('deleteLibraryDocument');
    final int before = docs.length;
    docs.removeWhere((FfiLibraryDocument d) => d.id == docId);
    return docs.length < before;
  }
}

class _MutableModelsFfi extends DocIntelFfiService {
  bool throwOnNextCall = false;
  final List<FfiInstalledModelRecord> models = <FfiInstalledModelRecord>[
    FfiInstalledModelRecord(
      packageId: 'ocr-en-tiny',
      version: '1.1.0',
      kind: FfiModelPackageKind.ocrBundle,
      tier: FfiModelPackageTier.tiny,
      license: 'Apache-2.0',
      languages: const <String>['en'],
      installDir: '/models/ocr-en-tiny/1.1.0',
      source: FfiModelInstallSource.offlineLocalFile,
      totalBytes: BigInt.from(2048),
      verifiedSha256: '0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef',
      signerKeyId: 'trusted-root',
      signatureVerified: true,
      installedAtEpochSecs: BigInt.from(1000),
    ),
  ];

  Never _fail(String op) {
    throwOnNextCall = false;
    throw StateError('Simulated models error in $op');
  }

  @override
  Future<void> ensureInitialized({ExternalLibrary? externalLibrary}) async {}

  @override
  Future<List<FfiInstalledModelRecord>> listInstalledModels({
    required String modelsDir,
  }) async {
    if (throwOnNextCall) _fail('listInstalledModels');
    return List<FfiInstalledModelRecord>.from(models);
  }

  @override
  Future<FfiInstalledModelRecord> importOfflineModelBundle({
    required String modelsDir,
    required String bundleDir,
  }) async {
    if (throwOnNextCall) _fail('importOfflineModelBundle');
    return models.first;
  }

  @override
  Future<FfiInstalledModelRecord> importOfflineModelFile({
    required String modelsDir,
    required String packageId,
    required String version,
    required String license,
    required FfiModelPackageKind kind,
    required FfiModelPackageTier tier,
    required String onnxPath,
    required String expectedSha256,
  }) async {
    if (throwOnNextCall) _fail('importOfflineModelFile');
    final FfiInstalledModelRecord rec = FfiInstalledModelRecord(
      packageId: packageId,
      version: version,
      kind: kind,
      tier: tier,
      license: license,
      languages: const <String>['en'],
      installDir: '$modelsDir/packages/$packageId/$version',
      source: FfiModelInstallSource.offlineLocalFile,
      totalBytes: BigInt.from(512),
      verifiedSha256: expectedSha256,
      signerKeyId: null,
      signatureVerified: false,
      installedAtEpochSecs: BigInt.from(1500),
    );
    models.add(rec);
    return rec;
  }

  @override
  Future<FfiInstalledModelRecord> verifyInstalledModel({
    required String modelsDir,
    required String packageId,
  }) async {
    if (throwOnNextCall) _fail('verifyInstalledModel');
    return models.first;
  }

  @override
  Future<FfiInstalledModelRecord> rollbackModelPackage({
    required String modelsDir,
    required String packageId,
    String? targetVersion,
  }) async {
    if (throwOnNextCall) _fail('rollbackModelPackage');
    return FfiInstalledModelRecord(
      packageId: packageId,
      version: targetVersion ?? '1.0.0',
      kind: FfiModelPackageKind.ocrBundle,
      tier: FfiModelPackageTier.tiny,
      license: 'Apache-2.0',
      languages: const <String>['en'],
      installDir: '$modelsDir/packages/$packageId/1.0.0',
      source: FfiModelInstallSource.offlineLocalFile,
      totalBytes: BigInt.from(2048),
      verifiedSha256: 'fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210',
      signerKeyId: 'trusted-root',
      signatureVerified: true,
      installedAtEpochSecs: BigInt.from(900),
    );
  }

  @override
  Future<void> removeInstalledModel({
    required String modelsDir,
    required String packageId,
  }) async {
    if (throwOnNextCall) _fail('removeInstalledModel');
    models.removeWhere((FfiInstalledModelRecord m) => m.packageId == packageId);
  }

  @override
  Future<FfiHardwareCapabilityReport> probeHardwareCapabilities() async {
    return FfiHardwareCapabilityReport(
      deviceTier: FfiDeviceTier.standardMobileOrLaptop,
      recommendedModelTier: FfiModelPackageTier.standard,
      os: 'linux',
      arch: 'x86_64',
      logicalCores: 4,
      physicalCoresEst: 2,
      totalRamMb: BigInt.from(4096),
      availableRamMb: BigInt.from(2048),
      memoryLoadPct: 50,
      simdFeatures: const <String>['avx2'],
      hasFastSimd: true,
      directmlSupported: false,
      coremlSupported: false,
      xnnpackSupported: true,
      npuDetected: false,
      availableProviders: const <String>['XNNPACK', 'CPU'],
      adapterLabels: const <String>[],
      ortAvailable: true,
      ortLibraryPath: null,
      peakRssBudgetMb: 900,
      tileCacheBudgetMb: 256,
      recommendedWorkers: 2,
      classificationReason: 'Mutable fake hardware profile',
    );
  }

  @override
  Future<FfiOcrEngineStatus> getOcrEngineStatus({
    required String modelsDir,
  }) async {
    return FfiOcrEngineStatus(
      ready: models.isNotEmpty,
      ortAvailable: true,
      ortLibraryPath: null,
      tesseractAvailable: false,
      tesseractBinaryPath: null,
      readyPackIds: models.map((FfiInstalledModelRecord m) => m.packageId).toList(),
      supportedLanguages: const <String>['en'],
      activeBackend: models.isNotEmpty ? 'paddle_ort_v1' : 'unavailable',
      diagnosticMessage: null,
    );
  }

  @override
  Future<List<FfiCuratedStarterPack>> listCuratedStarterPacks() async {
    return const <FfiCuratedStarterPack>[];
  }

  @override
  Future<String> computeFileSha256({required String path}) async {
    return '0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef';
  }

  @override
  Stream<FfiModelDownloadEvent> streamDownloadVerifiedModelBundle({
    required String jobId,
    required String modelsDir,
    required String manifestUrl,
    required bool offlineLockEnabled,
    required bool userOptInConfirmed,
  }) async* {
    if (throwOnNextCall) _fail('streamDownloadVerifiedModelBundle');
    yield FfiModelDownloadEvent.started(jobId: jobId, manifestUrl: manifestUrl);
    yield FfiModelDownloadEvent.finished(jobId: jobId, record: models.first);
  }

  @override
  Future<FfiInstalledModelRecord> downloadVerifiedModelBundle({
    required String modelsDir,
    required String manifestUrl,
    required bool offlineLockEnabled,
    required bool userOptInConfirmed,
  }) async {
    if (throwOnNextCall) _fail('downloadVerifiedModelBundle');
    return models.first;
  }
}

class _StubFileSelector implements FileSelectorBackend {
  _StubFileSelector(this.pickedPaths);
  List<String> pickedPaths;

  @override
  Future<List<XFile>> openFiles({
    required List<XTypeGroup> acceptedTypeGroups,
  }) async =>
      pickedPaths.map((String p) => XFile(p)).toList();

  @override
  Future<FileSaveLocation?> getSaveLocation({
    required List<XTypeGroup> acceptedTypeGroups,
    required String suggestedName,
  }) async =>
      FileSaveLocation('${Directory.systemTemp.path}${Platform.pathSeparator}$suggestedName');
}

class _ScriptedBatchBackend extends BatchRestorationBackend {
  bool throwOnPreview = false;
  bool emitStreamError = false;
  String? pausedJob;
  String? resumedJob;
  String? cancelledJob;

  static const FfiComparisonQualityMetrics _metrics = FfiComparisonQualityMetrics(
    psnrDb: 28.0,
    ssim: 0.94,
    contrastSpanBefore: 80.0,
    contrastSpanAfter: 230.0,
    bgUniformityStddevBefore: 24.0,
    bgUniformityStddevAfter: 4.5,
    edgeGradientBefore: 40.0,
    edgeGradientAfter: 60.0,
    detectedSkewDeg: -0.8,
    foregroundInkRatio: 0.14,
  );

  @override
  Future<FfiImageComparisonResult> restoreImagePreview({
    required String srcPath,
    String? dstPath,
    required FfiRestorationConfig config,
    int maxPreviewEdgePx = 1280,
    FfiDeviceTier tier = FfiDeviceTier.standardMobileOrLaptop,
  }) async {
    if (throwOnPreview) {
      throw StateError('Simulated preview failure');
    }
    final Uint8List rgba = Uint8List.fromList(List<int>.filled(4 * 4 * 4, 210));
    return FfiImageComparisonResult(
      widthPx: 4,
      heightPx: 4,
      beforeRgbaBytes: rgba,
      afterRgbaBytes: rgba,
      metrics: _metrics,
      timings: const FfiStageTimingsReport(
        cropMs: 1.0,
        geometryMs: 1.0,
        denoiseMs: 1.0,
        illuminationMs: 1.0,
        toneMs: 1.0,
        sharpenScaleMs: 1.0,
        totalMs: 6.0,
      ),
      savedOutputPath: dstPath,
      savedOutputBytes: BigInt.from(0),
    );
  }

  @override
  Future<FfiBatchRestorationSummary> runImageBatchRestoration({
    String? jobId,
    required List<FfiBatchImageSpec> items,
    required FfiRestorationConfig config,
    FfiDeviceTier tier = FfiDeviceTier.standardMobileOrLaptop,
  }) async =>
      throw UnimplementedError();

  @override
  Stream<FfiBatchStreamEvent> streamImageBatchRestoration({
    required String jobId,
    required List<FfiBatchImageSpec> items,
    required FfiRestorationConfig config,
    FfiDeviceTier tier = FfiDeviceTier.standardMobileOrLaptop,
  }) async* {
    if (emitStreamError) {
      throw StateError('Stream boom');
    }
    yield FfiBatchStreamEvent.started(jobId: jobId, total: items.length, effectiveWorkers: 2);
    yield FfiBatchStreamEvent.paused(jobId: jobId, completed: 0, total: items.length);
    yield FfiBatchStreamEvent.resumed(jobId: jobId, completed: 0, total: items.length);
    yield FfiBatchStreamEvent.finished(
      summary: FfiBatchRestorationSummary(
        total: items.length,
        succeededCount: items.length,
        failedCount: 0,
        cancelled: false,
        effectiveWorkers: 2,
        totalElapsedMs: 12.0,
        outcomes: <FfiBatchImageOutcome>[
          for (final FfiBatchImageSpec s in items)
            FfiBatchImageOutcome(
              id: s.id,
              inputPath: s.inputPath,
              outputPath: s.outputPath,
              succeeded: true,
              errorMessage: null,
              widthPx: 4,
              heightPx: 4,
              outputBytes: BigInt.from(64),
              metrics: _metrics,
              elapsedMs: 6.0,
            ),
        ],
      ),
    );
  }

  @override
  Future<bool> pauseJob(String jobId) async {
    pausedJob = jobId;
    return true;
  }

  @override
  Future<bool> resumeJob(String jobId) async {
    resumedJob = jobId;
    return true;
  }

  @override
  Future<bool> cancelJob(String jobId) async {
    cancelledJob = jobId;
    return true;
  }
}

class _FailingViewerBackend extends PdfViewerBackend {
  bool shouldFailMutation = false;

  @override
  Future<FfiOpenedPdfDocument> openDocument(String path) async => const FfiOpenedPdfDocument(
        docId: 'v-1',
        pageCount: 2,
        pageSizesPt: <FfiPdfPageSizePt>[
          FfiPdfPageSizePt(widthPt: 595, heightPt: 842),
          FfiPdfPageSizePt(widthPt: 595, heightPt: 842),
        ],
        metadata: FfiPdfMetadata(title: 'Test'),
        bookmarks: <FfiPdfBookmark>[],
      );

  @override
  Future<bool> closeDocument(String docId) async => true;

  @override
  Future<FfiRenderedPdfBitmap> renderPreview({
    required String docId,
    required int pageIndex,
    required int dpi,
    int? maxWidthPx,
    int? maxHeightPx,
  }) async =>
      FfiRenderedPdfBitmap(
        width: 4,
        height: 4,
        rgbaBytes: Uint8List.fromList(List<int>.filled(4 * 4 * 4, 240)),
      );

  @override
  Future<FfiViewportTileBatch> renderViewportTiles({
    required String docId,
    required int pageIndex,
    required int dpi,
    int tileSizePx = 512,
  }) async =>
      FfiViewportTileBatch(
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

  @override
  Future<List<FfiPdfAnnotation>> listAnnotations({required String path, int? pageIndex}) async =>
      const <FfiPdfAnnotation>[];

  @override
  Future<List<FfiPdfAnnotation>> addAnnotations({
    required String srcPath,
    required String dstPath,
    required List<FfiNewPdfAnnotation> annotations,
  }) async {
    if (shouldFailMutation) throw StateError('addAnnotations boom');
    return const <FfiPdfAnnotation>[];
  }

  @override
  Future<List<FfiPdfAnnotation>> deleteAnnotation({
    required String srcPath,
    required String dstPath,
    required int pageIndex,
    required String annotId,
  }) async {
    if (shouldFailMutation) throw StateError('deleteAnnotation boom');
    return const <FfiPdfAnnotation>[];
  }

  @override
  Future<List<FfiExportedFile>> exportDocument({
    required String srcPath,
    required String dstPathOrDir,
    required String fileStem,
    required FfiPdfExportOptions options,
  }) async {
    if (shouldFailMutation) throw StateError('export boom');
    return const <FfiExportedFile>[];
  }

  @override
  Future<int> rotatePage({
    required String srcPath,
    required String dstPath,
    required int pageIndex,
    required int deltaDegrees,
  }) async {
    if (shouldFailMutation) throw StateError('rotate boom');
    return 2;
  }

  @override
  Future<int> deletePage({
    required String srcPath,
    required String dstPath,
    required int pageIndex,
  }) async {
    if (shouldFailMutation) throw StateError('deletePage boom');
    return 1;
  }

  @override
  Future<int> reorderPages({
    required String srcPath,
    required String dstPath,
    required List<int> newOrder,
  }) async {
    if (shouldFailMutation) throw StateError('reorder boom');
    return 2;
  }

  @override
  Future<int> extractPages({
    required String srcPath,
    required String dstPath,
    required int startPage,
    required int endPage,
  }) async {
    if (shouldFailMutation) throw StateError('extract boom');
    return 1;
  }

  @override
  Future<FfiPdfMetadata> updateMetadata({
    required String srcPath,
    required String dstPath,
    required FfiPdfMetadataPatch patch,
  }) async {
    if (shouldFailMutation) throw StateError('metadata boom');
    return const FfiPdfMetadata(title: 'Updated');
  }

  @override
  Future<FfiPdfMetadata> stripMetadata({
    required String srcPath,
    required String dstPath,
  }) async {
    if (shouldFailMutation) throw StateError('strip boom');
    return const FfiPdfMetadata();
  }

  @override
  Future<FfiPageProcessingInspection> inspectPageProcessing({
    required String path,
    required int pageIndex,
  }) async {
    if (shouldFailMutation) throw StateError('inspect boom');
    return const FfiPageProcessingInspection(
      pageIndex: 0,
      blocks: <FfiInspectorOverlayBlock>[
        FfiInspectorOverlayBlock(
          readingOrder: 1,
          kind: FfiInspectorBlockKind.paragraph,
          provenance: FfiInspectorProvenance.recoveredOcr,
          confidence: 0.65,
          uncertain: true,
          isHandwritten: false,
          x0: 0.1,
          y0: 0.1,
          x1: 0.9,
          y1: 0.2,
          textPreview: 'Sample inspected block',
        ),
      ],
      recoveredDirectCount: 0,
      recoveredOcrCount: 1,
      inferredCount: 0,
      uncertainCount: 1,
      handwritingCount: 0,
      meanConfidence: 0.65,
      uncertaintyReport: FfiUncertaintyReport(
        totalWords: 4,
        uncertainWordCount: 1,
        handwrittenWordCount: 0,
        abstainedLineCount: 0,
        handwritingSuspected: false,
        indicators: <FfiUncertaintyIndicator>[],
      ),
    );
  }

  @override
  Future<FfiOcrEngineStatus> getOcrEngineStatus({
    required String modelsDir,
  }) async {
    if (shouldFailMutation) throw StateError('ocrStatus boom');
    return const FfiOcrEngineStatus(
      ready: false,
      ortAvailable: false,
      tesseractAvailable: false,
      readyPackIds: <String>[],
      supportedLanguages: <String>[],
      activeBackend: 'unavailable',
    );
  }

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
    throw StateError('ocrPdfPage boom');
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
  }) =>
      const Stream<FfiOcrStreamEvent>.empty();

  @override
  Future<bool> cancelJob(String jobId) async => false;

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
    throw StateError('exportSearchablePdf boom');
  }
}

void main() {
  test('LibraryController handles search, tags, import, delete, and failure paths deterministically',
      () async {
    final _MutableLibraryFfi fakeFfi = _MutableLibraryFfi();
    final Directory tmpRoot = Directory.systemTemp.createTempSync('docintel_lib_ctrl_');
    addTearDown(() => tmpRoot.deleteSync(recursive: true));

    final ProviderContainer container = ProviderContainer(
      overrides: [
        docIntelFfiProvider.overrideWithValue(fakeFfi),
        libraryWorkspaceDirOverrideProvider.overrideWithValue(tmpRoot.path),
      ],
    );
    addTearDown(container.dispose);

    final LibraryController ctrl = container.read(libraryControllerProvider.notifier);
    await ctrl.refresh();
    expect(container.read(libraryControllerProvider).documents.length, 1);

    await ctrl.searchFts('Audit');
    expect(container.read(libraryControllerProvider).searchHits.length, 1);

    await ctrl.refresh();
    expect(container.read(libraryControllerProvider).searchHits.length, 1);

    await ctrl.updateTags('doc-1', <String>['reviewed']);
    expect(container.read(libraryControllerProvider).statusMessage, contains('Updated tags'));
    await ctrl.setTagFilter('q4');
    expect(container.read(libraryControllerProvider).selectedTagFilter, 'q4');
    await ctrl.setTagFilter(null);
    expect(container.read(libraryControllerProvider).selectedTagFilter, isNull);

    await ctrl.importFilePath('${tmpRoot.path}/one.pdf', title: 'Single');
    expect(container.read(libraryControllerProvider).documents.length, 2);
    await ctrl.importPickedFiles(<SelectedDocumentFile>[]);
    await ctrl.importPickedFiles(<SelectedDocumentFile>[
      SelectedDocumentFile(name: 'two.pdf', path: '${tmpRoot.path}/two.pdf', sizeBytes: 100),
    ]);
    expect(container.read(libraryControllerProvider).documents.length, 3);

    await ctrl.deleteDocument('doc-1');
    expect(container.read(libraryControllerProvider).documents.length, 2);
    await ctrl.searchFts('   ');
    expect(container.read(libraryControllerProvider).searchHits, isEmpty);

    fakeFfi.throwOnNextCall = true;
    await ctrl.refresh();
    expect(container.read(libraryControllerProvider).errorMessage, contains('Workspace load error'));

    fakeFfi.throwMissingLib = true;
    await ctrl.importPickedFiles(
      const <SelectedDocumentFile>[
        SelectedDocumentFile(name: 'x.pdf', path: '/x.pdf', sizeBytes: 1),
      ],
      quietOnUnavailableBridge: true,
    );
    expect(container.read(libraryControllerProvider).errorMessage, isNull);

    fakeFfi.throwOnNextCall = true;
    await ctrl.importFilePath('/bad.pdf');
    expect(container.read(libraryControllerProvider).errorMessage, contains('Import failed'));

    fakeFfi.throwOnNextCall = true;
    await ctrl.updateTags('doc-2', <String>['tag']);
    expect(container.read(libraryControllerProvider).errorMessage, contains('Tag update failed'));

    fakeFfi.throwOnNextCall = true;
    await ctrl.searchFts('broken');
    expect(container.read(libraryControllerProvider).errorMessage, contains('FTS5 search failed'));

    fakeFfi.throwOnNextCall = true;
    await ctrl.deleteDocument('doc-2');
    expect(container.read(libraryControllerProvider).errorMessage, contains('Delete failed'));
  });

  test('ModelsController exercises import, verify, rollback, download, remove, and error guards',
      () async {
    final _MutableModelsFfi fakeFfi = _MutableModelsFfi();
    final Directory tmpRoot = Directory.systemTemp.createTempSync('docintel_mod_ctrl_');
    addTearDown(() => tmpRoot.deleteSync(recursive: true));

    final AppPaths paths = AppPaths(
      dataDir: Directory('${tmpRoot.path}/data')..createSync(recursive: true),
      modelsDir: Directory('${tmpRoot.path}/models')..createSync(recursive: true),
      cacheDir: Directory('${tmpRoot.path}/cache')..createSync(recursive: true),
      tempDir: Directory('${tmpRoot.path}/tmp')..createSync(recursive: true),
    );

    final ProviderContainer container = ProviderContainer(
      overrides: [
        docIntelFfiProvider.overrideWithValue(fakeFfi),
        appPathsProvider.overrideWith((Ref ref) async => paths),
      ],
    );
    addTearDown(container.dispose);

    final ModelsController ctrl = container.read(modelsControllerProvider.notifier);
    await ctrl.refresh();
    expect(container.read(modelsControllerProvider).models.length, 1);

    await ctrl.importOfflineSingleFile(
      packageId: 'custom-onnx',
      version: '1.0.0',
      license: 'MIT',
      kind: FfiModelPackageKind.ocrBundle,
      tier: FfiModelPackageTier.standard,
      onnxPath: '${tmpRoot.path}/custom.onnx',
      expectedSha256: '0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef',
    );
    expect(container.read(modelsControllerProvider).models.length, 2);

    await ctrl.downloadVerifiedBundle(
      manifestUrl: 'https://models.local/manifest.json',
      offlineLockEnabled: false,
      userOptInConfirmed: true,
    );
    expect(container.read(modelsControllerProvider).statusMessage, contains('Downloaded'));

    fakeFfi.throwOnNextCall = true;
    await ctrl.refresh(quiet: false);
    expect(container.read(modelsControllerProvider).errorMessage, contains('Failed to load'));

    fakeFfi.throwOnNextCall = true;
    await ctrl.importOfflineBundleFromManifestPath('${tmpRoot.path}/missing/manifest.json');
    expect(container.read(modelsControllerProvider).errorMessage, contains('Offline bundle import failed'));

    fakeFfi.throwOnNextCall = true;
    await ctrl.importOfflineSingleFile(
      packageId: 'bad',
      version: '1.0',
      license: 'MIT',
      kind: FfiModelPackageKind.ocrBundle,
      tier: FfiModelPackageTier.tiny,
      onnxPath: '/bad.onnx',
      expectedSha256: 'bad',
    );
    expect(container.read(modelsControllerProvider).errorMessage, contains('Offline file import failed'));

    fakeFfi.throwOnNextCall = true;
    await ctrl.verifyModel('ocr-en-tiny');
    expect(container.read(modelsControllerProvider).errorMessage, contains('Integrity check failed'));

    fakeFfi.throwOnNextCall = true;
    await ctrl.rollbackModel('ocr-en-tiny');
    expect(container.read(modelsControllerProvider).errorMessage, contains('Rollback unavailable'));

    fakeFfi.throwOnNextCall = true;
    await ctrl.removeModel('ocr-en-tiny');
    expect(container.read(modelsControllerProvider).errorMessage, contains('Failed to remove'));

    fakeFfi.throwOnNextCall = true;
    await ctrl.downloadVerifiedBundle(
      manifestUrl: 'https://blocked.example/m.json',
      offlineLockEnabled: true,
      userOptInConfirmed: false,
    );
    expect(container.read(modelsControllerProvider).errorMessage, contains('Model download blocked'));
  });

  test('BatchRestorationController & DocumentViewerController cover presets, errors, and decode',
      () async {
    final Directory tmpRoot = Directory.systemTemp.createTempSync('docintel_batch_ctrl_');
    addTearDown(() => tmpRoot.deleteSync(recursive: true));
    final File notesFile = File('${tmpRoot.path}${Platform.pathSeparator}notes.txt')
      ..writeAsStringSync('not an image');
    final _ScriptedBatchBackend batchBackend = _ScriptedBatchBackend();
    final _StubFileSelector selector = _StubFileSelector(<String>[notesFile.path]);

    final ProviderContainer batchContainer = ProviderContainer(
      overrides: [
        batchRestorationBackendProvider.overrideWithValue(batchBackend),
        fileSelectorBackendProvider.overrideWithValue(selector),
        rgbaImageDecoderProvider.overrideWithValue(_syncTestImageDecoder),
      ],
    );
    addTearDown(batchContainer.dispose);

    final BatchRestorationController batch =
        batchContainer.read(batchRestorationProvider.notifier);

    await batch.pickImages();
    expect(batchContainer.read(batchRestorationProvider).errorMessage, contains('Select PNG'));

    for (final FfiRestorationPreset p in FfiRestorationPreset.values) {
      batch.selectPreset(p);
      expect(batchContainer.read(batchRestorationProvider).preset, p);
    }
    batch.setStageFlags(enableAutoCrop: false, enableSharpen: true);
    batch.setSplitPosition(0.35);
    batch.setComparisonMode(ComparisonViewMode.overlay);
    batch.setOverlayOpacity(0.7);
    batch.setSyncZoomEnabled(false);
    batch.setSideBySide(true);
    expect(batchContainer.read(batchRestorationProvider).comparisonMode, ComparisonViewMode.sideBySide);
    batch.setSideBySide(false);
    expect(batchContainer.read(batchRestorationProvider).comparisonMode, ComparisonViewMode.split);

    batch.addFiles(const <SelectedDocumentFile>[
      SelectedDocumentFile(name: 'a.png', path: '/tmp/a.png', sizeBytes: 10),
      SelectedDocumentFile(name: 'b.png', path: '/tmp/b.png', sizeBytes: 10),
    ]);
    batch.removeFileAt(1);
    expect(batchContainer.read(batchRestorationProvider).queuedFiles.length, 1);

    await batch.runBatch(outputDirOverride: tmpRoot.path);
    expect(batchContainer.read(batchRestorationProvider).queuePhase, BatchQueuePhase.completed);

    batchBackend.emitStreamError = true;
    await batch.runBatch(outputDirOverride: tmpRoot.path);
    expect(batchContainer.read(batchRestorationProvider).queuePhase, BatchQueuePhase.failed);

    batchBackend.throwOnPreview = true;
    await batch.inspectImagePath('/tmp/a.png');
    expect(batchContainer.read(batchRestorationProvider).errorMessage, contains('Preview inspection failed'));

    batch.clearQueue();
    expect(batchContainer.read(batchRestorationProvider).queuedFiles, isEmpty);

    final _FailingViewerBackend viewerBackend = _FailingViewerBackend();
    final ProviderContainer viewerContainer = ProviderContainer(
      overrides: [
        pdfViewerBackendProvider.overrideWithValue(viewerBackend),
        rgbaImageDecoderProvider.overrideWithValue(_syncTestImageDecoder),
      ],
    );
    addTearDown(viewerContainer.dispose);

    final DocumentViewerController viewer = viewerContainer.read(documentViewerProvider.notifier);
    await viewer.openDocument(path: '/tmp/demo.pdf', displayName: 'Demo PDF');
    await viewer.nextPage();
    expect(viewerContainer.read(documentViewerProvider).currentPageIndex, 1);
    await viewer.previousPage();
    expect(viewerContainer.read(documentViewerProvider).currentPageIndex, 0);

    await viewer.setZoom(2.0);
    await viewer.zoomIn();
    await viewer.zoomOut();
    await viewer.resetZoom();
    expect(viewerContainer.read(documentViewerProvider).zoom, 1.0);

    viewer.toggleThumbnails();
    viewer.toggleOutline();
    viewer.toggleAnnotationsPanel();
    viewer.toggleInspector();
    viewer.setShowReadingOrderOverlay(false);
    viewer.setShowUncertaintyOnly(true);
    await viewer.refreshPageInspection();
    viewer.selectInspectorBlock(1);
    viewer.selectInspectorBlock(1);

    viewer.setAnnotationTool(ViewerAnnotationTool.note);
    viewer.setAnnotationTool(ViewerAnnotationTool.ink);
    viewer.setAnnotationTool(ViewerAnnotationTool.box);
    await viewer.addInkAnnotation(points: const <FfiNormalizedPoint>[
      FfiNormalizedPoint(x: 0.1, y: 0.1),
      FfiNormalizedPoint(x: 0.3, y: 0.3),
    ]);

    viewerBackend.shouldFailMutation = true;
    await viewer.addRectAnnotation(
      kind: FfiPdfAnnotationKind.highlight,
      x0: 0.2,
      y0: 0.2,
      x1: 0.5,
      y1: 0.3,
    );
    expect(viewerContainer.read(documentViewerProvider).errorMessage, contains('Unable to save annotation'));
    await viewer.deleteAnnotation(
      const FfiPdfAnnotation(
        id: 'a1',
        pageIndex: 0,
        annotIndex: 0,
        kind: FfiPdfAnnotationKind.note,
        x0: 0.1,
        y0: 0.1,
        x1: 0.2,
        y1: 0.2,
        color: kDefaultHighlightColor,
        inkStrokes: <FfiPdfInkStroke>[],
      ),
    );
    expect(viewerContainer.read(documentViewerProvider).errorMessage, contains('Unable to delete annotation'));
    await viewer.exportDocument(
      dstPathOrDir: tmpRoot.path,
      fileStem: 'demo',
      options: const FfiPdfExportOptions(
        format: FfiPdfExportFormat.json,
        pageIndices: null,
        dpi: 150,
        jpegQuality: 90,
        includeArchivalXmp: true,
        includeAnnotations: true,
      ),
    );
    expect(viewerContainer.read(documentViewerProvider).errorMessage, contains('Unable to export'));
    await viewer.rotateCurrentPage(90);
    expect(viewerContainer.read(documentViewerProvider).errorMessage, contains('Unable to rotate'));
    await viewer.moveCurrentPage(1);
    expect(viewerContainer.read(documentViewerProvider).errorMessage, contains('Unable to reorder'));
    await viewer.deleteCurrentPage();
    expect(viewerContainer.read(documentViewerProvider).errorMessage, contains('Unable to delete page'));
    expect(
      await viewer.extractPageRange(dstPath: '${tmpRoot.path}/ex.pdf', startPage: 0, endPage: 0),
      0,
    );
    expect(viewerContainer.read(documentViewerProvider).errorMessage, contains('Unable to extract'));
    await viewer.updateMetadata(const FfiPdfMetadataPatch(
      title: FfiMetadataFieldPatch.set_('X'),
      author: FfiMetadataFieldPatch.preserve(),
      subject: FfiMetadataFieldPatch.preserve(),
      keywords: FfiMetadataFieldPatch.preserve(),
      creator: FfiMetadataFieldPatch.preserve(),
      producer: FfiMetadataFieldPatch.preserve(),
      creationDate: FfiMetadataFieldPatch.preserve(),
      modificationDate: FfiMetadataFieldPatch.preserve(),
      stripXmpMetadata: false,
    ));
    expect(viewerContainer.read(documentViewerProvider).errorMessage, contains('Unable to update metadata'));
    await viewer.stripMetadata();
    expect(viewerContainer.read(documentViewerProvider).errorMessage, contains('Unable to strip metadata'));
    await viewer.refreshPageInspection();
    expect(viewerContainer.read(documentViewerProvider).errorMessage, contains('Processing inspection failed'));

    final ui.Image decoded = await decodeRgbaPixels(
      Uint8List.fromList(List<int>.filled(2 * 2 * 4, 255)),
      2,
      2,
    );
    decoded.dispose();

    expect(AdaptiveLayout.isTouchFirst(WindowSizeClass.compact), isTrue);
    expect(AdaptiveLayout.isTouchFirst(WindowSizeClass.expanded), isFalse);
    const AppSettingsState s1 = AppSettingsState();
    const AppSettingsState s2 = AppSettingsState();
    expect(s1 == s2, isTrue);
    expect(s1.hashCode, s2.hashCode);
    expect(DocIntelSemanticColors.light.confidenceHigh, isNotNull);
  });

  testWidgets('ModelsScreen single-ONNX import dialog & desktop/mobile shell menus execute cleanly',
      (WidgetTester tester) async {
    final Directory tmpRoot = Directory.systemTemp.createTempSync('docintel_ui_reg_');
    addTearDown(() => tmpRoot.deleteSync(recursive: true));
    final File onnxFile = File('${tmpRoot.path}${Platform.pathSeparator}custom_det.onnx')
      ..writeAsBytesSync(<int>[1, 2, 3]);
    final _MutableModelsFfi modelsFfi = _MutableModelsFfi();
    final _MutableLibraryFfi libFfi = _MutableLibraryFfi();
    final _StubFileSelector selector = _StubFileSelector(<String>[onnxFile.path]);

    final AppPaths paths = AppPaths(
      dataDir: Directory('${tmpRoot.path}/data')..createSync(recursive: true),
      modelsDir: Directory('${tmpRoot.path}/models')..createSync(recursive: true),
      cacheDir: Directory('${tmpRoot.path}/cache')..createSync(recursive: true),
      tempDir: Directory('${tmpRoot.path}/tmp')..createSync(recursive: true),
    );

    tester.view.physicalSize = const Size(1280, 800);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);

    await tester.pumpWidget(
      ProviderScope(
        overrides: [
          docIntelFfiProvider.overrideWithValue(modelsFfi),
          appPathsProvider.overrideWith((Ref ref) async => paths),
          fileSelectorBackendProvider.overrideWithValue(selector),
        ],
        child: const MaterialApp(
          home: Scaffold(body: ModelsScreen()),
        ),
      ),
    );
    await tester.pumpAndSettle();

    await tester.tap(find.byKey(const Key('models-import-offline-button')));
    await tester.pumpAndSettle();
    expect(find.text('Offline Model Verification'), findsOneWidget);
    await tester.enterText(find.widgetWithText(TextField, 'Expected SHA-256 (64 hex)'), 'abcd1234');
    await tester.tap(find.text('Import'));
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('model-item-custom_det')), findsOneWidget);

    tester.view.physicalSize = const Size(390, 844);
    await tester.pumpWidget(
      ProviderScope(
        overrides: [
          docIntelFfiProvider.overrideWithValue(libFfi),
          appPathsProvider.overrideWith((Ref ref) async => paths),
          fileSelectorBackendProvider.overrideWithValue(selector),
        ],
        child: const DocIntelApp(),
      ),
    );
    await tester.pumpAndSettle();

    await tester.tap(find.byKey(const Key('mobile-shell-menu-button')));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Keyboard Shortcuts'));
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('shortcuts-help-dialog')), findsOneWidget);
    await tester.tap(find.byKey(const Key('shortcuts-help-close-button')));
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('shortcuts-help-dialog')), findsNothing);
    expect(tester.takeException(), isNull);

    // Also test mobile overflow menu offline/theme items
    for (final String menuKey in const <String>[
      'mobile-menu-offline',
      'mobile-menu-theme',
    ]) {
      await tester.tap(find.byKey(const Key('mobile-shell-menu-button')));
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(Key(menuKey)));
      await tester.pumpAndSettle();
    }

    // Switch back to expanded desktop viewport & exercise desktop MenuBar menus!
    tester.view.physicalSize = const Size(1280, 800);
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const Key('desktop-menu-navigate')));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const Key('desktop-menu-nav-models')));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const Key('desktop-menu-privacy')));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const Key('desktop-menu-cycle-theme')));
    await tester.pumpAndSettle();
    expect(tester.takeException(), isNull);
  });

  test('FfiBatchRestorationBackend, FfiPdfViewerBackend, and DocIntelSemanticColors delegators work',
      () async {
    final _StubFullFfi fullFfi = _StubFullFfi();
    final FfiBatchRestorationBackend batchWrap = FfiBatchRestorationBackend(fullFfi);
    final FfiRestorationConfig cfg = const BatchRestorationState().toFfiConfig();
    await batchWrap.restoreImagePreview(srcPath: '/a.png', config: cfg);
    await batchWrap.runImageBatchRestoration(
      items: const <FfiBatchImageSpec>[],
      config: cfg,
    );
    expect(
      await batchWrap
          .streamImageBatchRestoration(
            jobId: 'j1',
            items: const <FfiBatchImageSpec>[],
            config: cfg,
          )
          .toList(),
      isEmpty,
    );
    expect(await batchWrap.pauseJob('j1'), isTrue);
    expect(await batchWrap.resumeJob('j1'), isTrue);
    expect(await batchWrap.cancelJob('j1'), isTrue);

    final FfiPdfViewerBackend pdfWrap = FfiPdfViewerBackend(fullFfi);
    final FfiOpenedPdfDocument doc = await pdfWrap.openDocument('/x.pdf');
    expect(doc.docId, 'stub-doc');
    await pdfWrap.renderPreview(docId: 'stub-doc', pageIndex: 0, dpi: 72);
    await pdfWrap.renderViewportTiles(docId: 'stub-doc', pageIndex: 0, dpi: 150);
    await pdfWrap.listAnnotations(path: '/x.pdf');
    await pdfWrap.addAnnotations(srcPath: '/x.pdf', dstPath: '/x.pdf', annotations: const <FfiNewPdfAnnotation>[]);
    await pdfWrap.deleteAnnotation(srcPath: '/x.pdf', dstPath: '/x.pdf', pageIndex: 0, annotId: 'a');
    await pdfWrap.exportDocument(
      srcPath: '/x.pdf',
      dstPathOrDir: '/tmp',
      fileStem: 'x',
      options: const FfiPdfExportOptions(
        format: FfiPdfExportFormat.json,
        pageIndices: null,
        dpi: 150,
        jpegQuality: 90,
        includeArchivalXmp: true,
        includeAnnotations: false,
      ),
    );
    await pdfWrap.rotatePage(srcPath: '/x.pdf', dstPath: '/x.pdf', pageIndex: 0, deltaDegrees: 90);
    await pdfWrap.deletePage(srcPath: '/x.pdf', dstPath: '/x.pdf', pageIndex: 0);
    await pdfWrap.reorderPages(srcPath: '/x.pdf', dstPath: '/x.pdf', newOrder: const <int>[0]);
    await pdfWrap.extractPages(srcPath: '/x.pdf', dstPath: '/out.pdf', startPage: 0, endPage: 0);
    await pdfWrap.updateMetadata(
      srcPath: '/x.pdf',
      dstPath: '/x.pdf',
      patch: const FfiPdfMetadataPatch(
        title: FfiMetadataFieldPatch.preserve(),
        author: FfiMetadataFieldPatch.preserve(),
        subject: FfiMetadataFieldPatch.preserve(),
        keywords: FfiMetadataFieldPatch.preserve(),
        creator: FfiMetadataFieldPatch.preserve(),
        producer: FfiMetadataFieldPatch.preserve(),
        creationDate: FfiMetadataFieldPatch.preserve(),
        modificationDate: FfiMetadataFieldPatch.preserve(),
        stripXmpMetadata: false,
      ),
    );
    await pdfWrap.stripMetadata(srcPath: '/x.pdf', dstPath: '/x.pdf');
    await pdfWrap.inspectPageProcessing(path: '/x.pdf', pageIndex: 0);
    expect(await pdfWrap.closeDocument('stub-doc'), isTrue);

    final DocIntelSemanticColors copied = DocIntelSemanticColors.light.copyWith(
      offlineVerified: const Color(0xFF00AA00),
    );
    final DocIntelSemanticColors lerped = copied.lerp(DocIntelSemanticColors.dark, 0.5);
    expect(lerped.confidenceHigh, isNotNull);
  });
}

class _StubFullFfi extends DocIntelFfiService {
  @override
  Future<void> ensureInitialized({ExternalLibrary? externalLibrary}) async {}

  @override
  Future<FfiImageComparisonResult> restoreImagePreview({
    required String srcPath,
    String? dstPath,
    required FfiRestorationConfig config,
    int maxPreviewEdgePx = 1280,
    FfiDeviceTier? tier,
  }) async {
    final Uint8List buf = Uint8List(4 * 4 * 4);
    return FfiImageComparisonResult(
      widthPx: 4,
      heightPx: 4,
      beforeRgbaBytes: buf,
      afterRgbaBytes: buf,
      metrics: _ScriptedBatchBackend._metrics,
      timings: const FfiStageTimingsReport(
        cropMs: 1.0,
        geometryMs: 1.0,
        denoiseMs: 1.0,
        illuminationMs: 1.0,
        toneMs: 1.0,
        sharpenScaleMs: 1.0,
        totalMs: 6.0,
      ),
      savedOutputPath: dstPath,
      savedOutputBytes: BigInt.from(0),
    );
  }

  @override
  Future<FfiBatchRestorationSummary> runImageBatchRestoration({
    String? jobId,
    required List<FfiBatchImageSpec> items,
    required FfiRestorationConfig config,
    FfiDeviceTier? tier,
  }) async =>
      const FfiBatchRestorationSummary(
        total: 0,
        succeededCount: 0,
        failedCount: 0,
        cancelled: false,
        effectiveWorkers: 1,
        totalElapsedMs: 1.0,
        outcomes: <FfiBatchImageOutcome>[],
      );

  @override
  Stream<FfiBatchStreamEvent> streamImageBatchRestoration({
    required String jobId,
    required List<FfiBatchImageSpec> items,
    required FfiRestorationConfig config,
    FfiDeviceTier? tier,
  }) =>
      const Stream<FfiBatchStreamEvent>.empty();

  @override
  Future<bool> pauseJob(String jobId) async => true;

  @override
  Future<bool> resumeJob(String jobId) async => true;

  @override
  Future<bool> cancelJob(String jobId) async => true;

  @override
  Future<FfiOpenedPdfDocument> openPdfDocument({
    required String path,
    FfiDeviceTier? tier,
  }) async =>
      const FfiOpenedPdfDocument(
        docId: 'stub-doc',
        pageCount: 1,
        pageSizesPt: <FfiPdfPageSizePt>[FfiPdfPageSizePt(widthPt: 595, heightPt: 842)],
        metadata: FfiPdfMetadata(),
        bookmarks: <FfiPdfBookmark>[],
      );

  @override
  Future<bool> closePdfDocument(String docId) async => true;

  @override
  Future<FfiRenderedPdfBitmap> renderPdfPagePreview({
    required String docId,
    required int pageIndex,
    required int dpi,
    int? maxWidthPx,
    int? maxHeightPx,
  }) async =>
      FfiRenderedPdfBitmap(width: 2, height: 2, rgbaBytes: Uint8List(16));

  @override
  Future<FfiViewportTileBatch> renderPdfViewportTiles({
    required String docId,
    required int pageIndex,
    required int dpi,
    int tileSizePx = 512,
    double viewportX0 = 0.0,
    double viewportY0 = 0.0,
    double viewportX1 = 1.0,
    double viewportY1 = 1.0,
  }) async =>
      const FfiViewportTileBatch(
        grid: FfiPdfGridInfo(cols: 1, rows: 1, fullWidthPx: 2, fullHeightPx: 2, tileSizePx: 512),
        tiles: <FfiRenderedPdfTile>[],
      );

  @override
  Future<List<FfiPdfAnnotation>> listPdfAnnotations({
    required String path,
    int? pageIndex,
    FfiDeviceTier? tier,
  }) async =>
      const <FfiPdfAnnotation>[];

  @override
  Future<List<FfiPdfAnnotation>> addPdfAnnotations({
    required String srcPath,
    required String dstPath,
    required List<FfiNewPdfAnnotation> annotations,
    FfiDeviceTier? tier,
  }) async =>
      const <FfiPdfAnnotation>[];

  @override
  Future<List<FfiPdfAnnotation>> deletePdfAnnotation({
    required String srcPath,
    required String dstPath,
    required int pageIndex,
    required String annotId,
    FfiDeviceTier? tier,
  }) async =>
      const <FfiPdfAnnotation>[];

  @override
  Future<List<FfiExportedFile>> exportPdfDocument({
    required String srcPath,
    required String dstPathOrDir,
    required String fileStem,
    required FfiPdfExportOptions options,
    FfiDeviceTier? tier,
  }) async =>
      const <FfiExportedFile>[];

  @override
  Future<int> rotatePdfPage({
    required String srcPath,
    required String dstPath,
    required int pageIndex,
    required int deltaDegrees,
    FfiDeviceTier? tier,
  }) async =>
      1;

  @override
  Future<int> deletePdfPage({
    required String srcPath,
    required String dstPath,
    required int pageIndex,
    FfiDeviceTier? tier,
  }) async =>
      1;

  @override
  Future<int> reorderPdfPages({
    required String srcPath,
    required String dstPath,
    required List<int> newOrder,
    FfiDeviceTier? tier,
  }) async =>
      1;

  @override
  Future<int> extractPdfPages({
    required String srcPath,
    required String dstPath,
    required int startPage,
    required int endPage,
    FfiDeviceTier? tier,
  }) async =>
      1;

  @override
  Future<FfiPdfMetadata> updatePdfMetadata({
    required String srcPath,
    required String dstPath,
    required FfiPdfMetadataPatch patch,
    FfiDeviceTier? tier,
  }) async =>
      const FfiPdfMetadata();

  @override
  Future<FfiPdfMetadata> stripPdfMetadata({
    required String srcPath,
    required String dstPath,
    FfiDeviceTier? tier,
  }) async =>
      const FfiPdfMetadata();

  @override
  Future<FfiPageProcessingInspection> inspectPdfPageProcessing({
    required String path,
    required int pageIndex,
    FfiDeviceTier? tier,
  }) async =>
      const FfiPageProcessingInspection(
        pageIndex: 0,
        blocks: <FfiInspectorOverlayBlock>[],
        recoveredDirectCount: 0,
        recoveredOcrCount: 0,
        inferredCount: 0,
        uncertainCount: 0,
        handwritingCount: 0,
        meanConfidence: 1.0,
        uncertaintyReport: FfiUncertaintyReport(
          totalWords: 0,
          uncertainWordCount: 0,
          handwrittenWordCount: 0,
          abstainedLineCount: 0,
          handwritingSuspected: false,
          indicators: <FfiUncertaintyIndicator>[],
        ),
      );
}

