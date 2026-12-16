import 'dart:io';

import 'package:docintel_app/core/ffi/docintel_ffi_service.dart';
import 'package:docintel_app/core/ffi/generated/api.dart' as ffi_api;
import 'package:docintel_app/core/platform/app_paths.dart';
import 'package:docintel_app/core/platform/file_picker_service.dart';
import 'package:docintel_app/core/settings/processing_profile_controller.dart';
import 'package:docintel_app/core/theme/app_theme.dart';
import 'package:docintel_app/features/batch/batch_ocr_centre_controller.dart';
import 'package:docintel_app/features/batch/batch_ocr_centre_panel.dart';
import 'package:file_selector/file_selector.dart';
import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart';
import 'package:flutter_test/flutter_test.dart';

class _FakeBatchOcrFfi extends DocIntelFfiService {
  final List<ffi_api.FfiBatchOcrTask> store = <ffi_api.FfiBatchOcrTask>[];
  int runCalls = 0;
  int retryCalls = 0;
  int pauseCalls = 0;
  bool? lastPauseOnly;
  int removeCalls = 0;
  ffi_api.FfiProcessingProfile? lastProfile;

  @override
  Future<void> ensureInitialized({ExternalLibrary? externalLibrary}) async {}

  @override
  Future<List<ffi_api.FfiBatchOcrTask>> listOcrBatchTasks({
    required String workspaceDir,
    String? batchId,
  }) async =>
      List<ffi_api.FfiBatchOcrTask>.from(store);

  @override
  Future<List<ffi_api.FfiBatchOcrTask>> enqueueOcrBatchTasks({
    required String workspaceDir,
    required String batchId,
    required List<String> paths,
    bool recursive = true,
  }) async {
    final List<ffi_api.FfiBatchOcrTask> created = <ffi_api.FfiBatchOcrTask>[];
    for (int i = 0; i < paths.length; i++) {
      final ffi_api.FfiBatchOcrTask task = ffi_api.FfiBatchOcrTask(
        taskId: 'task_${store.length + 1}',
        batchId: batchId,
        inputPath: paths[i],
        inputKind: paths[i].endsWith('.pdf') ? 'pdf' : 'image',
        pageCount: 3,
        modeLabel: paths[i].endsWith('.pdf') ? 'full_pdf' : 'single_image',
        status: 'queued',
        completedPages: 0,
        failedPages: 0,
        outputPdfPath: null,
        companionOutputs: const <String>[],
        errorMessage: null,
        pagesPerSec: 0.0,
      );
      store.add(task);
      created.add(task);
    }
    return created;
  }

  @override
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
    runCalls++;
    for (int i = 0; i < store.length; i++) {
      final ffi_api.FfiBatchOcrTask t = store[i];
      if (t.status != 'queued' && t.status != 'paused') {
        continue;
      }
      if (t.inputPath.contains('corrupt') && runCalls == 1) {
        store[i] = ffi_api.FfiBatchOcrTask(
          taskId: t.taskId,
          batchId: t.batchId,
          inputPath: t.inputPath,
          inputKind: t.inputKind,
          pageCount: t.pageCount,
          modeLabel: t.modeLabel,
          status: 'failed',
          completedPages: 0,
          failedPages: t.pageCount,
          outputPdfPath: null,
          companionOutputs: const <String>[],
          errorMessage: 'Corrupt PDF header',
          pagesPerSec: 0.0,
        );
      } else {
        store[i] = ffi_api.FfiBatchOcrTask(
          taskId: t.taskId,
          batchId: t.batchId,
          inputPath: t.inputPath,
          inputKind: t.inputKind,
          pageCount: t.pageCount,
          modeLabel: t.modeLabel,
          status: 'completed',
          completedPages: t.pageCount,
          failedPages: 0,
          outputPdfPath: '$outputDir/${t.taskId}_searchable.pdf',
          companionOutputs: const <String>[],
          errorMessage: null,
          pagesPerSec: 4.5,
        );
      }
    }
    final int completed = store.where((t) => t.status == 'completed').length;
    final int failed = store.where((t) => t.status == 'failed').length;
    return ffi_api.FfiBatchOcrRunReport(
      batchId: batchId,
      effectiveWorkers: 2,
      totalTasks: store.length,
      completedTasks: completed,
      failedTasks: failed,
      pausedTasks: 0,
      cancelledTasks: 0,
      totalPagesCompleted: completed * 3,
      pagesPerSec: 4.5,
      estimatedRemainingSecs: null,
      elapsedMs: 240.0,
    );
  }

  @override
  Future<ffi_api.FfiBatchOcrRunReport> runOcrBatchWithProfile({
    required String workspaceDir,
    required String modelsDir,
    required String batchId,
    required String outputDir,
    required ffi_api.FfiProcessingProfile profile,
  }) {
    lastProfile = profile;
    return runOcrBatchQueue(
      workspaceDir: workspaceDir,
      modelsDir: modelsDir,
      batchId: batchId,
      outputDir: outputDir,
      languages: profile.languages,
      additionalExports: profile.companionExportKeys.toList()..sort(),
      enablePreprocess: profile.hasAnyRestorationEnabled,
      renderDpi: profile.renderDpi,
      maxConcurrentJobs:
          profile.batchConcurrency == 0 ? null : profile.batchConcurrency,
    );
  }

  @override
  Future<int> retryFailedOcrBatchTasks({
    required String workspaceDir,
    required String batchId,
  }) async {
    retryCalls++;
    int count = 0;
    for (int i = 0; i < store.length; i++) {
      if (store[i].status == 'failed') {
        final ffi_api.FfiBatchOcrTask t = store[i];
        store[i] = ffi_api.FfiBatchOcrTask(
          taskId: t.taskId,
          batchId: t.batchId,
          inputPath: t.inputPath,
          inputKind: t.inputKind,
          pageCount: t.pageCount,
          modeLabel: t.modeLabel,
          status: 'queued',
          completedPages: 0,
          failedPages: 0,
          outputPdfPath: null,
          companionOutputs: const <String>[],
          errorMessage: null,
          pagesPerSec: 0.0,
        );
        count++;
      }
    }
    return count;
  }

  @override
  Future<bool> pauseOrCancelOcrBatch({
    required String batchId,
    required bool pauseOnly,
  }) async {
    pauseCalls++;
    lastPauseOnly = pauseOnly;
    if (pauseOnly) {
      for (int i = 0; i < store.length; i++) {
        if (store[i].status == 'queued') {
          final ffi_api.FfiBatchOcrTask t = store[i];
          store[i] = ffi_api.FfiBatchOcrTask(
            taskId: t.taskId,
            batchId: t.batchId,
            inputPath: t.inputPath,
            inputKind: t.inputKind,
            pageCount: t.pageCount,
            modeLabel: t.modeLabel,
            status: 'paused',
            completedPages: t.completedPages,
            failedPages: t.failedPages,
            outputPdfPath: t.outputPdfPath,
            companionOutputs: t.companionOutputs,
            errorMessage: t.errorMessage,
            pagesPerSec: t.pagesPerSec,
          );
        }
      }
    }
    return true;
  }

  @override
  Future<bool> removeOcrBatchTask({
    required String workspaceDir,
    required String taskId,
  }) async {
    removeCalls++;
    store.removeWhere((t) => t.taskId == taskId);
    return true;
  }
}

class _FakeBatchFileBackend implements FileSelectorBackend {
  _FakeBatchFileBackend(this.files, this.savePath);
  final List<XFile> files;
  final String savePath;

  @override
  Future<List<XFile>> openFiles({
    required List<XTypeGroup> acceptedTypeGroups,
  }) async =>
      files;

  @override
  Future<FileSaveLocation?> getSaveLocation({
    required List<XTypeGroup> acceptedTypeGroups,
    required String suggestedName,
  }) async =>
      FileSaveLocation(savePath);
}

void main() {
  testWidgets(
    'BatchOcrCentrePanel enqueues files, isolates failure, retries failed, removes task, and exports summary (v1.2-3.2.1)',
    (WidgetTester tester) async {
      final Directory tmp =
          Directory.systemTemp.createTempSync('docintel_batch_centre_');
      addTearDown(() {
        try {
          if (tmp.existsSync()) {
            tmp.deleteSync(recursive: true);
          }
        } catch (_) {}
      });

      final File okPdf = File('${tmp.path}/ledger.pdf')
        ..writeAsBytesSync(<int>[0x25, 0x50, 0x44, 0x46]);
      final File badPdf = File('${tmp.path}/corrupt_scan.pdf')
        ..writeAsBytesSync(<int>[0x25, 0x50, 0x44, 0x46]);
      final String summaryOut = '${tmp.path}/summary.json';

      final _FakeBatchOcrFfi fakeFfi = _FakeBatchOcrFfi();
      final _FakeBatchFileBackend fakeFiles = _FakeBatchFileBackend(
        <XFile>[XFile(okPdf.path), XFile(badPdf.path)],
        summaryOut,
      );

      await tester.binding.setSurfaceSize(const Size(1280, 960));
      addTearDown(() => tester.binding.setSurfaceSize(null));

      await tester.pumpWidget(
        ProviderScope(
          overrides: [
            docIntelFfiProvider.overrideWithValue(fakeFfi),
            appPathResolverProvider.overrideWithValue(
              AppPathResolver.rootedAt(tmp),
            ),
            filePickerServiceProvider.overrideWithValue(
              FilePickerService(fakeFiles),
            ),
          ],
          child: MaterialApp(
            theme: AppTheme.light(),
            home: const Scaffold(
              body: SingleChildScrollView(child: BatchOcrCentrePanel()),
            ),
          ),
        ),
      );
      await tester.pumpAndSettle();

      // Add files & start batch -> 1 completed, 1 failed (isolated).
      await tester.tap(find.byKey(const Key('batch-ocr-add-files')));
      await tester.pumpAndSettle();
      expect(find.text('ledger.pdf'), findsOneWidget);
      expect(find.text('corrupt_scan.pdf'), findsOneWidget);

      await tester.tap(find.byKey(const Key('batch-ocr-start-all')));
      await tester.pumpAndSettle();
      expect(fakeFfi.runCalls, 1);
      expect(find.text('Completed: 1'), findsOneWidget);
      expect(find.text('Failed: 1'), findsOneWidget);
      expect(find.textContaining('Corrupt PDF header'), findsOneWidget);

      // Retry failed -> now 2 completed, 0 failed.
      await tester.tap(find.byKey(const Key('batch-ocr-retry-failed')));
      await tester.pumpAndSettle();
      expect(fakeFfi.retryCalls, 1);
      expect(fakeFfi.runCalls, 2);
      expect(find.text('Completed: 2'), findsOneWidget);
      expect(find.text('Failed: 0'), findsOneWidget);

      // Export summary JSON & remove a task.
      await tester.tap(find.byKey(const Key('batch-ocr-export-results')));
      await tester.pump();
      await tester.runAsync(
        () => Future<void>.delayed(const Duration(milliseconds: 50)),
      );
      await tester.pumpAndSettle();
      expect(File(summaryOut).existsSync(), isTrue);

      await tester.tap(find.byKey(const Key('batch-ocr-remove-task_1')));
      await tester.pumpAndSettle();
      expect(fakeFfi.removeCalls, 1);
      expect(find.text('ledger.pdf'), findsNothing);
    },
  );

  testWidgets(
    'BatchOcrCentrePanel applies Fast Scan preset and sends FfiProcessingProfile via runOcrBatchWithProfile (4.1.2)',
    (WidgetTester tester) async {
      final Directory tmp =
          Directory.systemTemp.createTempSync('docintel_batch_profile_ui_');
      addTearDown(() {
        if (tmp.existsSync()) {
          tmp.deleteSync(recursive: true);
        }
      });

      final File pdf1 = File('${tmp.path}/fast_ledger.pdf')
        ..writeAsBytesSync(<int>[0x25, 0x50, 0x44, 0x46]);
      final _FakeBatchOcrFfi fakeFfi = _FakeBatchOcrFfi();
      final _FakeBatchFileBackend fakeFiles = _FakeBatchFileBackend(
        <XFile>[XFile(pdf1.path)],
        '${tmp.path}/summary.json',
      );

      await tester.binding.setSurfaceSize(const Size(1280, 900));
      addTearDown(() => tester.binding.setSurfaceSize(null));

      await tester.pumpWidget(
        ProviderScope(
          overrides: [
            docIntelFfiProvider.overrideWithValue(fakeFfi),
            appPathResolverProvider.overrideWithValue(
              AppPathResolver.rootedAt(tmp),
            ),
            filePickerServiceProvider.overrideWithValue(
              FilePickerService(fakeFiles),
            ),
          ],
          child: MaterialApp(
            theme: AppTheme.light(),
            home: const Scaffold(
              body: SingleChildScrollView(child: BatchOcrCentrePanel()),
            ),
          ),
        ),
      );
      await tester.pumpAndSettle();

      await tester.tap(find.byKey(const Key('profile-chip-$kPresetIdFastScan')));
      await tester.pumpAndSettle();
      expect(find.textContaining('Tiny (Fast) · 150 DPI'), findsOneWidget);

      await tester.tap(find.byKey(const Key('batch-ocr-add-files')));
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('batch-ocr-start-all')));
      await tester.pumpAndSettle();

      expect(fakeFfi.runCalls, 1);
      expect(fakeFfi.lastProfile, isNotNull);
      expect(fakeFfi.lastProfile!.id, kPresetIdFastScan);
      expect(
        fakeFfi.lastProfile!.accuracyTier,
        ffi_api.FfiProcessingAccuracyTier.tiny,
      );
      expect(fakeFfi.lastProfile!.renderDpi, 150);
    },
  );

  testWidgets(
    'BatchOcrCentrePanel Resume continues paused/queued tasks via startAll without calling retryFailed (8.2.1)',
    (WidgetTester tester) async {
      final Directory tmp =
          Directory.systemTemp.createTempSync('docintel_batch_resume_ui_');
      addTearDown(() {
        if (tmp.existsSync()) {
          tmp.deleteSync(recursive: true);
        }
      });

      final File pdfOk = File('${tmp.path}/ok.pdf')
        ..writeAsBytesSync(<int>[0x25, 0x50, 0x44, 0x46]);
      final File pdfBad = File('${tmp.path}/corrupt.pdf')
        ..writeAsBytesSync(<int>[0x25, 0x50, 0x44, 0x46]);
      final _FakeBatchOcrFfi fakeFfi = _FakeBatchOcrFfi();
      final _FakeBatchFileBackend fakeFiles = _FakeBatchFileBackend(
        <XFile>[XFile(pdfOk.path), XFile(pdfBad.path)],
        '${tmp.path}/summary.json',
      );

      // Seed 1 failed task + 1 paused task directly in the persistent queue store.
      fakeFfi.store.addAll(<ffi_api.FfiBatchOcrTask>[
        ffi_api.FfiBatchOcrTask(
          taskId: 'task_failed',
          batchId: 'default',
          inputPath: pdfBad.path,
          inputKind: 'pdf',
          pageCount: 3,
          modeLabel: 'full_pdf',
          status: 'failed',
          completedPages: 0,
          failedPages: 3,
          outputPdfPath: null,
          companionOutputs: const <String>[],
          errorMessage: 'Corrupt PDF header',
          pagesPerSec: 0.0,
        ),
        ffi_api.FfiBatchOcrTask(
          taskId: 'task_paused',
          batchId: 'default',
          inputPath: pdfOk.path,
          inputKind: 'pdf',
          pageCount: 3,
          modeLabel: 'full_pdf',
          status: 'paused',
          completedPages: 0,
          failedPages: 0,
          outputPdfPath: null,
          companionOutputs: const <String>[],
          errorMessage: null,
          pagesPerSec: 0.0,
        ),
      ]);

      await tester.binding.setSurfaceSize(const Size(1280, 900));
      addTearDown(() => tester.binding.setSurfaceSize(null));

      await tester.pumpWidget(
        ProviderScope(
          overrides: [
            docIntelFfiProvider.overrideWithValue(fakeFfi),
            appPathResolverProvider.overrideWithValue(
              AppPathResolver.rootedAt(tmp),
            ),
            filePickerServiceProvider.overrideWithValue(
              FilePickerService(fakeFiles),
            ),
          ],
          child: MaterialApp(
            theme: AppTheme.light(),
            home: const Scaffold(
              body: SingleChildScrollView(child: BatchOcrCentrePanel()),
            ),
          ),
        ),
      );
      await tester.pumpAndSettle();

      // Call resumeBatch() via ProviderScope / Resume flow: must run paused task without calling retryFailed!
      final ProviderContainer container = ProviderScope.containerOf(
        tester.element(find.byType(BatchOcrCentrePanel)),
      );
      await container.read(batchOcrCentreProvider.notifier).resumeBatch();
      await tester.pumpAndSettle();

      expect(fakeFfi.runCalls, 1);
      expect(
        fakeFfi.retryCalls,
        0,
        reason: 'Resume must continue paused/queued tasks via startAll without calling retryFailed',
      );
      expect(find.text('Completed: 1'), findsOneWidget);
      expect(find.text('Failed: 1'), findsOneWidget);
    },
  );
}
