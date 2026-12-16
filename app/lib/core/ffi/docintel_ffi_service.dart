import 'dart:io';

import 'package:flutter/foundation.dart' show visibleForTesting;
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart';

import 'generated/api.dart' as ffi_api;
import 'generated/frb_generated.dart';

export 'generated/api.dart'
    show
        FfiAppSettings,
        FfiBatchImageOutcome,
        FfiBatchImageSpec,
        FfiBatchRestorationSummary,
        FfiBatchStreamEvent,
        FfiBatchStreamEvent_Finished,
        FfiBatchStreamEvent_ItemCompleted,
        FfiBatchStreamEvent_Paused,
        FfiBatchStreamEvent_Resumed,
        FfiBatchStreamEvent_Started,
        FfiBufferEcho,
        FfiCategoryScore,
        FfiComparisonQualityMetrics,
        FfiCuratedStarterPack,
        FfiDeviceTier,
        FfiDocumentSearchHit,
        FfiEnhancedScanPageResult,
        FfiEnhancedWordOverlay,
        FfiEpBenchmarkEntry,
        FfiEpBenchmarkReport,
        FfiExportedFile,
        FfiExtractedKeyValue,
        FfiHardwareCapabilityReport,
        FfiImageComparisonResult,
        FfiImageOcrResult,
        FfiInstalledModelRecord,
        FfiInspectorBlockKind,
        FfiInspectorOverlayBlock,
        FfiInspectorProvenance,
        FfiJobEvent,
        FfiJobEvent_Cancelled,
        FfiJobEvent_Completed,
        FfiJobEvent_Progress,
        FfiJobEvent_Started,
        FfiLibraryDocument,
        FfiLibrarySearchHit,
        FfiLibraryWorkspaceOverview,
        FfiLocalAiReport,
        FfiMetadataFieldPatch,
        FfiMetadataFieldPatch_Clear,
        FfiMetadataFieldPatch_Preserve,
        FfiMetadataFieldPatch_Set,
        FfiModelDownloadEvent,
        FfiModelDownloadEvent_Finished,
        FfiModelDownloadEvent_Progress,
        FfiModelDownloadEvent_Started,
        FfiModelInstallSource,
        FfiModelPackageKind,
        FfiModelPackageTier,
        FfiNewPdfAnnotation,
        FfiNormalizedBox,
        FfiNormalizedPoint,
        FfiNormalizedQuad,
        FfiOcrBlock,
        FfiOcrDocumentSummary,
        FfiOcrEngineStatus,
        FfiOcrPageProgress,
        FfiOcrPageResult,
        FfiBatchOcrStreamEvent,
        FfiBatchOcrStreamEvent_DocCompleted,
        FfiBatchOcrStreamEvent_Finished,
        FfiBatchOcrStreamEvent_Started,
        FfiBatchOcrSummary,
        FfiOcrStreamEvent,
        FfiOcrStreamEvent_Finished,
        FfiOcrStreamEvent_PageCompleted,
        FfiOcrStreamEvent_Paused,
        FfiOcrStreamEvent_Resumed,
        FfiOcrStreamEvent_Started,
        FfiOcrWord,
        FfiOpenedPdfDocument,
        FfiPageProcessingInspection,
        FfiPdfAnnotation,
        FfiPdfAnnotationColor,
        FfiPdfAnnotationKind,
        FfiPdfBookmark,
        FfiPdfExportFormat,
        FfiPdfExportOptions,
        FfiPdfGridInfo,
        FfiPdfInkStroke,
        FfiPdfMergeResult,
        FfiPdfMetadata,
        FfiPdfMetadataPatch,
        FfiPdfOcrResult,
        FfiPdfPageSizePt,
        FfiPdfRedactionBox,
        FfiPdfRedactionResult,
        FfiPdfSplitChunk,
        FfiPdfSplitResult,
        FfiProcessingAccuracyTier,
        FfiProcessingPresetKind,
        FfiProcessingProfile,
        FfiProcessingProfilesSnapshot,
        FfiProfileCompanionFormat,
        FfiProfileCompressionKind,
        FfiProfileEpPreference,
        FfiProfileOutputMode,
        FfiReconstructExportResult,
        FfiReconstructFormat,
        FfiReconstructHighlightSpan,
        FfiReconstructOptions,
        FfiReconstructPageDiff,
        FfiReconstructionReport,
        FfiRenderedPdfBitmap,
        FfiRenderedPdfTile,
        FfiResourceLimits,
        FfiRestorationConfig,
        FfiRestorationPreset,
        FfiRestorationTuning,
        FfiRestoredPdfResult,
        FfiSearchablePdfExportResult,
        FfiStageTimingsReport,
        FfiStorageCacheStats,
        FfiSubsystemInfo,
        FfiSummarySentence,
        FfiTileCacheStats,
        FfiTranslatedSegment,
        FfiTranslationReport,
        FfiUncertaintyIndicator,
        FfiUncertaintyReason,
        FfiUncertaintyReport,
        FfiViewportTileBatch,
        FfiWorkspaceSettings;

/// Typed Dart facade wrapping the generated `flutter_rust_bridge` v2 Rust bindings.
class DocIntelFfiService {
  DocIntelFfiService();

  static bool _initialized = false;
  static Future<void>? _initFuture;
  static ffi_api.FfiDeviceTier? _probedDeviceTier;

  /// Fallback platform tier before Rust hardware probe completes or when bridge is unavailable.
  static ffi_api.FfiDeviceTier get platformFallbackTier {
    if (Platform.isAndroid || Platform.isIOS) {
      return ffi_api.FfiDeviceTier.lowResourceMobile;
    }
    return ffi_api.FfiDeviceTier.standardMobileOrLaptop;
  }

  /// Active hardware device tier resolved via offline Rust OS capability probe.
  ffi_api.FfiDeviceTier get effectiveDeviceTier =>
      _probedDeviceTier ?? platformFallbackTier;

  /// Initializes the Rust FFI bridge idempotently and caches the probed host [FfiDeviceTier].
  Future<void> ensureInitialized({ExternalLibrary? externalLibrary}) async {
    if (_initialized) {
      return;
    }
    _initFuture ??= _initializeInternal(externalLibrary: externalLibrary);
    await _initFuture;
  }

  Future<void> _initializeInternal({ExternalLibrary? externalLibrary}) async {
    try {
      final ExternalLibrary? resolved =
          externalLibrary ?? _resolveDefaultLibrary();
      await RustLib.init(externalLibrary: resolved);
      _initialized = true;
      _probedDeviceTier ??= await ffi_api.getProbedDeviceTier();
    } catch (err) {
      _initFuture = null;
      rethrow;
    }
  }

  /// Computes ordered native FFI library candidate paths for the active OS (`v2-6.1.1`).
  @visibleForTesting
  static List<String> libraryCandidatePaths({
    required String operatingSystem,
    required String resolvedExecutablePath,
  }) {
    if (operatingSystem == 'android') {
      return const <String>[];
    }

    final String sep = operatingSystem == 'windows' ? '\\' : '/';
    final int slashIdx = resolvedExecutablePath.lastIndexOf(RegExp(r'[/\\]'));
    final String? exeDir =
        slashIdx > 0 ? resolvedExecutablePath.substring(0, slashIdx) : null;

    if (operatingSystem == 'ios') {
      return <String>[
        if (exeDir != null) ...<String>[
          '$exeDir/Frameworks/docintel_ffi.framework/docintel_ffi',
          '$exeDir/Frameworks/libdocintel_ffi.dylib',
        ],
      ];
    }

    final String libFile = switch (operatingSystem) {
      'windows' => 'docintel_ffi.dll',
      'macos' => 'libdocintel_ffi.dylib',
      'linux' => 'libdocintel_ffi.so',
      _ => '',
    };
    if (libFile.isEmpty) {
      return const <String>[];
    }

    final List<String> candidates = <String>[];
    if (exeDir != null && exeDir.isNotEmpty) {
      if (operatingSystem == 'macos') {
        candidates.add('$exeDir/../Frameworks/$libFile');
        candidates.add(
          '$exeDir/../Frameworks/docintel_ffi.framework/docintel_ffi',
        );
      }
      candidates.add('$exeDir$sep$libFile');
      candidates.add('$exeDir${sep}lib$sep$libFile');
    }

    candidates.addAll(<String>[
      libFile,
      'lib$sep$libFile',
      'target${sep}release$sep$libFile',
      'target${sep}debug$sep$libFile',
      '..${sep}target${sep}release$sep$libFile',
      '..${sep}target${sep}debug$sep$libFile',
    ]);
    return candidates;
  }

  /// Resolves the local dynamic/process library when running from a packaged desktop/iOS
  /// bundle or local Cargo build directory. Returns `null` on Android where FRB uses `jniLibs`.
  static ExternalLibrary? _resolveDefaultLibrary() {
    if (Platform.isAndroid) {
      return null;
    }
    final List<String> candidates = libraryCandidatePaths(
      operatingSystem: Platform.operatingSystem,
      resolvedExecutablePath: Platform.resolvedExecutable,
    );
    for (final String candidate in candidates) {
      if (File(candidate).existsSync()) {
        return ExternalLibrary.open(candidate);
      }
    }
    if (Platform.isIOS) {
      // Statically linked `libdocintel_ffi.a` via `-force_load` resolves symbols from the main process image.
      return ExternalLibrary.process(iKnowHowToUseIt: true);
    }
    return null;
  }

  /// Resets initialization flag in tests when disposing `RustLib`.
  static void resetForTest() {
    _initialized = false;
    _initFuture = null;
    _probedDeviceTier = null;
    RustLib.dispose();
  }

  Future<ffi_api.FfiDeviceTier> getProbedDeviceTier() async {
    await ensureInitialized();
    return effectiveDeviceTier;
  }

  Future<List<ffi_api.FfiSubsystemInfo>> getRuntimeTopology() async {
    await ensureInitialized();
    return ffi_api.getRuntimeTopology();
  }

  Future<ffi_api.FfiResourceLimits> getDefaultResourceLimits(
    ffi_api.FfiDeviceTier tier,
  ) async {
    await ensureInitialized();
    return ffi_api.getDefaultResourceLimits(tier: tier);
  }

  Future<void> validateImageDimensions(
    ffi_api.FfiDeviceTier tier, {
    required int width,
    required int height,
  }) async {
    await ensureInitialized();
    return ffi_api.validateImageDimensionsFfi(
      tier: tier,
      width: width,
      height: height,
    );
  }

  Future<void> validateRelativePath(String relPath) async {
    await ensureInitialized();
    return ffi_api.validateRelativePathFfi(relPath: relPath);
  }

  Future<ffi_api.FfiBufferEcho> echoZeroCopyBuffer(Uint8List bytes) async {
    await ensureInitialized();
    return ffi_api.echoZeroCopyBuffer(bytes: bytes);
  }

  Stream<ffi_api.FfiJobEvent> runCancellableProbeStream({
    required String jobId,
    required int totalSteps,
    int stepDelayMs = 10,
  }) async* {
    await ensureInitialized();
    yield* ffi_api.runCancellableProbeStream(
      jobId: jobId,
      totalSteps: totalSteps,
      stepDelayMs: stepDelayMs,
    );
  }

  Future<bool> cancelJob(String jobId) async {
    await ensureInitialized();
    return ffi_api.cancelJob(jobId: jobId);
  }

  Future<bool> pauseJob(String jobId) async {
    await ensureInitialized();
    return ffi_api.pauseJob(jobId: jobId);
  }

  Future<bool> resumeJob(String jobId) async {
    await ensureInitialized();
    return ffi_api.resumeJob(jobId: jobId);
  }

  Future<ffi_api.FfiOpenedPdfDocument> openPdfDocument({
    required String path,
    ffi_api.FfiDeviceTier? tier,
  }) async {
    await ensureInitialized();
    return ffi_api.openPdfDocument(
      path: path,
      tier: tier ?? effectiveDeviceTier,
    );
  }

  Future<bool> closePdfDocument(String docId) async {
    await ensureInitialized();
    return ffi_api.closePdfDocument(docId: docId);
  }

  Future<ffi_api.FfiRenderedPdfBitmap> renderPdfPagePreview({
    required String docId,
    required int pageIndex,
    required int dpi,
    int? maxWidthPx,
    int? maxHeightPx,
  }) async {
    await ensureInitialized();
    return ffi_api.renderPdfPagePreview(
      docId: docId,
      pageIndex: pageIndex,
      dpi: dpi,
      maxWidthPx: maxWidthPx,
      maxHeightPx: maxHeightPx,
    );
  }

  Future<ffi_api.FfiViewportTileBatch> renderPdfViewportTiles({
    required String docId,
    required int pageIndex,
    required int dpi,
    int tileSizePx = 512,
    double viewportX0 = 0.0,
    double viewportY0 = 0.0,
    double viewportX1 = 1.0,
    double viewportY1 = 1.0,
  }) async {
    await ensureInitialized();
    return ffi_api.renderPdfViewportTiles(
      docId: docId,
      pageIndex: pageIndex,
      dpi: dpi,
      tileSizePx: tileSizePx,
      viewportX0: viewportX0,
      viewportY0: viewportY0,
      viewportX1: viewportX1,
      viewportY1: viewportY1,
    );
  }

  Future<ffi_api.FfiTileCacheStats> getPdfTileCacheStats() async {
    await ensureInitialized();
    return ffi_api.getPdfTileCacheStats();
  }

  Future<List<ffi_api.FfiPdfAnnotation>> listPdfAnnotations({
    required String path,
    int? pageIndex,
    ffi_api.FfiDeviceTier? tier,
  }) async {
    await ensureInitialized();
    return ffi_api.listPdfAnnotations(
      path: path,
      pageIndex: pageIndex,
      tier: tier ?? effectiveDeviceTier,
    );
  }

  Future<List<ffi_api.FfiPdfAnnotation>> addPdfAnnotations({
    required String srcPath,
    required String dstPath,
    required List<ffi_api.FfiNewPdfAnnotation> annotations,
    ffi_api.FfiDeviceTier? tier,
  }) async {
    await ensureInitialized();
    return ffi_api.addPdfAnnotations(
      srcPath: srcPath,
      dstPath: dstPath,
      annotations: annotations,
      tier: tier ?? effectiveDeviceTier,
    );
  }

  Future<List<ffi_api.FfiPdfAnnotation>> deletePdfAnnotation({
    required String srcPath,
    required String dstPath,
    required int pageIndex,
    required String annotId,
    ffi_api.FfiDeviceTier? tier,
  }) async {
    await ensureInitialized();
    return ffi_api.deletePdfAnnotation(
      srcPath: srcPath,
      dstPath: dstPath,
      pageIndex: pageIndex,
      annotId: annotId,
      tier: tier ?? effectiveDeviceTier,
    );
  }

  /// Permanently burns opaque black redaction regions into `dstPath`, stripping
  /// underlying text operators & overlapping annotations (`v1.1-2.1.1`).
  Future<ffi_api.FfiPdfRedactionResult> applyPdfRedactions({
    required String srcPath,
    required String dstPath,
    required List<ffi_api.FfiPdfRedactionBox> redactions,
    int? rasterDpi,
    ffi_api.FfiDeviceTier? tier,
  }) async {
    await ensureInitialized();
    return ffi_api.applyPdfRedactions(
      srcPath: srcPath,
      dstPath: dstPath,
      redactions: redactions,
      rasterDpi: rasterDpi,
      tier: tier ?? effectiveDeviceTier,
    );
  }

  Future<List<ffi_api.FfiExportedFile>> exportPdfDocument({
    required String srcPath,
    required String dstPathOrDir,
    required String fileStem,
    required ffi_api.FfiPdfExportOptions options,
    ffi_api.FfiDeviceTier? tier,
  }) async {
    await ensureInitialized();
    return ffi_api.exportPdfDocument(
      srcPath: srcPath,
      dstPathOrDir: dstPathOrDir,
      fileStem: fileStem,
      options: options,
      tier: tier ?? effectiveDeviceTier,
    );
  }

  Future<ffi_api.FfiPdfMetadata> updatePdfMetadata({
    required String srcPath,
    required String dstPath,
    required ffi_api.FfiPdfMetadataPatch patch,
    ffi_api.FfiDeviceTier? tier,
  }) async {
    await ensureInitialized();
    return ffi_api.updatePdfMetadata(
      srcPath: srcPath,
      dstPath: dstPath,
      patch: patch,
      tier: tier ?? effectiveDeviceTier,
    );
  }

  Future<ffi_api.FfiPdfMetadata> stripPdfMetadata({
    required String srcPath,
    required String dstPath,
    ffi_api.FfiDeviceTier? tier,
  }) async {
    await ensureInitialized();
    return ffi_api.stripPdfMetadata(
      srcPath: srcPath,
      dstPath: dstPath,
      tier: tier ?? effectiveDeviceTier,
    );
  }

  Future<int> rotatePdfPage({
    required String srcPath,
    required String dstPath,
    required int pageIndex,
    required int deltaDegrees,
    ffi_api.FfiDeviceTier? tier,
  }) async {
    await ensureInitialized();
    return ffi_api.rotatePdfPage(
      srcPath: srcPath,
      dstPath: dstPath,
      pageIndex: pageIndex,
      deltaDegrees: deltaDegrees,
      tier: tier ?? effectiveDeviceTier,
    );
  }

  Future<int> deletePdfPage({
    required String srcPath,
    required String dstPath,
    required int pageIndex,
    ffi_api.FfiDeviceTier? tier,
  }) async {
    await ensureInitialized();
    return ffi_api.deletePdfPage(
      srcPath: srcPath,
      dstPath: dstPath,
      pageIndex: pageIndex,
      tier: tier ?? effectiveDeviceTier,
    );
  }

  Future<int> reorderPdfPages({
    required String srcPath,
    required String dstPath,
    required List<int> newOrder,
    ffi_api.FfiDeviceTier? tier,
  }) async {
    await ensureInitialized();
    return ffi_api.reorderPdfPagesFfi(
      srcPath: srcPath,
      dstPath: dstPath,
      newOrder: newOrder,
      tier: tier ?? effectiveDeviceTier,
    );
  }

  Future<int> extractPdfPages({
    required String srcPath,
    required String dstPath,
    required int startPage,
    required int endPage,
    ffi_api.FfiDeviceTier? tier,
  }) async {
    await ensureInitialized();
    return ffi_api.extractPdfPagesFfi(
      srcPath: srcPath,
      dstPath: dstPath,
      startPage: startPage,
      endPage: endPage,
      tier: tier ?? effectiveDeviceTier,
    );
  }

  Future<ffi_api.FfiImageComparisonResult> restoreImagePreview({
    required String srcPath,
    String? dstPath,
    required ffi_api.FfiRestorationConfig config,
    int maxPreviewEdgePx = 1280,
    ffi_api.FfiDeviceTier? tier,
  }) async {
    await ensureInitialized();
    return ffi_api.restoreImagePreview(
      srcPath: srcPath,
      dstPath: dstPath,
      config: config,
      maxPreviewEdgePx: maxPreviewEdgePx,
      tier: tier ?? effectiveDeviceTier,
    );
  }

  Future<ffi_api.FfiImageComparisonResult> restoreScanPreviewTuned({
    required String srcPath,
    int? pageIndex,
    int renderDpi = 150,
    String? dstPath,
    required ffi_api.FfiRestorationConfig config,
    ffi_api.FfiRestorationTuning? tuning,
    int maxPreviewEdgePx = 1280,
    ffi_api.FfiDeviceTier? tier,
  }) async {
    await ensureInitialized();
    return ffi_api.restoreScanPreviewTuned(
      srcPath: srcPath,
      pageIndex: pageIndex,
      renderDpi: renderDpi,
      dstPath: dstPath,
      config: config,
      tuning: tuning,
      maxPreviewEdgePx: maxPreviewEdgePx,
      tier: tier ?? effectiveDeviceTier,
    );
  }

  Future<ffi_api.FfiRestoredPdfResult> exportRestoredPdf({
    required String srcPath,
    required bool isPdfSource,
    List<String> extraImagePaths = const <String>[],
    List<int>? pageIndices,
    int renderDpi = 150,
    required String dstPath,
    required ffi_api.FfiRestorationConfig config,
    ffi_api.FfiRestorationTuning? tuning,
    ffi_api.FfiDeviceTier? tier,
  }) async {
    await ensureInitialized();
    return ffi_api.exportRestoredPdf(
      srcPath: srcPath,
      isPdfSource: isPdfSource,
      extraImagePaths: extraImagePaths,
      pageIndices: pageIndices == null ? null : Uint32List.fromList(pageIndices),
      renderDpi: renderDpi,
      dstPath: dstPath,
      config: config,
      tuning: tuning,
      tier: tier ?? effectiveDeviceTier,
    );
  }

  Future<ffi_api.FfiBatchRestorationSummary> runImageBatchRestoration({
    String? jobId,
    required List<ffi_api.FfiBatchImageSpec> items,
    required ffi_api.FfiRestorationConfig config,
    ffi_api.FfiDeviceTier? tier,
  }) async {
    await ensureInitialized();
    return ffi_api.runImageBatchRestoration(
      jobId: jobId,
      items: items,
      config: config,
      tier: tier ?? effectiveDeviceTier,
    );
  }

  Stream<ffi_api.FfiBatchStreamEvent> streamImageBatchRestoration({
    required String jobId,
    required List<ffi_api.FfiBatchImageSpec> items,
    required ffi_api.FfiRestorationConfig config,
    ffi_api.FfiDeviceTier? tier,
  }) async* {
    await ensureInitialized();
    yield* ffi_api.streamImageBatchRestoration(
      jobId: jobId,
      items: items,
      config: config,
      tier: tier ?? effectiveDeviceTier,
    );
  }

  Stream<ffi_api.FfiBatchStreamEvent> streamImageBatchRestorationTuned({
    required String jobId,
    required List<ffi_api.FfiBatchImageSpec> items,
    required ffi_api.FfiRestorationConfig config,
    ffi_api.FfiRestorationTuning? tuning,
    ffi_api.FfiDeviceTier? tier,
  }) async* {
    await ensureInitialized();
    yield* ffi_api.streamImageBatchRestorationTuned(
      jobId: jobId,
      items: items,
      config: config,
      tuning: tuning,
      tier: tier ?? effectiveDeviceTier,
    );
  }

  Future<ffi_api.FfiUncertaintyReport> inspectHandwritingUncertainty({
    required String imagePath,
    List<ffi_api.FfiNormalizedBox> regions = const <ffi_api.FfiNormalizedBox>[],
    ffi_api.FfiDeviceTier? tier,
  }) async {
    await ensureInitialized();
    return ffi_api.inspectImageHandwritingUncertainty(
      imagePath: imagePath,
      regions: regions,
      tier: tier ?? effectiveDeviceTier,
    );
  }

  Future<List<ffi_api.FfiInstalledModelRecord>> listInstalledModels({
    required String modelsDir,
  }) async {
    await ensureInitialized();
    return ffi_api.listInstalledModels(modelsDir: modelsDir);
  }

  Future<ffi_api.FfiInstalledModelRecord> importOfflineModelBundle({
    required String modelsDir,
    required String bundleDir,
  }) async {
    await ensureInitialized();
    return ffi_api.importOfflineModelBundle(
      modelsDir: modelsDir,
      bundleDir: bundleDir,
    );
  }

  Future<ffi_api.FfiInstalledModelRecord> importOfflineModelFile({
    required String modelsDir,
    required String packageId,
    required String version,
    required String license,
    required ffi_api.FfiModelPackageKind kind,
    required ffi_api.FfiModelPackageTier tier,
    required String onnxPath,
    required String expectedSha256,
  }) async {
    await ensureInitialized();
    return ffi_api.importOfflineModelFile(
      modelsDir: modelsDir,
      packageId: packageId,
      version: version,
      license: license,
      kind: kind,
      tier: tier,
      onnxPath: onnxPath,
      expectedSha256: expectedSha256,
    );
  }

  Future<ffi_api.FfiInstalledModelRecord> verifyInstalledModel({
    required String modelsDir,
    required String packageId,
  }) async {
    await ensureInitialized();
    return ffi_api.verifyInstalledModel(
      modelsDir: modelsDir,
      packageId: packageId,
    );
  }

  Future<void> removeInstalledModel({
    required String modelsDir,
    required String packageId,
  }) async {
    await ensureInitialized();
    return ffi_api.removeInstalledModel(
      modelsDir: modelsDir,
      packageId: packageId,
    );
  }

  Future<ffi_api.FfiInstalledModelRecord> downloadVerifiedModelBundle({
    required String modelsDir,
    required String manifestUrl,
    required bool offlineLockEnabled,
    required bool userOptInConfirmed,
  }) async {
    await ensureInitialized();
    return ffi_api.downloadVerifiedModelBundle(
      modelsDir: modelsDir,
      manifestUrl: manifestUrl,
      offlineLockEnabled: offlineLockEnabled,
      userOptInConfirmed: userOptInConfirmed,
    );
  }

  Future<void> registerTrustedModelKey({
    required String modelsDir,
    required String keyId,
    required String publicKeyHex,
    bool enforceStrict = true,
  }) async {
    await ensureInitialized();
    return ffi_api.registerTrustedModelKey(
      modelsDir: modelsDir,
      keyId: keyId,
      publicKeyHex: publicKeyHex,
      enforceStrict: enforceStrict,
    );
  }

  Future<List<String>> listModelVersions({
    required String modelsDir,
    required String packageId,
  }) async {
    await ensureInitialized();
    return ffi_api.listModelVersions(
      modelsDir: modelsDir,
      packageId: packageId,
    );
  }

  Future<ffi_api.FfiInstalledModelRecord> rollbackModelPackage({
    required String modelsDir,
    required String packageId,
    String? targetVersion,
  }) async {
    await ensureInitialized();
    return ffi_api.rollbackModelPackage(
      modelsDir: modelsDir,
      packageId: packageId,
      targetVersion: targetVersion,
    );
  }

  Future<ffi_api.FfiLibraryWorkspaceOverview> getLibraryWorkspace({
    required String workspaceDir,
    String? tagFilter,
  }) async {
    await ensureInitialized();
    return ffi_api.getLibraryWorkspace(
      workspaceDir: workspaceDir,
      tagFilter: tagFilter,
    );
  }

  Future<ffi_api.FfiLibraryDocument> importLibraryDocument({
    required String workspaceDir,
    required String srcPath,
    String? title,
    List<String> tags = const <String>[],
  }) async {
    await ensureInitialized();
    return ffi_api.importLibraryDocument(
      workspaceDir: workspaceDir,
      srcPath: srcPath,
      title: title,
      tags: tags,
    );
  }

  Future<ffi_api.FfiLibraryDocument> updateLibraryDocumentTags({
    required String workspaceDir,
    required String docId,
    required List<String> tags,
  }) async {
    await ensureInitialized();
    return ffi_api.updateLibraryDocumentTags(
      workspaceDir: workspaceDir,
      docId: docId,
      tags: tags,
    );
  }

  Future<List<ffi_api.FfiLibrarySearchHit>> searchLibraryFts({
    required String workspaceDir,
    required String query,
    String? tagFilter,
    int limit = 50,
  }) async {
    await ensureInitialized();
    return ffi_api.searchLibraryFts(
      workspaceDir: workspaceDir,
      query: query,
      tagFilter: tagFilter,
      limit: limit,
    );
  }

  Future<bool> deleteLibraryDocument({
    required String workspaceDir,
    required String docId,
  }) async {
    await ensureInitialized();
    return ffi_api.deleteLibraryDocument(
      workspaceDir: workspaceDir,
      docId: docId,
    );
  }

  Future<ffi_api.FfiPageProcessingInspection> inspectPdfPageProcessing({
    required String path,
    required int pageIndex,
    ffi_api.FfiDeviceTier? tier,
  }) async {
    await ensureInitialized();
    return ffi_api.inspectPdfPageProcessing(
      path: path,
      pageIndex: pageIndex,
      tier: tier ?? effectiveDeviceTier,
    );
  }

  Future<String> inspectOcrPipelineDiagnostics({
    required String path,
    String? workspaceDir,
    required String modelsDir,
    required int pageIndex,
    List<String> languages = const <String>['en'],
    int dpi = 150,
    bool includeDocumentIrSnapshot = false,
    ffi_api.FfiDeviceTier? tier,
  }) async {
    await ensureInitialized();
    return ffi_api.inspectOcrPipelineDiagnostics(
      path: path,
      workspaceDir: workspaceDir,
      modelsDir: modelsDir,
      pageIndex: pageIndex,
      languages: languages,
      dpi: dpi,
      includeDocumentIrSnapshot: includeDocumentIrSnapshot,
      tier: tier ?? effectiveDeviceTier,
    );
  }

  Future<ffi_api.FfiEnhancedScanPageResult> renderEnhancedScanPage({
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
    ffi_api.FfiDeviceTier? tier,
  }) async {
    await ensureInitialized();
    return ffi_api.renderEnhancedScanPage(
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
      tier: tier ?? effectiveDeviceTier,
    );
  }

  Future<ffi_api.FfiAppSettings> getAppSettings({
    required String workspaceDir,
  }) async {
    await ensureInitialized();
    return ffi_api.getAppSettings(workspaceDir: workspaceDir);
  }

  Future<ffi_api.FfiAppSettings> saveAppSettings({
    required String workspaceDir,
    required ffi_api.FfiAppSettings settings,
  }) async {
    await ensureInitialized();
    return ffi_api.saveAppSettings(
      workspaceDir: workspaceDir,
      settings: settings,
    );
  }

  Future<ffi_api.FfiOcrEngineStatus> getOcrEngineStatus({
    required String modelsDir,
  }) async {
    await ensureInitialized();
    return ffi_api.getOcrEngineStatus(modelsDir: modelsDir);
  }

  Future<ffi_api.FfiOcrPageResult> ocrPdfPage({
    required String path,
    String? workspaceDir,
    String? docId,
    required String modelsDir,
    required int pageIndex,
    List<String> languages = const <String>['en'],
    int dpi = 150,
    ffi_api.FfiDeviceTier? tier,
  }) async {
    await ensureInitialized();
    return ffi_api.ocrPdfPage(
      path: path,
      workspaceDir: workspaceDir,
      docId: docId,
      modelsDir: modelsDir,
      pageIndex: pageIndex,
      languages: languages,
      dpi: dpi,
      tier: tier ?? effectiveDeviceTier,
    );
  }

  Stream<ffi_api.FfiOcrStreamEvent> streamOcrLibraryDocument({
    required String jobId,
    required String workspaceDir,
    required String modelsDir,
    required String docId,
    List<String> languages = const <String>['en'],
    int dpi = 150,
    bool skipPagesWithEmbeddedText = true,
    ffi_api.FfiDeviceTier? tier,
  }) async* {
    await ensureInitialized();
    yield* ffi_api.streamOcrLibraryDocument(
      jobId: jobId,
      workspaceDir: workspaceDir,
      modelsDir: modelsDir,
      docId: docId,
      languages: languages,
      dpi: dpi,
      skipPagesWithEmbeddedText: skipPagesWithEmbeddedText,
      tier: tier ?? effectiveDeviceTier,
    );
  }

  /// Queued multi-document offline OCR stream backed by `BoundedJobScheduler` (`v1.1-2.2.1`).
  Stream<ffi_api.FfiBatchOcrStreamEvent> streamBatchOcrLibraryDocuments({
    required String jobId,
    required String workspaceDir,
    required String modelsDir,
    required List<String> docIds,
    List<String> languages = const <String>['en'],
    int dpi = 150,
    bool skipPagesWithEmbeddedText = true,
    ffi_api.FfiDeviceTier? tier,
  }) async* {
    await ensureInitialized();
    yield* ffi_api.streamBatchOcrLibraryDocuments(
      jobId: jobId,
      workspaceDir: workspaceDir,
      modelsDir: modelsDir,
      docIds: docIds,
      languages: languages,
      dpi: dpi,
      skipPagesWithEmbeddedText: skipPagesWithEmbeddedText,
      tier: tier ?? effectiveDeviceTier,
    );
  }

  Future<ffi_api.FfiSearchablePdfExportResult> exportSearchablePdf({
    required String srcPath,
    required String dstPath,
    required String modelsDir,
    List<String> languages = const <String>['en'],
    int dpi = 150,
    List<int>? pageIndices,
    ffi_api.FfiDeviceTier? tier,
    bool preserveOriginalScan = false,
  }) async {
    await ensureInitialized();
    return ffi_api.exportSearchablePdf(
      srcPath: srcPath,
      dstPath: dstPath,
      modelsDir: modelsDir,
      languages: languages,
      dpi: dpi,
      pageIndices: pageIndices == null ? null : Uint32List.fromList(pageIndices),
      tier: tier ?? effectiveDeviceTier,
      preserveOriginalScan: preserveOriginalScan,
    );
  }

  Future<ffi_api.FfiReconstructionReport> reconstructDocumentPreview({
    required String srcPath,
    String? modelsDir,
    List<int>? pageIndices,
    List<String> languages = const <String>['en'],
    ffi_api.FfiReconstructOptions options = const ffi_api.FfiReconstructOptions(
      includeProvenanceComments: true,
      embedFigures: true,
      embedOflFonts: true,
      drawTableRules: true,
      emitOutlines: true,
      uncertaintyThreshold: 0.72,
      renderDpi: 96,
    ),
    ffi_api.FfiDeviceTier? tier,
  }) async {
    await ensureInitialized();
    return ffi_api.reconstructDocumentPreview(
      srcPath: srcPath,
      modelsDir: modelsDir,
      pageIndices: pageIndices == null ? null : Uint32List.fromList(pageIndices),
      languages: languages,
      options: options,
      tier: tier ?? effectiveDeviceTier,
    );
  }

  Future<ffi_api.FfiReconstructExportResult> exportReconstructedDocument({
    required String srcPath,
    required String dstPath,
    required ffi_api.FfiReconstructFormat format,
    String? modelsDir,
    List<int>? pageIndices,
    List<String> languages = const <String>['en'],
    ffi_api.FfiReconstructOptions options = const ffi_api.FfiReconstructOptions(
      includeProvenanceComments: true,
      embedFigures: true,
      embedOflFonts: true,
      drawTableRules: true,
      emitOutlines: true,
      uncertaintyThreshold: 0.72,
      renderDpi: 96,
    ),
    ffi_api.FfiDeviceTier? tier,
  }) async {
    await ensureInitialized();
    return ffi_api.exportReconstructedDocument(
      srcPath: srcPath,
      dstPath: dstPath,
      format: format,
      modelsDir: modelsDir,
      pageIndices: pageIndices == null ? null : Uint32List.fromList(pageIndices),
      languages: languages,
      options: options,
      tier: tier ?? effectiveDeviceTier,
    );
  }

  Future<ffi_api.FfiLocalAiReport> analyzeDocumentLocalAi({
    required String srcPath,
    String? workspaceDir,
    String? docId,
    String? modelsDir,
    List<int>? pageIndices,
    int maxSummarySentences = 4,
    String? translateSourceLang,
    String? translateTargetLang,
    ffi_api.FfiDeviceTier? tier,
  }) async {
    await ensureInitialized();
    return ffi_api.analyzeDocumentLocalAi(
      srcPath: srcPath,
      workspaceDir: workspaceDir,
      docId: docId,
      modelsDir: modelsDir,
      pageIndices: pageIndices == null ? null : Uint32List.fromList(pageIndices),
      maxSummarySentences: maxSummarySentences,
      translateSourceLang: translateSourceLang,
      translateTargetLang: translateTargetLang,
      tier: tier ?? effectiveDeviceTier,
    );
  }

  Future<ffi_api.FfiPdfMergeResult> mergePdfDocumentsFfi({
    required List<String> srcPaths,
    required String dstPath,
    ffi_api.FfiDeviceTier? tier,
  }) async {
    await ensureInitialized();
    return ffi_api.mergePdfDocumentsFfi(
      srcPaths: srcPaths,
      dstPath: dstPath,
      tier: tier ?? effectiveDeviceTier,
    );
  }

  Future<ffi_api.FfiPdfSplitResult> splitPdfDocumentFfi({
    required String srcPath,
    required String dstDir,
    required String fileStem,
    required int pagesPerChunk,
    ffi_api.FfiDeviceTier? tier,
  }) async {
    await ensureInitialized();
    return ffi_api.splitPdfDocumentFfi(
      srcPath: srcPath,
      dstDir: dstDir,
      fileStem: fileStem,
      pagesPerChunk: pagesPerChunk,
      tier: tier ?? effectiveDeviceTier,
    );
  }

  Future<List<ffi_api.FfiDocumentSearchHit>> searchPdfDocumentText({
    required String srcPath,
    String? workspaceDir,
    String? docId,
    required String query,
    int limit = 200,
    ffi_api.FfiDeviceTier? tier,
  }) async {
    await ensureInitialized();
    return ffi_api.searchPdfDocumentText(
      srcPath: srcPath,
      workspaceDir: workspaceDir,
      docId: docId,
      query: query,
      limit: limit,
      tier: tier ?? effectiveDeviceTier,
    );
  }

  Future<ffi_api.FfiHardwareCapabilityReport> probeHardwareCapabilities() async {
    await ensureInitialized();
    return ffi_api.probeHardwareCapabilities();
  }

  /// Runs a bounded ~1-second hardware Execution Provider micro-benchmark offline (`v1.1-2.3.1`).
  Future<ffi_api.FfiEpBenchmarkReport> runEpMicroBenchmark({
    String? preferredEp,
  }) async {
    await ensureInitialized();
    return ffi_api.runEpMicroBenchmark(preferredEp: preferredEp);
  }

  Future<ffi_api.FfiWorkspaceSettings> getWorkspaceSettings({
    required String workspaceDir,
  }) async {
    await ensureInitialized();
    return ffi_api.getWorkspaceSettings(workspaceDir: workspaceDir);
  }

  Future<ffi_api.FfiWorkspaceSettings> saveWorkspaceSettings({
    required String workspaceDir,
    required ffi_api.FfiWorkspaceSettings settings,
  }) async {
    await ensureInitialized();
    return ffi_api.saveWorkspaceSettings(
      workspaceDir: workspaceDir,
      settings: settings,
    );
  }

  Future<ffi_api.FfiStorageCacheStats> getStorageAndCacheStats({
    required String workspaceDir,
    String? modelsDir,
  }) async {
    await ensureInitialized();
    return ffi_api.getStorageAndCacheStats(
      workspaceDir: workspaceDir,
      modelsDir: modelsDir,
    );
  }

  Future<ffi_api.FfiTileCacheStats> clearRuntimeCaches() async {
    await ensureInitialized();
    return ffi_api.clearRuntimeCaches();
  }

  Future<ffi_api.FfiRenderedPdfBitmap> renderDocumentCoverThumbnail({
    required String srcPath,
    int maxEdgePx = 144,
    ffi_api.FfiDeviceTier? tier,
  }) async {
    await ensureInitialized();
    return ffi_api.renderDocumentCoverThumbnail(
      srcPath: srcPath,
      maxEdgePx: maxEdgePx,
      tier: tier ?? effectiveDeviceTier,
    );
  }

  Future<List<ffi_api.FfiCuratedStarterPack>> listCuratedStarterPacks() async {
    await ensureInitialized();
    return ffi_api.listCuratedStarterPacks();
  }

  Future<String> computeFileSha256({required String path}) async {
    await ensureInitialized();
    return ffi_api.computeFileSha256(path: path);
  }

  Stream<ffi_api.FfiModelDownloadEvent> streamDownloadVerifiedModelBundle({
    required String jobId,
    required String modelsDir,
    required String manifestUrl,
    required bool offlineLockEnabled,
    required bool userOptInConfirmed,
  }) async* {
    await ensureInitialized();
    yield* ffi_api.streamDownloadVerifiedModelBundle(
      jobId: jobId,
      modelsDir: modelsDir,
      manifestUrl: manifestUrl,
      offlineLockEnabled: offlineLockEnabled,
      userOptInConfirmed: userOptInConfirmed,
    );
  }

  // ---- v1.2 Universal OCR & Persistent Mixed-Batch Services ----

  Future<List<ffi_api.FfiDiscoveredOcrInput>> discoverOcrBatchInputs({
    required List<String> paths,
    bool recursive = true,
  }) async {
    await ensureInitialized();
    return ffi_api.discoverOcrBatchInputs(paths: paths, recursive: recursive);
  }

  Future<ffi_api.FfiImageOcrResult> ocrImagesToSearchablePdf({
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
  }) async {
    await ensureInitialized();
    return ffi_api.ocrImagesToSearchablePdf(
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
  }

  Future<ffi_api.FfiPdfOcrResult> ocrPdfToSearchablePdf({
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
  }) async {
    await ensureInitialized();
    return ffi_api.ocrPdfToSearchablePdf(
      workspaceDir: workspaceDir,
      modelsDir: modelsDir,
      inputPdfPath: inputPdfPath,
      outputDir: outputDir,
      outputStem: outputStem,
      mode: mode,
      selectedPages: Uint32List.fromList(selectedPages),
      languages: languages,
      additionalExports: additionalExports,
      enablePreprocess: enablePreprocess,
      forceOcrAllPages: forceOcrAllPages,
      renderDpi: renderDpi,
      preserveOriginalScan: preserveOriginalScan,
    );
  }

  Future<List<ffi_api.FfiBatchOcrTask>> enqueueOcrBatchTasks({
    required String workspaceDir,
    required String batchId,
    required List<String> paths,
    bool recursive = true,
  }) async {
    await ensureInitialized();
    return ffi_api.enqueueOcrBatchTasks(
      workspaceDir: workspaceDir,
      batchId: batchId,
      paths: paths,
      recursive: recursive,
    );
  }

  Future<List<ffi_api.FfiBatchOcrTask>> listOcrBatchTasks({
    required String workspaceDir,
    String? batchId,
  }) async {
    await ensureInitialized();
    return ffi_api.listOcrBatchTasks(
      workspaceDir: workspaceDir,
      batchId: batchId,
    );
  }

  Future<ffi_api.FfiBatchOcrRunReport> runOcrBatchQueue({
    required String workspaceDir,
    required String modelsDir,
    required String batchId,
    required String outputDir,
    List<String> languages = const <String>['en'],
    List<String> additionalExports = const <String>[],
    bool enablePreprocess = true,
    int renderDpi = 200,
    int? maxConcurrentJobs,
  }) async {
    await ensureInitialized();
    return ffi_api.runOcrBatchQueue(
      workspaceDir: workspaceDir,
      modelsDir: modelsDir,
      batchId: batchId,
      outputDir: outputDir,
      languages: languages,
      additionalExports: additionalExports,
      enablePreprocess: enablePreprocess,
      renderDpi: renderDpi,
      maxConcurrentJobs: maxConcurrentJobs,
    );
  }

  Future<int> retryFailedOcrBatchTasks({
    required String workspaceDir,
    required String batchId,
  }) async {
    await ensureInitialized();
    return ffi_api.retryFailedOcrBatchTasks(
      workspaceDir: workspaceDir,
      batchId: batchId,
    );
  }

  Future<bool> removeOcrBatchTask({
    required String workspaceDir,
    required String taskId,
  }) async {
    await ensureInitialized();
    return ffi_api.removeOcrBatchTask(
      workspaceDir: workspaceDir,
      taskId: taskId,
    );
  }

  Future<bool> pauseOrCancelOcrBatch({
    required String batchId,
    required bool pauseOnly,
  }) async {
    await ensureInitialized();
    return ffi_api.pauseOrCancelOcrBatch(
      batchId: batchId,
      pauseOnly: pauseOnly,
    );
  }

  /// Seeds canonical presets if needed and loads all SQLite processing profiles (`4.1.2`).
  Future<ffi_api.FfiProcessingProfilesSnapshot> getProcessingProfiles({
    required String workspaceDir,
  }) async {
    await ensureInitialized();
    return ffi_api.getProcessingProfiles(workspaceDir: workspaceDir);
  }

  /// Saves a processing profile into SQLite and optionally activates it (`4.1.2`).
  Future<ffi_api.FfiProcessingProfilesSnapshot> saveProcessingProfile({
    required String workspaceDir,
    required ffi_api.FfiProcessingProfile profile,
    bool setActive = true,
  }) async {
    await ensureInitialized();
    return ffi_api.saveProcessingProfile(
      workspaceDir: workspaceDir,
      profile: profile,
      setActive: setActive,
    );
  }

  /// Switches the active persisted processing profile in SQLite (`4.1.2`).
  Future<ffi_api.FfiProcessingProfilesSnapshot> setActiveProcessingProfile({
    required String workspaceDir,
    required String profileId,
  }) async {
    await ensureInitialized();
    return ffi_api.setActiveProcessingProfile(
      workspaceDir: workspaceDir,
      profileId: profileId,
    );
  }

  /// Deletes a custom user processing profile from SQLite (`4.1.2`).
  Future<ffi_api.FfiProcessingProfilesSnapshot> deleteProcessingProfile({
    required String workspaceDir,
    required String profileId,
  }) async {
    await ensureInitialized();
    return ffi_api.deleteProcessingProfile(
      workspaceDir: workspaceDir,
      profileId: profileId,
    );
  }

  /// Runs image / multi-page TIFF OCR configured by a unified [FfiProcessingProfile] (`4.1.2`).
  Future<ffi_api.FfiImageOcrResult> ocrImagesWithProfile({
    required String workspaceDir,
    required String modelsDir,
    required List<String> inputPaths,
    required String outputDir,
    String? outputStem,
    required ffi_api.FfiProcessingProfile profile,
  }) async {
    await ensureInitialized();
    return ffi_api.ocrImagesWithProfile(
      workspaceDir: workspaceDir,
      modelsDir: modelsDir,
      inputPaths: inputPaths,
      outputDir: outputDir,
      outputStem: outputStem,
      profile: profile,
    );
  }

  /// Runs streaming PDF OCR configured by a unified [FfiProcessingProfile] (`4.1.2`).
  Future<ffi_api.FfiPdfOcrResult> ocrPdfWithProfile({
    required String workspaceDir,
    required String modelsDir,
    required String inputPdfPath,
    required String outputDir,
    String? outputStem,
    String mode = 'full',
    List<int> selectedPages = const <int>[],
    required ffi_api.FfiProcessingProfile profile,
  }) async {
    await ensureInitialized();
    return ffi_api.ocrPdfWithProfile(
      workspaceDir: workspaceDir,
      modelsDir: modelsDir,
      inputPdfPath: inputPdfPath,
      outputDir: outputDir,
      outputStem: outputStem,
      mode: mode,
      selectedPages: Uint32List.fromList(selectedPages),
      profile: profile,
    );
  }

  /// Executes persistent batch OCR configured by a unified [FfiProcessingProfile] (`4.1.2`).
  Future<ffi_api.FfiBatchOcrRunReport> runOcrBatchWithProfile({
    required String workspaceDir,
    required String modelsDir,
    required String batchId,
    required String outputDir,
    required ffi_api.FfiProcessingProfile profile,
  }) async {
    await ensureInitialized();
    return ffi_api.runOcrBatchWithProfile(
      workspaceDir: workspaceDir,
      modelsDir: modelsDir,
      batchId: batchId,
      outputDir: outputDir,
      profile: profile,
    );
  }
}

final Provider<DocIntelFfiService> docIntelFfiProvider =
    Provider<DocIntelFfiService>((Ref ref) => DocIntelFfiService());
