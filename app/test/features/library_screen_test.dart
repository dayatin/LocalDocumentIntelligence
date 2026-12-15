import 'dart:async';
import 'dart:io';
import 'dart:ui' as ui;

import 'package:docintel_app/core/ffi/docintel_ffi_service.dart';
import 'package:docintel_app/core/platform/file_picker_service.dart';
import 'package:docintel_app/core/theme/app_theme.dart';
import 'package:docintel_app/features/library/library_controller.dart';
import 'package:docintel_app/features/library/library_screen.dart';
import 'package:docintel_app/features/viewer/rgba_image_decoder.dart';
import 'package:file_selector/file_selector.dart';
import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart';

class _TestFileSelectorBackend implements FileSelectorBackend {
  _TestFileSelectorBackend(
    this.pickedPath,
    this.pickedName, {
    this.savePath,
    this.extraFiles,
  });

  final String pickedPath;
  final String pickedName;
  final String? savePath;
  final List<XFile>? extraFiles;

  @override
  Future<FileSaveLocation?> getSaveLocation({
    required List<XTypeGroup> acceptedTypeGroups,
    required String suggestedName,
  }) async =>
      savePath == null ? null : FileSaveLocation(savePath!);

  @override
  Future<List<XFile>> openFiles({
    required List<XTypeGroup> acceptedTypeGroups,
  }) async {
    return <XFile>[
      XFile(pickedPath, name: pickedName),
      ...?extraFiles,
    ];
  }
}

class _FakeLibraryFfiService extends DocIntelFfiService {
  final List<FfiLibraryDocument> _docs = <FfiLibraryDocument>[];
  final Map<String, List<String>> _indexedLines = <String, List<String>>{};
  int simulatedImportPageCount = 2;
  int simulatedInitialIndexedPages = 2;
  int streamCalls = 0;
  bool ocrEngineReady = true;
  bool simulatedTesseractAvailable = false;
  bool hangOcrUntilCancel = false;
  String? lastCancelledJobId;
  String? lastSearchableDstPath;
  List<String>? lastMergeSrcPaths;
  String? lastMergeDstPath;
  (String, String, int)? lastSplitCall;
  final Set<String> _cancelledJobs = <String>{};

  @override
  Future<void> ensureInitialized({ExternalLibrary? externalLibrary}) async {}

  int lastCoverMaxEdgePx = 0;
  final List<String> exportedReconstructDstPaths = <String>[];

  @override
  Future<FfiRenderedPdfBitmap> renderDocumentCoverThumbnail({
    required String srcPath,
    int maxEdgePx = 144,
    FfiDeviceTier? tier,
  }) async {
    lastCoverMaxEdgePx = maxEdgePx;
    return FfiRenderedPdfBitmap(
      width: 4,
      height: 4,
      rgbaBytes: Uint8List.fromList(List<int>.filled(4 * 4 * 4, 220)),
    );
  }

  @override
  Future<FfiReconstructExportResult> exportReconstructedDocument({
    required String srcPath,
    required String dstPath,
    required FfiReconstructFormat format,
    String? modelsDir,
    List<int>? pageIndices,
    List<String> languages = const <String>['en'],
    FfiReconstructOptions options = const FfiReconstructOptions(
      includeProvenanceComments: true,
      embedFigures: true,
      embedOflFonts: true,
      drawTableRules: true,
      emitOutlines: true,
      uncertaintyThreshold: 0.75,
      renderDpi: 150,
    ),
    FfiDeviceTier? tier,
  }) async {
    exportedReconstructDstPaths.add(dstPath);
    return FfiReconstructExportResult(
      outputPath: dstPath,
      format: format,
      outputBytes: BigInt.from(512),
      report: const FfiReconstructionReport(
        passed: true,
        failureReasons: <String>[],
        docxPackageValid: true,
        docxBodyElements: 1,
        docxEmbeddedMedia: 0,
        docxCommentsCount: 0,
        pdfPageCount: 1,
        pdfEmbeddedFonts: 1,
        pdfOutlinesCount: 0,
        markdownPreview: '# Exported',
        jsonDiffReport: '{}',
        directBlocksCount: 1,
        ocrBlocksCount: 0,
        inferredBlocksCount: 0,
        uncertainSpansCount: 0,
        tableCount: 0,
        pages: <FfiReconstructPageDiff>[],
        highlightedSpans: <FfiReconstructHighlightSpan>[],
        elapsedMs: 4.0,
      ),
    );
  }

  @override
  Future<FfiLibraryWorkspaceOverview> getLibraryWorkspace({
    required String workspaceDir,
    String? tagFilter,
  }) async {
    final Set<String> allTags = <String>{
      for (final FfiLibraryDocument d in _docs) ...d.tags,
    };
    final List<String> sortedTags = allTags.toList()
      ..sort((String a, String b) => a.toLowerCase().compareTo(b.toLowerCase()));
    final List<FfiLibraryDocument> filtered = (tagFilter == null || tagFilter.isEmpty)
        ? List<FfiLibraryDocument>.from(_docs)
        : _docs
            .where(
              (FfiLibraryDocument d) => d.tags.any(
                (String t) => t.toLowerCase() == tagFilter.toLowerCase(),
              ),
            )
            .toList();
    return FfiLibraryWorkspaceOverview(
      documents: filtered,
      availableTags: sortedTags,
      indexedPageCount: _indexedLines.values.fold<int>(
        0,
        (int acc, List<String> pages) => acc + pages.length,
      ),
    );
  }

  @override
  Future<FfiLibraryDocument> importLibraryDocument({
    required String workspaceDir,
    required String srcPath,
    String? title,
    List<String> tags = const <String>[],
  }) async {
    final String resolvedTitle =
        (title != null && title.isNotEmpty) ? title : 'Quarterly Invoice';
    final FfiLibraryDocument doc = FfiLibraryDocument(
      id: 'doc-lib-${_docs.length + 1}',
      title: resolvedTitle,
      sourceHashSha256: 'abc123def4567890' * 4,
      blobPath: 'sha256/ab/sample.blob',
      absoluteBlobPath: srcPath,
      pageCount: simulatedImportPageCount,
      mimeType: 'application/pdf',
      createdAt: PlatformInt64Util.from(1700000000),
      updatedAt: PlatformInt64Util.from(1700000100),
      tags: List<String>.from(tags),
    );
    _docs.add(doc);
    if (simulatedInitialIndexedPages == 1) {
      _indexedLines[doc.id] = <String>[
        'Offline procurement ledger title only',
      ];
    } else {
      _indexedLines[doc.id] = <String>[
        'Offline procurement ledger payment terms Net 30',
        'Total amount due 2640.00 USD verified',
      ];
    }
    return doc;
  }

  @override
  Future<FfiLibraryDocument> updateLibraryDocumentTags({
    required String workspaceDir,
    required String docId,
    required List<String> tags,
  }) async {
    final int idx = _docs.indexWhere((FfiLibraryDocument d) => d.id == docId);
    if (idx < 0) {
      throw StateError('Document $docId missing');
    }
    final FfiLibraryDocument prev = _docs[idx];
    final FfiLibraryDocument next = FfiLibraryDocument(
      id: prev.id,
      title: prev.title,
      sourceHashSha256: prev.sourceHashSha256,
      blobPath: prev.blobPath,
      absoluteBlobPath: prev.absoluteBlobPath,
      pageCount: prev.pageCount,
      mimeType: prev.mimeType,
      createdAt: prev.createdAt,
      updatedAt: prev.updatedAt,
      tags: List<String>.from(tags),
    );
    _docs[idx] = next;
    return next;
  }

  @override
  Future<List<FfiLibrarySearchHit>> searchLibraryFts({
    required String workspaceDir,
    required String query,
    String? tagFilter,
    int limit = 50,
  }) async {
    final String needle = query.trim().toLowerCase();
    final List<FfiLibrarySearchHit> hits = <FfiLibrarySearchHit>[];
    for (final FfiLibraryDocument d in _docs) {
      if (tagFilter != null &&
          tagFilter.isNotEmpty &&
          !d.tags.any((String t) => t.toLowerCase() == tagFilter.toLowerCase())) {
        continue;
      }
      final List<String> pages = _indexedLines[d.id] ?? const <String>[];
      for (int p = 0; p < pages.length; p++) {
        if (pages[p].toLowerCase().contains(needle) ||
            d.title.toLowerCase().contains(needle)) {
          hits.add(
            FfiLibrarySearchHit(
              docId: d.id,
              title: d.title,
              pageIndex: p,
              snippet: pages[p],
              bm25Score: -1.5,
              tags: d.tags,
            ),
          );
        }
      }
    }
    return hits;
  }

  @override
  Future<bool> deleteLibraryDocument({
    required String workspaceDir,
    required String docId,
  }) async {
    final int before = _docs.length;
    _docs.removeWhere((FfiLibraryDocument d) => d.id == docId);
    _indexedLines.remove(docId);
    return _docs.length < before;
  }

  @override
  Future<List<FfiInstalledModelRecord>> listInstalledModels({
    required String modelsDir,
  }) async =>
      const <FfiInstalledModelRecord>[];

  @override
  Future<FfiInstalledModelRecord> importOfflineModelBundle({
    required String modelsDir,
    required String bundleDir,
  }) async {
    ocrEngineReady = true;
    return FfiInstalledModelRecord(
      packageId: 'ppocr-v4-remediated',
      version: '4.0.0',
      kind: FfiModelPackageKind.ocrBundle,
      tier: FfiModelPackageTier.tiny,
      license: 'Apache-2.0',
      languages: const <String>['en'],
      installDir: '$modelsDir/packages/ppocr-v4-remediated',
      source: FfiModelInstallSource.offlineLocalFile,
      totalBytes: BigInt.from(2048),
      verifiedSha256: 'a'.padRight(64, 'b'),
      signerKeyId: null,
      signatureVerified: false,
      installedAtEpochSecs: BigInt.from(1700000000),
    );
  }

  @override
  Future<FfiOcrEngineStatus> getOcrEngineStatus({
    required String modelsDir,
  }) async {
    final bool anyReady = ocrEngineReady || simulatedTesseractAvailable;
    return FfiOcrEngineStatus(
      ready: anyReady,
      ortAvailable: true,
      tesseractAvailable: simulatedTesseractAvailable,
      tesseractBinaryPath:
          simulatedTesseractAvailable ? 'C:/Tesseract-OCR/tesseract.exe' : null,
      readyPackIds: ocrEngineReady ? const <String>['ppocr-test'] : const <String>[],
      supportedLanguages: ocrEngineReady
          ? const <String>['en']
          : (simulatedTesseractAvailable ? const <String>['en', 'de'] : const <String>[]),
      activeBackend: ocrEngineReady
          ? 'paddle_ort_v1'
          : (simulatedTesseractAvailable ? 'tesseract_cli_v1' : 'unavailable'),
      diagnosticMessage: ocrEngineReady
          ? null
          : (simulatedTesseractAvailable
              ? 'Using local Tesseract fallback (2 language(s) ready).'
              : 'No verified OCR model bundle installed.'),
    );
  }

  @override
  Future<bool> cancelJob(String jobId) async {
    lastCancelledJobId = jobId;
    _cancelledJobs.add(jobId);
    return true;
  }

  @override
  Stream<FfiOcrStreamEvent> streamOcrLibraryDocument({
    required String jobId,
    required String workspaceDir,
    required String modelsDir,
    required String docId,
    List<String> languages = const <String>['en'],
    int dpi = 150,
    bool skipPagesWithEmbeddedText = true,
    FfiDeviceTier? tier,
  }) async* {
    streamCalls += 1;
    final FfiLibraryDocument? doc =
        _docs.cast<FfiLibraryDocument?>().firstWhere(
              (FfiLibraryDocument? d) => d?.id == docId,
              orElse: () => null,
            );
    final int total = doc?.pageCount ?? 1;
    yield FfiOcrStreamEvent.started(
      jobId: jobId,
      docId: docId,
      totalPages: total,
      engineId: 'paddle_ort_v1',
    );
    if (hangOcrUntilCancel) {
      yield FfiOcrStreamEvent.pageCompleted(
        jobId: jobId,
        completed: 1,
        totalPages: total,
        page: const FfiOcrPageProgress(
          pageIndex: 0,
          succeeded: true,
          skipped: false,
          charCount: 42,
          meanConfidence: 0.91,
          uncertainWordCount: 0,
          handwrittenWordCount: 0,
          elapsedMs: 12.0,
        ),
      );
      while (!_cancelledJobs.contains(jobId)) {
        await Future<void>.delayed(const Duration(milliseconds: 15));
      }
      _indexedLines[docId] = List<String>.filled(2, 'Partial cancelled OCR');
      yield FfiOcrStreamEvent.finished(
        summary: FfiOcrDocumentSummary(
          jobId: jobId,
          docId: docId,
          totalPages: total,
          processedPages: 1,
          skippedPages: 0,
          failedPages: 0,
          cancelled: true,
          totalChars: 42,
          meanConfidence: 0.91,
          indexedPageCount: 2,
          totalElapsedMs: 25.0,
        ),
      );
      return;
    }

    _indexedLines[docId] = List<String>.generate(
      total,
      (int i) => 'Scanned page ${i + 1} recovered invoice text',
    );
    final List<int> checkpoints = <int>{1, (total + 1) ~/ 2, total}.toList()
      ..sort();
    for (final int doneCount in checkpoints) {
      yield FfiOcrStreamEvent.pageCompleted(
        jobId: jobId,
        completed: doneCount,
        totalPages: total,
        page: FfiOcrPageProgress(
          pageIndex: doneCount - 1,
          succeeded: true,
          skipped: false,
          charCount: 36,
          meanConfidence: 0.94,
          uncertainWordCount: 0,
          handwrittenWordCount: 0,
          elapsedMs: 5.0,
        ),
      );
    }
    yield FfiOcrStreamEvent.finished(
      summary: FfiOcrDocumentSummary(
        jobId: jobId,
        docId: docId,
        totalPages: total,
        processedPages: total,
        skippedPages: 0,
        failedPages: 0,
        cancelled: false,
        totalChars: total * 36,
        meanConfidence: 0.94,
        indexedPageCount: total,
        totalElapsedMs: 20.0,
      ),
    );
  }

  int batchStreamCalls = 0;
  List<String> lastBatchDocIds = <String>[];

  int _totalIndexed() => _indexedLines.values.fold<int>(
        0,
        (int acc, List<String> pages) => acc + pages.length,
      );

  @override
  Stream<FfiBatchOcrStreamEvent> streamBatchOcrLibraryDocuments({
    required String jobId,
    required String workspaceDir,
    required String modelsDir,
    required List<String> docIds,
    List<String> languages = const <String>['en'],
    int dpi = 150,
    bool skipPagesWithEmbeddedText = true,
    FfiDeviceTier? tier,
  }) async* {
    batchStreamCalls += 1;
    lastBatchDocIds = List<String>.from(docIds);
    yield FfiBatchOcrStreamEvent.started(
      jobId: jobId,
      totalDocs: docIds.length,
      engineId: 'paddle_ort_v1',
    );
    if (hangOcrUntilCancel) {
      while (!_cancelledJobs.contains(jobId)) {
        await Future<void>.delayed(const Duration(milliseconds: 15));
      }
      yield FfiBatchOcrStreamEvent.finished(
        summary: FfiBatchOcrSummary(
          jobId: jobId,
          totalDocs: docIds.length,
          completedDocs: 0,
          succeededDocs: 0,
          failedDocs: 0,
          cancelled: true,
          indexedPageCount: _totalIndexed(),
          totalElapsedMs: 20.0,
        ),
      );
      return;
    }

    int completed = 0;
    for (final String did in docIds) {
      final FfiLibraryDocument doc = _docs.firstWhere((FfiLibraryDocument d) => d.id == did);
      completed += 1;
      _indexedLines[did] = List<String>.generate(
        doc.pageCount,
        (int i) => 'Batch OCR page ${i + 1} content for ${doc.title}',
      );
      yield FfiBatchOcrStreamEvent.docCompleted(
        jobId: jobId,
        completed: completed,
        totalDocs: docIds.length,
        docId: did,
        docTitle: doc.title,
        succeeded: true,
        processedPages: doc.pageCount,
        skippedPages: 0,
        failedPages: 0,
        indexedPageCount: _totalIndexed(),
      );
    }
    yield FfiBatchOcrStreamEvent.finished(
      summary: FfiBatchOcrSummary(
        jobId: jobId,
        totalDocs: docIds.length,
        completedDocs: completed,
        succeededDocs: completed,
        failedDocs: 0,
        cancelled: false,
        indexedPageCount: _totalIndexed(),
        totalElapsedMs: 32.0,
      ),
    );
  }

  @override
  Future<FfiSearchablePdfExportResult> exportSearchablePdf({
    required String srcPath,
    required String dstPath,
    required String modelsDir,
    List<String> languages = const <String>['en'],
    int dpi = 150,
    List<int>? pageIndices,
    FfiDeviceTier? tier,
    bool preserveOriginalScan = false,
  }) async {
    lastSearchableDstPath = dstPath;
    return FfiSearchablePdfExportResult(
      outputPath: dstPath,
      pageCount: simulatedImportPageCount,
      ocrPagesApplied: simulatedImportPageCount,
      outputBytes: BigInt.from(4096),
      engineId: 'paddle_ort_v1',
      elapsedMs: 18.0,
    );
  }

  @override
  Future<FfiPdfMergeResult> mergePdfDocumentsFfi({
    required List<String> srcPaths,
    required String dstPath,
    FfiDeviceTier? tier,
  }) async {
    lastMergeSrcPaths = srcPaths;
    lastMergeDstPath = dstPath;
    return FfiPdfMergeResult(
      outputPath: dstPath,
      pageCount: srcPaths.length * simulatedImportPageCount,
      inputCount: srcPaths.length,
      outputBytes: BigInt.from(8192),
    );
  }

  @override
  Future<FfiPdfSplitResult> splitPdfDocumentFfi({
    required String srcPath,
    required String dstDir,
    required String fileStem,
    required int pagesPerChunk,
    FfiDeviceTier? tier,
  }) async {
    lastSplitCall = (dstDir, fileStem, pagesPerChunk);
    return FfiPdfSplitResult(
      outputDir: dstDir,
      totalParts: 2,
      parts: <FfiPdfSplitChunk>[
        FfiPdfSplitChunk(
          partIndex: 1,
          outputPath: '$dstDir/${fileStem}_part_001.pdf',
          pageCount: pagesPerChunk,
          outputBytes: BigInt.from(2048),
        ),
        FfiPdfSplitChunk(
          partIndex: 2,
          outputPath: '$dstDir/${fileStem}_part_002.pdf',
          pageCount: 1,
          outputBytes: BigInt.from(1024),
        ),
      ],
    );
  }
}

void main() {
  testWidgets(
      'LibraryScreen imports, tags, filters, searches FTS5, and deletes across desktop dark & compact viewports',
      (WidgetTester tester) async {
    final Directory tempDir =
        Directory.systemTemp.createTempSync('docintel_library_ui_test_');
    addTearDown(() {
      if (tempDir.existsSync()) {
        tempDir.deleteSync(recursive: true);
      }
    });

    final File samplePdf =
        File('${tempDir.path}${Platform.pathSeparator}ledger.pdf');
    samplePdf.writeAsBytesSync(List<int>.filled(128, 0x25));

    final _FakeLibraryFfiService fakeFfi = _FakeLibraryFfiService();
    final _TestFileSelectorBackend pickerBackend =
        _TestFileSelectorBackend(samplePdf.path, 'ledger.pdf');

    // Desktop Dark viewport (1280x800)
    tester.view.physicalSize = const Size(1280, 800);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);

    await tester.pumpWidget(
      ProviderScope(
        overrides: [
          docIntelFfiProvider.overrideWithValue(fakeFfi),
          fileSelectorBackendProvider.overrideWithValue(pickerBackend),
          libraryWorkspaceDirOverrideProvider.overrideWithValue(tempDir.path),
        ],
        child: MaterialApp(
          theme: AppTheme.light(),
          darkTheme: AppTheme.dark(),
          themeMode: ThemeMode.dark,
          home: const Scaffold(body: LibraryScreen()),
        ),
      ),
    );
    await tester.pumpAndSettle();

    // 1. Import via Select Local Document -> appears once in Workspace Documents (no duplicate card)
    await tester.tap(find.byKey(const Key('library-select-document-button')));
    await tester.pumpAndSettle();

    expect(find.byKey(const Key('library-doc-card-doc-lib-1')), findsOneWidget);
    expect(find.byKey(const Key('library-selected-files-card')), findsNothing);
    expect(find.text('1 docs · 2 / 2 indexed'), findsOneWidget);

    // 2. Edit tags interactively
    final Finder editTagsBtn = find.byKey(const Key('edit-tags-doc-lib-1'));
    await tester.ensureVisible(editTagsBtn);
    await tester.tap(editTagsBtn);
    await tester.pumpAndSettle();

    await tester.enterText(
      find.byKey(const Key('edit-tags-input-doc-lib-1')),
      'Finance, Audited',
    );
    await tester.tap(find.byKey(const Key('save-tags-doc-lib-1')));
    await tester.pumpAndSettle();

    expect(find.byKey(const Key('library-tag-chip-Finance')), findsOneWidget);
    expect(find.byKey(const Key('library-tag-chip-Audited')), findsOneWidget);

    // 3. Filter by tag chip
    await tester.tap(find.byKey(const Key('library-tag-chip-Audited')));
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('library-doc-card-doc-lib-1')), findsOneWidget);

    // 4. Local FTS5 search query & clear
    await tester.enterText(
      find.byKey(const Key('library-search-input')),
      'procurement',
    );
    await tester.tap(find.byKey(const Key('library-search-submit-button')));
    await tester.pumpAndSettle();

    expect(find.byKey(const Key('library-search-hits-card')), findsOneWidget);
    expect(find.text('ledger.pdf — Page 1'), findsOneWidget);

    await tester.tap(find.byKey(const Key('library-clear-search-button')));
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('library-search-hits-card')), findsNothing);

    // 5. Switch to compact mobile viewport (390x844 light) verifying zero overflow + Delete confirmation
    tester.view.physicalSize = const Size(390, 844);
    await tester.pumpAndSettle();

    final Finder deleteBtn = find.byKey(const Key('delete-doc-doc-lib-1'));
    await tester.ensureVisible(deleteBtn);
    await tester.tap(deleteBtn);
    await tester.pumpAndSettle();

    expect(find.byKey(const Key('delete-confirm-dialog-doc-lib-1')), findsOneWidget);
    await tester.tap(find.byKey(const Key('cancel-delete-doc-doc-lib-1')));
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('library-doc-card-doc-lib-1')), findsOneWidget);

    await tester.tap(deleteBtn);
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const Key('confirm-delete-doc-doc-lib-1')));
    await tester.pumpAndSettle();

    expect(find.byKey(const Key('library-doc-card-doc-lib-1')), findsNothing);
    expect(find.text('0 docs · 0 indexed pages'), findsOneWidget);
  });

  testWidgets(
      'LibraryScreen shows X / N pending OCR badge, runs streaming OCR with cancel, and exports Searchable PDF (v2-2.2.1)',
      (WidgetTester tester) async {
    final Directory tempDir =
        Directory.systemTemp.createTempSync('docintel_library_ocr_ui_test_');
    addTearDown(() {
      if (tempDir.existsSync()) {
        tempDir.deleteSync(recursive: true);
      }
    });
    final File scannedPdf =
        File('${tempDir.path}${Platform.pathSeparator}scanned_351.pdf');
    scannedPdf.writeAsBytesSync(List<int>.filled(128, 0x25));

    final String searchableOut =
        '${tempDir.path}${Platform.pathSeparator}scanned_searchable.pdf';
    final _FakeLibraryFfiService fakeFfi = _FakeLibraryFfiService()
      ..simulatedImportPageCount = 351
      ..simulatedInitialIndexedPages = 1;
    final _TestFileSelectorBackend pickerBackend = _TestFileSelectorBackend(
      scannedPdf.path,
      'scanned_351.pdf',
      savePath: searchableOut,
    );

    tester.view.physicalSize = const Size(1280, 800);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);

    await tester.pumpWidget(
      ProviderScope(
        overrides: [
          docIntelFfiProvider.overrideWithValue(fakeFfi),
          fileSelectorBackendProvider.overrideWithValue(pickerBackend),
          libraryWorkspaceDirOverrideProvider.overrideWithValue(tempDir.path),
          modelsDirOverrideProvider.overrideWithValue(tempDir.path),
        ],
        child: MaterialApp(
          theme: AppTheme.light(),
          darkTheme: AppTheme.dark(),
          themeMode: ThemeMode.dark,
          home: const Scaffold(body: LibraryScreen()),
        ),
      ),
    );
    await tester.pumpAndSettle();

    await tester.tap(find.byKey(const Key('library-select-document-button')));
    await tester.pumpAndSettle();

    // 1. Accurate pending OCR badge: 1 / 351 indexed · 350 pending OCR.
    expect(
      find.text('1 docs · 1 / 351 indexed · 350 pending OCR'),
      findsOneWidget,
    );

    // 2. Cooperative cancellation during streaming OCR job.
    fakeFfi.hangOcrUntilCancel = true;
    final Finder runOcrBtn = find.byKey(const Key('run-ocr-doc-lib-1'));
    await tester.ensureVisible(runOcrBtn);
    await tester.tap(runOcrBtn);
    await tester.pump(const Duration(milliseconds: 50));

    expect(find.byKey(const Key('library-ocr-progress-card')), findsOneWidget);
    expect(find.byKey(const Key('library-ocr-cancel-button')), findsOneWidget);

    await tester.ensureVisible(find.byKey(const Key('library-ocr-cancel-button')));
    await tester.tap(find.byKey(const Key('library-ocr-cancel-button')));
    await tester.pumpAndSettle();

    expect(fakeFfi.lastCancelledJobId, isNotNull);
    expect(find.byKey(const Key('library-ocr-progress-card')), findsNothing);

    // 3. Complete full streaming OCR across all 351 pages -> 351 / 351 indexed!
    fakeFfi.hangOcrUntilCancel = false;
    final LibraryState beforeStep3 = ProviderScope.containerOf(
      tester.element(find.byType(LibraryScreen)),
    ).read(libraryControllerProvider);
    expect(
      beforeStep3.activeOcrJobId,
      isNull,
      reason: 'beforeStep3 activeOcrJobId=${beforeStep3.activeOcrJobId} isBusy=${beforeStep3.isBusy} err=${beforeStep3.errorMessage}',
    );
    await tester.ensureVisible(runOcrBtn);
    await tester.pumpAndSettle();
    await tester.tap(runOcrBtn, warnIfMissed: true);
    await tester.pump(const Duration(milliseconds: 50));
    await tester.pumpAndSettle();
    final LibraryState afterStep3 = ProviderScope.containerOf(
      tester.element(find.byType(LibraryScreen)),
    ).read(libraryControllerProvider);
    expect(
      fakeFfi.streamCalls,
      2,
      reason: 'afterStep3 activeJob=${afterStep3.activeOcrJobId} isBusy=${afterStep3.isBusy} err=${afterStep3.errorMessage} status=${afterStep3.statusMessage}',
    );

    await tester.ensureVisible(find.byKey(const Key('library-index-summary-chip')));
    await tester.pumpAndSettle();
    final Chip summaryChip = tester.widget<Chip>(
      find.byKey(const Key('library-index-summary-chip')),
    );
    expect((summaryChip.label as Text).data, '1 docs · 351 / 351 indexed');

    // 4. Searchable PDF export from Library card picks destination path cleanly.
    final Finder exportSearchableBtn =
        find.byKey(const Key('export-searchable-doc-lib-1'));
    await tester.ensureVisible(exportSearchableBtn);
    await tester.tap(exportSearchableBtn);
    await tester.pumpAndSettle();

    expect(fakeFfi.lastSearchableDstPath, searchableOut);
    expect(tester.takeException(), isNull);
  });

  testWidgets(
      'LibraryScreen merges multiple PDFs and splits a PDF via offline FFI dialogs (v2-4.2.1)',
      (WidgetTester tester) async {
    final Directory tempDir =
        Directory.systemTemp.createTempSync('docintel_library_merge_split_');
    addTearDown(() {
      if (tempDir.existsSync()) {
        tempDir.deleteSync(recursive: true);
      }
    });
    final File pdfOne = File('${tempDir.path}${Platform.pathSeparator}part_a.pdf')
      ..writeAsBytesSync(<int>[0x25, 0x50, 0x44, 0x46]);
    final File pdfTwo = File('${tempDir.path}${Platform.pathSeparator}part_b.pdf')
      ..writeAsBytesSync(<int>[0x25, 0x50, 0x44, 0x46]);
    final String mergeOut =
        '${tempDir.path}${Platform.pathSeparator}merged_documents.pdf';
    File(mergeOut).writeAsBytesSync(<int>[0x25, 0x50, 0x44, 0x46]);

    final _FakeLibraryFfiService fakeFfi = _FakeLibraryFfiService()
      ..simulatedImportPageCount = 3
      ..simulatedInitialIndexedPages = 3;

    tester.view.physicalSize = const Size(1280, 800);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.reset);

    await tester.pumpWidget(
      ProviderScope(
        key: const ValueKey<String>('library-merge-split-scope'),
        overrides: [
          docIntelFfiProvider.overrideWithValue(fakeFfi),
          fileSelectorBackendProvider.overrideWithValue(
            _TestFileSelectorBackend(
              pdfOne.path,
              'part_a.pdf',
              savePath: mergeOut,
              extraFiles: <XFile>[XFile(pdfTwo.path, name: 'part_b.pdf')],
            ),
          ),
          libraryWorkspaceDirOverrideProvider.overrideWithValue(tempDir.path),
          modelsDirOverrideProvider.overrideWithValue('${tempDir.path}/models'),
        ],
        child: const MaterialApp(home: Scaffold(body: LibraryScreen())),
      ),
    );
    await tester.pumpAndSettle();

    // Import 2 PDFs.
    await tester.tap(find.byKey(const Key('library-select-document-button')));
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('library-doc-card-doc-lib-1')), findsOneWidget);
    expect(find.byKey(const Key('library-doc-card-doc-lib-2')), findsOneWidget);

    // Trigger Merge PDFs dialog & confirm merge.
    await tester.tap(find.byKey(const Key('library-merge-pdfs-button')));
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('library-merge-dialog')), findsOneWidget);
    await tester.tap(find.byKey(const Key('confirm-merge-pdfs-button')));
    await tester.pumpAndSettle();

    expect(fakeFfi.lastMergeDstPath, mergeOut);
    expect(fakeFfi.lastMergeSrcPaths?.length, 2);
    expect(find.byKey(const Key('library-doc-card-doc-lib-3')), findsOneWidget);

    // Trigger Split PDF dialog on first document.
    final Finder splitBtn = find.byKey(const Key('split-pdf-doc-lib-1'));
    await tester.ensureVisible(splitBtn);
    await tester.tap(splitBtn);
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('library-split-dialog')), findsOneWidget);
    await tester.enterText(find.byKey(const Key('split-chunk-input')), '1');
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const Key('confirm-split-pdf-button')));
    await tester.pumpAndSettle();

    expect(fakeFfi.lastSplitCall?.$3, 1);
    expect(tester.takeException(), isNull);
  });

  testWidgets(
      'LibraryScreen renders responsive 1/2/3-column grid, cover thumbnails, and tabular numerals across breakpoints (v2-5.2.1)',
      (WidgetTester tester) async {
    final Directory tempDir =
        Directory.systemTemp.createTempSync('docintel_lib_grid_v252_');
    addTearDown(() {
      if (tempDir.existsSync()) {
        tempDir.deleteSync(recursive: true);
      }
    });

    final String sep = Platform.pathSeparator;
    final String pathA = '${tempDir.path}${sep}alpha.pdf';
    final String pathB = '${tempDir.path}${sep}beta.pdf';
    final String pathC = '${tempDir.path}${sep}gamma.pdf';
    for (final String p in <String>[pathA, pathB, pathC]) {
      File(p).writeAsBytesSync(<int>[0x25, 0x50, 0x44, 0x46]);
    }

    Future<ui.Image> syncCoverDecoder(
      Uint8List rgbaBytes,
      int width,
      int height,
    ) async {
      final ui.PictureRecorder recorder = ui.PictureRecorder();
      final Canvas canvas = Canvas(recorder);
      canvas.drawRect(
        Rect.fromLTWH(0, 0, width.toDouble(), height.toDouble()),
        Paint()..color = const Color(0xFFE2E8F0),
      );
      final ui.Picture picture = recorder.endRecording();
      final ui.Image image = picture.toImageSync(width, height);
      picture.dispose();
      return image;
    }

    final _FakeLibraryFfiService fakeFfi = _FakeLibraryFfiService();
    tester.view.physicalSize = const Size(1280, 800);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.reset);

    await tester.pumpWidget(
      ProviderScope(
        key: const ValueKey<String>('library-responsive-grid-scope'),
        overrides: [
          docIntelFfiProvider.overrideWithValue(fakeFfi),
          rgbaImageDecoderProvider.overrideWithValue(syncCoverDecoder),
          fileSelectorBackendProvider.overrideWithValue(
            _TestFileSelectorBackend(
              pathA,
              'alpha.pdf',
              extraFiles: <XFile>[
                XFile(pathB, name: 'beta.pdf'),
                XFile(pathC, name: 'gamma.pdf'),
              ],
            ),
          ),
          libraryWorkspaceDirOverrideProvider.overrideWithValue(tempDir.path),
          modelsDirOverrideProvider.overrideWithValue('${tempDir.path}${sep}models'),
        ],
        child: const MaterialApp(home: Scaffold(body: LibraryScreen())),
      ),
    );
    await tester.pumpAndSettle();

    await tester.tap(find.byKey(const Key('library-select-document-button')));
    await tester.pumpAndSettle();

    // Expanded desktop (>=1024px) -> 3 columns + decoded RawImage cover thumbnails + tabular numerals.
    expect(find.byKey(const Key('library-doc-grid-cols-3')), findsOneWidget);
    expect(find.byKey(const Key('library-doc-thumb-doc-lib-1')), findsOneWidget);
    expect(find.byKey(const Key('library-doc-thumb-doc-lib-2')), findsOneWidget);
    expect(find.byKey(const Key('library-doc-thumb-doc-lib-3')), findsOneWidget);

    final Text indexedSummaryText = tester.widget<Text>(
      find.text('3 docs · 6 / 6 indexed'),
    );
    expect(
      indexedSummaryText.style?.fontFeatures,
      contains(const ui.FontFeature.tabularFigures()),
    );
    expect(tester.takeException(), isNull);

    // Medium tablet viewport (800x800) -> 2 columns.
    tester.view.physicalSize = const Size(800, 800);
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('library-doc-grid-cols-2')), findsOneWidget);
    expect(tester.takeException(), isNull);

    // Compact mobile viewport (420x800) -> 1 column.
    tester.view.physicalSize = const Size(420, 800);
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('library-doc-grid-cols-1')), findsOneWidget);
    expect(tester.takeException(), isNull);
  });

  testWidgets(
      'LibraryScreen Batch OCR Queue selects pending docs, updates workspace FTS5 index, and supports cancel & dismiss (v1.1-2.2.1)',
      (WidgetTester tester) async {
    final Directory tempDir =
        Directory.systemTemp.createTempSync('docintel_lib_batch_ocr_');
    addTearDown(() {
      if (tempDir.existsSync()) {
        tempDir.deleteSync(recursive: true);
      }
    });

    final String sep = Platform.pathSeparator;
    final String pathA = '${tempDir.path}${sep}invoice_one.pdf';
    final String pathB = '${tempDir.path}${sep}invoice_two.pdf';
    File(pathA).writeAsBytesSync(<int>[0x25, 0x50, 0x44, 0x46]);
    File(pathB).writeAsBytesSync(<int>[0x25, 0x50, 0x44, 0x46]);

    final _FakeLibraryFfiService fakeFfi = _FakeLibraryFfiService();
    tester.view.physicalSize = const Size(1280, 840);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.reset);

    await tester.pumpWidget(
      ProviderScope(
        key: const ValueKey<String>('library-batch-ocr-scope'),
        overrides: [
          docIntelFfiProvider.overrideWithValue(fakeFfi),
          fileSelectorBackendProvider.overrideWithValue(
            _TestFileSelectorBackend(
              pathA,
              'invoice_one.pdf',
              extraFiles: <XFile>[
                XFile(pathB, name: 'invoice_two.pdf'),
              ],
            ),
          ),
          libraryWorkspaceDirOverrideProvider.overrideWithValue(tempDir.path),
          modelsDirOverrideProvider.overrideWithValue('${tempDir.path}${sep}models'),
        ],
        child: const MaterialApp(home: Scaffold(body: LibraryScreen())),
      ),
    );
    await tester.pumpAndSettle();

    // Button disabled with empty library; enabled after importing 2 documents.
    expect(
      tester.widget<OutlinedButton>(
        find.byKey(const Key('library-batch-ocr-button')),
      ).onPressed,
      isNull,
    );

    await tester.tap(find.byKey(const Key('library-select-document-button')));
    await tester.pumpAndSettle();

    await tester.tap(find.byKey(const Key('library-batch-ocr-button')));
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('library-batch-ocr-dialog')), findsOneWidget);
    expect(find.text('Start Batch OCR (2)'), findsOneWidget);

    await tester.tap(find.byKey(const Key('confirm-batch-ocr-button')));
    await tester.pumpAndSettle();

    expect(fakeFfi.batchStreamCalls, 1);
    expect(fakeFfi.lastBatchDocIds, equals(<String>['doc-lib-1', 'doc-lib-2']));
    expect(find.byKey(const Key('library-batch-ocr-queue-card')), findsOneWidget);
    expect(find.textContaining('Batch OCR Queue summary (2/2 docs)'), findsOneWidget);
    expect(find.byKey(const Key('batch-ocr-item-doc-lib-1')), findsOneWidget);
    expect(find.byKey(const Key('batch-ocr-item-doc-lib-2')), findsOneWidget);

    // Dismiss finished queue summary cleanly.
    await tester.tap(find.byKey(const Key('library-batch-ocr-dismiss-button')));
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('library-batch-ocr-queue-card')), findsNothing);

    // Verify cooperative cancellation path on a hanging batch stream.
    fakeFfi.hangOcrUntilCancel = true;
    await tester.tap(find.byKey(const Key('library-batch-ocr-button')));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const Key('batch-ocr-select-all-btn')));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const Key('confirm-batch-ocr-button')));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 20));

    expect(find.byKey(const Key('library-batch-ocr-cancel-button')), findsOneWidget);
    await tester.tap(find.byKey(const Key('library-batch-ocr-cancel-button')));
    await tester.pumpAndSettle();

    expect(fakeFfi.lastCancelledJobId, isNotNull);
    expect(find.textContaining('Batch OCR cancelled'), findsOneWidget);
    expect(tester.takeException(), isNull);
  });

  testWidgets(
      'LibraryScreen shows 3-step Zero-Egress Quickstart, scales cover DPI by devicePixelRatio, renders poster status pills & multi-select bar (v1.1-3.1.1)',
      (WidgetTester tester) async {
    final Directory tempDir =
        Directory.systemTemp.createTempSync('docintel_lib_poster_v1131_');
    addTearDown(() {
      if (tempDir.existsSync()) {
        tempDir.deleteSync(recursive: true);
      }
    });

    final String sep = Platform.pathSeparator;
    final String pathA = '${tempDir.path}${sep}poster_a.pdf';
    final String pathB = '${tempDir.path}${sep}poster_b.pdf';
    final String exportAnchor = '${tempDir.path}${sep}batch_out${sep}anchor.md';
    File(pathA).writeAsBytesSync(<int>[0x25, 0x50, 0x44, 0x46]);
    File(pathB).writeAsBytesSync(<int>[0x25, 0x50, 0x44, 0x46]);

    Future<ui.Image> syncCoverDecoder(
      Uint8List rgbaBytes,
      int width,
      int height,
    ) async {
      final ui.PictureRecorder recorder = ui.PictureRecorder();
      final Canvas canvas = Canvas(recorder);
      canvas.drawRect(
        Rect.fromLTWH(0, 0, width.toDouble(), height.toDouble()),
        Paint()..color = const Color(0xFFE2E8F0),
      );
      final ui.Picture picture = recorder.endRecording();
      final ui.Image image = picture.toImageSync(width, height);
      picture.dispose();
      return image;
    }

    final _FakeLibraryFfiService fakeFfi = _FakeLibraryFfiService();
    tester.view.physicalSize = const Size(2560, 1800);
    tester.view.devicePixelRatio = 2.0;
    addTearDown(tester.view.reset);

    await tester.pumpWidget(
      ProviderScope(
        key: const ValueKey<String>('library-poster-v1131-scope'),
        overrides: [
          docIntelFfiProvider.overrideWithValue(fakeFfi),
          rgbaImageDecoderProvider.overrideWithValue(syncCoverDecoder),
          fileSelectorBackendProvider.overrideWithValue(
            _TestFileSelectorBackend(
              pathA,
              'poster_a.pdf',
              savePath: exportAnchor,
              extraFiles: <XFile>[
                XFile(pathB, name: 'poster_b.pdf'),
              ],
            ),
          ),
          libraryWorkspaceDirOverrideProvider.overrideWithValue(tempDir.path),
          modelsDirOverrideProvider.overrideWithValue('${tempDir.path}${sep}models'),
        ],
        child: const MaterialApp(home: Scaffold(body: LibraryScreen())),
      ),
    );
    await tester.pumpAndSettle();

    // 1. Empty workspace renders 3-step Zero-Egress Quickstart card cleanly.
    expect(find.byKey(const Key('library-empty-quickstart-card')), findsOneWidget);
    expect(find.text('1. Import local PDF / scans'), findsOneWidget);
    expect(find.text('2. Pick offline OCR / AI tier or drop .onnx'), findsOneWidget);
    expect(
      find.text('3. Search, restore & reconstruct 100% offline'),
      findsOneWidget,
    );

    // 2. Import 2 PDFs -> high-DPI cover scaled by 2.0x (240 * 2 = 480) & poster pills visible.
    await tester.tap(find.byKey(const Key('library-quickstart-import-button')));
    await tester.pumpAndSettle();

    expect(find.byKey(const Key('library-empty-quickstart-card')), findsNothing);
    expect(fakeFfi.lastCoverMaxEdgePx, equals(480));
    expect(find.byKey(const Key('library-doc-status-pill-doc-lib-1')), findsOneWidget);
    expect(find.text('Indexed'), findsWidgets);

    // 3. Multi-select bar -> Select All -> Batch Export MD -> Batch Delete -> empty Quickstart restored.
    final Finder selectAllBtn =
        find.byKey(const Key('library-select-all-docs-button'));
    await tester.ensureVisible(selectAllBtn);
    await tester.tap(selectAllBtn);
    await tester.pumpAndSettle();

    expect(find.byKey(const Key('library-multiselect-bar')), findsOneWidget);
    expect(find.text('2 selected'), findsOneWidget);

    await tester.tap(find.byKey(const Key('library-multiselect-export-btn')));
    await tester.pumpAndSettle();
    expect(fakeFfi.exportedReconstructDstPaths, hasLength(2));

    await tester.tap(find.byKey(const Key('library-multiselect-delete-btn')));
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('library-batch-delete-dialog')), findsOneWidget);
    await tester.tap(find.byKey(const Key('confirm-batch-delete-button')));
    await tester.pumpAndSettle();

    expect(find.byKey(const Key('library-multiselect-bar')), findsNothing);
    expect(find.byKey(const Key('library-empty-quickstart-card')), findsOneWidget);

    // 4. Compact mobile viewport checks Quickstart renders cleanly without overflow.
    tester.view.devicePixelRatio = 1.0;
    tester.view.physicalSize = const Size(390, 844);
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('library-empty-quickstart-card')), findsOneWidget);
    expect(tester.takeException(), isNull);
  });

  testWidgets(
      'LibraryScreen surfaces OCR remediation card, toggles Offline Lock inline, activates Tesseract, and imports local bundle with instant status refresh (1.1.2)',
      (WidgetTester tester) async {
    final Directory tempDir =
        Directory.systemTemp.createTempSync('docintel_lib_remediate_');
    addTearDown(() {
      if (tempDir.existsSync()) {
        tempDir.deleteSync(recursive: true);
      }
    });
    final String sep = Platform.pathSeparator;
    final File manifestFile = File('${tempDir.path}${sep}manifest.json')
      ..writeAsStringSync('{}');

    final _FakeLibraryFfiService fakeFfi = _FakeLibraryFfiService()
      ..ocrEngineReady = false
      ..simulatedTesseractAvailable = true;

    tester.view.physicalSize = const Size(1280, 900);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.reset);

    await tester.pumpWidget(
      ProviderScope(
        key: const ValueKey<String>('library-remediate-112-scope'),
        overrides: [
          docIntelFfiProvider.overrideWithValue(fakeFfi),
          fileSelectorBackendProvider.overrideWithValue(
            _TestFileSelectorBackend(manifestFile.path, 'manifest.json'),
          ),
          libraryWorkspaceDirOverrideProvider.overrideWithValue(tempDir.path),
          modelsDirOverrideProvider.overrideWithValue('${tempDir.path}${sep}models'),
        ],
        child: const MaterialApp(home: Scaffold(body: LibraryScreen())),
      ),
    );
    await tester.pumpAndSettle();

    // 1. Tesseract fallback banner + remediation controls visible cleanly.
    expect(find.byKey(const Key('library-ocr-backend-chip')), findsOneWidget);
    expect(find.textContaining('OCR Ready · tesseract_cli_v1'), findsOneWidget);
    expect(find.byKey(const Key('library-ocr-remediation-card')), findsOneWidget);
    expect(find.byKey(const Key('library-remediate-offline-lock-switch')), findsOneWidget);

    // 2. Toggle Offline Lock inline cleanly.
    await tester.tap(find.byKey(const Key('library-remediate-offline-lock-switch')));
    await tester.pumpAndSettle();
    expect(find.textContaining('Off — signed starter pack downloads permitted'), findsOneWidget);

    // 3. One-click Use Detected Tesseract activates fallback cleanly.
    await tester.tap(find.byKey(const Key('library-remediate-use-tesseract-button')));
    await tester.pumpAndSettle();
    expect(find.textContaining('Local Tesseract CLI active'), findsOneWidget);

    // 4. One-click Import OCR Bundle installs bundle & refreshes Library OCR chip to paddle_ort_v1.
    await tester.tap(find.byKey(const Key('library-remediate-import-button')));
    await tester.pumpAndSettle();

    expect(find.textContaining('OCR Ready · paddle_ort_v1'), findsOneWidget);
    expect(find.byKey(const Key('library-ocr-remediation-card')), findsNothing);
    expect(tester.takeException(), isNull);
  });
}
