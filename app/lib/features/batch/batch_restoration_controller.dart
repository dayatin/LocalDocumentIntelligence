import 'dart:io';
import 'dart:ui' as ui;

import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../core/ffi/docintel_ffi_service.dart';
import '../../core/platform/file_picker_service.dart';
import '../../core/widgets/synchronized_comparison_view.dart';
import '../viewer/rgba_image_decoder.dart';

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

  Future<bool> cancelJob(String jobId);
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
  Future<bool> cancelJob(String jobId) => _ffi.cancelJob(jobId);
}

final Provider<BatchRestorationBackend> batchRestorationBackendProvider =
    Provider<BatchRestorationBackend>(
  (Ref ref) => FfiBatchRestorationBackend(ref.watch(docIntelFfiProvider)),
);

/// Immutable UI state for [BatchScreen] and interactive before/after inspection.
class BatchRestorationState {
  const BatchRestorationState({
    this.queuedFiles = const <SelectedDocumentFile>[],
    this.preset = FfiRestorationPreset.balancedDocument,
    this.enableAutoCrop = true,
    this.enableDeskew = true,
    this.enableDenoise = true,
    this.enableShadowRemoval = true,
    this.enableSharpen = true,
    this.isRunning = false,
    this.isInspecting = false,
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
    this.errorMessage,
  });

  final List<SelectedDocumentFile> queuedFiles;
  final FfiRestorationPreset preset;
  final bool enableAutoCrop;
  final bool enableDeskew;
  final bool enableDenoise;
  final bool enableShadowRemoval;
  final bool enableSharpen;
  final bool isRunning;
  final bool isInspecting;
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
  final String? errorMessage;

  bool get sideBySide => comparisonMode == ComparisonViewMode.sideBySide;

  FfiRestorationConfig toFfiConfig() => FfiRestorationConfig(
        preset: preset,
        enableAutoCrop: enableAutoCrop,
        enableDeskew: enableDeskew,
        enableDenoise: enableDenoise,
        enableShadowRemoval: enableShadowRemoval,
        enableSharpen: enableSharpen,
        jpegQuality: 92,
      );

  BatchRestorationState copyWith({
    List<SelectedDocumentFile>? queuedFiles,
    FfiRestorationPreset? preset,
    bool? enableAutoCrop,
    bool? enableDeskew,
    bool? enableDenoise,
    bool? enableShadowRemoval,
    bool? enableSharpen,
    bool? isRunning,
    bool? isInspecting,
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
      isRunning: isRunning ?? this.isRunning,
      isInspecting: isInspecting ?? this.isInspecting,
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
  ui.Image? _liveBefore;
  ui.Image? _liveAfter;

  @override
  BatchRestorationState build() {
    ref.onDispose(() {
      _liveBefore?.dispose();
      _liveAfter?.dispose();
      _liveBefore = null;
      _liveAfter = null;
    });
    return const BatchRestorationState();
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
    final List<SelectedDocumentFile> merged = <SelectedDocumentFile>[
      ...state.queuedFiles,
      ...files.where((SelectedDocumentFile f) => !existing.contains(f.path)),
    ];
    state = state.copyWith(queuedFiles: merged, clearError: true);
  }

  void clearQueue() {
    final ui.Image? prevBefore = _liveBefore;
    final ui.Image? prevAfter = _liveAfter;
    _liveBefore = null;
    _liveAfter = null;
    state = state.copyWith(
      queuedFiles: const <SelectedDocumentFile>[],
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
    if (state.isRunning || state.queuedFiles.isEmpty) {
      return;
    }

    _jobCounter += 1;
    final String jobId = 'img_batch_$_jobCounter';
    state = state.copyWith(
      isRunning: true,
      activeJobId: jobId,
      clearError: true,
    );

    final BatchRestorationBackend backend =
        ref.read(batchRestorationBackendProvider);
    final List<FfiBatchImageSpec> specs = <FfiBatchImageSpec>[];
    for (int i = 0; i < state.queuedFiles.length; i++) {
      final SelectedDocumentFile file = state.queuedFiles[i];
      final File inFile = File(file.path);
      final String outDir = outputDirOverride ??
          '${inFile.parent.path}${Platform.pathSeparator}docintel_restored';
      final int dot = file.name.lastIndexOf('.');
      final String stem = dot > 0 ? file.name.substring(0, dot) : file.name;
      specs.add(
        FfiBatchImageSpec(
          id: 'item_${i + 1}',
          inputPath: file.path,
          outputPath: '$outDir${Platform.pathSeparator}${stem}_restored.png',
        ),
      );
    }

    try {
      final FfiBatchRestorationSummary summary =
          await backend.runImageBatchRestoration(
        jobId: jobId,
        items: specs,
        config: state.toFfiConfig(),
      );
      state = state.copyWith(
        isRunning: false,
        clearActiveJob: true,
        summary: summary,
      );

      final FfiBatchImageOutcome? firstSuccess = summary.outcomes
          .cast<FfiBatchImageOutcome?>()
          .firstWhere(
            (FfiBatchImageOutcome? o) => o != null && o.succeeded,
            orElse: () => null,
          );
      if (firstSuccess != null) {
        await inspectImagePath(firstSuccess.inputPath);
      }
    } catch (err) {
      state = state.copyWith(
        isRunning: false,
        clearActiveJob: true,
        errorMessage: 'Batch restoration failed: $err',
      );
    }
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
      clearError: true,
    );

    final BatchRestorationBackend backend =
        ref.read(batchRestorationBackendProvider);
    final RgbaImageDecoder decoder = ref.read(rgbaImageDecoderProvider);

    try {
      final FfiImageComparisonResult comp = await backend.restoreImagePreview(
        srcPath: srcPath,
        config: state.toFfiConfig(),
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
      state = state.copyWith(
        isInspecting: false,
        errorMessage: 'Preview inspection failed: $err',
      );
    }
  }
}

final NotifierProvider<BatchRestorationController, BatchRestorationState>
    batchRestorationProvider =
    NotifierProvider<BatchRestorationController, BatchRestorationState>(
  BatchRestorationController.new,
);
