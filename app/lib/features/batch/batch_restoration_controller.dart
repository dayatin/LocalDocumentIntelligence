import 'dart:async';
import 'dart:io';
import 'dart:ui' as ui;

import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../core/ffi/docintel_ffi_service.dart';
import '../../core/platform/file_picker_service.dart';
import '../../core/widgets/synchronized_comparison_view.dart';
import '../library/library_controller.dart';
import '../viewer/rgba_image_decoder.dart';

/// Lifecycle phase of the active or most recent batch workflow queue (`REQ-UX-005`).
enum BatchQueuePhase {
  idle,
  running,
  paused,
  completed,
  cancelled,
  failed,
}

/// Execution state for each individual queued scan file (`REQ-UX-005`).
enum BatchItemStatus {
  queued,
  running,
  paused,
  completed,
  failed,
  cancelled,
}

/// Abstract backend decoupling [BatchRestorationController] for live FFI and unit tests.
abstract class BatchRestorationBackend {
  Future<FfiImageComparisonResult> restoreImagePreview({
    required String srcPath,
    String? dstPath,
    required FfiRestorationConfig config,
    int maxPreviewEdgePx = 1280,
    FfiDeviceTier tier = FfiDeviceTier.standardMobileOrLaptop,
  });

  Future<FfiBatchRestorationSummary> runImageBatchRestoration({
    String? jobId,
    required List<FfiBatchImageSpec> items,
    required FfiRestorationConfig config,
    FfiDeviceTier tier = FfiDeviceTier.standardMobileOrLaptop,
  });

  Stream<FfiBatchStreamEvent> streamImageBatchRestoration({
    required String jobId,
    required List<FfiBatchImageSpec> items,
    required FfiRestorationConfig config,
    FfiDeviceTier tier = FfiDeviceTier.standardMobileOrLaptop,
  });

  Future<bool> pauseJob(String jobId);

  Future<bool> resumeJob(String jobId);

  Future<bool> cancelJob(String jobId);

  Future<FfiImageComparisonResult> restoreScanPreviewTuned({
    required String srcPath,
    int? pageIndex,
    int renderDpi = 150,
    String? dstPath,
    required FfiRestorationConfig config,
    FfiRestorationTuning? tuning,
    int maxPreviewEdgePx = 1280,
    FfiDeviceTier tier = FfiDeviceTier.standardMobileOrLaptop,
  }) =>
      restoreImagePreview(
        srcPath: srcPath,
        dstPath: dstPath,
        config: config,
        maxPreviewEdgePx: maxPreviewEdgePx,
        tier: tier,
      );

  Stream<FfiBatchStreamEvent> streamImageBatchRestorationTuned({
    required String jobId,
    required List<FfiBatchImageSpec> items,
    required FfiRestorationConfig config,
    FfiRestorationTuning? tuning,
    FfiDeviceTier tier = FfiDeviceTier.standardMobileOrLaptop,
  }) =>
      streamImageBatchRestoration(
        jobId: jobId,
        items: items,
        config: config,
        tier: tier,
      );

  Future<FfiRestoredPdfResult> exportRestoredPdf({
    required String srcPath,
    required bool isPdfSource,
    List<String> extraImagePaths = const <String>[],
    List<int>? pageIndices,
    int renderDpi = 150,
    required String dstPath,
    required FfiRestorationConfig config,
    FfiRestorationTuning? tuning,
    FfiDeviceTier tier = FfiDeviceTier.standardMobileOrLaptop,
  }) {
    throw UnimplementedError('exportRestoredPdf is not overridden in test stub');
  }
}

class FfiBatchRestorationBackend implements BatchRestorationBackend {
  const FfiBatchRestorationBackend(this._ffi);

  final DocIntelFfiService _ffi;

  @override
  Future<FfiImageComparisonResult> restoreImagePreview({
    required String srcPath,
    String? dstPath,
    required FfiRestorationConfig config,
    int maxPreviewEdgePx = 1280,
    FfiDeviceTier tier = FfiDeviceTier.standardMobileOrLaptop,
  }) =>
      _ffi.restoreImagePreview(
        srcPath: srcPath,
        dstPath: dstPath,
        config: config,
        maxPreviewEdgePx: maxPreviewEdgePx,
        tier: tier,
      );

  @override
  Future<FfiImageComparisonResult> restoreScanPreviewTuned({
    required String srcPath,
    int? pageIndex,
    int renderDpi = 150,
    String? dstPath,
    required FfiRestorationConfig config,
    FfiRestorationTuning? tuning,
    int maxPreviewEdgePx = 1280,
    FfiDeviceTier tier = FfiDeviceTier.standardMobileOrLaptop,
  }) =>
      _ffi.restoreScanPreviewTuned(
        srcPath: srcPath,
        pageIndex: pageIndex,
        renderDpi: renderDpi,
        dstPath: dstPath,
        config: config,
        tuning: tuning,
        maxPreviewEdgePx: maxPreviewEdgePx,
        tier: tier,
      );

  @override
  Future<FfiRestoredPdfResult> exportRestoredPdf({
    required String srcPath,
    required bool isPdfSource,
    List<String> extraImagePaths = const <String>[],
    List<int>? pageIndices,
    int renderDpi = 150,
    required String dstPath,
    required FfiRestorationConfig config,
    FfiRestorationTuning? tuning,
    FfiDeviceTier tier = FfiDeviceTier.standardMobileOrLaptop,
  }) =>
      _ffi.exportRestoredPdf(
        srcPath: srcPath,
        isPdfSource: isPdfSource,
        extraImagePaths: extraImagePaths,
        pageIndices: pageIndices,
        renderDpi: renderDpi,
        dstPath: dstPath,
        config: config,
        tuning: tuning,
        tier: tier,
      );

  @override
  Future<FfiBatchRestorationSummary> runImageBatchRestoration({
    String? jobId,
    required List<FfiBatchImageSpec> items,
    required FfiRestorationConfig config,
    FfiDeviceTier tier = FfiDeviceTier.standardMobileOrLaptop,
  }) =>
      _ffi.runImageBatchRestoration(
        jobId: jobId,
        items: items,
        config: config,
        tier: tier,
      );

  @override
  Stream<FfiBatchStreamEvent> streamImageBatchRestoration({
    required String jobId,
    required List<FfiBatchImageSpec> items,
    required FfiRestorationConfig config,
    FfiDeviceTier tier = FfiDeviceTier.standardMobileOrLaptop,
  }) =>
      _ffi.streamImageBatchRestoration(
        jobId: jobId,
        items: items,
        config: config,
        tier: tier,
      );

  @override
  Stream<FfiBatchStreamEvent> streamImageBatchRestorationTuned({
    required String jobId,
    required List<FfiBatchImageSpec> items,
    required FfiRestorationConfig config,
    FfiRestorationTuning? tuning,
    FfiDeviceTier tier = FfiDeviceTier.standardMobileOrLaptop,
  }) =>
      _ffi.streamImageBatchRestorationTuned(
        jobId: jobId,
        items: items,
        config: config,
        tuning: tuning,
        tier: tier,
      );

  @override
  Future<bool> pauseJob(String jobId) => _ffi.pauseJob(jobId);

  @override
  Future<bool> resumeJob(String jobId) => _ffi.resumeJob(jobId);

  @override
  Future<bool> cancelJob(String jobId) => _ffi.cancelJob(jobId);
}

final Provider<BatchRestorationBackend> batchRestorationBackendProvider =
    Provider<BatchRestorationBackend>(
  (Ref ref) => FfiBatchRestorationBackend(ref.watch(docIntelFfiProvider)),
);

/// Default normalized inset quadrilateral used when manual perspective correction is enabled.
const FfiNormalizedQuad kDefaultPerspectiveQuad = FfiNormalizedQuad(
  topLeftX: 0.04,
  topLeftY: 0.04,
  topRightX: 0.96,
  topRightY: 0.04,
  bottomRightX: 0.96,
  bottomRightY: 0.96,
  bottomLeftX: 0.04,
  bottomLeftY: 0.96,
);

/// Immutable UI state for [BatchScreen] and the unified Scan Restoration Studio (`v2-3.2.1`).
class BatchRestorationState {
  const BatchRestorationState({
    this.queuedFiles = const <SelectedDocumentFile>[],
    this.preset = FfiRestorationPreset.balancedDocument,
    this.enableAutoCrop = true,
    this.enableDeskew = true,
    this.enableDenoise = true,
    this.enableShadowRemoval = true,
    this.enableSharpen = true,
    this.sauvolaK = 0.22,
    this.sauvolaWindowRadius = 0,
    this.sharpenStrength = 0.45,
    this.contrastGamma = 1.0,
    this.useManualPerspective = false,
    this.manualQuad = kDefaultPerspectiveQuad,
    this.pdfSourcePath,
    this.pdfSourceTitle,
    this.pdfSourceDocId,
    this.pdfSourcePageCount = 0,
    this.pdfPageIndex = 0,
    this.pdfRenderDpi = 150,
    this.outputFormat = 'png',
    this.autoReimportToLibrary = false,
    this.isRunning = false,
    this.isInspecting = false,
    this.isExporting = false,
    this.queuePhase = BatchQueuePhase.idle,
    this.completedCount = 0,
    this.totalCount = 0,
    this.effectiveWorkers = 0,
    this.itemStatuses = const <String, BatchItemStatus>{},
    this.itemOutcomes = const <String, FfiBatchImageOutcome>{},
    this.activeJobId,
    this.summary,
    this.selectedPath,
    this.comparison,
    this.beforeImage,
    this.afterImage,
    this.splitPosition = 0.5,
    this.comparisonMode = ComparisonViewMode.split,
    this.overlayOpacity = 0.55,
    this.syncZoomEnabled = true,
    this.statusMessage,
    this.errorMessage,
  });

  final List<SelectedDocumentFile> queuedFiles;
  final FfiRestorationPreset preset;
  final bool enableAutoCrop;
  final bool enableDeskew;
  final bool enableDenoise;
  final bool enableShadowRemoval;
  final bool enableSharpen;
  final double sauvolaK;
  final int sauvolaWindowRadius;
  final double sharpenStrength;
  final double contrastGamma;
  final bool useManualPerspective;
  final FfiNormalizedQuad manualQuad;
  final String? pdfSourcePath;
  final String? pdfSourceTitle;
  final String? pdfSourceDocId;
  final int pdfSourcePageCount;
  final int pdfPageIndex;
  final int pdfRenderDpi;
  final String outputFormat;
  final bool autoReimportToLibrary;
  final bool isRunning;
  final bool isInspecting;
  final bool isExporting;
  final BatchQueuePhase queuePhase;
  final int completedCount;
  final int totalCount;
  final int effectiveWorkers;
  final Map<String, BatchItemStatus> itemStatuses;
  final Map<String, FfiBatchImageOutcome> itemOutcomes;
  final String? activeJobId;
  final FfiBatchRestorationSummary? summary;
  final String? selectedPath;
  final FfiImageComparisonResult? comparison;
  final ui.Image? beforeImage;
  final ui.Image? afterImage;
  final double splitPosition;
  final ComparisonViewMode comparisonMode;
  final double overlayOpacity;
  final bool syncZoomEnabled;
  final String? statusMessage;
  final String? errorMessage;

  bool get sideBySide => comparisonMode == ComparisonViewMode.sideBySide;
  bool get isPaused => queuePhase == BatchQueuePhase.paused;
  bool get isActiveJob => isRunning || isPaused;
  bool get hasPdfSource =>
      pdfSourcePath != null && pdfSourcePath!.trim().isNotEmpty;
  double get progressFraction =>
      totalCount <= 0 ? 0.0 : (completedCount / totalCount).clamp(0.0, 1.0);

  FfiRestorationConfig toFfiConfig() => FfiRestorationConfig(
        preset: preset,
        enableAutoCrop: useManualPerspective ? false : enableAutoCrop,
        enableDeskew: enableDeskew,
        enableDenoise: enableDenoise,
        enableShadowRemoval: enableShadowRemoval,
        enableSharpen: enableSharpen,
        jpegQuality: 92,
      );

  FfiRestorationTuning toFfiTuning() => FfiRestorationTuning(
        manualQuad: useManualPerspective ? manualQuad : null,
        rectifyPerspective: useManualPerspective,
        sauvolaK: sauvolaK,
        sauvolaWindowRadius: sauvolaWindowRadius,
        sharpenStrength: sharpenStrength,
        contrastGamma: contrastGamma,
      );

  BatchRestorationState copyWith({
    List<SelectedDocumentFile>? queuedFiles,
    FfiRestorationPreset? preset,
    bool? enableAutoCrop,
    bool? enableDeskew,
    bool? enableDenoise,
    bool? enableShadowRemoval,
    bool? enableSharpen,
    double? sauvolaK,
    int? sauvolaWindowRadius,
    double? sharpenStrength,
    double? contrastGamma,
    bool? useManualPerspective,
    FfiNormalizedQuad? manualQuad,
    String? pdfSourcePath,
    String? pdfSourceTitle,
    String? pdfSourceDocId,
    int? pdfSourcePageCount,
    int? pdfPageIndex,
    int? pdfRenderDpi,
    bool clearPdfSource = false,
    String? outputFormat,
    bool? autoReimportToLibrary,
    bool? isRunning,
    bool? isInspecting,
    bool? isExporting,
    BatchQueuePhase? queuePhase,
    int? completedCount,
    int? totalCount,
    int? effectiveWorkers,
    Map<String, BatchItemStatus>? itemStatuses,
    Map<String, FfiBatchImageOutcome>? itemOutcomes,
    String? activeJobId,
    bool clearActiveJob = false,
    FfiBatchRestorationSummary? summary,
    bool clearSummary = false,
    String? selectedPath,
    bool clearSelection = false,
    FfiImageComparisonResult? comparison,
    ui.Image? beforeImage,
    ui.Image? afterImage,
    bool clearPreview = false,
    double? splitPosition,
    ComparisonViewMode? comparisonMode,
    double? overlayOpacity,
    bool? syncZoomEnabled,
    bool? sideBySide,
    String? statusMessage,
    bool clearStatus = false,
    String? errorMessage,
    bool clearError = false,
  }) {
    final ComparisonViewMode nextMode = comparisonMode ??
        (sideBySide != null
            ? (sideBySide
                ? ComparisonViewMode.sideBySide
                : ComparisonViewMode.split)
            : this.comparisonMode);
    return BatchRestorationState(
      queuedFiles: queuedFiles ?? this.queuedFiles,
      preset: preset ?? this.preset,
      enableAutoCrop: enableAutoCrop ?? this.enableAutoCrop,
      enableDeskew: enableDeskew ?? this.enableDeskew,
      enableDenoise: enableDenoise ?? this.enableDenoise,
      enableShadowRemoval: enableShadowRemoval ?? this.enableShadowRemoval,
      enableSharpen: enableSharpen ?? this.enableSharpen,
      sauvolaK: sauvolaK ?? this.sauvolaK,
      sauvolaWindowRadius: sauvolaWindowRadius ?? this.sauvolaWindowRadius,
      sharpenStrength: sharpenStrength ?? this.sharpenStrength,
      contrastGamma: contrastGamma ?? this.contrastGamma,
      useManualPerspective: useManualPerspective ?? this.useManualPerspective,
      manualQuad: manualQuad ?? this.manualQuad,
      pdfSourcePath:
          clearPdfSource ? null : (pdfSourcePath ?? this.pdfSourcePath),
      pdfSourceTitle:
          clearPdfSource ? null : (pdfSourceTitle ?? this.pdfSourceTitle),
      pdfSourceDocId:
          clearPdfSource ? null : (pdfSourceDocId ?? this.pdfSourceDocId),
      pdfSourcePageCount:
          clearPdfSource ? 0 : (pdfSourcePageCount ?? this.pdfSourcePageCount),
      pdfPageIndex: clearPdfSource ? 0 : (pdfPageIndex ?? this.pdfPageIndex),
      pdfRenderDpi: pdfRenderDpi ?? this.pdfRenderDpi,
      outputFormat: outputFormat ?? this.outputFormat,
      autoReimportToLibrary:
          autoReimportToLibrary ?? this.autoReimportToLibrary,
      isRunning: isRunning ?? this.isRunning,
      isInspecting: isInspecting ?? this.isInspecting,
      isExporting: isExporting ?? this.isExporting,
      queuePhase: queuePhase ?? this.queuePhase,
      completedCount: completedCount ?? this.completedCount,
      totalCount: totalCount ?? this.totalCount,
      effectiveWorkers: effectiveWorkers ?? this.effectiveWorkers,
      itemStatuses: itemStatuses ?? this.itemStatuses,
      itemOutcomes: itemOutcomes ?? this.itemOutcomes,
      activeJobId: clearActiveJob ? null : (activeJobId ?? this.activeJobId),
      summary: clearSummary ? null : (summary ?? this.summary),
      selectedPath:
          clearSelection ? null : (selectedPath ?? this.selectedPath),
      comparison: clearPreview ? null : (comparison ?? this.comparison),
      beforeImage: clearPreview ? null : (beforeImage ?? this.beforeImage),
      afterImage: clearPreview ? null : (afterImage ?? this.afterImage),
      splitPosition: splitPosition ?? this.splitPosition,
      comparisonMode: nextMode,
      overlayOpacity: overlayOpacity ?? this.overlayOpacity,
      syncZoomEnabled: syncZoomEnabled ?? this.syncZoomEnabled,
      statusMessage:
          clearStatus ? null : (statusMessage ?? this.statusMessage),
      errorMessage: clearError ? null : (errorMessage ?? this.errorMessage),
    );
  }
}

/// Manages local scan queuing, bounded FFI batch execution, cancellation, and split-view preview.
class BatchRestorationController extends Notifier<BatchRestorationState> {
  static const Set<String> _imageExtensions = <String>{
    '.png',
    '.jpg',
    '.jpeg',
    '.tif',
    '.tiff',
    '.webp',
  };

  int _jobCounter = 0;
  StreamSubscription<FfiBatchStreamEvent>? _batchSub;
  Timer? _previewDebounce;
  bool _disposed = false;
  ui.Image? _liveBefore;
  ui.Image? _liveAfter;

  @override
  BatchRestorationState build() {
    ref.onDispose(() {
      _disposed = true;
      _previewDebounce?.cancel();
      _previewDebounce = null;
      unawaited(_batchSub?.cancel());
      _batchSub = null;
      _liveBefore?.dispose();
      _liveAfter?.dispose();
      _liveBefore = null;
      _liveAfter = null;
    });
    return const BatchRestorationState();
  }

  /// Opens a local PDF file in the unified Scan Restoration Studio and previews page 1.
  Future<void> pickPdfDocument() async {
    final FilePickerService picker = ref.read(filePickerServiceProvider);
    final List<SelectedDocumentFile> picked = await picker.pickDocuments();
    if (picked.isEmpty) {
      return;
    }
    final SelectedDocumentFile? pdfFile = picked
        .cast<SelectedDocumentFile?>()
        .firstWhere(
          (SelectedDocumentFile? f) =>
              f != null && f.name.toLowerCase().endsWith('.pdf'),
          orElse: () => null,
        );
    if (pdfFile == null) {
      state = state.copyWith(
        errorMessage: 'Select a PDF document to restore scanned pages in Studio.',
      );
      return;
    }
    int pageCount = 1;
    String? probeWarning;
    try {
      final FfiOpenedPdfDocument doc =
          await ref.read(docIntelFfiProvider).openPdfDocument(path: pdfFile.path);
      pageCount = doc.pageCount > 0 ? doc.pageCount : 1;
      await ref.read(docIntelFfiProvider).closePdfDocument(doc.docId);
    } catch (err) {
      probeWarning = 'PDF page-count pre-probe fell back to page 1 ($err)';
    }
    await loadPdfSource(
      path: pdfFile.path,
      title: pdfFile.name,
      pageCount: pageCount,
    );
    if (probeWarning != null && state.errorMessage == null) {
      state = state.copyWith(statusMessage: probeWarning);
    }
  }

  /// Loads a PDF document source (from Viewer, Library, or file picker) and generates its preview.
  Future<void> loadPdfSource({
    required String path,
    required String title,
    required int pageCount,
    int initialPageIndex = 0,
    String? docId,
  }) async {
    final int clampedTotal = pageCount <= 0 ? 1 : pageCount;
    final int clampedPage = initialPageIndex.clamp(0, clampedTotal - 1);
    _previewDebounce?.cancel();
    state = state.copyWith(
      pdfSourcePath: path,
      pdfSourceTitle: title,
      pdfSourceDocId: docId,
      pdfSourcePageCount: clampedTotal,
      pdfPageIndex: clampedPage,
      clearSelection: true,
      clearError: true,
      clearStatus: true,
    );
    await refreshActivePreview();
  }

  void clearPdfSource() {
    _previewDebounce?.cancel();
    state = state.copyWith(
      clearPdfSource: true,
      clearPreview: true,
      clearError: true,
      clearStatus: true,
    );
  }

  Future<void> setPdfPageIndex(int index) async {
    if (!state.hasPdfSource) {
      return;
    }
    final int maxIdx =
        state.pdfSourcePageCount > 0 ? state.pdfSourcePageCount - 1 : 0;
    final int clamped = index.clamp(0, maxIdx);
    if (clamped == state.pdfPageIndex) {
      return;
    }
    state = state.copyWith(pdfPageIndex: clamped, clearError: true);
    await refreshActivePreview();
  }

  Future<void> setPdfRenderDpi(int dpi) async {
    final int clamped = dpi.clamp(72, 300);
    if (clamped == state.pdfRenderDpi) {
      return;
    }
    state = state.copyWith(pdfRenderDpi: clamped, clearError: true);
    await refreshActivePreview();
  }

  void _scheduleAutoPreview() {
    if (!state.hasPdfSource && state.selectedPath == null) {
      return;
    }
    _previewDebounce?.cancel();
    _previewDebounce = Timer(const Duration(milliseconds: 180), () {
      if (!_disposed && (state.hasPdfSource || state.selectedPath != null)) {
        unawaited(refreshActivePreview());
      }
    });
  }

  /// Immediately refreshes the Before/After preview for whichever source is active (PDF page or scan).
  Future<void> refreshActivePreview() async {
    if (state.hasPdfSource) {
      await _inspectSource(
        srcPath: state.pdfSourcePath!,
        pageIndex: state.pdfPageIndex,
        renderDpi: state.pdfRenderDpi,
      );
    } else if (state.selectedPath != null && state.selectedPath!.isNotEmpty) {
      await inspectImagePath(state.selectedPath!);
    }
  }

  Future<void> pickImages() async {
    final FilePickerService picker = ref.read(filePickerServiceProvider);
    final List<SelectedDocumentFile> picked = await picker.pickDocuments();
    if (picked.isEmpty) {
      return;
    }

    final List<SelectedDocumentFile> images = picked.where((SelectedDocumentFile f) {
      final int dot = f.name.lastIndexOf('.');
      if (dot < 0) {
        return false;
      }
      return _imageExtensions.contains(f.name.substring(dot).toLowerCase());
    }).toList();

    if (images.isEmpty) {
      state = state.copyWith(
        errorMessage: 'Select PNG, JPEG, TIFF, or WebP scan files for image batch restoration.',
      );
      return;
    }

    addFiles(images);
  }

  void addFiles(List<SelectedDocumentFile> files) {
    final Set<String> existing =
        state.queuedFiles.map((SelectedDocumentFile f) => f.path).toSet();
    final List<SelectedDocumentFile> added = files
        .where((SelectedDocumentFile f) => !existing.contains(f.path))
        .toList();
    if (added.isEmpty) {
      return;
    }
    final Map<String, BatchItemStatus> nextStatuses =
        Map<String, BatchItemStatus>.from(state.itemStatuses);
    for (final SelectedDocumentFile f in added) {
      nextStatuses.putIfAbsent(f.path, () => BatchItemStatus.queued);
    }
    state = state.copyWith(
      queuedFiles: <SelectedDocumentFile>[...state.queuedFiles, ...added],
      itemStatuses: nextStatuses,
      clearError: true,
    );
  }

  void removeFileAt(int index) {
    if (state.isActiveJob || index < 0 || index >= state.queuedFiles.length) {
      return;
    }
    final List<SelectedDocumentFile> nextFiles =
        List<SelectedDocumentFile>.from(state.queuedFiles);
    final SelectedDocumentFile removed = nextFiles.removeAt(index);
    final bool removingSelected = state.selectedPath == removed.path;
    final ui.Image? prevBefore = removingSelected ? _liveBefore : null;
    final ui.Image? prevAfter = removingSelected ? _liveAfter : null;
    if (removingSelected) {
      _liveBefore = null;
      _liveAfter = null;
    }
    final Map<String, BatchItemStatus> nextStatuses =
        Map<String, BatchItemStatus>.from(state.itemStatuses)
          ..remove(removed.path);
    final Map<String, FfiBatchImageOutcome> nextOutcomes =
        Map<String, FfiBatchImageOutcome>.from(state.itemOutcomes)
          ..remove(removed.path);
    state = state.copyWith(
      queuedFiles: nextFiles,
      itemStatuses: nextStatuses,
      itemOutcomes: nextOutcomes,
      clearSelection: removingSelected,
      clearPreview: removingSelected,
      clearError: true,
    );
    prevBefore?.dispose();
    prevAfter?.dispose();
  }

  void clearQueue() {
    if (state.isActiveJob) {
      return;
    }
    final ui.Image? prevBefore = _liveBefore;
    final ui.Image? prevAfter = _liveAfter;
    _liveBefore = null;
    _liveAfter = null;
    state = state.copyWith(
      queuedFiles: const <SelectedDocumentFile>[],
      queuePhase: BatchQueuePhase.idle,
      completedCount: 0,
      totalCount: 0,
      effectiveWorkers: 0,
      itemStatuses: const <String, BatchItemStatus>{},
      itemOutcomes: const <String, FfiBatchImageOutcome>{},
      clearSummary: true,
      clearSelection: true,
      clearPreview: true,
      clearError: true,
    );
    prevBefore?.dispose();
    prevAfter?.dispose();
  }

  void selectPreset(FfiRestorationPreset preset) {
    switch (preset) {
      case FfiRestorationPreset.balancedDocument:
        state = state.copyWith(
          preset: preset,
          enableAutoCrop: true,
          enableDeskew: true,
          enableDenoise: true,
          enableShadowRemoval: true,
          enableSharpen: true,
        );
      case FfiRestorationPreset.crispScanBinarized:
        state = state.copyWith(
          preset: preset,
          enableAutoCrop: true,
          enableDeskew: true,
          enableDenoise: true,
          enableShadowRemoval: true,
          enableSharpen: false,
        );
      case FfiRestorationPreset.grayscaleArchival:
        state = state.copyWith(
          preset: preset,
          enableAutoCrop: true,
          enableDeskew: true,
          enableDenoise: true,
          enableShadowRemoval: true,
          enableSharpen: true,
        );
      case FfiRestorationPreset.fastEnhanceOnly:
        state = state.copyWith(
          preset: preset,
          enableAutoCrop: false,
          enableDeskew: false,
          enableDenoise: false,
          enableShadowRemoval: false,
          enableSharpen: true,
        );
    }
    _scheduleAutoPreview();
  }

  void setStageFlags({
    bool? enableAutoCrop,
    bool? enableDeskew,
    bool? enableDenoise,
    bool? enableShadowRemoval,
    bool? enableSharpen,
  }) {
    state = state.copyWith(
      enableAutoCrop: enableAutoCrop,
      enableDeskew: enableDeskew,
      enableDenoise: enableDenoise,
      enableShadowRemoval: enableShadowRemoval,
      enableSharpen: enableSharpen,
    );
    _scheduleAutoPreview();
  }

  void setTuning({
    double? sauvolaK,
    int? sauvolaWindowRadius,
    double? sharpenStrength,
    double? contrastGamma,
    bool? useManualPerspective,
    FfiNormalizedQuad? manualQuad,
  }) {
    state = state.copyWith(
      sauvolaK: sauvolaK?.clamp(0.05, 0.60),
      sauvolaWindowRadius: sauvolaWindowRadius?.clamp(0, 96),
      sharpenStrength: sharpenStrength?.clamp(0.0, 2.0),
      contrastGamma: contrastGamma?.clamp(0.2, 4.0),
      useManualPerspective: useManualPerspective,
      manualQuad: manualQuad,
    );
    _scheduleAutoPreview();
  }

  void resetManualQuad() {
    state = state.copyWith(manualQuad: kDefaultPerspectiveQuad);
    _scheduleAutoPreview();
  }

  void setOutputFormat(String fmt) {
    final String norm = fmt.toLowerCase();
    if (<String>{'png', 'jpg', 'tiff', 'webp'}.contains(norm)) {
      state = state.copyWith(outputFormat: norm);
    }
  }

  void setAutoReimportToLibrary(bool value) {
    state = state.copyWith(autoReimportToLibrary: value);
  }

  void setSplitPosition(double value) {
    state = state.copyWith(splitPosition: value.clamp(0.0, 1.0));
  }

  void setComparisonMode(ComparisonViewMode mode) {
    state = state.copyWith(comparisonMode: mode);
  }

  void setOverlayOpacity(double value) {
    state = state.copyWith(overlayOpacity: value.clamp(0.0, 1.0));
  }

  void setSyncZoomEnabled(bool enabled) {
    state = state.copyWith(syncZoomEnabled: enabled);
  }

  void setSideBySide(bool enabled) {
    setComparisonMode(
      enabled ? ComparisonViewMode.sideBySide : ComparisonViewMode.split,
    );
  }

  Future<void> runBatch({String? outputDirOverride}) async {
    if (state.isActiveJob || state.queuedFiles.isEmpty) {
      return;
    }

    await _batchSub?.cancel();
    _batchSub = null;

    _jobCounter += 1;
    final String jobId = 'img_batch_$_jobCounter';
    final List<SelectedDocumentFile> snapshotFiles =
        List<SelectedDocumentFile>.from(state.queuedFiles);
    final Map<String, BatchItemStatus> initialStatuses =
        <String, BatchItemStatus>{
      for (final SelectedDocumentFile f in snapshotFiles)
        f.path: BatchItemStatus.running,
    };

    state = state.copyWith(
      isRunning: true,
      queuePhase: BatchQueuePhase.running,
      completedCount: 0,
      totalCount: snapshotFiles.length,
      effectiveWorkers: 0,
      itemStatuses: initialStatuses,
      itemOutcomes: const <String, FfiBatchImageOutcome>{},
      clearSummary: true,
      activeJobId: jobId,
      clearError: true,
    );

    final BatchRestorationBackend backend =
        ref.read(batchRestorationBackendProvider);
    final List<FfiBatchImageSpec> specs = <FfiBatchImageSpec>[];
    for (int i = 0; i < snapshotFiles.length; i++) {
      final SelectedDocumentFile file = snapshotFiles[i];
      final File inFile = File(file.path);
      final String outDir = outputDirOverride ??
          '${inFile.parent.path}${Platform.pathSeparator}docintel_restored';
      final int dot = file.name.lastIndexOf('.');
      final String stem = dot > 0 ? file.name.substring(0, dot) : file.name;
      specs.add(
        FfiBatchImageSpec(
          id: 'item_${i + 1}',
          inputPath: file.path,
          outputPath:
              '$outDir${Platform.pathSeparator}${stem}_restored.${state.outputFormat}',
        ),
      );
    }

    final Completer<void> doneCompleter = Completer<void>();
    FfiBatchRestorationSummary? finalSummary;

    _batchSub = backend
        .streamImageBatchRestorationTuned(
          jobId: jobId,
          items: specs,
          config: state.toFfiConfig(),
          tuning: state.toFfiTuning(),
        )
        .listen(
      (FfiBatchStreamEvent event) {
        if (state.activeJobId != jobId) {
          return;
        }
        switch (event) {
          case FfiBatchStreamEvent_Started(:final total, :final effectiveWorkers):
            state = state.copyWith(
              totalCount: total,
              effectiveWorkers: effectiveWorkers,
            );
          case FfiBatchStreamEvent_ItemCompleted(
              :final completed,
              :final total,
              :final outcome,
            ):
            final Map<String, FfiBatchImageOutcome> nextOutcomes =
                <String, FfiBatchImageOutcome>{
              ...state.itemOutcomes,
              outcome.inputPath: outcome,
            };
            final Map<String, BatchItemStatus> nextStatuses =
                <String, BatchItemStatus>{
              ...state.itemStatuses,
              outcome.inputPath: outcome.succeeded
                  ? BatchItemStatus.completed
                  : ((outcome.errorMessage?.contains('cancel') ?? false)
                      ? BatchItemStatus.cancelled
                      : BatchItemStatus.failed),
            };
            state = state.copyWith(
              completedCount: completed,
              totalCount: total,
              itemOutcomes: nextOutcomes,
              itemStatuses: nextStatuses,
            );
          case FfiBatchStreamEvent_Paused(:final completed, :final total):
            final Map<String, BatchItemStatus> nextStatuses =
                Map<String, BatchItemStatus>.from(state.itemStatuses);
            for (final MapEntry<String, BatchItemStatus> e
                in nextStatuses.entries.toList()) {
              if (e.value == BatchItemStatus.running ||
                  e.value == BatchItemStatus.queued) {
                nextStatuses[e.key] = BatchItemStatus.paused;
              }
            }
            state = state.copyWith(
              isRunning: false,
              queuePhase: BatchQueuePhase.paused,
              completedCount: completed,
              totalCount: total,
              itemStatuses: nextStatuses,
            );
          case FfiBatchStreamEvent_Resumed(:final completed, :final total):
            final Map<String, BatchItemStatus> nextStatuses =
                Map<String, BatchItemStatus>.from(state.itemStatuses);
            for (final MapEntry<String, BatchItemStatus> e
                in nextStatuses.entries.toList()) {
              if (e.value == BatchItemStatus.paused) {
                nextStatuses[e.key] = BatchItemStatus.running;
              }
            }
            state = state.copyWith(
              isRunning: true,
              queuePhase: BatchQueuePhase.running,
              completedCount: completed,
              totalCount: total,
              itemStatuses: nextStatuses,
            );
          case FfiBatchStreamEvent_Finished(:final summary):
            finalSummary = summary;
            final Map<String, FfiBatchImageOutcome> finalOutcomes =
                <String, FfiBatchImageOutcome>{
              for (final FfiBatchImageOutcome o in summary.outcomes) o.inputPath: o,
            };
            final Map<String, BatchItemStatus> finalStatuses =
                <String, BatchItemStatus>{
              for (final FfiBatchImageOutcome o in summary.outcomes)
                o.inputPath: o.succeeded
                    ? BatchItemStatus.completed
                    : (summary.cancelled &&
                            (o.errorMessage?.contains('cancel') ?? false)
                        ? BatchItemStatus.cancelled
                        : BatchItemStatus.failed),
            };
            final BatchQueuePhase endPhase = summary.cancelled
                ? BatchQueuePhase.cancelled
                : (summary.failedCount > 0 && summary.succeededCount == 0
                    ? BatchQueuePhase.failed
                    : BatchQueuePhase.completed);
            state = state.copyWith(
              isRunning: false,
              queuePhase: endPhase,
              completedCount: summary.succeededCount + summary.failedCount,
              totalCount: summary.total,
              effectiveWorkers: summary.effectiveWorkers,
              itemOutcomes: finalOutcomes,
              itemStatuses: finalStatuses,
              clearActiveJob: true,
              summary: summary,
            );
            if (!doneCompleter.isCompleted) {
              doneCompleter.complete();
            }
        }
      },
      onError: (Object err) {
        state = state.copyWith(
          isRunning: false,
          queuePhase: BatchQueuePhase.failed,
          clearActiveJob: true,
          errorMessage: 'Batch restoration failed: $err',
        );
        if (!doneCompleter.isCompleted) {
          doneCompleter.complete();
        }
      },
      onDone: () {
        if (!doneCompleter.isCompleted) {
          doneCompleter.complete();
        }
      },
      cancelOnError: true,
    );

    await doneCompleter.future;
    await _batchSub?.cancel();
    _batchSub = null;

    if (finalSummary != null) {
      final FfiBatchImageOutcome? firstSuccess = finalSummary!.outcomes
          .cast<FfiBatchImageOutcome?>()
          .firstWhere(
            (FfiBatchImageOutcome? o) => o != null && o.succeeded,
            orElse: () => null,
          );
      if (firstSuccess != null) {
        await inspectImagePath(firstSuccess.inputPath);
      }
    }
  }

  /// Cooperatively pauses the active streaming batch after in-flight items complete (`REQ-UX-005`).
  Future<void> pauseActiveBatch() async {
    final String? jobId = state.activeJobId;
    if (jobId == null || !state.isRunning) {
      return;
    }
    final Map<String, BatchItemStatus> pausedStatuses =
        Map<String, BatchItemStatus>.from(state.itemStatuses);
    for (final MapEntry<String, BatchItemStatus> e
        in pausedStatuses.entries.toList()) {
      if (e.value == BatchItemStatus.running ||
          e.value == BatchItemStatus.queued) {
        pausedStatuses[e.key] = BatchItemStatus.paused;
      }
    }
    state = state.copyWith(
      isRunning: false,
      queuePhase: BatchQueuePhase.paused,
      itemStatuses: pausedStatuses,
    );
    await ref.read(batchRestorationBackendProvider).pauseJob(jobId);
  }

  /// Resumes a cooperatively paused batch workflow (`REQ-UX-005`).
  Future<void> resumeActiveBatch() async {
    final String? jobId = state.activeJobId;
    if (jobId == null || !state.isPaused) {
      return;
    }
    final Map<String, BatchItemStatus> runningStatuses =
        Map<String, BatchItemStatus>.from(state.itemStatuses);
    for (final MapEntry<String, BatchItemStatus> e
        in runningStatuses.entries.toList()) {
      if (e.value == BatchItemStatus.paused) {
        runningStatuses[e.key] = BatchItemStatus.running;
      }
    }
    state = state.copyWith(
      isRunning: true,
      queuePhase: BatchQueuePhase.running,
      itemStatuses: runningStatuses,
    );
    await ref.read(batchRestorationBackendProvider).resumeJob(jobId);
  }

  Future<void> cancelActiveBatch() async {
    final String? jobId = state.activeJobId;
    if (jobId == null) {
      return;
    }
    await ref.read(batchRestorationBackendProvider).cancelJob(jobId);
  }

  Future<void> inspectImagePath(String srcPath) async {
    if (srcPath.trim().isEmpty) {
      return;
    }
    state = state.copyWith(
      isInspecting: true,
      selectedPath: srcPath,
      clearPdfSource: true,
      clearError: true,
    );
    await _inspectSource(srcPath: srcPath, pageIndex: null, renderDpi: 150);
  }

  Future<void> _inspectSource({
    required String srcPath,
    required int? pageIndex,
    required int renderDpi,
  }) async {
    if (srcPath.trim().isEmpty) {
      return;
    }
    state = state.copyWith(
      isInspecting: true,
      selectedPath: pageIndex == null ? srcPath : null,
      clearError: true,
    );

    final BatchRestorationBackend backend =
        ref.read(batchRestorationBackendProvider);
    final RgbaImageDecoder decoder = ref.read(rgbaImageDecoderProvider);

    try {
      final FfiImageComparisonResult comp =
          await backend.restoreScanPreviewTuned(
        srcPath: srcPath,
        pageIndex: pageIndex,
        renderDpi: renderDpi,
        config: state.toFfiConfig(),
        tuning: state.toFfiTuning(),
      );
      final ui.Image beforeImg = await decoder(
        comp.beforeRgbaBytes,
        comp.widthPx,
        comp.heightPx,
      );
      final ui.Image afterImg = await decoder(
        comp.afterRgbaBytes,
        comp.widthPx,
        comp.heightPx,
      );
      if (_disposed) {
        beforeImg.dispose();
        afterImg.dispose();
        return;
      }

      final ui.Image? prevBefore = _liveBefore;
      final ui.Image? prevAfter = _liveAfter;
      _liveBefore = beforeImg;
      _liveAfter = afterImg;

      state = state.copyWith(
        isInspecting: false,
        comparison: comp,
        beforeImage: beforeImg,
        afterImage: afterImg,
      );
      prevBefore?.dispose();
      prevAfter?.dispose();
    } catch (err) {
      if (_disposed) {
        return;
      }
      state = state.copyWith(
        isInspecting: false,
        errorMessage: 'Preview inspection failed: $err',
      );
    }
  }

  /// Saves the currently active scan or PDF page cleanly at full resolution to [dstPath]
  /// and optionally re-imports it into the local Library workspace.
  Future<void> saveCurrentPreviewToPath(String dstPath) async {
    final String? srcPath =
        state.hasPdfSource ? state.pdfSourcePath : state.selectedPath;
    if (srcPath == null || dstPath.trim().isEmpty || state.isExporting) {
      return;
    }
    state = state.copyWith(
      isExporting: true,
      clearError: true,
      clearStatus: true,
    );
    try {
      final FfiImageComparisonResult res =
          await ref.read(batchRestorationBackendProvider).restoreScanPreviewTuned(
        srcPath: srcPath,
        pageIndex: state.hasPdfSource ? state.pdfPageIndex : null,
        renderDpi: state.pdfRenderDpi,
        dstPath: dstPath.trim(),
        config: state.toFfiConfig(),
        tuning: state.toFfiTuning(),
      );
      if (_disposed) {
        return;
      }
      String msg =
          'Saved restored image (${res.savedOutputBytes} bytes) to $dstPath.';
      if (state.autoReimportToLibrary) {
        await ref.read(libraryControllerProvider.notifier).importFilePath(dstPath);
        msg = '$msg Re-imported into Library.';
      }
      state = state.copyWith(isExporting: false, statusMessage: msg);
    } catch (err) {
      if (_disposed) {
        return;
      }
      state = state.copyWith(
        isExporting: false,
        errorMessage: 'Failed to save restored scan: $err',
      );
    }
  }

  /// Exports either the loaded PDF (selected page or all pages) or queued scans as a clean
  /// multi-page restored PDF at [dstPath] and optionally re-imports it into Library.
  Future<void> exportRestoredPdfToPath(
    String dstPath, {
    bool allPdfPages = true,
  }) async {
    if (dstPath.trim().isEmpty || state.isExporting) {
      return;
    }
    final bool isPdf = state.hasPdfSource;
    if (!isPdf && state.queuedFiles.isEmpty) {
      return;
    }
    state = state.copyWith(
      isExporting: true,
      clearError: true,
      clearStatus: true,
    );
    try {
      final FfiRestoredPdfResult pdfRes =
          await ref.read(batchRestorationBackendProvider).exportRestoredPdf(
        srcPath: isPdf ? state.pdfSourcePath! : state.queuedFiles.first.path,
        isPdfSource: isPdf,
        extraImagePaths: isPdf
            ? const <String>[]
            : state.queuedFiles.map((SelectedDocumentFile f) => f.path).toList(),
        pageIndices: isPdf && !allPdfPages ? <int>[state.pdfPageIndex] : null,
        renderDpi: state.pdfRenderDpi,
        dstPath: dstPath.trim(),
        config: state.toFfiConfig(),
        tuning: state.toFfiTuning(),
      );
      if (_disposed) {
        return;
      }
      String msg =
          'Exported ${pdfRes.pageCount}-page restored PDF (${pdfRes.outputBytes} bytes) to ${pdfRes.outputPath}.';
      if (state.autoReimportToLibrary) {
        await ref
            .read(libraryControllerProvider.notifier)
            .importFilePath(pdfRes.outputPath);
        msg = '$msg Re-imported into Library.';
      }
      state = state.copyWith(isExporting: false, statusMessage: msg);
    } catch (err) {
      if (_disposed) {
        return;
      }
      state = state.copyWith(
        isExporting: false,
        errorMessage: 'Restored PDF export failed: $err',
      );
    }
  }
}

final NotifierProvider<BatchRestorationController, BatchRestorationState>
    batchRestorationProvider =
    NotifierProvider<BatchRestorationController, BatchRestorationState>(
  BatchRestorationController.new,
);
