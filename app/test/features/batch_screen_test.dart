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

class _TestBatchBackend implements BatchRestorationBackend {
  FfiRestorationConfig? lastBatchConfig;
  int batchCalls = 0;
  int previewCalls = 0;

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
  Future<bool> cancelJob(String jobId) async => true;
}

class _FakeSelectorBackend implements FileSelectorBackend {
  _FakeSelectorBackend(this._paths);

  final List<String> _paths;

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
      null;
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
}
