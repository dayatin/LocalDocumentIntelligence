import 'dart:async';
import 'dart:io';
import 'dart:typed_data';
import 'dart:ui' as ui;

import 'package:docintel_app/core/ffi/docintel_ffi_service.dart';
import 'package:docintel_app/core/platform/file_picker_service.dart';
import 'package:docintel_app/features/batch/batch_restoration_controller.dart';
import 'package:docintel_app/features/batch/batch_screen.dart';
import 'package:docintel_app/features/viewer/rgba_image_decoder.dart';
import 'package:file_selector/file_selector.dart';
import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';

Future<ui.Image> _syncTestDecoder(
  Uint8List rgbaBytes,
  int width,
  int height,
) async {
  final ui.PictureRecorder recorder = ui.PictureRecorder();
  final Canvas canvas = Canvas(recorder);
  canvas.drawRect(
    Rect.fromLTWH(0, 0, width.toDouble(), height.toDouble()),
    Paint()..color = const Color(0xFFF5F7FA),
  );
  final ui.Picture picture = recorder.endRecording();
  final ui.Image image = picture.toImageSync(width, height);
  picture.dispose();
  return image;
}

class _TestBatchBackend extends BatchRestorationBackend {
  FfiRestorationConfig? lastBatchConfig;
  FfiRestorationTuning? lastTuning;
  int? lastPreviewPageIndex;
  int lastPreviewDpi = 150;
  String? lastExportPdfPath;
  int batchCalls = 0;
  int previewCalls = 0;
  int tunedPreviewCalls = 0;
  int exportPdfCalls = 0;
  bool controlledStepMode = false;
  bool _paused = false;
  bool _cancelled = false;
  int pauseCalls = 0;
  int resumeCalls = 0;
  int cancelCalls = 0;
  Completer<void>? _gateCompleter;

  void releaseGate() {
    final Completer<void>? g = _gateCompleter;
    _gateCompleter = null;
    if (g != null && !g.isCompleted) {
      g.complete();
    }
  }

  static const FfiComparisonQualityMetrics _sampleMetrics =
      FfiComparisonQualityMetrics(
    psnrDb: 28.4,
    ssim: 0.942,
    contrastSpanBefore: 82.0,
    contrastSpanAfter: 238.0,
    bgUniformityStddevBefore: 24.5,
    bgUniformityStddevAfter: 4.2,
    edgeGradientBefore: 44.1,
    edgeGradientAfter: 61.8,
    detectedSkewDeg: -1.35,
    foregroundInkRatio: 0.12,
  );

  @override
  Future<FfiBatchRestorationSummary> runImageBatchRestoration({
    String? jobId,
    required List<FfiBatchImageSpec> items,
    required FfiRestorationConfig config,
    FfiDeviceTier tier = FfiDeviceTier.standardMobileOrLaptop,
  }) async {
    batchCalls += 1;
    lastBatchConfig = config;
    return FfiBatchRestorationSummary(
      total: items.length,
      succeededCount: items.length,
      failedCount: 0,
      cancelled: false,
      effectiveWorkers: 2,
      totalElapsedMs: 142.0,
      outcomes: <FfiBatchImageOutcome>[
        for (final FfiBatchImageSpec item in items)
          FfiBatchImageOutcome(
            id: item.id,
            inputPath: item.inputPath,
            outputPath: item.outputPath,
            succeeded: true,
            errorMessage: null,
            widthPx: 1200,
            heightPx: 1600,
            outputBytes: BigInt.from(185400),
            metrics: _sampleMetrics,
            elapsedMs: 68.0,
          ),
      ],
    );
  }

  @override
  Future<FfiImageComparisonResult> restoreImagePreview({
    required String srcPath,
    String? dstPath,
    required FfiRestorationConfig config,
    int maxPreviewEdgePx = 1280,
    FfiDeviceTier tier = FfiDeviceTier.standardMobileOrLaptop,
  }) async {
    previewCalls += 1;
    final Uint8List buf = Uint8List(120 * 96 * 4);
    return FfiImageComparisonResult(
      widthPx: 120,
      heightPx: 96,
      beforeRgbaBytes: buf,
      afterRgbaBytes: buf,
      metrics: _sampleMetrics,
      timings: const FfiStageTimingsReport(
        cropMs: 4.0,
        geometryMs: 12.0,
        denoiseMs: 18.0,
        illuminationMs: 22.0,
        toneMs: 8.0,
        sharpenScaleMs: 4.0,
        totalMs: 68.0,
      ),
      savedOutputPath: dstPath,
      savedOutputBytes: BigInt.from(0),
    );
  }

  @override
  Stream<FfiBatchStreamEvent> streamImageBatchRestoration({
    required String jobId,
    required List<FfiBatchImageSpec> items,
    required FfiRestorationConfig config,
    FfiDeviceTier tier = FfiDeviceTier.standardMobileOrLaptop,
  }) async* {
    batchCalls += 1;
    lastBatchConfig = config;
    _paused = false;
    _cancelled = false;

    yield FfiBatchStreamEvent.started(
      jobId: jobId,
      total: items.length,
      effectiveWorkers: 2,
    );

    final List<FfiBatchImageOutcome> outcomes = <FfiBatchImageOutcome>[];
    int succeeded = 0;
    int failed = 0;

    for (int i = 0; i < items.length; i++) {
      if (controlledStepMode && i > 0 && !_cancelled) {
        _gateCompleter = Completer<void>();
        await _gateCompleter!.future;
        while (_paused && !_cancelled) {
          _gateCompleter = Completer<void>();
          await _gateCompleter!.future;
        }
      }

      final FfiBatchImageSpec item = items[i];
      if (_cancelled) {
        failed += 1;
        final FfiBatchImageOutcome cancelledOutcome = FfiBatchImageOutcome(
          id: item.id,
          inputPath: item.inputPath,
          outputPath: item.outputPath,
          succeeded: false,
          errorMessage: 'cancelled before start',
          widthPx: 0,
          heightPx: 0,
          outputBytes: BigInt.from(0),
          metrics: null,
          elapsedMs: 0.0,
        );
        outcomes.add(cancelledOutcome);
        yield FfiBatchStreamEvent.itemCompleted(
          jobId: jobId,
          completed: i + 1,
          total: items.length,
          outcome: cancelledOutcome,
        );
      } else {
        succeeded += 1;
        final FfiBatchImageOutcome okOutcome = FfiBatchImageOutcome(
          id: item.id,
          inputPath: item.inputPath,
          outputPath: item.outputPath,
          succeeded: true,
          errorMessage: null,
          widthPx: 1200,
          heightPx: 1600,
          outputBytes: BigInt.from(185400),
          metrics: _sampleMetrics,
          elapsedMs: 68.0,
        );
        outcomes.add(okOutcome);
        yield FfiBatchStreamEvent.itemCompleted(
          jobId: jobId,
          completed: i + 1,
          total: items.length,
          outcome: okOutcome,
        );
      }
    }

    yield FfiBatchStreamEvent.finished(
      summary: FfiBatchRestorationSummary(
        total: items.length,
        succeededCount: succeeded,
        failedCount: failed,
        cancelled: _cancelled,
        effectiveWorkers: 2,
        totalElapsedMs: 142.0,
        outcomes: outcomes,
      ),
    );
  }

  @override
  Future<bool> pauseJob(String jobId) async {
    pauseCalls += 1;
    _paused = true;
    return true;
  }

  @override
  Future<bool> resumeJob(String jobId) async {
    resumeCalls += 1;
    _paused = false;
    releaseGate();
    return true;
  }

  @override
  Future<bool> cancelJob(String jobId) async {
    cancelCalls += 1;
    _cancelled = true;
    _paused = false;
    releaseGate();
    return true;
  }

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
  }) async {
    tunedPreviewCalls += 1;
    lastPreviewPageIndex = pageIndex;
    lastPreviewDpi = renderDpi;
    lastTuning = tuning;
    return restoreImagePreview(
      srcPath: srcPath,
      dstPath: dstPath,
      config: config,
      maxPreviewEdgePx: maxPreviewEdgePx,
      tier: tier,
    );
  }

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
  }) async {
    exportPdfCalls += 1;
    lastExportPdfPath = dstPath;
    lastTuning = tuning;
    File(dstPath).writeAsBytesSync(<int>[0x25, 0x50, 0x44, 0x46]);
    return FfiRestoredPdfResult(
      outputPath: dstPath,
      pageCount: pageIndices?.length ?? 2,
      outputBytes: BigInt.from(2048),
      elapsedMs: 42.0,
    );
  }
}

class _FakeSelectorBackend implements FileSelectorBackend {
  _FakeSelectorBackend(this._paths, {this.saveLocation});

  final List<String> _paths;
  final String? saveLocation;

  @override
  Future<List<XFile>> openFiles({
    required List<XTypeGroup> acceptedTypeGroups,
  }) async {
    return <XFile>[
      for (final String p in _paths)
        XFile(p, name: p.split(Platform.pathSeparator).last),
    ];
  }

  @override
  Future<FileSaveLocation?> getSaveLocation({
    required List<XTypeGroup> acceptedTypeGroups,
    required String suggestedName,
  }) async =>
      saveLocation == null ? null : FileSaveLocation(saveLocation!);
}

void main() {
  Widget buildHarness({
    required _TestBatchBackend backend,
    required List<String> samplePaths,
    Size viewport = const Size(1280, 800),
  }) {
    return ProviderScope(
      overrides: [
        batchRestorationBackendProvider.overrideWithValue(backend),
        fileSelectorBackendProvider
            .overrideWithValue(_FakeSelectorBackend(samplePaths)),
        rgbaImageDecoderProvider.overrideWithValue(_syncTestDecoder),
      ],
      child: MaterialApp(
        home: MediaQuery(
          data: MediaQueryData(size: viewport),
          child: const Scaffold(body: BatchScreen()),
        ),
      ),
    );
  }

  testWidgets(
      'BatchScreen queues images, runs batch restoration, displays aligned before/after metrics & split/side-by-side inspector',
      (WidgetTester tester) async {
    tester.view.physicalSize = const Size(1280, 800);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);

    final Directory dir =
        Directory.systemTemp.createTempSync('docintel_batch_ui_test_');
    addTearDown(() {
      if (dir.existsSync()) {
        dir.deleteSync(recursive: true);
      }
    });
    final File f1 = File('${dir.path}${Platform.pathSeparator}invoice_scan_1.png')
      ..writeAsBytesSync(Uint8List(64));
    final File f2 = File('${dir.path}${Platform.pathSeparator}receipt_scan_2.jpg')
      ..writeAsBytesSync(Uint8List(64));

    final _TestBatchBackend backend = _TestBatchBackend();
    await tester.pumpWidget(
      buildHarness(backend: backend, samplePaths: <String>[f1.path, f2.path]),
    );
    await tester.pump();

    expect(find.text('No active processing jobs'), findsOneWidget);

    await tester.tap(find.byKey(const Key('batch-add-scans-btn')));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 50));

    expect(find.text('2 local scans queued'), findsOneWidget);
    expect(find.text('invoice_scan_1.png'), findsOneWidget);
    expect(find.text('receipt_scan_2.jpg'), findsOneWidget);

    await tester.tap(find.byKey(const Key('preset-crispScanBinarized')));
    await tester.pump();

    await tester.tap(find.byKey(const Key('batch-run-btn')));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 50));

    expect(backend.batchCalls, 1);
    expect(backend.previewCalls, 1);
    expect(
      backend.lastBatchConfig?.preset,
      FfiRestorationPreset.crispScanBinarized,
    );
    expect(find.textContaining('Batch complete: 2/2 restored'), findsOneWidget);
    expect(find.text('28.4 dB · 0.942'), findsOneWidget);
    expect(find.text('82 → 238'), findsOneWidget);
    expect(find.text('BEFORE'), findsOneWidget);
    expect(find.text('AFTER'), findsOneWidget);

    // Switch to Side-by-Side comparison cleanly.
    await tester.tap(find.text('Side-by-Side'));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 50));
    expect(find.text('Before'), findsOneWidget);
    expect(find.text('After'), findsOneWidget);
  });

  testWidgets('BatchScreen fits compact mobile viewport cleanly without overflow',
      (WidgetTester tester) async {
    tester.view.physicalSize = const Size(390, 844);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);

    final Directory dir =
        Directory.systemTemp.createTempSync('docintel_batch_ui_mob_');
    addTearDown(() {
      if (dir.existsSync()) {
        dir.deleteSync(recursive: true);
      }
    });
    final File f1 = File('${dir.path}${Platform.pathSeparator}invoice_scan_1.png')
      ..writeAsBytesSync(Uint8List(64));
    final File f2 = File('${dir.path}${Platform.pathSeparator}receipt_scan_2.jpg')
      ..writeAsBytesSync(Uint8List(64));

    final _TestBatchBackend backend = _TestBatchBackend();
    await tester.pumpWidget(
      buildHarness(
        backend: backend,
        samplePaths: <String>[f1.path, f2.path],
        viewport: const Size(390, 844),
      ),
    );
    await tester.pump();

    await tester.tap(find.byKey(const Key('batch-add-scans-btn')));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 50));
    await tester.tap(find.byKey(const Key('batch-run-btn')));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 50));

    expect(tester.takeException(), isNull);
    expect(find.text('28.4 dB · 0.942'), findsOneWidget);
  });

  testWidgets(
      'Batch workflow queue supports live multi-file progress, pause, and resume (REQ-UX-005)',
      (WidgetTester tester) async {
    tester.view.physicalSize = const Size(1280, 800);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);

    final Directory dir =
        Directory.systemTemp.createTempSync('docintel_batch_pause_resume_');
    addTearDown(() {
      if (dir.existsSync()) {
        dir.deleteSync(recursive: true);
      }
    });
    final File f1 = File('${dir.path}${Platform.pathSeparator}scan_a.png')
      ..writeAsBytesSync(Uint8List(64));
    final File f2 = File('${dir.path}${Platform.pathSeparator}scan_b.png')
      ..writeAsBytesSync(Uint8List(64));
    final File f3 = File('${dir.path}${Platform.pathSeparator}scan_c.png')
      ..writeAsBytesSync(Uint8List(64));

    final _TestBatchBackend backend = _TestBatchBackend()
      ..controlledStepMode = true;
    await tester.pumpWidget(
      buildHarness(
        backend: backend,
        samplePaths: <String>[f1.path, f2.path, f3.path],
      ),
    );
    await tester.pump();

    await tester.tap(find.byKey(const Key('batch-add-scans-btn')));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 20));
    expect(find.text('3 local scans queued'), findsOneWidget);

    await tester.tap(find.byKey(const Key('batch-run-btn')));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 20));

    // Item 1 completed; batch waiting on gate before item 2.
    expect(find.byKey(const Key('batch-progress-bar')), findsOneWidget);
    expect(find.text('1/3 (33%)'), findsOneWidget);
    expect(find.byKey(const Key('batch-pause-btn')), findsOneWidget);

    // Pause -> transitions to Paused & surfaces Resume button.
    await tester.tap(find.byKey(const Key('batch-pause-btn')));
    await tester.pump();
    expect(backend.pauseCalls, 1);
    expect(find.text('Batch paused: 1/3 restored'), findsOneWidget);
    expect(find.byKey(const Key('batch-resume-btn')), findsOneWidget);

    // Resume -> drains item 2 and item 3 to completion.
    await tester.tap(find.byKey(const Key('batch-resume-btn')));
    await tester.pump();
    expect(backend.resumeCalls, 1);
    backend.releaseGate();
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 20));
    backend.releaseGate();
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 20));

    expect(find.text('3/3 (100%)'), findsOneWidget);
    expect(find.textContaining('Batch complete: 3/3 restored'), findsOneWidget);
    expect(tester.takeException(), isNull);
  });

  testWidgets(
      'Batch workflow queue supports mid-run cancellation and per-item removal (REQ-UX-005)',
      (WidgetTester tester) async {
    tester.view.physicalSize = const Size(390, 844);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);

    final Directory dir =
        Directory.systemTemp.createTempSync('docintel_batch_cancel_');
    addTearDown(() {
      if (dir.existsSync()) {
        dir.deleteSync(recursive: true);
      }
    });
    final File f1 = File('${dir.path}${Platform.pathSeparator}scan_1.png')
      ..writeAsBytesSync(Uint8List(64));
    final File f2 = File('${dir.path}${Platform.pathSeparator}scan_2.png')
      ..writeAsBytesSync(Uint8List(64));
    final File f3 = File('${dir.path}${Platform.pathSeparator}scan_3.png')
      ..writeAsBytesSync(Uint8List(64));

    final _TestBatchBackend backend = _TestBatchBackend()
      ..controlledStepMode = true;
    await tester.pumpWidget(
      buildHarness(
        backend: backend,
        samplePaths: <String>[f1.path, f2.path, f3.path],
        viewport: const Size(390, 844),
      ),
    );
    await tester.pump();

    await tester.tap(find.byKey(const Key('batch-add-scans-btn')));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 20));

    await tester.tap(find.byKey(const Key('batch-run-btn')));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 20));
    expect(find.text('1/3 (33%)'), findsOneWidget);

    // Cancel after 1/3 complete -> marks remaining 2 items cancelled and cleans up active job.
    await tester.tap(find.byKey(const Key('batch-cancel-btn')));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 20));

    expect(backend.cancelCalls, 1);
    expect(find.text('Batch cancelled: 1/3 restored (2 stopped)'), findsOneWidget);
    expect(find.byKey(const Key('batch-run-btn')), findsOneWidget);

    // Remove item 2 from queue after cancellation.
    await tester.ensureVisible(find.byKey(const Key('remove-item-2')));
    await tester.tap(find.byKey(const Key('remove-item-2')));
    await tester.pump();
    expect(find.text('scan_3.png'), findsNothing);
    expect(tester.takeException(), isNull);
  });

  testWidgets(
      'Scan Restoration Studio restores PDF pages with DPI/tuning/perspective controls, auto-updating preview & PDF export',
      (WidgetTester tester) async {
    final Directory dir =
        Directory.systemTemp.createTempSync('docintel_studio_pdf_ui_');
    addTearDown(() {
      if (dir.existsSync()) {
        dir.deleteSync(recursive: true);
      }
    });
    final File pdfFile = File('${dir.path}${Platform.pathSeparator}scanned_contract.pdf')
      ..writeAsBytesSync(<int>[0x25, 0x50, 0x44, 0x46]);
    final String outPdfPath =
        '${dir.path}${Platform.pathSeparator}contract_restored.pdf';

    for (final Size viewport in const <Size>[
      Size(1280, 800),
      Size(390, 844),
    ]) {
      final _TestBatchBackend backend = _TestBatchBackend();
      tester.view.physicalSize = viewport;
      tester.view.devicePixelRatio = 1.0;
      addTearDown(tester.view.resetPhysicalSize);
      addTearDown(tester.view.resetDevicePixelRatio);

      await tester.pumpWidget(
        ProviderScope(
          key: ValueKey<Size>(viewport),
          overrides: [
            batchRestorationBackendProvider.overrideWithValue(backend),
            fileSelectorBackendProvider.overrideWithValue(
              _FakeSelectorBackend(
                <String>[pdfFile.path],
                saveLocation: outPdfPath,
              ),
            ),
            rgbaImageDecoderProvider.overrideWithValue(_syncTestDecoder),
          ],
          child: const MaterialApp(
            home: Scaffold(body: BatchScreen()),
          ),
        ),
      );
      await tester.pumpAndSettle();

      final BuildContext ctx = tester.element(find.byType(BatchScreen));
      final BatchRestorationController ctrl =
          ProviderScope.containerOf(ctx).read(batchRestorationProvider.notifier);

      await ctrl.loadPdfSource(
        path: pdfFile.path,
        title: 'scanned_contract.pdf',
        pageCount: 3,
      );
      await tester.pumpAndSettle();

      expect(find.byKey(const Key('studio-pdf-bar')), findsOneWidget);
      expect(find.textContaining('Page 1 / 3'), findsOneWidget);
      expect(backend.lastPreviewPageIndex, 0);

      // Step to page 2 cleanly and switch DPI.
      await tester.ensureVisible(find.byKey(const Key('studio-pdf-next-btn')));
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('studio-pdf-next-btn')));
      await tester.pumpAndSettle();
      expect(find.textContaining('Page 2 / 3'), findsOneWidget);
      expect(backend.lastPreviewPageIndex, 1);

      // Expand Tuning & Perspective panel and adjust Sauvola + Perspective Quad.
      final Finder tuningHeader = find.byKey(const Key('studio-tuning-toggle'));
      await tester.ensureVisible(tuningHeader);
      await tester.pumpAndSettle();
      await tester.tap(tuningHeader);
      await tester.pumpAndSettle();

      final Finder perspectiveChip =
          find.byKey(const Key('studio-perspective-switch'));
      await tester.ensureVisible(perspectiveChip);
      await tester.pumpAndSettle();
      await tester.tap(perspectiveChip);
      await tester.pumpAndSettle();
      expect(find.byKey(const Key('studio-quad-tl-slider')), findsOneWidget);

      // Wait for debounced auto-updating preview (>180ms) to fire tuned call.
      await tester.pump(const Duration(milliseconds: 250));
      await tester.pumpAndSettle();
      expect(backend.lastTuning?.rectifyPerspective, isTrue);
      expect(backend.lastTuning?.manualQuad, isNotNull);

      // Export multi-page restored PDF cleanly via save-path picker.
      final Finder exportPdfBtn =
          find.byKey(const Key('studio-export-pdf-btn'));
      await tester.ensureVisible(exportPdfBtn);
      await tester.pumpAndSettle();
      await tester.tap(exportPdfBtn);
      await tester.pumpAndSettle();
      expect(backend.lastExportPdfPath, equals(outPdfPath));
      expect(find.byKey(const Key('studio-status-banner')), findsOneWidget);
      expect(tester.takeException(), isNull);
    }
  });

  test('BatchRestorationController.removeFileAt immediately disposes active preview textures when removing selected file (v1.1-0.1.1)', () async {
    final Directory tmpDir =
        Directory.systemTemp.createTempSync('docintel_batch_rm_');
    addTearDown(() {
      if (tmpDir.existsSync()) {
        tmpDir.deleteSync(recursive: true);
      }
    });
    final String sep = Platform.pathSeparator;
    final File fileA = File('${tmpDir.path}${sep}a.png')
      ..writeAsBytesSync(<int>[0x89, 0x50, 0x4E, 0x47]);
    final File fileB = File('${tmpDir.path}${sep}b.png')
      ..writeAsBytesSync(<int>[0x89, 0x50, 0x4E, 0x47]);

    final _TestBatchBackend backend = _TestBatchBackend();
    final ProviderContainer container = ProviderContainer(
      overrides: [
        batchRestorationBackendProvider.overrideWithValue(backend),
        rgbaImageDecoderProvider.overrideWithValue(_syncTestDecoder),
        fileSelectorBackendProvider.overrideWithValue(
          _FakeSelectorBackend(<String>[fileA.path, fileB.path]),
        ),
      ],
    );
    addTearDown(container.dispose);

    final BatchRestorationController ctrl =
        container.read(batchRestorationProvider.notifier);
    await ctrl.pickImages();
    await ctrl.inspectImagePath(fileA.path);

    final ui.Image? firstBefore = container.read(batchRestorationProvider).beforeImage;
    final ui.Image? firstAfter = container.read(batchRestorationProvider).afterImage;
    expect(firstBefore, isNotNull);
    expect(firstAfter, isNotNull);
    expect(firstBefore!.debugDisposed, isFalse);
    expect(firstAfter!.debugDisposed, isFalse);

    // Removing the non-selected item (index 1) retains active preview textures.
    ctrl.removeFileAt(1);
    expect(firstBefore.debugDisposed, isFalse);
    expect(firstAfter.debugDisposed, isFalse);

    // Removing the active selected item (index 0) immediately disposes both textures.
    ctrl.removeFileAt(0);
    expect(firstBefore.debugDisposed, isTrue);
    expect(firstAfter.debugDisposed, isTrue);
    expect(container.read(batchRestorationProvider).beforeImage, isNull);
    expect(container.read(batchRestorationProvider).afterImage, isNull);
  });
}
