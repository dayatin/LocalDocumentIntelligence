import 'dart:typed_data';
import 'dart:ui' as ui;

import 'package:docintel_app/app.dart';
import 'package:docintel_app/core/ffi/docintel_ffi_service.dart';
import 'package:docintel_app/core/platform/file_picker_service.dart';
import 'package:docintel_app/features/viewer/document_viewer_controller.dart';
import 'package:docintel_app/features/viewer/document_viewer_screen.dart';
import 'package:docintel_app/features/viewer/rgba_image_decoder.dart';
import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';

Future<ui.Image> _testSyncImageDecoder(
  Uint8List rgbaBytes,
  int width,
  int height,
) async {
  final ui.PictureRecorder recorder = ui.PictureRecorder();
  final Canvas canvas = Canvas(recorder);
  canvas.drawRect(
    Rect.fromLTWH(0, 0, width.toDouble(), height.toDouble()),
    Paint()..color = const Color(0xFFE0E6F8),
  );
  final ui.Picture picture = recorder.endRecording();
  final ui.Image image = picture.toImageSync(width, height);
  picture.dispose();
  return image;
}

class _TestPdfViewerBackend implements PdfViewerBackend {
  final List<int> renderedDpis = <int>[];
  String? lastClosedDocId;
  int _nextAnnotNum = 1;
  final List<FfiPdfAnnotation> _storedAnnots = <FfiPdfAnnotation>[];
  final List<FfiPdfPageSizePt> _pageSizes = <FfiPdfPageSizePt>[
    const FfiPdfPageSizePt(widthPt: 595.0, heightPt: 842.0),
    const FfiPdfPageSizePt(widthPt: 595.0, heightPt: 842.0),
    const FfiPdfPageSizePt(widthPt: 595.0, heightPt: 842.0),
  ];
  FfiPdfMetadata _metadata = const FfiPdfMetadata(
    title: 'Viewer Handbook',
    author: 'DocIntel QA',
  );
  FfiPdfExportOptions? lastExportOptions;
  String? lastExportStem;
  (int, int, String)? lastExtractCall;

  @override
  Future<FfiOpenedPdfDocument> openDocument(String path) async {
    return FfiOpenedPdfDocument(
      docId: 'test-doc-1',
      pageCount: _pageSizes.length,
      pageSizesPt: List<FfiPdfPageSizePt>.from(_pageSizes),
      metadata: _metadata,
      bookmarks: const <FfiPdfBookmark>[
        FfiPdfBookmark(title: 'Chapter 1', pageIndex: 0, depth: 0),
        FfiPdfBookmark(title: 'Section 3.1', pageIndex: 2, depth: 1),
      ],
    );
  }

  @override
  Future<bool> closeDocument(String docId) async {
    lastClosedDocId = docId;
    return true;
  }

  @override
  Future<FfiRenderedPdfBitmap> renderPreview({
    required String docId,
    required int pageIndex,
    required int dpi,
    int? maxWidthPx,
    int? maxHeightPx,
  }) async {
    return FfiRenderedPdfBitmap(
      width: 4,
      height: 4,
      rgbaBytes: Uint8List.fromList(List<int>.filled(4 * 4 * 4, 220)),
    );
  }

  @override
  Future<FfiViewportTileBatch> renderViewportTiles({
    required String docId,
    required int pageIndex,
    required int dpi,
    int tileSizePx = 512,
  }) async {
    renderedDpis.add(dpi);
    return FfiViewportTileBatch(
      grid: FfiPdfGridInfo(
        cols: 1,
        rows: 1,
        fullWidthPx: 4,
        fullHeightPx: 4,
        tileSizePx: tileSizePx,
      ),
      tiles: <FfiRenderedPdfTile>[
        FfiRenderedPdfTile(
          col: 0,
          row: 0,
          x: 0,
          y: 0,
          width: 4,
          height: 4,
          cacheHit: false,
          rgbaBytes: Uint8List.fromList(List<int>.filled(4 * 4 * 4, 240)),
        ),
      ],
    );
  }

  @override
  Future<List<FfiPdfAnnotation>> listAnnotations({
    required String path,
    int? pageIndex,
  }) async {
    if (pageIndex == null) {
      return List<FfiPdfAnnotation>.from(_storedAnnots);
    }
    return _storedAnnots
        .where((FfiPdfAnnotation a) => a.pageIndex == pageIndex)
        .toList(growable: false);
  }

  @override
  Future<List<FfiPdfAnnotation>> addAnnotations({
    required String srcPath,
    required String dstPath,
    required List<FfiNewPdfAnnotation> annotations,
  }) async {
    for (final FfiNewPdfAnnotation req in annotations) {
      final int idx = _storedAnnots.length;
      _storedAnnots.add(
        FfiPdfAnnotation(
          id: 'test-annot-${_nextAnnotNum++}',
          pageIndex: req.pageIndex,
          annotIndex: idx,
          kind: req.kind,
          x0: req.x0,
          y0: req.y0,
          x1: req.x1,
          y1: req.y1,
          color: req.color,
          contents: req.contents,
          inkStrokes: req.inkStrokes,
        ),
      );
    }
    return List<FfiPdfAnnotation>.from(_storedAnnots);
  }

  @override
  Future<List<FfiPdfAnnotation>> deleteAnnotation({
    required String srcPath,
    required String dstPath,
    required int pageIndex,
    required String annotId,
  }) async {
    _storedAnnots.removeWhere(
      (FfiPdfAnnotation a) => a.pageIndex == pageIndex && a.id == annotId,
    );
    return List<FfiPdfAnnotation>.from(_storedAnnots);
  }

  @override
  Future<List<FfiExportedFile>> exportDocument({
    required String srcPath,
    required String dstPathOrDir,
    required String fileStem,
    required FfiPdfExportOptions options,
  }) async {
    lastExportOptions = options;
    lastExportStem = fileStem;
    return <FfiExportedFile>[
      FfiExportedFile(
        path: dstPathOrDir,
        format: options.format,
        pageIndex: null,
        byteLen: BigInt.from(4096),
        widthPx: null,
        heightPx: null,
      ),
    ];
  }

  @override
  Future<int> rotatePage({
    required String srcPath,
    required String dstPath,
    required int pageIndex,
    required int deltaDegrees,
  }) async {
    final FfiPdfPageSizePt cur = _pageSizes[pageIndex];
    if ((deltaDegrees ~/ 90).abs() % 2 == 1) {
      _pageSizes[pageIndex] =
          FfiPdfPageSizePt(widthPt: cur.heightPt, heightPt: cur.widthPt);
    }
    return _pageSizes.length;
  }

  @override
  Future<int> deletePage({
    required String srcPath,
    required String dstPath,
    required int pageIndex,
  }) async {
    _pageSizes.removeAt(pageIndex);
    return _pageSizes.length;
  }

  @override
  Future<int> reorderPages({
    required String srcPath,
    required String dstPath,
    required List<int> newOrder,
  }) async {
    final List<FfiPdfPageSizePt> reordered = <FfiPdfPageSizePt>[
      for (final int i in newOrder) _pageSizes[i],
    ];
    _pageSizes
      ..clear()
      ..addAll(reordered);
    return _pageSizes.length;
  }

  @override
  Future<int> extractPages({
    required String srcPath,
    required String dstPath,
    required int startPage,
    required int endPage,
  }) async {
    lastExtractCall = (startPage, endPage, dstPath);
    return (endPage - startPage) + 1;
  }

  @override
  Future<FfiPdfMetadata> updateMetadata({
    required String srcPath,
    required String dstPath,
    required FfiPdfMetadataPatch patch,
  }) async {
    String? applyPatch(String? prev, FfiMetadataFieldPatch directive) {
      return switch (directive) {
        FfiMetadataFieldPatch_Preserve() => prev,
        FfiMetadataFieldPatch_Set(:final field0) => field0,
        FfiMetadataFieldPatch_Clear() => null,
      };
    }

    _metadata = FfiPdfMetadata(
      title: applyPatch(_metadata.title, patch.title),
      author: applyPatch(_metadata.author, patch.author),
      subject: applyPatch(_metadata.subject, patch.subject),
      keywords: applyPatch(_metadata.keywords, patch.keywords),
    );
    return _metadata;
  }

  @override
  Future<FfiPdfMetadata> stripMetadata({
    required String srcPath,
    required String dstPath,
  }) async {
    _metadata = const FfiPdfMetadata();
    return _metadata;
  }
}

class _FakeFilePickerService extends FilePickerService {
  const _FakeFilePickerService(this.files)
      : super(const NativeFileSelectorBackend());
  final List<SelectedDocumentFile> files;

  @override
  Future<List<SelectedDocumentFile>> pickDocuments() async => files;
}

void main() {
  testWidgets(
      'DocumentViewerScreen navigates pages, jumps via bookmarks, zooms, and toggles panels without overflow',
      (WidgetTester tester) async {
    final _TestPdfViewerBackend backend = _TestPdfViewerBackend();
    tester.view.physicalSize = const Size(1280, 800);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.reset);

    await tester.pumpWidget(
      ProviderScope(
        overrides: [
          pdfViewerBackendProvider.overrideWithValue(backend),
          rgbaImageDecoderProvider.overrideWithValue(_testSyncImageDecoder),
        ],
        child: const MaterialApp(
          home: Scaffold(
            body: DocumentViewerScreen(
              filePath: 'C:/docs/handbook.pdf',
              displayName: 'handbook.pdf',
            ),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    expect(find.text('handbook.pdf'), findsOneWidget);
    expect(find.text('Viewer Handbook'), findsOneWidget);
    expect(find.text('Page 1 / 3'), findsOneWidget);
    expect(find.byKey(const Key('viewer-outline-panel')), findsOneWidget);
    expect(find.byKey(const Key('viewer-thumbnail-list')), findsOneWidget);
    expect(tester.takeException(), isNull);

    // Next page button
    await tester.tap(find.byKey(const Key('viewer-next-page-button')));
    await tester.pumpAndSettle();
    expect(find.text('Page 2 / 3'), findsOneWidget);

    // Bookmark tap jumps straight to page 3
    await tester.tap(find.byKey(const Key('viewer-bookmark-1')));
    await tester.pumpAndSettle();
    expect(find.text('Page 3 / 3'), findsOneWidget);

    // Thumbnail tap jumps back to page 1
    await tester.tap(find.byKey(const Key('viewer-thumb-0')));
    await tester.pumpAndSettle();
    expect(find.text('Page 1 / 3'), findsOneWidget);

    // Zoom in crosses 1.75x threshold -> triggers 300 DPI re-render
    await tester.tap(find.byKey(const Key('viewer-zoom-in-button')));
    await tester.tap(find.byKey(const Key('viewer-zoom-in-button')));
    await tester.tap(find.byKey(const Key('viewer-zoom-in-button')));
    await tester.pumpAndSettle();
    expect(find.text('175%'), findsOneWidget);
    expect(backend.renderedDpis, containsAll(<int>[150, 300]));

    // Reset zoom returns to 100%
    await tester.tap(find.byKey(const Key('viewer-zoom-reset-button')));
    await tester.pumpAndSettle();
    expect(find.text('100%'), findsOneWidget);

    // Toggle outline panel
    await tester.tap(find.byKey(const Key('viewer-toggle-outline-button')));
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('viewer-outline-panel')), findsNothing);
    expect(tester.takeException(), isNull);
  });

  testWidgets('DocumentViewerScreen renders cleanly on compact mobile viewport without overflow',
      (WidgetTester tester) async {
    final _TestPdfViewerBackend backend = _TestPdfViewerBackend();
    tester.view.physicalSize = const Size(390, 844);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.reset);

    await tester.pumpWidget(
      ProviderScope(
        overrides: [
          pdfViewerBackendProvider.overrideWithValue(backend),
          rgbaImageDecoderProvider.overrideWithValue(_testSyncImageDecoder),
        ],
        child: const MaterialApp(
          home: Scaffold(
            body: DocumentViewerScreen(
              filePath: 'C:/docs/mobile.pdf',
              displayName: 'mobile.pdf',
            ),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    expect(find.text('mobile.pdf'), findsOneWidget);
    expect(find.text('Page 1 / 3'), findsOneWidget);
    expect(tester.takeException(), isNull);
  });

  testWidgets('LibraryScreen Open Viewer button navigates into DocumentViewerScreen and back',
      (WidgetTester tester) async {
    final _TestPdfViewerBackend backend = _TestPdfViewerBackend();
    tester.view.physicalSize = const Size(1280, 800);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.reset);

    await tester.pumpWidget(
      ProviderScope(
        overrides: [
          pdfViewerBackendProvider.overrideWithValue(backend),
          rgbaImageDecoderProvider.overrideWithValue(_testSyncImageDecoder),
          filePickerServiceProvider.overrideWithValue(
            const _FakeFilePickerService(<SelectedDocumentFile>[
              SelectedDocumentFile(
                name: 'contract.pdf',
                path: 'C:/docs/contract.pdf',
                sizeBytes: 4096,
              ),
            ]),
          ),
        ],
        child: const DocIntelApp(),
      ),
    );
    await tester.pumpAndSettle();

    await tester.tap(find.byKey(const Key('library-select-document-button')));
    await tester.pumpAndSettle();

    await tester.tap(find.byKey(const Key('open-viewer-contract.pdf')));
    await tester.pumpAndSettle();

    expect(find.byKey(const Key('viewer-interactive-canvas')), findsOneWidget);
    expect(find.text('contract.pdf'), findsOneWidget);

    await tester.tap(find.byKey(const Key('viewer-back-button')));
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('library-select-document-button')), findsOneWidget);
    expect(tester.takeException(), isNull);
  });

  testWidgets('Annotations panel supports creating Highlight, Note, Ink and deleting cleanly',
      (WidgetTester tester) async {
    final _TestPdfViewerBackend backend = _TestPdfViewerBackend();
    tester.view.physicalSize = const Size(1280, 800);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.reset);

    await tester.pumpWidget(
      ProviderScope(
        overrides: [
          pdfViewerBackendProvider.overrideWithValue(backend),
          rgbaImageDecoderProvider.overrideWithValue(_testSyncImageDecoder),
        ],
        child: const MaterialApp(
          home: Scaffold(
            body: DocumentViewerScreen(
              filePath: 'C:/docs/annotated.pdf',
              displayName: 'annotated.pdf',
            ),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    // Open annotations panel
    await tester.tap(find.byKey(const Key('viewer-toggle-annotations-button')));
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('viewer-annotations-panel')), findsOneWidget);
    expect(find.text('Annotations (0)'), findsOneWidget);

    // Select Highlight tool and drag across paper to persist Highlight
    await tester.tap(find.byKey(const Key('viewer-tool-highlight')));
    await tester.pumpAndSettle();
    await tester.drag(
      find.byKey(const Key('viewer-annotation-gesture-layer')),
      const Offset(120, 60),
    );
    await tester.pumpAndSettle();
    expect(find.text('Annotations (1)'), findsOneWidget);
    expect(find.text('Highlight · p.1'), findsOneWidget);

    // Switch to Note tool, tap paper, enter comment & save
    await tester.tap(find.byKey(const Key('viewer-tool-note')));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const Key('viewer-annotation-gesture-layer')));
    await tester.pumpAndSettle();
    await tester.enterText(
      find.byKey(const Key('viewer-note-text-field')),
      'Verify invoice total',
    );
    await tester.tap(find.byKey(const Key('viewer-note-save-button')));
    await tester.pumpAndSettle();
    expect(find.text('Annotations (2)'), findsOneWidget);
    expect(find.text('Verify invoice total'), findsOneWidget);

    // Switch to Ink tool and drag freehand path
    await tester.tap(find.byKey(const Key('viewer-tool-ink')));
    await tester.pumpAndSettle();
    await tester.drag(
      find.byKey(const Key('viewer-annotation-gesture-layer')),
      const Offset(80, 40),
    );
    await tester.pumpAndSettle();
    expect(find.text('Annotations (3)'), findsOneWidget);
    expect(find.text('Ink · p.1'), findsOneWidget);

    // Delete first annotation and verify count drops & session reloaded cleanly
    await tester.tap(find.byKey(const Key('viewer-delete-annot-test-annot-1')));
    await tester.pumpAndSettle();
    expect(find.text('Annotations (2)'), findsOneWidget);
    expect(find.text('Highlight · p.1'), findsNothing);
    expect(tester.takeException(), isNull);
  });

  testWidgets('Annotations panel fits compact mobile layout without overflow',
      (WidgetTester tester) async {
    final _TestPdfViewerBackend backend = _TestPdfViewerBackend();
    tester.view.physicalSize = const Size(390, 844);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.reset);

    await tester.pumpWidget(
      ProviderScope(
        overrides: [
          pdfViewerBackendProvider.overrideWithValue(backend),
          rgbaImageDecoderProvider.overrideWithValue(_testSyncImageDecoder),
        ],
        child: const MaterialApp(
          home: Scaffold(
            body: DocumentViewerScreen(
              filePath: 'C:/docs/mobile_annot.pdf',
              displayName: 'mobile_annot.pdf',
            ),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    await tester.tap(find.byKey(const Key('viewer-toggle-annotations-button')));
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('viewer-annotations-panel')), findsOneWidget);
    expect(tester.takeException(), isNull);
  });

  testWidgets('DocumentViewerScreen Export dialog triggers FFI backend export cleanly',
      (WidgetTester tester) async {
    final _TestPdfViewerBackend backend = _TestPdfViewerBackend();
    tester.view.physicalSize = const Size(1280, 800);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.reset);

    await tester.pumpWidget(
      ProviderScope(
        overrides: [
          pdfViewerBackendProvider.overrideWithValue(backend),
          rgbaImageDecoderProvider.overrideWithValue(_testSyncImageDecoder),
        ],
        child: const MaterialApp(
          home: Scaffold(
            body: DocumentViewerScreen(
              filePath: 'C:/docs/export_sample.pdf',
              displayName: 'export_sample.pdf',
            ),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    await tester.tap(find.byKey(const Key('viewer-export-button')));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const Key('viewer-export-format-json')));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const Key('viewer-export-confirm-button')));
    await tester.pumpAndSettle();

    expect(backend.lastExportOptions?.format, FfiPdfExportFormat.json);
    expect(backend.lastExportStem, 'export_sample');
    expect(find.textContaining('Exported 1 file(s)'), findsOneWidget);
    expect(tester.takeException(), isNull);
  });

  testWidgets(
      'DocumentViewerScreen page ops (rotate, reorder, extract, delete) & metadata edit/strip reload cleanly',
      (WidgetTester tester) async {
    final _TestPdfViewerBackend backend = _TestPdfViewerBackend();
    tester.view.physicalSize = const Size(1280, 800);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.reset);

    await tester.pumpWidget(
      ProviderScope(
        overrides: [
          pdfViewerBackendProvider.overrideWithValue(backend),
          rgbaImageDecoderProvider.overrideWithValue(_testSyncImageDecoder),
        ],
        child: const MaterialApp(
          home: Scaffold(
            body: DocumentViewerScreen(
              filePath: 'C:/docs/editor_sample.pdf',
              displayName: 'editor_sample.pdf',
            ),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    // 1. Rotate page 0 -> swapped dimensions & reload
    await tester.tap(find.byKey(const Key('viewer-rotate-right-button')));
    await tester.pumpAndSettle();
    expect(backend._pageSizes[0].widthPt, 842.0);

    // 2. Move page 0 down -> swaps into page index 1
    await tester.tap(find.byKey(const Key('viewer-move-page-down-button')));
    await tester.pumpAndSettle();
    expect(find.text('Page 2 / 3'), findsOneWidget);
    expect(backend._pageSizes[1].widthPt, 842.0);

    // 3. Edit metadata via modal dialog & reload updated title/author
    await tester.tap(find.byKey(const Key('viewer-edit-metadata-button')));
    await tester.pumpAndSettle();
    await tester.enterText(
      find.byKey(const Key('viewer-meta-title-field')),
      'Updated Editor Title',
    );
    await tester.enterText(
      find.byKey(const Key('viewer-meta-author-field')),
      'Stage 7 Engineer',
    );
    await tester.tap(find.byKey(const Key('viewer-meta-save-button')));
    await tester.pumpAndSettle();
    expect(find.text('Title: Updated Editor Title'), findsOneWidget);
    expect(find.text('Author: Stage 7 Engineer'), findsOneWidget);

    // 4. Strip privacy metadata from Outline & Info panel
    await tester.tap(find.byKey(const Key('viewer-strip-metadata-button')));
    await tester.pumpAndSettle();
    expect(find.text('Title: Updated Editor Title'), findsNothing);

    // 5. Extract pages 1..=2
    await tester.tap(find.byKey(const Key('viewer-extract-pages-button')));
    await tester.pumpAndSettle();
    await tester.enterText(
      find.byKey(const Key('viewer-extract-start-field')),
      '1',
    );
    await tester.enterText(
      find.byKey(const Key('viewer-extract-end-field')),
      '2',
    );
    await tester.tap(find.byKey(const Key('viewer-extract-confirm-button')));
    await tester.pumpAndSettle();
    expect(backend.lastExtractCall?.$1, 0);
    expect(backend.lastExtractCall?.$2, 1);

    // 6. Delete current page -> 2 pages remain
    await tester.tap(find.byKey(const Key('viewer-delete-page-button')));
    await tester.pumpAndSettle();
    expect(find.text('Page 2 / 2'), findsOneWidget);
    expect(tester.takeException(), isNull);
  });
}
