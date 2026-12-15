import 'dart:convert';
import 'dart:io';

import 'package:flutter/foundation.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../core/ffi/docintel_ffi_service.dart';
import '../../core/ffi/generated/api.dart' as ffi_api;
import '../../core/platform/app_paths.dart';
import '../../core/platform/file_picker_service.dart';
import '../../core/settings/processing_profile_controller.dart';

/// Active tab inside [BatchScreen] (`v1.2-3.2.1`).
enum BatchWorkspaceTab {
  imageRestoration,
  ocrBatchCentre,
}

class BatchWorkspaceTabNotifier extends Notifier<BatchWorkspaceTab> {
  @override
  BatchWorkspaceTab build() => BatchWorkspaceTab.imageRestoration;

  void select(BatchWorkspaceTab tab) {
    state = tab;
  }
}

final NotifierProvider<BatchWorkspaceTabNotifier, BatchWorkspaceTab>
    batchWorkspaceTabProvider =
    NotifierProvider<BatchWorkspaceTabNotifier, BatchWorkspaceTab>(
  BatchWorkspaceTabNotifier.new,
);

/// Immutable state for the dedicated persistent OCR Batch Processing Centre (`v1.2-3.2.1`).
@immutable
class BatchOcrCentreState {
  const BatchOcrCentreState({
    this.batchId = 'default',
    this.tasks = const <ffi_api.FfiBatchOcrTask>[],
    this.outputDirPath = '',
    this.languages = const <String>['en'],
    this.additionalExports = const <String>{'txt'},
    this.enablePreprocess = true,
    this.renderDpi = 200,
    this.isRunning = false,
    this.isPaused = false,
    this.pagesPerSec = 0.0,
    this.estimatedRemainingSecs,
    this.effectiveWorkers = 1,
    this.statusMessage,
    this.errorMessage,
  });

  final String batchId;
  final List<ffi_api.FfiBatchOcrTask> tasks;
  final String outputDirPath;
  final List<String> languages;
  final Set<String> additionalExports;
  final bool enablePreprocess;
  final int renderDpi;
  final bool isRunning;
  final bool isPaused;
  final double pagesPerSec;
  final double? estimatedRemainingSecs;
  final int effectiveWorkers;
  final String? statusMessage;
  final String? errorMessage;

  int get queuedCount =>
      tasks.where((ffi_api.FfiBatchOcrTask t) => t.status == 'queued').length;
  int get completedCount =>
      tasks.where((ffi_api.FfiBatchOcrTask t) => t.status == 'completed').length;
  int get failedCount =>
      tasks.where((ffi_api.FfiBatchOcrTask t) => t.status == 'failed').length;
  int get pausedCount =>
      tasks.where((ffi_api.FfiBatchOcrTask t) => t.status == 'paused').length;

  BatchOcrCentreState copyWith({
    String? batchId,
    List<ffi_api.FfiBatchOcrTask>? tasks,
    String? outputDirPath,
    List<String>? languages,
    Set<String>? additionalExports,
    bool? enablePreprocess,
    int? renderDpi,
    bool? isRunning,
    bool? isPaused,
    double? pagesPerSec,
    double? estimatedRemainingSecs,
    bool clearEta = false,
    int? effectiveWorkers,
    String? statusMessage,
    bool clearStatus = false,
    String? errorMessage,
    bool clearError = false,
  }) {
    return BatchOcrCentreState(
      batchId: batchId ?? this.batchId,
      tasks: tasks ?? this.tasks,
      outputDirPath: outputDirPath ?? this.outputDirPath,
      languages: languages ?? this.languages,
      additionalExports: additionalExports ?? this.additionalExports,
      enablePreprocess: enablePreprocess ?? this.enablePreprocess,
      renderDpi: renderDpi ?? this.renderDpi,
      isRunning: isRunning ?? this.isRunning,
      isPaused: isPaused ?? this.isPaused,
      pagesPerSec: pagesPerSec ?? this.pagesPerSec,
      estimatedRemainingSecs:
          clearEta ? null : (estimatedRemainingSecs ?? this.estimatedRemainingSecs),
      effectiveWorkers: effectiveWorkers ?? this.effectiveWorkers,
      statusMessage: clearStatus ? null : (statusMessage ?? this.statusMessage),
      errorMessage: clearError ? null : (errorMessage ?? this.errorMessage),
    );
  }
}

/// Controller managing the persistent SQLite mixed-batch OCR queue (`v1.2-3.2.1`).
class BatchOcrCentreController extends Notifier<BatchOcrCentreState> {
  @override
  BatchOcrCentreState build() => const BatchOcrCentreState();

  Future<({String workspaceDir, String modelsDir, String defaultOutDir})>
      _resolveDirs() async {
    final AppPaths paths =
        await ref.read(appPathResolverProvider).resolve(create: false);
    final String ws = paths.dataDir.path;
    return (
      workspaceDir: ws,
      modelsDir: paths.modelsDir.path,
      defaultOutDir: '$ws${Platform.pathSeparator}batch_ocr_outputs',
    );
  }

  /// Loads persisted SQLite batch tasks for [BatchOcrCentreState.batchId].
  Future<void> refreshTasks() async {
    try {
      final dirs = await _resolveDirs();
      final List<ffi_api.FfiBatchOcrTask> rows = await ref
          .read(docIntelFfiProvider)
          .listOcrBatchTasks(
            workspaceDir: dirs.workspaceDir,
            batchId: state.batchId,
          );
      state = state.copyWith(
        tasks: rows,
        outputDirPath:
            state.outputDirPath.isEmpty ? dirs.defaultOutDir : state.outputDirPath,
        isPaused: rows.any((ffi_api.FfiBatchOcrTask t) => t.status == 'paused'),
        clearError: true,
      );
    } catch (err) {
      state = state.copyWith(errorMessage: err.toString());
    }
  }

  void setEnablePreprocess(bool value) {
    state = state.copyWith(enablePreprocess: value);
    ref.read(processingProfilesProvider.notifier).updateWorkingProfile(
          (FfiProcessingProfile p) => p.copyWith(
            autoOrient90180: value,
            deskew: value,
            autoCropPage: value,
            removeDarkMargins: value,
            rectifyPerspective: value,
            removeShadows: value,
            whitenBackground: value,
          ),
        );
  }

  void toggleAdditionalExport(String key) {
    final Set<String> next = Set<String>.from(state.additionalExports);
    if (next.contains(key)) {
      next.remove(key);
    } else {
      next.add(key);
    }
    state = state.copyWith(additionalExports: next);
    final FfiProfileCompanionFormat? fmt = companionFormatFromKey(key);
    if (fmt != null) {
      ref.read(processingProfilesProvider.notifier).updateWorkingProfile(
        (FfiProcessingProfile p) {
          final List<FfiProfileCompanionFormat> nextFmts =
              List<FfiProfileCompanionFormat>.from(p.companionFormats);
          if (nextFmts.contains(fmt)) {
            nextFmts.remove(fmt);
          } else {
            nextFmts.add(fmt);
          }
          return p.copyWith(companionFormats: nextFmts);
        },
      );
    }
  }

  Future<void> enqueuePaths(List<String> paths, {bool recursive = true}) async {
    if (paths.isEmpty) {
      return;
    }
    try {
      final dirs = await _resolveDirs();
      final List<ffi_api.FfiBatchOcrTask> added = await ref
          .read(docIntelFfiProvider)
          .enqueueOcrBatchTasks(
            workspaceDir: dirs.workspaceDir,
            batchId: state.batchId,
            paths: paths,
            recursive: recursive,
          );
      await refreshTasks();
      state = state.copyWith(
        clearError: true,
        statusMessage: 'Added ${added.length} document(s) to persistent batch queue.',
      );
    } catch (err) {
      state = state.copyWith(errorMessage: err.toString());
    }
  }

  Future<void> addFiles() async {
    final List<SelectedDocumentFile> picked =
        await ref.read(filePickerServiceProvider).pickDocuments();
    if (picked.isEmpty) {
      return;
    }
    await enqueuePaths(
      picked.map((SelectedDocumentFile f) => f.path).toList(),
      recursive: false,
    );
  }

  Future<void> addFolder() async {
    final String? dir = await ref.read(filePickerServiceProvider).pickDirectory();
    if (dir == null || dir.trim().isEmpty) {
      return;
    }
    await enqueuePaths(<String>[dir.trim()], recursive: true);
  }

  Future<void> pickOutputFolder() async {
    final String? dir = await ref.read(filePickerServiceProvider).pickDirectory();
    if (dir != null && dir.trim().isEmpty == false) {
      state = state.copyWith(outputDirPath: dir.trim());
    }
  }

  Future<void> startAll() async {
    if (state.isRunning) {
      return;
    }
    state = state.copyWith(
      isRunning: true,
      isPaused: false,
      clearError: true,
      statusMessage: 'Processing batch OCR queue locally...',
    );
    try {
      final dirs = await _resolveDirs();
      final String outDir =
          state.outputDirPath.isNotEmpty ? state.outputDirPath : dirs.defaultOutDir;
      final FfiProcessingProfile profile =
          ref.read(processingProfilesProvider).workingProfile;
      final ffi_api.FfiBatchOcrRunReport report = await ref
          .read(docIntelFfiProvider)
          .runOcrBatchWithProfile(
            workspaceDir: dirs.workspaceDir,
            modelsDir: dirs.modelsDir,
            batchId: state.batchId,
            outputDir: outDir,
            profile: profile,
          );
      final List<ffi_api.FfiBatchOcrTask> latest = await ref
          .read(docIntelFfiProvider)
          .listOcrBatchTasks(
            workspaceDir: dirs.workspaceDir,
            batchId: state.batchId,
          );
      state = state.copyWith(
        isRunning: false,
        isPaused: report.pausedTasks > 0,
        outputDirPath: outDir,
        tasks: latest,
        pagesPerSec: report.pagesPerSec,
        estimatedRemainingSecs: report.estimatedRemainingSecs,
        clearEta: report.estimatedRemainingSecs == null,
        effectiveWorkers: report.effectiveWorkers,
        statusMessage:
            'Batch finished: ${report.completedTasks} completed, '
            '${report.failedTasks} failed, ${report.pausedTasks} paused '
            '(${report.pagesPerSec.toStringAsFixed(2)} p/s).',
      );
    } catch (err) {
      state = state.copyWith(
        isRunning: false,
        errorMessage: err.toString(),
      );
    }
  }

  Future<void> pauseBatch() async {
    try {
      await ref.read(docIntelFfiProvider).pauseOrCancelOcrBatch(
            batchId: state.batchId,
            pauseOnly: true,
          );
      state = state.copyWith(
        isPaused: true,
        statusMessage: 'Pause requested; remaining tasks will pause cleanly.',
      );
    } catch (err) {
      state = state.copyWith(errorMessage: err.toString());
    }
  }

  Future<void> resumeBatch() async {
    await retryFailedAndRun();
  }

  Future<void> cancelBatch() async {
    try {
      await ref.read(docIntelFfiProvider).pauseOrCancelOcrBatch(
            batchId: state.batchId,
            pauseOnly: false,
          );
      state = state.copyWith(
        isPaused: false,
        statusMessage: 'Cancellation requested for active batch.',
      );
    } catch (err) {
      state = state.copyWith(errorMessage: err.toString());
    }
  }

  Future<void> retryFailedAndRun() async {
    try {
      final dirs = await _resolveDirs();
      final int reset = await ref
          .read(docIntelFfiProvider)
          .retryFailedOcrBatchTasks(
            workspaceDir: dirs.workspaceDir,
            batchId: state.batchId,
          );
      await refreshTasks();
      if (reset > 0 || state.queuedCount > 0) {
        await startAll();
      } else {
        state = state.copyWith(
          statusMessage: 'No failed, paused, or queued tasks to retry.',
        );
      }
    } catch (err) {
      state = state.copyWith(errorMessage: err.toString());
    }
  }

  Future<void> removeTask(String taskId) async {
    try {
      final dirs = await _resolveDirs();
      await ref.read(docIntelFfiProvider).removeOcrBatchTask(
            workspaceDir: dirs.workspaceDir,
            taskId: taskId,
          );
      await refreshTasks();
    } catch (err) {
      state = state.copyWith(errorMessage: err.toString());
    }
  }

  /// Opens the local output directory in the OS file manager (Windows/macOS/Linux).
  Future<void> openOutputFolder() async {
    try {
      final dirs = await _resolveDirs();
      final String target =
          state.outputDirPath.isNotEmpty ? state.outputDirPath : dirs.defaultOutDir;
      final Directory dir = Directory(target);
      if (!dir.existsSync()) {
        dir.createSync(recursive: true);
      }
      if (Platform.isWindows) {
        await Process.start('explorer', <String>[dir.path]);
      } else if (Platform.isMacOS) {
        await Process.start('open', <String>[dir.path]);
      } else if (Platform.isLinux) {
        await Process.start('xdg-open', <String>[dir.path]);
      }
      state = state.copyWith(statusMessage: 'Opened output folder: ${dir.path}');
    } catch (err) {
      state = state.copyWith(errorMessage: 'Could not open output folder: $err');
    }
  }

  /// Exports a structured JSON summary of all batch tasks & output locations.
  Future<void> exportResultsSummary() async {
    final String? dst =
        await ref.read(filePickerServiceProvider).pickExportSavePath(
              suggestedName: 'batch_ocr_results.json',
              extension: 'json',
            );
    if (dst == null || dst.trim().isEmpty) {
      return;
    }
    try {
      final Map<String, Object?> payload = <String, Object?>{
        'batch_id': state.batchId,
        'output_dir': state.outputDirPath,
        'pages_per_sec': state.pagesPerSec,
        'tasks': state.tasks
            .map(
              (ffi_api.FfiBatchOcrTask t) => <String, Object?>{
                'task_id': t.taskId,
                'input_path': t.inputPath,
                'input_kind': t.inputKind,
                'page_count': t.pageCount,
                'mode': t.modeLabel,
                'status': t.status,
                'completed_pages': t.completedPages,
                'failed_pages': t.failedPages,
                'pages_per_sec': t.pagesPerSec,
                'output_pdf_path': t.outputPdfPath,
                'companion_outputs': t.companionOutputs,
                'error_message': t.errorMessage,
              },
            )
            .toList(),
      };
      final File outFile = File(dst.trim());
      await outFile.writeAsString(
        const JsonEncoder.withIndent('  ').convert(payload),
      );
      state = state.copyWith(
        clearError: true,
        statusMessage: 'Exported batch results summary to ${outFile.path}.',
      );
    } catch (err) {
      state = state.copyWith(errorMessage: err.toString());
    }
  }
}

final NotifierProvider<BatchOcrCentreController, BatchOcrCentreState>
    batchOcrCentreProvider =
    NotifierProvider<BatchOcrCentreController, BatchOcrCentreState>(
  BatchOcrCentreController.new,
);
