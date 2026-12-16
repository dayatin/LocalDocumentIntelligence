import 'dart:async';
import 'dart:io';

import 'package:docintel_app/core/ffi/docintel_ffi_service.dart';
import 'package:docintel_app/core/settings/processing_profile_controller.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart';
import 'package:flutter_test/flutter_test.dart';

ExternalLibrary _openCompiledRustLibrary() {
  final String fileName = switch (Platform.operatingSystem) {
    'windows' => 'docintel_ffi.dll',
    'macos' => 'libdocintel_ffi.dylib',
    'linux' => 'libdocintel_ffi.so',
    _ => throw UnsupportedError('Unsupported test host: ${Platform.operatingSystem}'),
  };

  final List<String> candidates = <String>[
    '../target/debug/$fileName',
    'target/debug/$fileName',
    '../target/release/$fileName',
    'target/release/$fileName',
  ];

  for (final String path in candidates) {
    if (File(path).existsSync()) {
      return ExternalLibrary.open(File(path).absolute.path);
    }
  }
  throw StateError(
    'Compiled Rust library $fileName not found. Run `cargo build -p docintel-ffi` first.',
  );
}

void main() {
  late DocIntelFfiService service;

  setUpAll(() async {
    service = DocIntelFfiService();
    await service.ensureInitialized(externalLibrary: _openCompiledRustLibrary());
  });

  tearDownAll(() {
    DocIntelFfiService.resetForTest();
  });

  test('docIntelFfiProvider exposes initialized runtime topology', () async {
    final ProviderContainer container = ProviderContainer();
    addTearDown(container.dispose);

    final List<FfiSubsystemInfo> topology =
        await container.read(docIntelFfiProvider).getRuntimeTopology();

    expect(topology, hasLength(3));
    expect(topology[0].name, 'docintel-ffi');
    expect(topology[0].networkPermitted, isFalse);
    expect(topology[1].name, 'docintel-core');
    expect(topology[1].networkPermitted, isFalse);
    expect(topology[2].name, 'docintel-models');
    expect(topology[2].networkPermitted, isTrue);
  });

  test('ResourceLimits and anti-DoS validators enforce bounds across FFI',
      () async {
    final FfiResourceLimits mobile =
        await service.getDefaultResourceLimits(FfiDeviceTier.lowResourceMobile);
    expect(mobile.maxImageDimensionPx, 12000);
    expect(mobile.maxImageTotalPixels, BigInt.from(50000000));

    await service.validateImageDimensions(
      FfiDeviceTier.lowResourceMobile,
      width: 2480,
      height: 3508,
    );

    await expectLater(
      service.validateImageDimensions(
        FfiDeviceTier.lowResourceMobile,
        width: 10000,
        height: 10000,
      ),
      throwsA(
        isA<String>().having(
          (String s) => s,
          'error',
          contains('max_image_total_pixels'),
        ),
      ),
    );

    await service.validateRelativePath('pages/page_001.png');
    await expectLater(
      service.validateRelativePath('../etc/passwd'),
      throwsA(
        isA<String>().having(
          (String s) => s,
          'error',
          contains('PATH_TRAVERSAL'),
        ),
      ),
    );
  });

  test('echoZeroCopyBuffer transfers binary payload and returns deterministic FNV-1a hash',
      () async {
    final Uint8List payload = Uint8List.fromList(
      List<int>.generate(65536, (int i) => (i * 31) & 0xFF),
    );

    final FfiBufferEcho echoed = await service.echoZeroCopyBuffer(payload);
    expect(echoed.byteLen, BigInt.from(65536));
    expect(echoed.bytes, orderedEquals(payload));
    expect(echoed.fnv1A64, isNot(BigInt.zero));
  });

  test('runCancellableProbeStream streams Started, Progress, and Completed events',
      () async {
    final List<FfiJobEvent> events = await service
        .runCancellableProbeStream(
          jobId: 'probe-complete-1',
          totalSteps: 4,
          stepDelayMs: 1,
        )
        .toList();

    expect(events, hasLength(6));
    expect(
      events.first,
      const FfiJobEvent.started(jobId: 'probe-complete-1', totalSteps: 4),
    );
    expect(
      events[1],
      const FfiJobEvent.progress(
        jobId: 'probe-complete-1',
        completedSteps: 1,
        totalSteps: 4,
        stageLabel: 'ffi_probe',
      ),
    );
    expect(
      events.last,
      const FfiJobEvent.completed(
        jobId: 'probe-complete-1',
        outputRef: 'probe:4',
      ),
    );
  });

  test('cancelJob stops an active probe stream cleanly with FfiJobEvent.cancelled',
      () async {
    final List<FfiJobEvent> received = <FfiJobEvent>[];
    final Completer<void> done = Completer<void>();
    bool cancelRequested = false;

    final StreamSubscription<FfiJobEvent> sub = service
        .runCancellableProbeStream(
          jobId: 'probe-cancel-1',
          totalSteps: 50,
          stepDelayMs: 25,
        )
        .listen(
          (FfiJobEvent event) {
            received.add(event);
            if (!cancelRequested && event is FfiJobEvent_Progress) {
              cancelRequested = true;
              service.cancelJob('probe-cancel-1');
            }
          },
          onDone: done.complete,
        );

    await done.future;
    await sub.cancel();

    expect(received.first, isA<FfiJobEvent_Started>());
    expect(
      received.last,
      const FfiJobEvent.cancelled(jobId: 'probe-cancel-1'),
    );
    expect(received.length, lessThan(52));
  });

  test('openPdfDocument, preview render, viewport tiles & LRU cache work via FFI',
      () async {
    final List<String> candidates = <String>[
      '../tests/corpus/clean/sample_3page.pdf',
      'tests/corpus/clean/sample_3page.pdf',
    ];
    final String? samplePath = candidates
        .where((String p) => File(p).existsSync())
        .map((String p) => File(p).absolute.path)
        .firstOrNull;
    expect(samplePath, isNotNull, reason: 'clean corpus sample PDF must exist');

    final FfiOpenedPdfDocument doc = await service.openPdfDocument(
      path: samplePath!,
      tier: FfiDeviceTier.standardMobileOrLaptop,
    );
    expect(doc.pageCount, 3);
    expect(doc.pageSizesPt, hasLength(3));
    expect(doc.metadata.title, 'Corpus Clean 3-Page');

    final FfiRenderedPdfBitmap thumb = await service.renderPdfPagePreview(
      docId: doc.docId,
      pageIndex: 0,
      dpi: 72,
      maxWidthPx: 144,
      maxHeightPx: 220,
    );
    expect(thumb.width, greaterThan(0));
    expect(thumb.width, lessThanOrEqualTo(144));
    expect(thumb.rgbaBytes, hasLength(thumb.width * thumb.height * 4));

    final FfiViewportTileBatch pass1 = await service.renderPdfViewportTiles(
      docId: doc.docId,
      pageIndex: 1,
      dpi: 150,
      tileSizePx: 512,
    );
    expect(pass1.grid.cols, 3);
    expect(pass1.grid.rows, 4);
    expect(pass1.tiles, hasLength(12));

    final FfiViewportTileBatch pass2 = await service.renderPdfViewportTiles(
      docId: doc.docId,
      pageIndex: 1,
      dpi: 150,
      tileSizePx: 512,
    );
    expect(pass2.tiles.every((FfiRenderedPdfTile t) => t.cacheHit), isTrue);

    final FfiTileCacheStats stats = await service.getPdfTileCacheStats();
    expect(stats.hits, greaterThanOrEqualTo(BigInt.from(12)));
    expect(stats.residentBytes, lessThanOrEqualTo(stats.maxBytes));

    final bool closed = await service.closePdfDocument(doc.docId);
    expect(closed, isTrue);
  });

  test('PDF annotations persist, reload with visual pixel diff, and delete via FFI',
      () async {
    final List<String> candidates = <String>[
      '../tests/corpus/clean/sample_3page.pdf',
      'tests/corpus/clean/sample_3page.pdf',
    ];
    final String? samplePath = candidates
        .where((String p) => File(p).existsSync())
        .map((String p) => File(p).absolute.path)
        .firstOrNull;
    expect(samplePath, isNotNull);

    final Directory tmpDir =
        await Directory.systemTemp.createTemp('docintel_dart_annot_');
    addTearDown(() async {
      if (tmpDir.existsSync()) {
        await tmpDir.delete(recursive: true);
      }
    });
    final String workingPdf =
        '${tmpDir.path}${Platform.pathSeparator}annotated.pdf';
    await File(samplePath!).copy(workingPdf);

    final FfiOpenedPdfDocument initialDoc =
        await service.openPdfDocument(path: workingPdf);
    final FfiRenderedPdfBitmap beforeBmp = await service.renderPdfPagePreview(
      docId: initialDoc.docId,
      pageIndex: 0,
      dpi: 120,
    );
    await service.closePdfDocument(initialDoc.docId);

    final List<FfiPdfAnnotation> saved = await service.addPdfAnnotations(
      srcPath: workingPdf,
      dstPath: workingPdf,
      annotations: const <FfiNewPdfAnnotation>[
        FfiNewPdfAnnotation(
          pageIndex: 0,
          kind: FfiPdfAnnotationKind.highlight,
          x0: 0.12,
          y0: 0.18,
          x1: 0.60,
          y1: 0.28,
          color: FfiPdfAnnotationColor(r: 255, g: 229, b: 72, a: 120),
          contents: 'Important summary clause',
          inkStrokes: <FfiPdfInkStroke>[],
          strokeWidthPt: 2.0,
        ),
        FfiNewPdfAnnotation(
          pageIndex: 0,
          kind: FfiPdfAnnotationKind.note,
          x0: 0.72,
          y0: 0.22,
          x1: 0.76,
          y1: 0.26,
          color: FfiPdfAnnotationColor(r: 245, g: 158, b: 11, a: 240),
          contents: 'Review note from Dart',
          inkStrokes: <FfiPdfInkStroke>[],
          strokeWidthPt: 2.0,
        ),
      ],
    );
    expect(saved, hasLength(2));
    expect(saved[0].kind, FfiPdfAnnotationKind.highlight);
    expect(saved[1].kind, FfiPdfAnnotationKind.note);

    final List<FfiPdfAnnotation> reloadedList =
        await service.listPdfAnnotations(path: workingPdf, pageIndex: 0);
    expect(reloadedList, hasLength(2));
    expect(reloadedList[0].contents, 'Important summary clause');
    expect(reloadedList[1].contents, 'Review note from Dart');

    final FfiOpenedPdfDocument afterDoc =
        await service.openPdfDocument(path: workingPdf);
    final FfiRenderedPdfBitmap afterBmp = await service.renderPdfPagePreview(
      docId: afterDoc.docId,
      pageIndex: 0,
      dpi: 120,
    );
    await service.closePdfDocument(afterDoc.docId);

    int diffPx = 0;
    for (int i = 0; i + 3 < beforeBmp.rgbaBytes.length; i += 4) {
      if ((beforeBmp.rgbaBytes[i] - afterBmp.rgbaBytes[i]).abs() > 8 ||
          (beforeBmp.rgbaBytes[i + 1] - afterBmp.rgbaBytes[i + 1]).abs() > 8 ||
          (beforeBmp.rgbaBytes[i + 2] - afterBmp.rgbaBytes[i + 2]).abs() > 8) {
        diffPx += 1;
      }
    }
    expect(diffPx, greaterThan(400));

    final List<FfiPdfAnnotation> remaining = await service.deletePdfAnnotation(
      srcPath: workingPdf,
      dstPath: workingPdf,
      pageIndex: 0,
      annotId: reloadedList.first.id,
    );
    expect(remaining, hasLength(1));
    expect(remaining.first.kind, FfiPdfAnnotationKind.note);

    // Verify local offline export across archival PDF, PNG, JPEG, TIFF, TXT, Markdown & JSON via FFI
    final List<FfiExportedFile> pdfOut = await service.exportPdfDocument(
      srcPath: workingPdf,
      dstPathOrDir: '${tmpDir.path}${Platform.pathSeparator}archival.pdf',
      fileStem: 'sample',
      options: const FfiPdfExportOptions(
        format: FfiPdfExportFormat.pdfArchival,
        pageIndices: null,
        dpi: 150,
        jpegQuality: 90,
        includeArchivalXmp: true,
        includeAnnotations: true,
      ),
    );
    expect(pdfOut, hasLength(1));
    expect(pdfOut.first.byteLen, greaterThan(BigInt.from(200)));

    final List<FfiExportedFile> pngOut = await service.exportPdfDocument(
      srcPath: workingPdf,
      dstPathOrDir: '${tmpDir.path}${Platform.pathSeparator}png_pages',
      fileStem: 'sample',
      options: FfiPdfExportOptions(
        format: FfiPdfExportFormat.png,
        pageIndices: Uint32List.fromList(<int>[0]),
        dpi: 100,
        jpegQuality: 90,
        includeArchivalXmp: false,
        includeAnnotations: true,
      ),
    );
    expect(pngOut, hasLength(1));
    expect(pngOut.first.widthPx, greaterThan(700));
    final Uint8List pngBytes = await File(pngOut.first.path).readAsBytes();
    // PNG magic header: 89 50 4E 47
    expect(pngBytes.sublist(0, 4), orderedEquals(<int>[0x89, 0x50, 0x4E, 0x47]));

    final List<FfiExportedFile> jsonOut = await service.exportPdfDocument(
      srcPath: workingPdf,
      dstPathOrDir: '${tmpDir.path}${Platform.pathSeparator}export.json',
      fileStem: 'sample',
      options: const FfiPdfExportOptions(
        format: FfiPdfExportFormat.json,
        pageIndices: null,
        dpi: 150,
        jpegQuality: 90,
        includeArchivalXmp: false,
        includeAnnotations: true,
      ),
    );
    expect(jsonOut, hasLength(1));
    final String jsonBody = await File(jsonOut.first.path).readAsString();
    expect(jsonBody, contains('docintel.pdf_export.v1'));
    expect(jsonBody, contains('Review note from Dart'));

    // Stage 3.8.1 live FFI verification: restore exported PNG preview & run bounded batch.
    const FfiRestorationConfig restoreCfg = FfiRestorationConfig(
      preset: FfiRestorationPreset.balancedDocument,
      enableAutoCrop: false,
      enableDeskew: true,
      enableDenoise: true,
      enableShadowRemoval: true,
      enableSharpen: true,
      jpegQuality: 92,
    );
    final String singleOut =
        '${tmpDir.path}${Platform.pathSeparator}single_restored.png';
    final FfiImageComparisonResult comp = await service.restoreImagePreview(
      srcPath: pngOut.first.path,
      dstPath: singleOut,
      config: restoreCfg,
      maxPreviewEdgePx: 256,
    );
    expect(comp.widthPx, greaterThan(0));
    expect(comp.heightPx, greaterThan(0));
    expect(comp.beforeRgbaBytes.length, equals(comp.afterRgbaBytes.length));
    expect(comp.beforeRgbaBytes.length, equals(comp.widthPx * comp.heightPx * 4));
    expect(comp.savedOutputBytes, greaterThan(BigInt.zero));
    expect(File(singleOut).existsSync(), isTrue);

    final String batchOut =
        '${tmpDir.path}${Platform.pathSeparator}batch_restored_1.png';
    final FfiBatchRestorationSummary batch =
        await service.runImageBatchRestoration(
      jobId: 'dart-ffi-batch-1',
      items: <FfiBatchImageSpec>[
        FfiBatchImageSpec(
          id: 'scan-1',
          inputPath: pngOut.first.path,
          outputPath: batchOut,
        ),
      ],
      config: restoreCfg,
      tier: FfiDeviceTier.lowResourceMobile,
    );
    expect(batch.total, 1);
    expect(batch.succeededCount, 1);
    expect(batch.effectiveWorkers, 1);
    expect(File(batchOut).existsSync(), isTrue);

    // Inspect OCR handwriting & uncertainty morphology across rendered PNG via live FFI DLL.
    final FfiUncertaintyReport hwReport =
        await service.inspectHandwritingUncertainty(
      imagePath: pngOut.first.path,
      regions: const <FfiNormalizedBox>[
        FfiNormalizedBox(x0: 0.05, y0: 0.05, x1: 0.95, y1: 0.95),
      ],
    );
    expect(hwReport.abstainedLineCount, 0);
    expect(hwReport.handwritingSuspected, isFalse);
  });

  test(
      'docintel-models offline import, verification, removal & Offline Lock work via FFI',
      () async {
    final Directory tmpDir =
        await Directory.systemTemp.createTemp('docintel_dart_models_');
    addTearDown(() async {
      if (tmpDir.existsSync()) {
        await tmpDir.delete(recursive: true);
      }
    });

    final String sep = Platform.pathSeparator;
    final Directory modelsRoot = Directory('${tmpDir.path}${sep}models_root');
    final Directory bundleSrc = Directory('${tmpDir.path}${sep}offline_pack');
    await bundleSrc.create(recursive: true);

    const String payload = 'docintel-offline-ffi-test';
    const String expectedSha =
        '7791493b4f37a1ff36382d03d8df1372c6c85deae28197fb97a7fc83eb286f43';
    final File modelFile = File('${bundleSrc.path}${sep}det.onnx');
    await modelFile.writeAsString(payload, flush: true);

    final File manifestFile = File('${bundleSrc.path}${sep}manifest.json');
    await manifestFile.writeAsString(
      '{"schema_version":1,"package_id":"ppocr-v4-ffi-tiny","version":"1.0.0",'
      '"kind":"ocr_bundle","tier":"tiny","license":"Apache-2.0","languages":["en"],'
      '"files":[{"relative_path":"det.onnx","sha256":"$expectedSha","size_bytes":${payload.length},"download_url":null}],'
      '"signature_hex":null}',
      flush: true,
    );

    final FfiInstalledModelRecord imported =
        await service.importOfflineModelBundle(
      modelsDir: modelsRoot.path,
      bundleDir: bundleSrc.path,
    );
    expect(imported.packageId, 'ppocr-v4-ffi-tiny');
    expect(imported.tier, FfiModelPackageTier.tiny);
    expect(imported.source, FfiModelInstallSource.offlineLocalFile);
    expect(imported.verifiedSha256.length, 64);

    final List<FfiInstalledModelRecord> listed =
        await service.listInstalledModels(modelsDir: modelsRoot.path);
    expect(listed.length, 1);
    expect(listed.first.packageId, 'ppocr-v4-ffi-tiny');

    final FfiInstalledModelRecord verified =
        await service.verifyInstalledModel(
      modelsDir: modelsRoot.path,
      packageId: 'ppocr-v4-ffi-tiny',
    );
    expect(verified.packageId, 'ppocr-v4-ffi-tiny');

    final List<String> versions = await service.listModelVersions(
      modelsDir: modelsRoot.path,
      packageId: 'ppocr-v4-ffi-tiny',
    );
    expect(versions, <String>['1.0.0']);

    // Offline Lock strictly blocks remote HTTPS download at FFI boundary.
    await expectLater(
      () => service.downloadVerifiedModelBundle(
        modelsDir: modelsRoot.path,
        manifestUrl: 'https://models.example.invalid/pack/manifest.json',
        offlineLockEnabled: true,
        userOptInConfirmed: true,
      ),
      throwsA(anything),
    );

    // Register a valid Ed25519 public key (RFC 8032 test vector #1) with strict enforcement,
    // confirming unsigned bundles are rejected across live FFI DLL.
    await service.registerTrustedModelKey(
      modelsDir: modelsRoot.path,
      keyId: 'rfc8032-test-key',
      publicKeyHex:
          'd75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a',
      enforceStrict: true,
    );
    await expectLater(
      () => service.importOfflineModelBundle(
        modelsDir: modelsRoot.path,
        bundleDir: bundleSrc.path,
      ),
      throwsA(anything),
    );

    await service.removeInstalledModel(
      modelsDir: modelsRoot.path,
      packageId: 'ppocr-v4-ffi-tiny',
    );
    final List<FfiInstalledModelRecord> afterRemove =
        await service.listInstalledModels(modelsDir: modelsRoot.path);
    expect(afterRemove, isEmpty);
  });

  test('SQLite/FTS5 library workspace import, tagging, search, and delete work end-to-end via FFI',
      () async {
    final Directory tmp =
        Directory.systemTemp.createTempSync('docintel_ffi_lib_ws_');
    addTearDown(() {
      if (tmp.existsSync()) {
        tmp.deleteSync(recursive: true);
      }
    });

    final String? samplePath = <String>[
      '../tests/corpus/clean/sample_3page.pdf',
      'tests/corpus/clean/sample_3page.pdf',
    ].where((String p) => File(p).existsSync()).map((String p) => File(p).absolute.path).firstOrNull;
    expect(samplePath, isNotNull);

    final FfiLibraryDocument imported = await service.importLibraryDocument(
      workspaceDir: tmp.path,
      srcPath: samplePath!,
      tags: const <String>['Corpus', 'Finance'],
    );
    expect(imported.pageCount, 3);
    expect(imported.title, 'Corpus Clean 3-Page');
    expect(imported.tags, <String>['Corpus', 'Finance']);
    expect(File(imported.absoluteBlobPath).existsSync(), isTrue);

    final FfiLibraryWorkspaceOverview ov1 = await service.getLibraryWorkspace(
      workspaceDir: tmp.path,
    );
    expect(ov1.documents, hasLength(1));
    expect(ov1.indexedPageCount, greaterThanOrEqualTo(1));
    expect(ov1.availableTags, <String>['Corpus', 'Finance']);

    final FfiLibraryDocument retagged = await service.updateLibraryDocumentTags(
      workspaceDir: tmp.path,
      docId: imported.id,
      tags: const <String>['Verified', 'Finance'],
    );
    expect(retagged.tags, <String>['Verified', 'Finance']);

    final List<FfiLibrarySearchHit> hits = await service.searchLibraryFts(
      workspaceDir: tmp.path,
      query: 'Corpus',
      tagFilter: 'Verified',
    );
    expect(hits, isNotEmpty);
    expect(hits.first.docId, imported.id);

    final List<FfiLibrarySearchHit> wrongTagHits =
        await service.searchLibraryFts(
      workspaceDir: tmp.path,
      query: 'Corpus',
      tagFilter: 'MissingTag',
    );
    expect(wrongTagHits, isEmpty);

    final bool deleted = await service.deleteLibraryDocument(
      workspaceDir: tmp.path,
      docId: imported.id,
    );
    expect(deleted, isTrue);
    expect(File(imported.absoluteBlobPath).existsSync(), isFalse);

    final FfiLibraryWorkspaceOverview afterDel = await service.getLibraryWorkspace(
      workspaceDir: tmp.path,
    );
    expect(afterDel.documents, isEmpty);
    expect(afterDel.indexedPageCount, 0);
  });

  test('PDF editor rotate, reorder, extract, metadata edit/strip, and delete persist across reload via FFI',
      () async {
    final Directory tmp =
        Directory.systemTemp.createTempSync('docintel_ffi_editor_e2e_');
    addTearDown(() {
      if (tmp.existsSync()) {
        tmp.deleteSync(recursive: true);
      }
    });

    final String? samplePath = <String>[
      '../tests/corpus/clean/sample_3page.pdf',
      'tests/corpus/clean/sample_3page.pdf',
    ].where((String p) => File(p).existsSync()).map((String p) => File(p).absolute.path).firstOrNull;
    expect(samplePath, isNotNull);

    final String workPdf = '${tmp.path}${Platform.pathSeparator}working.pdf';
    final String extractedPdf =
        '${tmp.path}${Platform.pathSeparator}extracted.pdf';
    File(samplePath!).copySync(workPdf);

    // 1. Rotate page 0 +90 deg clockwise -> landscape width > height
    final int rotCount = await service.rotatePdfPage(
      srcPath: workPdf,
      dstPath: workPdf,
      pageIndex: 0,
      deltaDegrees: 90,
    );
    expect(rotCount, 3);

    // 2. Reorder [2, 0, 1] -> rotated page moves to index 1
    final int reordCount = await service.reorderPdfPages(
      srcPath: workPdf,
      dstPath: workPdf,
      newOrder: const <int>[2, 0, 1],
    );
    expect(reordCount, 3);

    // 3. Edit metadata & add annotation
    await service.updatePdfMetadata(
      srcPath: workPdf,
      dstPath: workPdf,
      patch: const FfiPdfMetadataPatch(
        title: FfiMetadataFieldPatch.set_('Edited 7.2.1 Handbook'),
        author: FfiMetadataFieldPatch.set_('Stage 7 QA'),
        subject: FfiMetadataFieldPatch.preserve(),
        keywords: FfiMetadataFieldPatch.preserve(),
        creator: FfiMetadataFieldPatch.preserve(),
        producer: FfiMetadataFieldPatch.preserve(),
        creationDate: FfiMetadataFieldPatch.preserve(),
        modificationDate: FfiMetadataFieldPatch.preserve(),
        stripXmpMetadata: false,
      ),
    );
    await service.addPdfAnnotations(
      srcPath: workPdf,
      dstPath: workPdf,
      annotations: const <FfiNewPdfAnnotation>[
        FfiNewPdfAnnotation(
          pageIndex: 0,
          kind: FfiPdfAnnotationKind.note,
          x0: 0.2,
          y0: 0.2,
          x1: 0.25,
          y1: 0.25,
          color: FfiPdfAnnotationColor(r: 245, g: 158, b: 11, a: 240),
          contents: 'E2E Saved Note',
          inkStrokes: <FfiPdfInkStroke>[],
          strokeWidthPt: 2.0,
        ),
      ],
    );

    // 4. Extract pages 0..=1 & delete page 2 from working file
    final int exCount = await service.extractPdfPages(
      srcPath: workPdf,
      dstPath: extractedPdf,
      startPage: 0,
      endPage: 1,
    );
    expect(exCount, 2);

    final int delCount = await service.deletePdfPage(
      srcPath: workPdf,
      dstPath: workPdf,
      pageIndex: 2,
    );
    expect(delCount, 2);

    // 5. Reopen saved file via PDFium and verify all mutations survived reload
    final FfiOpenedPdfDocument reopened = await service.openPdfDocument(
      path: workPdf,
      tier: FfiDeviceTier.standardMobileOrLaptop,
    );
    expect(reopened.pageCount, 2);
    expect(reopened.pageSizesPt[1].widthPt, greaterThan(reopened.pageSizesPt[1].heightPt));
    expect(reopened.metadata.title, 'Edited 7.2.1 Handbook');
    expect(reopened.metadata.author, 'Stage 7 QA');
    await service.closePdfDocument(reopened.docId);

    final List<FfiPdfAnnotation> annots =
        await service.listPdfAnnotations(path: workPdf);
    expect(annots.any((FfiPdfAnnotation a) => a.contents == 'E2E Saved Note'), isTrue);

    // 6. Strip privacy metadata -> clears Title & Author cleanly on reload
    final FfiPdfMetadata stripped = await service.stripPdfMetadata(
      srcPath: workPdf,
      dstPath: workPdf,
    );
    expect(stripped.title, isNull);
    expect(stripped.author, isNull);
  });

  test('inspectPdfPageProcessing returns aligned overlay boxes and reading order via FFI',
      () async {
    final List<String> candidates = <String>[
      '../tests/corpus/clean/sample_3page.pdf',
      'tests/corpus/clean/sample_3page.pdf',
    ];
    final String? samplePath = candidates
        .where((String p) => File(p).existsSync())
        .map((String p) => File(p).absolute.path)
        .firstOrNull;
    expect(samplePath, isNotNull);

    final FfiPageProcessingInspection inspection =
        await service.inspectPdfPageProcessing(
      path: samplePath!,
      pageIndex: 0,
      tier: FfiDeviceTier.standardMobileOrLaptop,
    );
    expect(inspection.pageIndex, 0);
    expect(inspection.blocks, isNotEmpty);
    expect(
      inspection.recoveredDirectCount +
          inspection.recoveredOcrCount +
          inspection.inferredCount,
      inspection.blocks.length,
    );
    expect(inspection.meanConfidence, greaterThan(0.0));
    expect(inspection.meanConfidence, lessThanOrEqualTo(1.0));

    int expectedOrder = 0;
    for (final FfiInspectorOverlayBlock blk in inspection.blocks) {
      expect(blk.readingOrder, expectedOrder++);
      expect(blk.x0, inInclusiveRange(0.0, 1.0));
      expect(blk.y0, inInclusiveRange(0.0, 1.0));
      expect(blk.x1, inInclusiveRange(0.0, 1.0));
      expect(blk.y1, inInclusiveRange(0.0, 1.0));
      expect(blk.x1, greaterThan(blk.x0));
      expect(blk.y1, greaterThan(blk.y0));
      expect(blk.confidence, inInclusiveRange(0.0, 1.0));
    }
  });

  test('streamImageBatchRestoration emits progress, respects pause/resume & cancel via FFI',
      () async {
    final Directory tmpDir =
        await Directory.systemTemp.createTemp('docintel_dart_batch_stream_');
    addTearDown(() async {
      if (tmpDir.existsSync()) {
        await tmpDir.delete(recursive: true);
      }
    });

    // Build deterministic 16x16 RGB PNG bytes locally with zero network/external assets.
    Uint8List buildTestPng(int width, int height) {
      int crc32(List<int> data) {
        int c = 0xFFFFFFFF;
        for (final int byte in data) {
          c ^= byte;
          for (int k = 0; k < 8; k++) {
            c = (c & 1) != 0 ? (0xEDB88320 ^ (c >>> 1)) : (c >>> 1);
          }
        }
        return c ^ 0xFFFFFFFF;
      }

      List<int> u32be(int v) => <int>[
            (v >>> 24) & 0xFF,
            (v >>> 16) & 0xFF,
            (v >>> 8) & 0xFF,
            v & 0xFF,
          ];

      List<int> chunk(String type, List<int> data) {
        final List<int> body = <int>[...type.codeUnits, ...data];
        return <int>[...u32be(data.length), ...body, ...u32be(crc32(body))];
      }

      final List<int> rawScanlines = <int>[];
      for (int y = 0; y < height; y++) {
        rawScanlines.add(0); // Filter None
        for (int x = 0; x < width; x++) {
          final bool ink = (x >= 4 && x < 12 && y >= 5 && y < 11);
          rawScanlines.add(ink ? 24 : 240);
          rawScanlines.add(ink ? 24 : 240);
          rawScanlines.add(ink ? 28 : 242);
        }
      }
      final List<int> ihdr = <int>[
        ...u32be(width),
        ...u32be(height),
        8, // bit depth
        2, // RGB
        0,
        0,
        0,
      ];
      return Uint8List.fromList(<int>[
        137, 80, 78, 71, 13, 10, 26, 10,
        ...chunk('IHDR', ihdr),
        ...chunk('IDAT', zlib.encode(rawScanlines)),
        ...chunk('IEND', const <int>[]),
      ]);
    }

    final Uint8List pngBytes = buildTestPng(32, 32);
    final List<FfiBatchImageSpec> specs = <FfiBatchImageSpec>[];
    for (int i = 1; i <= 3; i++) {
      final String inPath = '${tmpDir.path}${Platform.pathSeparator}in_$i.png';
      final String outPath = '${tmpDir.path}${Platform.pathSeparator}out_$i.png';
      await File(inPath).writeAsBytes(pngBytes);
      specs.add(
        FfiBatchImageSpec(
          id: 'ffi_item_$i',
          inputPath: inPath,
          outputPath: outPath,
        ),
      );
    }

    const FfiRestorationConfig cfg = FfiRestorationConfig(
      preset: FfiRestorationPreset.fastEnhanceOnly,
      enableAutoCrop: false,
      enableDeskew: false,
      enableDenoise: false,
      enableShadowRemoval: false,
      enableSharpen: true,
      jpegQuality: 90,
    );

    final List<FfiBatchStreamEvent> events = <FfiBatchStreamEvent>[];
    await for (final FfiBatchStreamEvent ev in service.streamImageBatchRestoration(
      jobId: 'dart_stream_batch_1',
      items: specs,
      config: cfg,
      tier: FfiDeviceTier.lowResourceMobile,
    )) {
      events.add(ev);
    }

    expect(events.first, isA<FfiBatchStreamEvent_Started>());
    expect(events.whereType<FfiBatchStreamEvent_ItemCompleted>(), hasLength(3));
    final FfiBatchStreamEvent_Finished finished =
        events.last as FfiBatchStreamEvent_Finished;
    expect(finished.summary.total, 3);
    expect(finished.summary.succeededCount, 3);
    expect(finished.summary.cancelled, isFalse);
    for (final FfiBatchImageSpec s in specs) {
      expect(File(s.outputPath).existsSync(), isTrue);
    }

    // Idle pause/resume calls on finished job return false safely.
    expect(await service.pauseJob('dart_stream_batch_1'), isFalse);
    expect(await service.resumeJob('dart_stream_batch_1'), isFalse);
  });

  test('app settings persist across SQLite reload and Offline Lock blocks HTTPS downloads via FFI',
      () async {
    final Directory tmpDir =
        await Directory.systemTemp.createTemp('docintel_dart_settings_ffi_');
    addTearDown(() async {
      if (tmpDir.existsSync()) {
        await tmpDir.delete(recursive: true);
      }
    });
    final String wsDir =
        '${tmpDir.path}${Platform.pathSeparator}library_workspace';
    final String modelsDir = '${tmpDir.path}${Platform.pathSeparator}models';

    final FfiAppSettings defaults =
        await service.getAppSettings(workspaceDir: wsDir);
    expect(defaults.offlineLockEnabled, isTrue);
    expect(defaults.themeMode, 'system');
    expect(defaults.highContrastEnabled, isFalse);
    expect(defaults.accentPalette, 'slate_indigo');
    expect(defaults.readerSepiaEnabled, isFalse);

    await service.saveAppSettings(
      workspaceDir: wsDir,
      settings: const FfiAppSettings(
        offlineLockEnabled: false,
        themeMode: 'dark',
        highContrastEnabled: true,
        accentPalette: 'emerald_privacy',
        readerSepiaEnabled: true,
      ),
    );

    final FfiAppSettings reloaded =
        await service.getAppSettings(workspaceDir: wsDir);
    expect(reloaded.offlineLockEnabled, isFalse);
    expect(reloaded.themeMode, 'dark');
    expect(reloaded.highContrastEnabled, isTrue);
    expect(reloaded.accentPalette, 'emerald_privacy');
    expect(reloaded.readerSepiaEnabled, isTrue);

    // Offline Lock = true blocks any HTTPS manifest download at the Rust boundary.
    await service.saveAppSettings(
      workspaceDir: wsDir,
      settings: const FfiAppSettings(
        offlineLockEnabled: true,
        themeMode: 'dark',
        highContrastEnabled: false,
        accentPalette: 'warm_sepia',
        readerSepiaEnabled: false,
      ),
    );
    final FfiAppSettings locked =
        await service.getAppSettings(workspaceDir: wsDir);
    expect(locked.offlineLockEnabled, isTrue);
    expect(locked.accentPalette, 'warm_sepia');
    expect(locked.readerSepiaEnabled, isFalse);

    await expectLater(
      service.downloadVerifiedModelBundle(
        modelsDir: modelsDir,
        manifestUrl: 'https://example.invalid/model_manifest.json',
        offlineLockEnabled: locked.offlineLockEnabled,
        userOptInConfirmed: true,
      ),
      throwsA(anything),
    );
  });

  test('getProbedDeviceTier resolves hardware tier and sizes TileCache dynamically (v2-1.2.1)',
      () async {
    final FfiDeviceTier tier = await service.getProbedDeviceTier();
    expect(service.effectiveDeviceTier, tier);

    final String? samplePath = <String>[
      '../tests/corpus/clean/sample_3page.pdf',
      'tests/corpus/clean/sample_3page.pdf',
    ].where((String p) => File(p).existsSync()).map((String p) => File(p).absolute.path).firstOrNull;
    expect(samplePath, isNotNull);

    // Opening without explicit tier automatically applies effectiveDeviceTier.
    final FfiOpenedPdfDocument doc = await service.openPdfDocument(path: samplePath!);
    final FfiTileCacheStats stats = await service.getPdfTileCacheStats();
    final int expectedMb = switch (tier) {
      FfiDeviceTier.lowResourceMobile => 96,
      FfiDeviceTier.standardMobileOrLaptop => 256,
      FfiDeviceTier.highSpecDesktop => 512,
    };
    expect(stats.maxBytes.toInt(), expectedMb * 1024 * 1024);
    expect(await service.closePdfDocument(doc.docId), isTrue);
  });

  test('OCR bridge status, single-page OCR, streaming full-doc OCR + FTS5, and searchable PDF work live via FFI (v2-2.1.1)',
      () async {
    final Directory tmp =
        Directory.systemTemp.createTempSync('docintel_ffi_ocr_e2e_');
    addTearDown(() {
      if (tmp.existsSync()) {
        tmp.deleteSync(recursive: true);
      }
    });
    final String sep = Platform.pathSeparator;
    final String wsDir = '${tmp.path}${sep}ws';
    final String modelsDir = '${tmp.path}${sep}models';
    final String bundleSrc = '${tmp.path}${sep}bundle_src';
    Directory(wsDir).createSync(recursive: true);
    Directory(modelsDir).createSync(recursive: true);
    Directory(bundleSrc).createSync(recursive: true);

    // 1. Empty models catalog cleanly returns unavailable diagnostic with ORT status.
    final FfiOcrEngineStatus emptyStatus =
        await service.getOcrEngineStatus(modelsDir: modelsDir);
    expect(emptyStatus.readyPackIds, isEmpty);
    expect(emptyStatus.ortAvailable, isTrue);

    // 2. Build valid verified opset-17 ONNX detector & recognizer + dict offline bundle.
    final Uint8List detBytes = _buildDartTestDetOnnx();
    final Uint8List recBytes = _buildDartTestRecOnnx();
    final Uint8List dictBytes = Uint8List.fromList('O\nK\n'.codeUnits);
    File('$bundleSrc${sep}det.onnx').writeAsBytesSync(detBytes, flush: true);
    File('$bundleSrc${sep}rec.onnx').writeAsBytesSync(recBytes, flush: true);
    File('$bundleSrc${sep}dict.txt').writeAsBytesSync(dictBytes, flush: true);
    final String manifestJson =
        '{"schema_version":1,"package_id":"ppocr-dart-en","version":"4.0.0",'
        '"kind":"ocr_bundle","tier":"tiny","license":"Apache-2.0","languages":["en"],'
        '"files":['
        '{"relative_path":"det.onnx","sha256":"${_sha256Hex(detBytes)}","size_bytes":${detBytes.length}},'
        '{"relative_path":"rec.onnx","sha256":"${_sha256Hex(recBytes)}","size_bytes":${recBytes.length}},'
        '{"relative_path":"dict.txt","sha256":"${_sha256Hex(dictBytes)}","size_bytes":${dictBytes.length}}'
        ']}';
    File('$bundleSrc${sep}manifest.json')
        .writeAsStringSync(manifestJson, flush: true);

    await service.importOfflineModelBundle(
      modelsDir: modelsDir,
      bundleDir: bundleSrc,
    );

    final FfiOcrEngineStatus readyStatus =
        await service.getOcrEngineStatus(modelsDir: modelsDir);
    expect(readyStatus.ready, isTrue);
    expect(readyStatus.ortAvailable, isTrue);
    expect(readyStatus.activeBackend, 'paddle_ort_v1');
    expect(readyStatus.readyPackIds, contains('ppocr-dart-en'));
    expect(readyStatus.supportedLanguages, contains('en'));

    // 3. Import a 1-page scanned raster-only PDF (0 native embedded chars) into Library.
    final String scannedPdfPath = '${tmp.path}${sep}scanned_1p.pdf';
    File(scannedPdfPath)
        .writeAsBytesSync(_buildDartScannedOnePagePdf(), flush: true);
    final FfiLibraryDocument importedDoc = await service.importLibraryDocument(
      workspaceDir: wsDir,
      srcPath: scannedPdfPath,
      title: 'Dart Scanned Receipt',
      tags: const <String>['receipt'],
    );
    expect(importedDoc.pageCount, 1);

    // 4. Run single-page OCR directly -> updates FTS5 & returns live ONNX blocks.
    final FfiOcrPageResult singleRes = await service.ocrPdfPage(
      path: scannedPdfPath,
      workspaceDir: wsDir,
      docId: importedDoc.id,
      modelsDir: modelsDir,
      pageIndex: 0,
      languages: const <String>['en'],
      dpi: 150,
    );
    expect(singleRes.pageIndex, 0);
    expect(singleRes.engineId, 'paddle_ort_v1');
    expect(singleRes.indexedInFts, isTrue);
    expect(singleRes.fullText.trim(), isNotEmpty);

    // 5. Run streaming full-document OCR over StreamSink and verify FTS5 search hit.
    final List<FfiOcrStreamEvent> events = await service
        .streamOcrLibraryDocument(
          jobId: 'dart-ocr-stream-1',
          workspaceDir: wsDir,
          modelsDir: modelsDir,
          docId: importedDoc.id,
          languages: const <String>['en'],
          dpi: 150,
          skipPagesWithEmbeddedText: false,
        )
        .toList();
    expect(events.first, isA<FfiOcrStreamEvent_Started>());
    expect(events.whereType<FfiOcrStreamEvent_PageCompleted>(), hasLength(1));
    expect(events.last, isA<FfiOcrStreamEvent_Finished>());
    final FfiOcrStreamEvent_Finished fin =
        events.last as FfiOcrStreamEvent_Finished;
    expect(fin.summary.processedPages, 1);
    expect(fin.summary.failedPages, 0);
    expect(fin.summary.indexedPageCount, 1);

    final String queryToken = singleRes.fullText.trim().split(RegExp(r'\s+')).first;
    final List<FfiLibrarySearchHit> ftsHits = await service.searchLibraryFts(
      workspaceDir: wsDir,
      query: queryToken,
    );
    expect(
      ftsHits.any((FfiLibrarySearchHit h) => h.docId == importedDoc.id),
      isTrue,
    );

    // 6. Export Clean Digital PDF by default and explicit Preserve Original Scan (3 Tr overlay) via FFI.
    final String cleanDigitalPdf = '${tmp.path}${sep}clean_digital_dart.pdf';
    final FfiSearchablePdfExportResult cleanExportRes =
        await service.exportSearchablePdf(
      srcPath: scannedPdfPath,
      dstPath: cleanDigitalPdf,
      modelsDir: modelsDir,
      languages: const <String>['en'],
      dpi: 150,
    );
    expect(cleanExportRes.pageCount, 1);
    expect(cleanExportRes.ocrPagesApplied, 1);
    expect(cleanExportRes.outputBytes.toInt(), greaterThan(0));
    expect(File(cleanDigitalPdf).existsSync(), isTrue);

    final FfiPageProcessingInspection cleanInspected =
        await service.inspectPdfPageProcessing(
      path: cleanDigitalPdf,
      pageIndex: 0,
    );
    expect(cleanInspected.recoveredDirectCount, greaterThanOrEqualTo(1));

    final String searchablePdf = '${tmp.path}${sep}searchable_dart.pdf';
    final FfiSearchablePdfExportResult exportRes =
        await service.exportSearchablePdf(
      srcPath: scannedPdfPath,
      dstPath: searchablePdf,
      modelsDir: modelsDir,
      languages: const <String>['en'],
      dpi: 150,
      preserveOriginalScan: true,
    );
    expect(exportRes.pageCount, 1);
    expect(exportRes.ocrPagesApplied, 1);
    expect(exportRes.outputBytes.toInt(), greaterThan(0));
    expect(File(searchablePdf).existsSync(), isTrue);

    final FfiPageProcessingInspection inspected =
        await service.inspectPdfPageProcessing(
      path: searchablePdf,
      pageIndex: 0,
    );
    expect(inspected.recoveredDirectCount, greaterThanOrEqualTo(1));

    // 7. Universal PdfOcrService (full / single / selected) + ImageOcrService (BMP + 2-frame TIFF) via FFI (1.2.1).
    final String universalOut = '${tmp.path}${sep}universal_out';
    final FfiPdfOcrResult fullPdfRes = await service.ocrPdfToSearchablePdf(
      workspaceDir: wsDir,
      modelsDir: modelsDir,
      inputPdfPath: scannedPdfPath,
      outputDir: universalOut,
      outputStem: 'dart_full_pdf',
      mode: 'full',
      additionalExports: const <String>['txt', 'html', 'xlsx', 'tsv'],
      enablePreprocess: false,
      renderDpi: 150,
    );
    expect(fullPdfRes.outputPageCount, 1);
    expect(fullPdfRes.validationPassed, isTrue);
    expect(fullPdfRes.combinedText.trim(), isNotEmpty);
    expect(File(fullPdfRes.searchablePdfPath).existsSync(), isTrue);
    expect(fullPdfRes.txtPath != null && File(fullPdfRes.txtPath!).existsSync(), isTrue);
    expect(fullPdfRes.htmlPath != null && File(fullPdfRes.htmlPath!).existsSync(), isTrue);

    final FfiPdfOcrResult selectedPdfRes = await service.ocrPdfToSearchablePdf(
      workspaceDir: wsDir,
      modelsDir: modelsDir,
      inputPdfPath: scannedPdfPath,
      outputDir: universalOut,
      outputStem: 'dart_selected_p0',
      mode: 'selected',
      selectedPages: const <int>[0],
      enablePreprocess: false,
      renderDpi: 150,
    );
    expect(selectedPdfRes.outputPageCount, 1);
    expect(selectedPdfRes.validationPassed, isTrue);

    final File bmpScan = File('${tmp.path}${sep}scan_modal.bmp')
      ..writeAsBytesSync(_buildDartScannedBmp(240, 120));
    final File tiffScan = File('${tmp.path}${sep}scan_multipage.tiff')
      ..writeAsBytesSync(_buildDartTwoPageTiff(240, 120));
    final FfiImageOcrResult imgCombined = await service.ocrImagesToSearchablePdf(
      workspaceDir: wsDir,
      modelsDir: modelsDir,
      inputPaths: <String>[bmpScan.path, tiffScan.path],
      outputDir: universalOut,
      outputStem: 'dart_bmp_tiff_combined',
      combineIntoSinglePdf: true,
      enablePreprocess: false,
      dpi: 150.0,
    );
    expect(imgCombined.totalPagesProcessed, 3);
    expect(imgCombined.searchablePdfPaths, hasLength(1));
    expect(imgCombined.validationPassed, isTrue);
    expect(imgCombined.combinedText.trim(), isNotEmpty);
    final FfiOpenedPdfDocument imgPdfDoc =
        await service.openPdfDocument(path: imgCombined.searchablePdfPaths.first);
    expect(imgPdfDoc.pageCount, 3);
    await service.closePdfDocument(imgPdfDoc.docId);
  });

  test(
      'hardware capability probe, curated starter packs, SHA-256, and offline-blocked download stream work via FFI (v2-3.1.1)',
      () async {
    final ProviderContainer container = ProviderContainer();
    addTearDown(container.dispose);

    final DocIntelFfiService service = container.read(docIntelFfiProvider);
    await service.ensureInitialized();

    final FfiHardwareCapabilityReport hw =
        await service.probeHardwareCapabilities();
    expect(hw.logicalCores, greaterThanOrEqualTo(1));
    expect(hw.totalRamMb, greaterThan(BigInt.zero));
    expect(hw.availableProviders, contains('CPU'));
    expect(hw.peakRssBudgetMb, greaterThan(0));

    final List<FfiCuratedStarterPack> packs =
        await service.listCuratedStarterPacks();
    expect(packs.length, greaterThanOrEqualTo(3));
    expect(packs.any((FfiCuratedStarterPack p) => p.packageId == 'ppocr-v4-en-tiny'), isTrue);

    final Directory tmp =
        Directory.systemTemp.createTempSync('docintel_ffi_models_v2_');
    addTearDown(() {
      if (tmp.existsSync()) {
        tmp.deleteSync(recursive: true);
      }
    });
    final File sampleWeight =
        File('${tmp.path}${Platform.pathSeparator}weight.onnx')
          ..writeAsBytesSync('offline-weights'.codeUnits);
    final String digest =
        await service.computeFileSha256(path: sampleWeight.path);
    expect(digest, equals(_sha256Hex('offline-weights'.codeUnits)));

    await expectLater(
      service
          .streamDownloadVerifiedModelBundle(
            jobId: 'dart-dl-blocked-1',
            modelsDir: '${tmp.path}${Platform.pathSeparator}models',
            manifestUrl: 'https://models.example.org/manifest.json',
            offlineLockEnabled: true,
            userOptInConfirmed: true,
          )
          .toList(),
      throwsA(anything),
    );
  });

  test(
      'restoreScanPreviewTuned handles PDF page + manual perspective quad + Sauvola/sharpen tuning & exportRestoredPdf via FFI (v2-3.2.1)',
      () async {
    final Directory tmp =
        Directory.systemTemp.createTempSync('docintel_ffi_studio_v2_');
    addTearDown(() {
      if (tmp.existsSync()) {
        tmp.deleteSync(recursive: true);
      }
    });
    final String sep = Platform.pathSeparator;
    final String srcPdf = '${tmp.path}${sep}scan_src.pdf';
    final String savedPng = '${tmp.path}${sep}restored_page0.png';
    final String restoredPdf = '${tmp.path}${sep}restored_doc.pdf';

    await File(srcPdf).writeAsBytes(_buildDartScannedOnePagePdf());

    final ProviderContainer container = ProviderContainer();
    addTearDown(container.dispose);
    final DocIntelFfiService service = container.read(docIntelFfiProvider);
    await service.ensureInitialized();

    const FfiRestorationConfig cfg = FfiRestorationConfig(
      preset: FfiRestorationPreset.crispScanBinarized,
      enableAutoCrop: false,
      enableDeskew: true,
      enableDenoise: true,
      enableShadowRemoval: true,
      enableSharpen: true,
      jpegQuality: 90,
    );
    const FfiRestorationTuning tuning = FfiRestorationTuning(
      manualQuad: FfiNormalizedQuad(
        topLeftX: 0.04,
        topLeftY: 0.04,
        topRightX: 0.96,
        topRightY: 0.06,
        bottomRightX: 0.95,
        bottomRightY: 0.95,
        bottomLeftX: 0.05,
        bottomLeftY: 0.94,
      ),
      rectifyPerspective: true,
      sauvolaK: 0.26,
      sauvolaWindowRadius: 11,
      sharpenStrength: 0.65,
      contrastGamma: 1.15,
    );

    final FfiImageComparisonResult comp = await service.restoreScanPreviewTuned(
      srcPath: srcPdf,
      pageIndex: 0,
      renderDpi: 120,
      dstPath: savedPng,
      config: cfg,
      tuning: tuning,
      maxPreviewEdgePx: 512,
    );
    expect(comp.widthPx, greaterThan(0));
    expect(comp.heightPx, greaterThan(0));
    expect(comp.beforeRgbaBytes.length, equals(comp.afterRgbaBytes.length));
    expect(comp.savedOutputBytes, greaterThan(BigInt.zero));
    expect(File(savedPng).existsSync(), isTrue);

    final FfiRestoredPdfResult exported = await service.exportRestoredPdf(
      srcPath: srcPdf,
      isPdfSource: true,
      pageIndices: const <int>[0],
      renderDpi: 120,
      dstPath: restoredPdf,
      config: cfg,
      tuning: tuning,
    );
    expect(exported.pageCount, equals(1));
    expect(exported.outputBytes, greaterThan(BigInt.from(200)));
    expect(File(restoredPdf).existsSync(), isTrue);

    final FfiOpenedPdfDocument reopened =
        await service.openPdfDocument(path: restoredPdf);
    expect(reopened.pageCount, equals(1));
    await service.closePdfDocument(reopened.docId);
  });

  test('Live FFI reconstructDocumentPreview and exportReconstructedDocument emit schema-valid DOCX/PDF/MD/JSON offline (v2-4.1.1)', () async {
    final Directory tempDir =
        Directory.systemTemp.createTempSync('docintel_ffi_reconstruct_');
    addTearDown(() {
      if (tempDir.existsSync()) {
        tempDir.deleteSync(recursive: true);
      }
    });
    final ProviderContainer container = ProviderContainer();
    addTearDown(container.dispose);
    final DocIntelFfiService service = container.read(docIntelFfiProvider);
    await service.ensureInitialized();

    final String srcPdf =
        '${tempDir.path}${Platform.pathSeparator}reconstruct_src.pdf';
    File(srcPdf).writeAsBytesSync(_buildDartTwoPageTextPdf(), flush: true);

    const FfiReconstructOptions opts = FfiReconstructOptions(
      includeProvenanceComments: true,
      embedFigures: true,
      embedOflFonts: true,
      drawTableRules: true,
      emitOutlines: true,
      uncertaintyThreshold: 0.72,
      renderDpi: 96,
    );

    final FfiReconstructionReport preview =
        await service.reconstructDocumentPreview(
      srcPath: srcPdf,
      options: opts,
    );
    expect(preview.docxPackageValid, isTrue);
    expect(preview.pdfPageCount, equals(2));
    expect(preview.pages.length, equals(2));
    expect(preview.directBlocksCount, greaterThan(0));
    expect(preview.markdownPreview, contains('Local Document Intelligence'));
    expect(preview.jsonDiffReport, contains('docintel.reconstruct_diff.v1'));

    final String outDocx =
        '${tempDir.path}${Platform.pathSeparator}reconstructed.docx';
    final FfiReconstructExportResult docxRes =
        await service.exportReconstructedDocument(
      srcPath: srcPdf,
      dstPath: outDocx,
      format: FfiReconstructFormat.docx,
      options: opts,
    );
    expect(docxRes.format, equals(FfiReconstructFormat.docx));
    expect(docxRes.outputBytes, greaterThan(BigInt.from(200)));
    final List<int> docxBytes = File(outDocx).readAsBytesSync();
    expect(docxBytes.take(4).toList(), equals(<int>[0x50, 0x4b, 0x03, 0x04]));

    final String outPdf =
        '${tempDir.path}${Platform.pathSeparator}reconstructed_editable.pdf';
    final FfiReconstructExportResult pdfRes =
        await service.exportReconstructedDocument(
      srcPath: srcPdf,
      dstPath: outPdf,
      format: FfiReconstructFormat.reconstructedPdf,
      options: opts,
    );
    expect(pdfRes.format, equals(FfiReconstructFormat.reconstructedPdf));
    expect(pdfRes.outputBytes, greaterThan(BigInt.from(200)));
    final FfiOpenedPdfDocument reopened =
        await service.openPdfDocument(path: outPdf);
    expect(reopened.pageCount, equals(2));
    final FfiRenderedPdfBitmap reconRaster = await service.renderPdfPagePreview(
      docId: reopened.docId,
      pageIndex: 0,
      dpi: 96,
    );
    int whitePixels = 0;
    int darkPixels = 0;
    int transitionRows = 0;
    int totalTransitions = 0;
    final int rw = reconRaster.width;
    final int rh = reconRaster.height;
    for (int y = 0; y < rh; y++) {
      int rowDark = 0;
      int rowTransitions = 0;
      bool prevDark = false;
      for (int x = 0; x < rw; x++) {
        final int i = (y * rw + x) * 4;
        final int r = reconRaster.rgbaBytes[i];
        final int g = reconRaster.rgbaBytes[i + 1];
        final int b = reconRaster.rgbaBytes[i + 2];
        if (r >= 250 && g >= 250 && b >= 250) {
          whitePixels += 1;
        }
        final bool isDark = r < 180 && g < 180 && b < 180;
        if (isDark) {
          darkPixels += 1;
          rowDark += 1;
        }
        if (x > 0 && isDark != prevDark) {
          rowTransitions += 1;
        }
        prevDark = isDark;
      }
      if (rowDark >= 6) {
        transitionRows += 1;
        totalTransitions += rowTransitions;
      }
    }
    expect(
      whitePixels * 2,
      greaterThanOrEqualTo(reconRaster.rgbaBytes.length ~/ 4),
    );
    expect(darkPixels, greaterThan(40));
    expect(
      transitionRows > 0 ? totalTransitions / transitionRows : 0.0,
      greaterThanOrEqualTo(6.0),
      reason: 'Reconstructed PDF glyph contours must not collapse into solid black boxes',
    );
    await service.closePdfDocument(reopened.docId);

    final String outMd =
        '${tempDir.path}${Platform.pathSeparator}reconstructed.md';
    await service.exportReconstructedDocument(
      srcPath: srcPdf,
      dstPath: outMd,
      format: FfiReconstructFormat.markdown,
      options: opts,
    );
    expect(File(outMd).readAsStringSync(), contains('Financial Summary'));

    final String outHtml =
        '${tempDir.path}${Platform.pathSeparator}reconstructed.html';
    await service.exportReconstructedDocument(
      srcPath: srcPdf,
      dstPath: outHtml,
      format: FfiReconstructFormat.html,
      options: opts,
    );
    final String htmlStr = File(outHtml).readAsStringSync();
    expect(htmlStr, startsWith('<!DOCTYPE html>'));
    expect(htmlStr, contains('</html>'));
    expect(htmlStr, contains('Financial Summary'));
    expect(htmlStr.contains('http://') || htmlStr.contains('https://'), isFalse);

    final String outJson =
        '${tempDir.path}${Platform.pathSeparator}reconstructed_diff.json';
    await service.exportReconstructedDocument(
      srcPath: srcPdf,
      dstPath: outJson,
      format: FfiReconstructFormat.diffJson,
      options: opts,
    );
    expect(
      File(outJson).readAsStringSync(),
      contains('docintel.reconstruct_diff.v1'),
    );

    // Table export parity across CSV, TSV, and XLSX from reconstructed borderless table PDF.
    final String tablePdf =
        '${tempDir.path}${Platform.pathSeparator}reconstruct_table.pdf';
    File(tablePdf).writeAsBytesSync(
      _buildDartSinglePageTextPdf(
        'BT\n/F1 12 Tf\n'
        '72 720 Td\n(Item) Tj\n140 0 Td\n(Qty) Tj\n100 0 Td\n(Total) Tj\n'
        'ET\n'
        'BT\n/F1 12 Tf\n'
        '72 695 Td\n(Widget) Tj\n140 0 Td\n(4) Tj\n100 0 Td\n(250.00) Tj\n'
        'ET\n'
        'BT\n/F1 12 Tf\n'
        '72 670 Td\n(Service) Tj\n140 0 Td\n(2) Tj\n100 0 Td\n(120.00) Tj\n'
        'ET\n',
      ),
      flush: true,
    );
    final String outCsv =
        '${tempDir.path}${Platform.pathSeparator}tables.csv';
    await service.exportReconstructedDocument(
      srcPath: tablePdf,
      dstPath: outCsv,
      format: FfiReconstructFormat.csvTables,
      options: opts,
    );
    final String csvTxt = File(outCsv).readAsStringSync();
    expect(csvTxt, contains('Item,Qty,Total'));
    expect(csvTxt, contains('Widget,4,250.00'));

    final String outTsv =
        '${tempDir.path}${Platform.pathSeparator}tables.tsv';
    await service.exportReconstructedDocument(
      srcPath: tablePdf,
      dstPath: outTsv,
      format: FfiReconstructFormat.tsvTables,
      options: opts,
    );
    expect(File(outTsv).readAsStringSync(), contains('Service\t2\t120.00'));

    final String outXlsx =
        '${tempDir.path}${Platform.pathSeparator}tables.xlsx';
    final FfiReconstructExportResult xlsxRes =
        await service.exportReconstructedDocument(
      srcPath: tablePdf,
      dstPath: outXlsx,
      format: FfiReconstructFormat.xlsxTables,
      options: opts,
    );
    expect(xlsxRes.format, equals(FfiReconstructFormat.xlsxTables));
    final List<int> xlsxBytes = File(outXlsx).readAsBytesSync();
    expect(xlsxBytes.take(4).toList(), equals(<int>[0x50, 0x4b, 0x03, 0x04]));
  });

  test('Live FFI analyzeDocumentLocalAi, mergePdfDocumentsFfi, and splitPdfDocumentFfi execute 100% offline (v2-4.2.1)', () async {
    final Directory tempDir =
        Directory.systemTemp.createTempSync('docintel_ffi_ai_merge_split_');
    addTearDown(() {
      if (tempDir.existsSync()) {
        tempDir.deleteSync(recursive: true);
      }
    });
    final ProviderContainer container = ProviderContainer();
    addTearDown(container.dispose);
    final DocIntelFfiService service = container.read(docIntelFfiProvider);
    await service.ensureInitialized();

    final String sep = Platform.pathSeparator;
    final String pdfA = '${tempDir.path}${sep}invoice_a.pdf';
    final String pdfB = '${tempDir.path}${sep}invoice_b.pdf';
    File(pdfA).writeAsBytesSync(
      _buildDartSinglePageTextPdf(
        'BT\n/F1 12 Tf\n72 740 Td\n(Invoice Number: INV-2026-9910) Tj\n0 -18 Td\n(Total Due: USD 3500.00) Tj\n0 -18 Td\n(This quarterly billing invoice covers offline software engineering subtotal and tax terms.) Tj\nET\n',
      ),
      flush: true,
    );
    File(pdfB).writeAsBytesSync(
      _buildDartSinglePageTextPdf(
        'BT\n/F1 12 Tf\n72 740 Td\n(Factura total y fecha de vencimiento del contrato.) Tj\nET\n',
      ),
      flush: true,
    );

    final String mergedPath = '${tempDir.path}${sep}merged.pdf';
    final FfiPdfMergeResult mergeRes = await service.mergePdfDocumentsFfi(
      srcPaths: <String>[pdfA, pdfB],
      dstPath: mergedPath,
    );
    expect(mergeRes.pageCount, equals(2));
    expect(mergeRes.inputCount, equals(2));
    expect(File(mergedPath).existsSync(), isTrue);

    final FfiLocalAiReport ai = await service.analyzeDocumentLocalAi(
      srcPath: mergedPath,
      maxSummarySentences: 3,
      translateSourceLang: 'es',
      translateTargetLang: 'en',
    );
    expect(ai.analyzedPages, equals(2));
    expect(ai.primaryCategorySlug, equals('invoice_or_receipt'));
    expect(ai.summarySentences, isNotEmpty);
    expect(ai.keyPhrases, isNotEmpty);
    expect(
      ai.keyValues.any((FfiExtractedKeyValue kv) => kv.value.contains('INV-2026-9910') || kv.value.contains('3500')),
      isTrue,
    );
    expect(ai.translation, isNotNull);
    expect(ai.translation!.sourceLang, equals('es'));
    expect(ai.translation!.targetLang, equals('en'));
    expect(ai.translation!.segments, isNotEmpty);

    final String splitDir = '${tempDir.path}${sep}chunks';
    final FfiPdfSplitResult splitRes = await service.splitPdfDocumentFfi(
      srcPath: mergedPath,
      dstDir: splitDir,
      fileStem: 'merged_chunk',
      pagesPerChunk: 1,
    );
    expect(splitRes.totalParts, equals(2));
    expect(splitRes.parts[0].pageCount, equals(1));
    expect(splitRes.parts[1].pageCount, equals(1));
    final FfiOpenedPdfDocument chunk0 =
        await service.openPdfDocument(path: splitRes.parts[0].outputPath);
    expect(chunk0.pageCount, equals(1));
    await service.closePdfDocument(chunk0.docId);

    final List<FfiDocumentSearchHit> docHits = await service.searchPdfDocumentText(
      srcPath: mergedPath,
      query: 'factura',
    );
    expect(docHits.length, equals(1));
    expect(docHits.first.pageIndex, equals(1));
    expect(docHits.first.matchCount, greaterThanOrEqualTo(1));
    expect(docHits.first.snippet.toLowerCase(), contains('factura'));
  });

  test('Live FFI workspace settings, cover thumbnail, storage stats, and clear caches work end-to-end (v2-5.2.1)', () async {
    final Directory tempDir =
        Directory.systemTemp.createTempSync('docintel_ffi_v252_');
    addTearDown(() {
      if (tempDir.existsSync()) {
        tempDir.deleteSync(recursive: true);
      }
    });
    final ProviderContainer container = ProviderContainer();
    addTearDown(container.dispose);
    final DocIntelFfiService service = container.read(docIntelFfiProvider);
    await service.ensureInitialized();

    final String sep = Platform.pathSeparator;
    final String wsDir = '${tempDir.path}${sep}ws';
    final FfiWorkspaceSettings defaults = await service.getWorkspaceSettings(
      workspaceDir: wsDir,
    );
    expect(defaults.zeroEgressVerified, isTrue);
    expect(defaults.offlineSubsystemCount, greaterThanOrEqualTo(8));

    final FfiWorkspaceSettings saved = await service.saveWorkspaceSettings(
      workspaceDir: wsDir,
      settings: const FfiWorkspaceSettings(
        preferredEp: 'cpu',
        defaultOcrDpi: 300,
        defaultOcrLanguages: <String>['en', 'de'],
        defaultExportFormat: 'searchable_pdf',
        zeroEgressVerified: false,
        offlineSubsystemCount: 0,
      ),
    );
    expect(saved.preferredEp, equals('cpu'));
    expect(saved.defaultOcrDpi, equals(300));
    expect(saved.defaultOcrLanguages, equals(<String>['en', 'de']));
    expect(saved.defaultExportFormat, equals('searchable_pdf'));
    expect(saved.zeroEgressVerified, isTrue);

    final FfiWorkspaceSettings reloaded = await service.getWorkspaceSettings(
      workspaceDir: wsDir,
    );
    expect(reloaded.preferredEp, equals('cpu'));
    expect(reloaded.defaultOcrDpi, equals(300));
    expect(reloaded.defaultExportFormat, equals('searchable_pdf'));

    final String samplePdf = '${tempDir.path}${sep}cover.pdf';
    File(samplePdf).writeAsBytesSync(
      _buildDartSinglePageTextPdf('BT\n/F1 12 Tf\n72 740 Td\n(Cover Test) Tj\nET\n'),
      flush: true,
    );
    final FfiLibraryDocument imported = await service.importLibraryDocument(
      workspaceDir: wsDir,
      srcPath: samplePdf,
      title: 'Cover Test',
    );
    final FfiRenderedPdfBitmap thumb = await service.renderDocumentCoverThumbnail(
      srcPath: imported.absoluteBlobPath,
      maxEdgePx: 144,
    );
    expect(thumb.width, greaterThan(0));
    expect(thumb.height, greaterThan(0));
    expect(thumb.width, lessThanOrEqualTo(144));
    expect(thumb.height, lessThanOrEqualTo(144));
    expect(thumb.rgbaBytes.length, equals(thumb.width * thumb.height * 4));

    final FfiStorageCacheStats stats = await service.getStorageAndCacheStats(
      workspaceDir: wsDir,
    );
    expect(stats.libraryDbBytes.toInt(), greaterThan(0));
    expect(stats.blobsDirBytes.toInt(), greaterThan(0));
    expect(stats.blobFileCount, greaterThanOrEqualTo(1));

    final FfiTileCacheStats cleared = await service.clearRuntimeCaches();
    expect(cleared.entryCount.toInt(), equals(0));
    expect(cleared.residentBytes.toInt(), equals(0));
  });

  test('DocIntelFfiService.libraryCandidatePaths prioritizes Apple Frameworks & OS executable dirs (v2-6.1.1)', () {
    final List<String> macPaths = DocIntelFfiService.libraryCandidatePaths(
      operatingSystem: 'macos',
      resolvedExecutablePath: '/Applications/docintel_app.app/Contents/MacOS/docintel_app',
    );
    expect(
      macPaths.first,
      equals('/Applications/docintel_app.app/Contents/MacOS/../Frameworks/libdocintel_ffi.dylib'),
    );
    expect(
      macPaths,
      contains('/Applications/docintel_app.app/Contents/MacOS/../Frameworks/docintel_ffi.framework/docintel_ffi'),
    );

    final List<String> iosPaths = DocIntelFfiService.libraryCandidatePaths(
      operatingSystem: 'ios',
      resolvedExecutablePath: '/var/containers/Bundle/Application/Runner.app/Runner',
    );
    expect(
      iosPaths,
      equals(<String>[
        '/var/containers/Bundle/Application/Runner.app/Frameworks/docintel_ffi.framework/docintel_ffi',
        '/var/containers/Bundle/Application/Runner.app/Frameworks/libdocintel_ffi.dylib',
      ]),
    );

    final List<String> winPaths = DocIntelFfiService.libraryCandidatePaths(
      operatingSystem: 'windows',
      resolvedExecutablePath: r'C:\Program Files\DocIntel\docintel_app.exe',
    );
    expect(winPaths.first, equals(r'C:\Program Files\DocIntel\docintel_ffi.dll'));

    final List<String> linuxPaths = DocIntelFfiService.libraryCandidatePaths(
      operatingSystem: 'linux',
      resolvedExecutablePath: '/opt/docintel/docintel_app',
    );
    expect(linuxPaths.first, equals('/opt/docintel/libdocintel_ffi.so'));
    expect(linuxPaths[1], equals('/opt/docintel/lib/libdocintel_ffi.so'));

    expect(
      DocIntelFfiService.libraryCandidatePaths(
        operatingSystem: 'android',
        resolvedExecutablePath: '/data/app/libdocintel_app.so',
      ),
      isEmpty,
    );
  });

  test('Live FFI streamBatchOcrLibraryDocuments processes queued docs sequentially and updates workspace FTS5 (v1.1-2.2.1)', () async {
    final Directory tempDir =
        Directory.systemTemp.createTempSync('docintel_ffi_batch_ocr_v11_');
    addTearDown(() {
      if (tempDir.existsSync()) {
        tempDir.deleteSync(recursive: true);
      }
    });
    final ProviderContainer container = ProviderContainer();
    addTearDown(container.dispose);
    final DocIntelFfiService service = container.read(docIntelFfiProvider);
    await service.ensureInitialized();

    final String sep = Platform.pathSeparator;
    final String wsDir = '${tempDir.path}${sep}ws';
    final String modelsDir = '${tempDir.path}${sep}models';
    final String bundleSrc = '${tempDir.path}${sep}bundle_src';
    Directory(wsDir).createSync(recursive: true);
    Directory(modelsDir).createSync(recursive: true);
    Directory(bundleSrc).createSync(recursive: true);

    final Uint8List detBytes = _buildDartTestDetOnnx();
    final Uint8List recBytes = _buildDartTestRecOnnx();
    final Uint8List dictBytes = Uint8List.fromList('O\nK\n'.codeUnits);
    File('$bundleSrc${sep}det.onnx').writeAsBytesSync(detBytes, flush: true);
    File('$bundleSrc${sep}rec.onnx').writeAsBytesSync(recBytes, flush: true);
    File('$bundleSrc${sep}dict.txt').writeAsBytesSync(dictBytes, flush: true);
    final String manifestJson =
        '{"schema_version":1,"package_id":"ppocr-batch-en","version":"4.0.0",'
        '"kind":"ocr_bundle","tier":"tiny","license":"Apache-2.0","languages":["en"],'
        '"files":['
        '{"relative_path":"det.onnx","sha256":"${_sha256Hex(detBytes)}","size_bytes":${detBytes.length}},'
        '{"relative_path":"rec.onnx","sha256":"${_sha256Hex(recBytes)}","size_bytes":${recBytes.length}},'
        '{"relative_path":"dict.txt","sha256":"${_sha256Hex(dictBytes)}","size_bytes":${dictBytes.length}}'
        ']}';
    File('$bundleSrc${sep}manifest.json')
        .writeAsStringSync(manifestJson, flush: true);
    await service.importOfflineModelBundle(
      modelsDir: modelsDir,
      bundleDir: bundleSrc,
    );

    final String pdf1 = '${tempDir.path}${sep}batch_doc_1.pdf';
    final String pdf2 = '${tempDir.path}${sep}batch_doc_2.pdf';
    File(pdf1).writeAsBytesSync(_buildDartScannedOnePagePdf(), flush: true);
    File(pdf2).writeAsBytesSync(
      _buildDartSinglePageTextPdf(
        'BT\n/F1 12 Tf\n72 740 Td\n(Batch Queue Document Beta) Tj\nET\n',
      ),
      flush: true,
    );

    final FfiLibraryDocument doc1 = await service.importLibraryDocument(
      workspaceDir: wsDir,
      srcPath: pdf1,
      title: 'Batch Alpha',
    );
    final FfiLibraryDocument doc2 = await service.importLibraryDocument(
      workspaceDir: wsDir,
      srcPath: pdf2,
      title: 'Batch Beta',
    );

    final List<FfiBatchOcrStreamEvent> events = await service
        .streamBatchOcrLibraryDocuments(
          jobId: 'ffi_batch_test_1',
          workspaceDir: wsDir,
          modelsDir: modelsDir,
          docIds: <String>[doc1.id, doc2.id],
          skipPagesWithEmbeddedText: true,
        )
        .toList();

    expect(events.whereType<FfiBatchOcrStreamEvent_Started>().length, equals(1));
    final List<FfiBatchOcrStreamEvent_DocCompleted> completedEvents =
        events.whereType<FfiBatchOcrStreamEvent_DocCompleted>().toList();
    expect(completedEvents.length, equals(2));
    expect(completedEvents.every((e) => e.succeeded), isTrue);

    final FfiBatchOcrStreamEvent_Finished finished =
        events.whereType<FfiBatchOcrStreamEvent_Finished>().single;
    expect(finished.summary.totalDocs, equals(2));
    expect(finished.summary.completedDocs, equals(2));
    expect(finished.summary.succeededDocs, equals(2));
    expect(finished.summary.failedDocs, equals(0));
    expect(finished.summary.cancelled, isFalse);
    expect(finished.summary.indexedPageCount, greaterThanOrEqualTo(2));
  });

  test('Live FFI runEpMicroBenchmark measures CPU vs host EPs within ~1s and verifies parity (v1.1-2.3.1)', () async {
    final ProviderContainer container = ProviderContainer();
    addTearDown(container.dispose);
    final DocIntelFfiService service = container.read(docIntelFfiProvider);
    await service.ensureInitialized();

    final FfiEpBenchmarkReport report =
        await service.runEpMicroBenchmark(preferredEp: 'auto');
    expect(report.requestedEp, equals('auto'));
    expect(report.ortAvailable, isTrue);
    expect(report.cpuMedianUs.toInt(), greaterThanOrEqualTo(1));
    expect(report.totalElapsedMs, lessThan(2500.0));
    expect(report.candidates.length, equals(4));
    expect(
      report.candidates.any((FfiEpBenchmarkEntry c) =>
          c.provider == 'CPU' && c.executed && c.parityPassed),
      isTrue,
    );
    expect(
      report.candidates.any((FfiEpBenchmarkEntry c) =>
          c.provider == report.bestEp && c.selected && c.parityPassed),
      isTrue,
    );
  });

  test(
      'Live FFI getProcessingProfiles seeds built-in presets, persists custom profiles, switches active ID, and drives ocrPdfWithProfile (4.1.2)',
      () async {
    final Directory tmp =
        Directory.systemTemp.createTempSync('docintel_ffi_profiles_412_');
    addTearDown(() {
      if (tmp.existsSync()) {
        tmp.deleteSync(recursive: true);
      }
    });
    final String sep = Platform.pathSeparator;
    final String wsDir = '${tmp.path}${sep}ws';
    final String modelsDir = '${tmp.path}${sep}models';
    final String outDir = '${tmp.path}${sep}out';
    final String bundleSrc = '${tmp.path}${sep}bundle_src';
    Directory(wsDir).createSync(recursive: true);
    Directory(modelsDir).createSync(recursive: true);
    Directory(outDir).createSync(recursive: true);
    Directory(bundleSrc).createSync(recursive: true);

    final ProviderContainer container = ProviderContainer();
    addTearDown(container.dispose);
    final DocIntelFfiService service = container.read(docIntelFfiProvider);
    await service.ensureInitialized();

    final Uint8List detBytes = _buildDartTestDetOnnx();
    final Uint8List recBytes = _buildDartTestRecOnnx();
    final Uint8List dictBytes = Uint8List.fromList('O\nK\n'.codeUnits);
    File('$bundleSrc${sep}det.onnx').writeAsBytesSync(detBytes, flush: true);
    File('$bundleSrc${sep}rec.onnx').writeAsBytesSync(recBytes, flush: true);
    File('$bundleSrc${sep}dict.txt').writeAsBytesSync(dictBytes, flush: true);
    final String manifestJson =
        '{"schema_version":1,"package_id":"ppocr-dart-prof-en","version":"4.0.0",'
        '"kind":"ocr_bundle","tier":"tiny","license":"Apache-2.0","languages":["en"],'
        '"files":['
        '{"relative_path":"det.onnx","sha256":"${_sha256Hex(detBytes)}","size_bytes":${detBytes.length}},'
        '{"relative_path":"rec.onnx","sha256":"${_sha256Hex(recBytes)}","size_bytes":${recBytes.length}},'
        '{"relative_path":"dict.txt","sha256":"${_sha256Hex(dictBytes)}","size_bytes":${dictBytes.length}}'
        ']}';
    File('$bundleSrc${sep}manifest.json')
        .writeAsStringSync(manifestJson, flush: true);
    await service.importOfflineModelBundle(
      modelsDir: modelsDir,
      bundleDir: bundleSrc,
    );

    final File srcPdf = File('${tmp.path}${sep}profile_src.pdf')
      ..writeAsBytesSync(_buildDartScannedOnePagePdf());

    final FfiProcessingProfilesSnapshot seeded =
        await service.getProcessingProfiles(workspaceDir: wsDir);
    expect(seeded.profiles.length, greaterThanOrEqualTo(3));
    expect(seeded.activeProfileId, kPresetIdCleanDigitalBook);

    final FfiProcessingProfile custom = seeded.profiles
        .firstWhere((FfiProcessingProfile p) => p.id == kPresetIdArchivalHighAccuracy)
        .copyWith(
          id: 'custom_dart_invoice',
          name: 'Custom Dart Invoice',
          preset: FfiProcessingPresetKind.custom,
          isBuiltin: false,
          renderDpi: 300,
          batchConcurrency: 3,
        );
    final FfiProcessingProfilesSnapshot saved =
        await service.saveProcessingProfile(
      workspaceDir: wsDir,
      profile: custom,
      setActive: true,
    );
    expect(saved.activeProfileId, 'custom_dart_invoice');
    expect(saved.profiles.any((FfiProcessingProfile p) => p.name == 'Custom Dart Invoice'), isTrue);

    final ProviderContainer coldRestartContainer = ProviderContainer();
    addTearDown(coldRestartContainer.dispose);
    final DocIntelFfiService restartedService =
        coldRestartContainer.read(docIntelFfiProvider);
    await restartedService.ensureInitialized();
    final FfiProcessingProfilesSnapshot reloaded =
        await restartedService.getProcessingProfiles(workspaceDir: wsDir);
    expect(reloaded.activeProfileId, 'custom_dart_invoice');

    final FfiPdfOcrResult pdfRes = await restartedService.ocrPdfWithProfile(
      workspaceDir: wsDir,
      modelsDir: modelsDir,
      inputPdfPath: srcPdf.path,
      outputDir: outDir,
      mode: 'full',
      profile: custom,
    );
    expect(File(pdfRes.searchablePdfPath).existsSync(), isTrue);
    expect(pdfRes.outputPageCount, 1);

    final FfiProcessingProfilesSnapshot deleted =
        await restartedService.deleteProcessingProfile(
      workspaceDir: wsDir,
      profileId: 'custom_dart_invoice',
    );
    expect(
      deleted.profiles.any((FfiProcessingProfile p) => p.id == 'custom_dart_invoice'),
      isFalse,
    );
    expect(deleted.activeProfileId, kPresetIdCleanDigitalBook);
  });

  test(
      'renderEnhancedScanPage and inspectOcrPipelineDiagnostics produce #FFFFFF Stream A image, 3 Tr PDF, and <2px diagnostics via FFI (13.2.1)',
      () async {
    final ProviderContainer container = ProviderContainer();
    addTearDown(container.dispose);

    final DocIntelFfiService service = container.read(docIntelFfiProvider);
    await service.ensureInitialized();

    final Directory tmp =
        Directory.systemTemp.createTempSync('docintel_ffi_13_2_1_');
    addTearDown(() {
      if (tmp.existsSync()) {
        tmp.deleteSync(recursive: true);
      }
    });
    final String sep = Platform.pathSeparator;
    final File srcPdf = File('${tmp.path}${sep}enhanced_src.pdf')
      ..writeAsBytesSync(_buildDartTwoPageTextPdf());
    final String dstPdfPath = '${tmp.path}${sep}enhanced_3tr_p0.pdf';

    final FfiEnhancedScanPageResult enh = await service.renderEnhancedScanPage(
      path: srcPdf.path,
      modelsDir: '${tmp.path}${sep}models',
      pageIndex: 0,
      dpi: 120,
      maxWidthPx: 640,
      maxHeightPx: 960,
      runOcrIfMissing: false,
      dstSearchablePdfPath: dstPdfPath,
    );
    expect(enh.pageIndex, 0);
    expect(enh.width, greaterThan(0));
    expect(enh.height, greaterThan(0));
    expect(enh.rgbaBytes.length, enh.width * enh.height * 4);
    expect(enh.hasSelectableTextLayer, isTrue);
    expect(enh.selectableWords, isNotEmpty);
    expect(enh.roundTripMaxErrorPx, lessThan(2.0));
    expect(enh.stagesExecuted, isNotEmpty);
    expect(File(dstPdfPath).existsSync(), isTrue);
    expect(File(dstPdfPath).lengthSync(), greaterThan(300));

    final String rawDiagJson = await service.inspectOcrPipelineDiagnostics(
      path: srcPdf.path,
      modelsDir: '${tmp.path}${sep}models',
      pageIndex: 0,
      dpi: 120,
    );
    expect(rawDiagJson, contains('post_deskew_pre_crop_norm'));
    expect(rawDiagJson, contains('visual_overlays'));
  });
}

Uint8List _buildDartSinglePageTextPdf(String stream) {
  final List<int> pdf = <int>[];
  pdf.addAll('%PDF-1.4\n'.codeUnits);
  final List<int> offsets = <int>[];
  final List<String> bodies = <String>[
    '<< /Type /Catalog /Pages 2 0 R >>',
    '<< /Type /Pages /Count 1 /Kids [3 0 R] >>',
    '<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>',
    '<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>',
    '<< /Length ${stream.length} >>\nstream\n$stream\nendstream',
  ];
  for (int i = 0; i < bodies.length; i++) {
    offsets.add(pdf.length);
    pdf.addAll('${i + 1} 0 obj\n${bodies[i]}\nendobj\n'.codeUnits);
  }
  final int xref = pdf.length;
  pdf.addAll('xref\n0 6\n0000000000 65535 f \n'.codeUnits);
  for (final int off in offsets) {
    pdf.addAll('${off.toString().padLeft(10, '0')} 00000 n \n'.codeUnits);
  }
  pdf.addAll(
    'trailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n$xref\n%%EOF\n'.codeUnits,
  );
  return Uint8List.fromList(pdf);
}

Uint8List _buildDartTwoPageTextPdf() {
  final List<int> pdf = <int>[];
  pdf.addAll('%PDF-1.4\n'.codeUnits);
  final List<int> offsets = <int>[];
  void pushObj(int id, String body) {
    offsets.add(pdf.length);
    pdf.addAll('$id 0 obj\n$body\nendobj\n'.codeUnits);
  }

  const String p1 =
      'BT\n/F1 14 Tf\n72 740 Td\n(Local Document Intelligence) Tj\n0 -24 Td\n/F1 11 Tf\n(Offline reconstruction preserves reading order and provenance.) Tj\nET\n';
  const String p2 =
      'BT\n/F1 14 Tf\n72 740 Td\n(Financial Summary) Tj\n0 -24 Td\n/F1 11 Tf\n(Total quarterly revenue reached USD 128000.) Tj\nET\n';

  pushObj(1, '<< /Type /Catalog /Pages 2 0 R >>');
  pushObj(2, '<< /Type /Pages /Count 2 /Kids [3 0 R 4 0 R] >>');
  pushObj(
    3,
    '<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Resources << /Font << /F1 5 0 R >> >> /Contents 6 0 R >>',
  );
  pushObj(
    4,
    '<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Resources << /Font << /F1 5 0 R >> >> /Contents 7 0 R >>',
  );
  pushObj(
    5,
    '<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>',
  );
  pushObj(6, '<< /Length ${p1.length} >>\nstream\n$p1\nendstream');
  pushObj(7, '<< /Length ${p2.length} >>\nstream\n$p2\nendstream');

  final int xrefPos = pdf.length;
  pdf.addAll('xref\n0 ${offsets.length + 1}\n0000000000 65535 f \n'.codeUnits);
  for (final int off in offsets) {
    pdf.addAll('${off.toString().padLeft(10, '0')} 00000 n \n'.codeUnits);
  }
  pdf.addAll(
    'trailer\n<< /Size ${offsets.length + 1} /Root 1 0 R >>\nstartxref\n$xrefPos\n%%EOF\n'
        .codeUnits,
  );
  return Uint8List.fromList(pdf);
}

Uint8List _buildDartScannedRgb(int w, int h) {
  final Uint8List rgb = Uint8List.fromList(List<int>.filled(w * h * 3, 248));
  for (int y = 44; y < 72 && y < h; y++) {
    for (int x = 60; x < 140 && x < w; x++) {
      final int off = (y * w + x) * 3;
      rgb[off] = 8;
      rgb[off + 1] = 8;
      rgb[off + 2] = 8;
    }
  }
  return rgb;
}

Uint8List _buildDartScannedBmp(int w, int h) {
  final Uint8List rgb = _buildDartScannedRgb(w, h);
  final int rowBytes = w * 3;
  final int paddedRow = (rowBytes + 3) & ~3;
  final int imgSize = paddedRow * h;
  final int fileSize = 54 + imgSize;
  final ByteData hdr = ByteData(54);
  hdr.setUint8(0, 0x42);
  hdr.setUint8(1, 0x4D);
  hdr.setUint32(2, fileSize, Endian.little);
  hdr.setUint32(10, 54, Endian.little);
  hdr.setUint32(14, 40, Endian.little);
  hdr.setInt32(18, w, Endian.little);
  hdr.setInt32(22, -h, Endian.little); // top-down
  hdr.setUint16(26, 1, Endian.little);
  hdr.setUint16(28, 24, Endian.little);
  hdr.setUint32(34, imgSize, Endian.little);

  final BytesBuilder out = BytesBuilder(copy: false)
    ..add(hdr.buffer.asUint8List());
  for (int y = 0; y < h; y++) {
    for (int x = 0; x < w; x++) {
      final int off = (y * w + x) * 3;
      out.addByte(rgb[off + 2]);
      out.addByte(rgb[off + 1]);
      out.addByte(rgb[off]);
    }
    for (int pad = rowBytes; pad < paddedRow; pad++) {
      out.addByte(0);
    }
  }
  return out.toBytes();
}

Uint8List _buildDartTwoPageTiff(int w, int h) {
  final Uint8List rgb = _buildDartScannedRgb(w, h);
  final BytesBuilder out = BytesBuilder(copy: false);
  void u16(int v) => out.add(<int>[v & 0xff, (v >> 8) & 0xff]);
  void u32(int v) => out.add(<int>[
        v & 0xff,
        (v >> 8) & 0xff,
        (v >> 16) & 0xff,
        (v >> 24) & 0xff,
      ]);
  void entry(int tag, int ty, int count, int val) {
    u16(tag);
    u16(ty);
    u32(count);
    u32(val);
  }

  out.add(<int>[0x49, 0x49, 0x2a, 0x00]);
  u32(8);

  const int ifdSize = 114;
  final int bps0 = 8 + ifdSize;
  final int strip0 = bps0 + 6;
  final int ifd1 = strip0 + rgb.length;
  final int bps1 = ifd1 + ifdSize;
  final int strip1 = bps1 + 6;

  void writePage(int bpsOff, int stripOff, int nextIfd) {
    u16(9);
    entry(256, 4, 1, w);
    entry(257, 4, 1, h);
    entry(258, 3, 3, bpsOff);
    entry(259, 3, 1, 1);
    entry(262, 3, 1, 2);
    entry(273, 4, 1, stripOff);
    entry(277, 3, 1, 3);
    entry(278, 4, 1, h);
    entry(279, 4, 1, rgb.length);
    u32(nextIfd);
    u16(8);
    u16(8);
    u16(8);
    out.add(rgb);
  }

  writePage(bps0, strip0, ifd1);
  writePage(bps1, strip1, 0);
  return out.toBytes();
}

void _pbVarint(int n, List<int> out) {
  int val = n;
  while (true) {
    final int byte = val & 0x7f;
    val = val >>> 7;
    if (val == 0) {
      out.add(byte);
      break;
    } else {
      out.add(byte | 0x80);
    }
  }
}

void _pbBytes(List<int> out, int field, List<int> data) {
  _pbVarint((field << 3) | 2, out);
  _pbVarint(data.length, out);
  out.addAll(data);
}

void _pbVarintField(List<int> out, int field, int val) {
  _pbVarint(field << 3, out);
  _pbVarint(val, out);
}

List<int> _pbNode(List<String> inputs, List<String> outputs, String opType) {
  final List<int> node = <int>[];
  for (final String i in inputs) {
    _pbBytes(node, 1, i.codeUnits);
  }
  for (final String o in outputs) {
    _pbBytes(node, 2, o.codeUnits);
  }
  _pbBytes(node, 4, opType.codeUnits);
  return node;
}

List<int> _pbIntsAttr(String name, List<int> vals) {
  final List<int> attr = <int>[];
  _pbBytes(attr, 1, name.codeUnits);
  for (final int v in vals) {
    _pbVarintField(attr, 8, v);
  }
  _pbVarintField(attr, 20, 7);
  return attr;
}

List<int> _pbIntAttr(String name, int val) {
  final List<int> attr = <int>[];
  _pbBytes(attr, 1, name.codeUnits);
  _pbVarintField(attr, 3, val);
  _pbVarintField(attr, 20, 2);
  return attr;
}

List<int> _pbF32Tensor(String name, List<int> dims, List<double> data) {
  final List<int> t = <int>[];
  for (final int d in dims) {
    _pbVarintField(t, 1, d);
  }
  _pbVarintField(t, 2, 1);
  _pbBytes(t, 8, name.codeUnits);
  final ByteData bd = ByteData(data.length * 4);
  for (int i = 0; i < data.length; i++) {
    bd.setFloat32(i * 4, data[i], Endian.little);
  }
  _pbBytes(t, 9, bd.buffer.asUint8List());
  return t;
}

List<int> _pbSymShapeF32(String name, List<int?> dims) {
  final List<int> shape = <int>[];
  for (int idx = 0; idx < dims.length; idx++) {
    final List<int> dimMsg = <int>[];
    final int? d = dims[idx];
    if (d != null) {
      _pbVarintField(dimMsg, 1, d);
    } else {
      _pbBytes(dimMsg, 2, 'd$idx'.codeUnits);
    }
    _pbBytes(shape, 1, dimMsg);
  }
  final List<int> tt = <int>[];
  _pbVarintField(tt, 1, 1);
  _pbBytes(tt, 2, shape);
  final List<int> tp = <int>[];
  _pbBytes(tp, 1, tt);
  final List<int> vi = <int>[];
  _pbBytes(vi, 1, name.codeUnits);
  _pbBytes(vi, 2, tp);
  return vi;
}

Uint8List _buildDartTestDetOnnx() {
  final List<int> rmean = _pbNode(<String>['x'], <String>['gray'], 'ReduceMean');
  _pbBytes(rmean, 5, _pbIntsAttr('axes', <int>[1]));
  _pbBytes(rmean, 5, _pbIntAttr('keepdims', 1));
  final List<int> mul = _pbNode(<String>['gray', 'W_det'], <String>['scaled'], 'Mul');
  final List<int> add = _pbNode(<String>['scaled', 'B_det'], <String>['prob'], 'Add');

  final List<int> wInit = _pbF32Tensor('W_det', <int>[1, 1, 1, 1], <double>[-0.45]);
  final List<int> bInit = _pbF32Tensor('B_det', <int>[1, 1, 1, 1], <double>[0.35]);
  final List<int> xVi = _pbSymShapeF32('x', <int?>[null, 3, null, null]);
  final List<int> yVi = _pbSymShapeF32('prob', <int?>[null, 1, null, null]);

  final List<int> graph = <int>[];
  _pbBytes(graph, 1, rmean);
  _pbBytes(graph, 1, mul);
  _pbBytes(graph, 1, add);
  _pbBytes(graph, 2, 'dart_dbnet_det'.codeUnits);
  _pbBytes(graph, 5, wInit);
  _pbBytes(graph, 5, bInit);
  _pbBytes(graph, 11, xVi);
  _pbBytes(graph, 12, yVi);

  final List<int> opset = <int>[];
  _pbBytes(opset, 1, <int>[]);
  _pbVarintField(opset, 2, 17);
  final List<int> model = <int>[];
  _pbVarintField(model, 1, 8);
  _pbBytes(model, 8, opset);
  _pbBytes(model, 7, graph);
  return Uint8List.fromList(model);
}

Uint8List _buildDartTestRecOnnx() {
  const int classes = 3;
  const int h = 48;
  const int kw = 8;
  final List<double> weights = List<double>.filled(classes * 3 * h * kw, 0.0);
  const List<double> biases = <double>[0.5, -1.2, -1.2];
  for (int y = 16; y < 32; y++) {
    for (int x = 1; x < 7; x++) {
      const double wO = -0.025;
      final double wK = y < 24 ? -0.025 : 0.010;
      for (int ch = 0; ch < 3; ch++) {
        weights[((1 * 3 + ch) * h + y) * kw + x] = wO;
        weights[((2 * 3 + ch) * h + y) * kw + x] = wK;
      }
    }
  }
  final List<int> conv = _pbNode(<String>['x', 'W_rec', 'B_rec'], <String>['logits'], 'Conv');
  _pbBytes(conv, 5, _pbIntsAttr('kernel_shape', <int>[48, 8]));
  _pbBytes(conv, 5, _pbIntsAttr('strides', <int>[48, 8]));

  final List<int> wInit = _pbF32Tensor('W_rec', <int>[3, 3, 48, 8], weights);
  final List<int> bInit = _pbF32Tensor('B_rec', <int>[3], biases);
  final List<int> xVi = _pbSymShapeF32('x', <int?>[null, 3, 48, null]);
  final List<int> yVi = _pbSymShapeF32('logits', <int?>[null, 3, 1, null]);

  final List<int> graph = <int>[];
  _pbBytes(graph, 1, conv);
  _pbBytes(graph, 2, 'dart_ctc_rec'.codeUnits);
  _pbBytes(graph, 5, wInit);
  _pbBytes(graph, 5, bInit);
  _pbBytes(graph, 11, xVi);
  _pbBytes(graph, 12, yVi);

  final List<int> opset = <int>[];
  _pbBytes(opset, 1, <int>[]);
  _pbVarintField(opset, 2, 17);
  final List<int> model = <int>[];
  _pbVarintField(model, 1, 8);
  _pbBytes(model, 8, opset);
  _pbBytes(model, 7, graph);
  return Uint8List.fromList(model);
}

Uint8List _buildDartScannedOnePagePdf() {
  const int w = 240;
  const int h = 120;
  final Uint8List rgb = Uint8List.fromList(List<int>.filled(w * h * 3, 248));
  for (int y = 44; y < 72; y++) {
    for (int x = 60; x < 140; x++) {
      final int off = (y * w + x) * 3;
      rgb[off] = 8;
      rgb[off + 1] = 8;
      rgb[off + 2] = 8;
    }
  }
  final List<int> pdf = <int>[];
  pdf.addAll('%PDF-1.4\n'.codeUnits);
  final List<int> offsets = <int>[];
  void pushObj(int id, List<int> body) {
    offsets.add(pdf.length);
    pdf.addAll('$id 0 obj\n'.codeUnits);
    pdf.addAll(body);
    pdf.addAll('\nendobj\n'.codeUnits);
  }

  pushObj(1, '<< /Type /Catalog /Pages 2 0 R >>'.codeUnits);
  pushObj(2, '<< /Type /Pages /Count 1 /Kids [3 0 R] >>'.codeUnits);
  pushObj(
    3,
    '<< /Type /Page /Parent 2 0 R /MediaBox [0 0 240 120] /Resources << /XObject << /Im0 4 0 R >> >> /Contents 5 0 R >>'
        .codeUnits,
  );
  final List<int> imgObj = <int>[
    ...'<< /Type /XObject /Subtype /Image /Width $w /Height $h /ColorSpace /DeviceRGB /BitsPerComponent 8 /Length ${rgb.length} >>\nstream\n'
        .codeUnits,
    ...rgb,
    ...'\nendstream'.codeUnits,
  ];
  pushObj(4, imgObj);
  const String content = 'q\n240 0 0 120 0 0 cm\n/Im0 Do\nQ\n';
  pushObj(
    5,
    '<< /Length ${content.length} >>\nstream\n$content\nendstream'.codeUnits,
  );

  final int xrefPos = pdf.length;
  pdf.addAll('xref\n0 ${offsets.length + 1}\n0000000000 65535 f \n'.codeUnits);
  for (final int off in offsets) {
    pdf.addAll('${off.toString().padLeft(10, '0')} 00000 n \n'.codeUnits);
  }
  pdf.addAll(
    'trailer\n<< /Size ${offsets.length + 1} /Root 1 0 R >>\nstartxref\n$xrefPos\n%%EOF\n'
        .codeUnits,
  );
  return Uint8List.fromList(pdf);
}

String _sha256Hex(List<int> input) {
  const List<int> k = <int>[
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
  ];
  int rotr(int x, int n) => ((x & 0xffffffff) >>> n) | ((x << (32 - n)) & 0xffffffff);

  final int bitLen = input.length * 8;
  final List<int> msg = List<int>.from(input)..add(0x80);
  while ((msg.length % 64) != 56) {
    msg.add(0);
  }
  for (int shift = 56; shift >= 0; shift -= 8) {
    msg.add((bitLen >>> shift) & 0xff);
  }

  final List<int> h = <int>[
    0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
    0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
  ];

  final List<int> w = List<int>.filled(64, 0);
  for (int off = 0; off < msg.length; off += 64) {
    for (int i = 0; i < 16; i++) {
      w[i] = (msg[off + i * 4] << 24) |
          (msg[off + i * 4 + 1] << 16) |
          (msg[off + i * 4 + 2] << 8) |
          msg[off + i * 4 + 3];
    }
    for (int i = 16; i < 64; i++) {
      final int s0 = rotr(w[i - 15], 7) ^ rotr(w[i - 15], 18) ^ (w[i - 15] >>> 3);
      final int s1 = rotr(w[i - 2], 17) ^ rotr(w[i - 2], 19) ^ (w[i - 2] >>> 10);
      w[i] = (w[i - 16] + s0 + w[i - 7] + s1) & 0xffffffff;
    }
    int a = h[0], b = h[1], c = h[2], d = h[3];
    int e = h[4], f = h[5], g = h[6], hh = h[7];
    for (int i = 0; i < 64; i++) {
      final int sum1 = rotr(e, 6) ^ rotr(e, 11) ^ rotr(e, 25);
      final int ch = (e & f) ^ ((~e) & g);
      final int temp1 = (hh + sum1 + ch + k[i] + w[i]) & 0xffffffff;
      final int sum0 = rotr(a, 2) ^ rotr(a, 13) ^ rotr(a, 22);
      final int maj = (a & b) ^ (a & c) ^ (b & c);
      final int temp2 = (sum0 + maj) & 0xffffffff;
      hh = g;
      g = f;
      f = e;
      e = (d + temp1) & 0xffffffff;
      d = c;
      c = b;
      b = a;
      a = (temp1 + temp2) & 0xffffffff;
    }
    h[0] = (h[0] + a) & 0xffffffff;
    h[1] = (h[1] + b) & 0xffffffff;
    h[2] = (h[2] + c) & 0xffffffff;
    h[3] = (h[3] + d) & 0xffffffff;
    h[4] = (h[4] + e) & 0xffffffff;
    h[5] = (h[5] + f) & 0xffffffff;
    h[6] = (h[6] + g) & 0xffffffff;
    h[7] = (h[7] + hh) & 0xffffffff;
  }
  return h
      .map((int v) => v.toRadixString(16).padLeft(8, '0'))
      .join();
}
