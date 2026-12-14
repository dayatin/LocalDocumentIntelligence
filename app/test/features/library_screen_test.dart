import 'dart:io';

import 'package:docintel_app/core/ffi/docintel_ffi_service.dart';
import 'package:docintel_app/core/platform/file_picker_service.dart';
import 'package:docintel_app/core/theme/app_theme.dart';
import 'package:docintel_app/features/library/library_controller.dart';
import 'package:docintel_app/features/library/library_screen.dart';
import 'package:file_selector/file_selector.dart';
import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart';

class _TestFileSelectorBackend implements FileSelectorBackend {
  _TestFileSelectorBackend(this.pickedPath, this.pickedName);

  final String pickedPath;
  final String pickedName;

  @override
  Future<FileSaveLocation?> getSaveLocation({
    required List<XTypeGroup> acceptedTypeGroups,
    required String suggestedName,
  }) async =>
      null;

  @override
  Future<List<XFile>> openFiles({
    required List<XTypeGroup> acceptedTypeGroups,
  }) async {
    return <XFile>[XFile(pickedPath, name: pickedName)];
  }
}

class _FakeLibraryFfiService extends DocIntelFfiService {
  final List<FfiLibraryDocument> _docs = <FfiLibraryDocument>[];
  final Map<String, List<String>> _indexedLines = <String, List<String>>{};

  @override
  Future<void> ensureInitialized({ExternalLibrary? externalLibrary}) async {}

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
      pageCount: 2,
      mimeType: 'application/pdf',
      createdAt: PlatformInt64Util.from(1700000000),
      updatedAt: PlatformInt64Util.from(1700000100),
      tags: List<String>.from(tags),
    );
    _docs.add(doc);
    _indexedLines[doc.id] = <String>[
      'Offline procurement ledger payment terms Net 30',
      'Total amount due 2640.00 USD verified',
    ];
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
    expect(find.text('1 docs · 2 indexed pages'), findsOneWidget);

    // 2. Edit tags interactively
    await tester.tap(find.byKey(const Key('edit-tags-doc-lib-1')));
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
}
