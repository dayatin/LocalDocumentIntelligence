import 'dart:async';
import 'dart:io';
import 'dart:ui' as ui;

import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../core/ffi/docintel_ffi_service.dart';
import '../../core/platform/file_picker_service.dart';
import '../../core/widgets/synchronized_comparison_view.dart';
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
  final String? errorMessage;

  bool get sideBySide => comparisonMode == ComparisonViewMode.sideBySide;
  bool get isPaused => queuePhase == BatchQueuePhase.paused;
  bool get isActiveJob => isRunning || isPaused;
  double get progressFraction =>
      totalCount <= 0 ? 0.0 : (completedCount / totalCount).clamp(0.0, 1.0);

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
  ui.Image? _liveBefore;
  ui.Image? _liveAfter;

  @override
  BatchRestorationState build() {
    ref.onDispose(() {
      unawaited(_batchSub?.cancel());
      _batchSub = null;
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
      clearSelection: state.selectedPath == removed.path,
      clearPreview: state.selectedPath == removed.path,
      clearError: true,
    );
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
          outputPath: '$outDir${Platform.pathSeparator}${stem}_restored.png',
        ),
      );
    }

    final Completer<void> doneCompleter = Completer<void>();
    FfiBatchRestorationSummary? finalSummary;

    _batchSub = backend
        .streamImageBatchRestoration(
          jobId: jobId,
          items: specs,
          config: state.toFfiConfig(),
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
