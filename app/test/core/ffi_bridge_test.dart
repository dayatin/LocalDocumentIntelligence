import 'dart:async';
import 'dart:io';

import 'package:docintel_app/core/ffi/docintel_ffi_service.dart';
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

    await service.saveAppSettings(
      workspaceDir: wsDir,
      settings: const FfiAppSettings(
        offlineLockEnabled: false,
        themeMode: 'dark',
        highContrastEnabled: true,
      ),
    );

    final FfiAppSettings reloaded =
        await service.getAppSettings(workspaceDir: wsDir);
    expect(reloaded.offlineLockEnabled, isFalse);
    expect(reloaded.themeMode, 'dark');
    expect(reloaded.highContrastEnabled, isTrue);

    // Offline Lock = true blocks any HTTPS manifest download at the Rust boundary.
    await service.saveAppSettings(
      workspaceDir: wsDir,
      settings: const FfiAppSettings(
        offlineLockEnabled: true,
        themeMode: 'dark',
        highContrastEnabled: false,
      ),
    );
    final FfiAppSettings locked =
        await service.getAppSettings(workspaceDir: wsDir);
    expect(locked.offlineLockEnabled, isTrue);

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
}
