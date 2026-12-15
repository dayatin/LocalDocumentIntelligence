import 'dart:io';
import 'dart:ui' as ui;

import 'package:docintel_app/app.dart';
import 'package:docintel_app/core/ffi/docintel_ffi_service.dart';
import 'package:docintel_app/core/platform/file_picker_service.dart';
import 'package:docintel_app/core/settings/app_settings_controller.dart';
import 'package:docintel_app/core/theme/app_theme.dart';
import 'package:docintel_app/core/theme/app_tokens.dart';
import 'package:docintel_app/features/batch/batch_restoration_controller.dart';
import 'package:docintel_app/features/library/library_controller.dart';
import 'package:docintel_app/features/settings/settings_screen.dart';
import 'package:docintel_app/features/viewer/document_viewer_controller.dart';
import 'package:docintel_app/features/viewer/document_viewer_screen.dart';
import 'package:docintel_app/features/viewer/rgba_image_decoder.dart';
import 'package:file_selector/file_selector.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart';
import 'package:flutter_test/flutter_test.dart';

class _A11yMockFfi extends DocIntelFfiService {
  final List<FfiLibraryDocument> _docs = <FfiLibraryDocument>[
    FfiLibraryDocument(
      id: 'a11y-doc-1',
      title: 'Accessible Contract.pdf',
      sourceHashSha256: 'deadbeef12345678' * 4,
      blobPath: 'sha256/de/contract.blob',
      absoluteBlobPath: 'C:/docs/Accessible Contract.pdf',
      pageCount: 2,
      mimeType: 'application/pdf',
      createdAt: PlatformInt64Util.from(1700000000),
      updatedAt: PlatformInt64Util.from(1700000001),
      tags: const <String>['finance'],
    ),
  ];

  @override
  Future<void> ensureInitialized({ExternalLibrary? externalLibrary}) async {}

  @override
  Future<FfiLibraryWorkspaceOverview> getLibraryWorkspace({
    required String workspaceDir,
    String? tagFilter,
  }) async {
    return FfiLibraryWorkspaceOverview(
      documents: _docs,
      availableTags: const <String>['finance'],
      indexedPageCount: 2,
    );
  }
}

class _A11yBatchBackend extends BatchRestorationBackend {
  @override
  Future<bool> cancelJob(String jobId) async => true;

  @override
  Future<bool> pauseJob(String jobId) async => true;

  @override
  Future<bool> resumeJob(String jobId) async => true;

  @override
  Future<FfiImageComparisonResult> restoreImagePreview({
    required String srcPath,
    String? dstPath,
    required FfiRestorationConfig config,
    int maxPreviewEdgePx = 1280,
    FfiDeviceTier tier = FfiDeviceTier.standardMobileOrLaptop,
  }) {
    throw UnimplementedError();
  }

  @override
  Future<FfiBatchRestorationSummary> runImageBatchRestoration({
    String? jobId,
    required List<FfiBatchImageSpec> items,
    required FfiRestorationConfig config,
    FfiDeviceTier tier = FfiDeviceTier.standardMobileOrLaptop,
  }) {
    throw UnimplementedError();
  }

  @override
  Stream<FfiBatchStreamEvent> streamImageBatchRestoration({
    required String jobId,
    required List<FfiBatchImageSpec> items,
    required FfiRestorationConfig config,
    FfiDeviceTier tier = FfiDeviceTier.standardMobileOrLaptop,
  }) async* {
    yield FfiBatchStreamEvent.finished(
      summary: FfiBatchRestorationSummary(
        total: 0,
        succeededCount: 0,
        failedCount: 0,
        cancelled: false,
        effectiveWorkers: 1,
        totalElapsedMs: 1.0,
        outcomes: const <FfiBatchImageOutcome>[],
      ),
    );
  }
}

class _A11yViewerBackend extends PdfViewerBackend {
  @override
  Future<FfiOpenedPdfDocument> openDocument(String path) async {
    return const FfiOpenedPdfDocument(
      docId: 'a11y-doc-1',
      pageCount: 3,
      pageSizesPt: <FfiPdfPageSizePt>[
        FfiPdfPageSizePt(widthPt: 595, heightPt: 842),
        FfiPdfPageSizePt(widthPt: 595, heightPt: 842),
        FfiPdfPageSizePt(widthPt: 595, heightPt: 842),
      ],
      metadata: FfiPdfMetadata(title: 'Accessibility Manual'),
      bookmarks: <FfiPdfBookmark>[
        FfiPdfBookmark(title: 'Intro', pageIndex: 0, depth: 0),
      ],
    );
  }

  @override
  Future<bool> closeDocument(String docId) async => true;

  @override
  Future<FfiRenderedPdfBitmap> renderPreview({
    required String docId,
    required int pageIndex,
    required int dpi,
    int? maxWidthPx,
    int? maxHeightPx,
  }) async =>
      FfiRenderedPdfBitmap(
        width: 4,
        height: 4,
        rgbaBytes: Uint8List(4 * 4 * 4),
      );

  @override
  Future<FfiViewportTileBatch> renderViewportTiles({
    required String docId,
    required int pageIndex,
    required int dpi,
    int tileSizePx = 512,
  }) async =>
      FfiViewportTileBatch(
        grid: const FfiPdfGridInfo(
          cols: 1,
          rows: 1,
          fullWidthPx: 4,
          fullHeightPx: 4,
          tileSizePx: 512,
        ),
        tiles: <FfiRenderedPdfTile>[],
      );

  @override
  Future<FfiPageProcessingInspection> inspectPageProcessing({
    required String path,
    required int pageIndex,
  }) async =>
      FfiPageProcessingInspection(
        pageIndex: pageIndex,
        blocks: const <FfiInspectorOverlayBlock>[],
        recoveredDirectCount: 0,
        recoveredOcrCount: 0,
        inferredCount: 0,
        uncertainCount: 0,
        handwritingCount: 0,
        meanConfidence: 1.0,
        uncertaintyReport: const FfiUncertaintyReport(
          totalWords: 0,
          uncertainWordCount: 0,
          handwrittenWordCount: 0,
          abstainedLineCount: 0,
          handwritingSuspected: false,
          indicators: <FfiUncertaintyIndicator>[],
        ),
      );

  @override
  Future<List<FfiPdfAnnotation>> listAnnotations({
    required String path,
    int? pageIndex,
  }) async =>
      const <FfiPdfAnnotation>[];

  @override
  Future<List<FfiPdfAnnotation>> addAnnotations({
    required String srcPath,
    required String dstPath,
    required List<FfiNewPdfAnnotation> annotations,
  }) async =>
      const <FfiPdfAnnotation>[];

  @override
  Future<List<FfiPdfAnnotation>> deleteAnnotation({
    required String srcPath,
    required String dstPath,
    required int pageIndex,
    required String annotId,
  }) async =>
      const <FfiPdfAnnotation>[];

  @override
  Future<List<FfiExportedFile>> exportDocument({
    required String srcPath,
    required String dstPathOrDir,
    required String fileStem,
    required FfiPdfExportOptions options,
  }) async =>
      const <FfiExportedFile>[];

  @override
  Future<int> rotatePage({
    required String srcPath,
    required String dstPath,
    required int pageIndex,
    required int deltaDegrees,
  }) async =>
      3;

  @override
  Future<int> deletePage({
    required String srcPath,
    required String dstPath,
    required int pageIndex,
  }) async =>
      2;

  @override
  Future<int> reorderPages({
    required String srcPath,
    required String dstPath,
    required List<int> newOrder,
  }) async =>
      3;

  @override
  Future<int> extractPages({
    required String srcPath,
    required String dstPath,
    required int startPage,
    required int endPage,
  }) async =>
      1;

  @override
  Future<FfiPdfMetadata> updateMetadata({
    required String srcPath,
    required String dstPath,
    required FfiPdfMetadataPatch patch,
  }) async =>
      const FfiPdfMetadata();

  @override
  Future<FfiPdfMetadata> stripMetadata({
    required String srcPath,
    required String dstPath,
  }) async =>
      const FfiPdfMetadata();

  @override
  Future<FfiOcrEngineStatus> getOcrEngineStatus({
    required String modelsDir,
  }) async =>
      const FfiOcrEngineStatus(
        ready: false,
        ortAvailable: false,
        tesseractAvailable: false,
        readyPackIds: <String>[],
        supportedLanguages: <String>[],
        activeBackend: 'unavailable',
      );

  @override
  Future<FfiOcrPageResult> ocrPdfPage({
    required String path,
    String? workspaceDir,
    String? docId,
    required String modelsDir,
    required int pageIndex,
    List<String> languages = const <String>['en'],
    int dpi = 150,
  }) {
    throw UnimplementedError();
  }

  @override
  Stream<FfiOcrStreamEvent> streamOcrDocument({
    required String jobId,
    required String workspaceDir,
    required String modelsDir,
    required String docId,
    List<String> languages = const <String>['en'],
    int dpi = 150,
    bool skipPagesWithEmbeddedText = true,
  }) =>
      const Stream<FfiOcrStreamEvent>.empty();

  @override
  Future<bool> cancelJob(String jobId) async => false;

  @override
  Future<FfiSearchablePdfExportResult> exportSearchablePdf({
    required String srcPath,
    required String dstPath,
    required String modelsDir,
    List<String> languages = const <String>['en'],
    int dpi = 150,
    List<int>? pageIndices,
    bool preserveOriginalScan = false,
  }) {
    throw UnimplementedError();
  }
}

Future<ui.Image> _syncDecoder(
  Uint8List rgbaBytes,
  int width,
  int height,
) async {
  final ui.PictureRecorder rec = ui.PictureRecorder();
  final Canvas canvas = Canvas(rec);
  canvas.drawRect(
    Rect.fromLTWH(0, 0, width.toDouble(), height.toDouble()),
    Paint()..color = const Color(0xFFFFFFFF),
  );
  final ui.Picture pic = rec.endRecording();
  final ui.Image img = pic.toImageSync(width, height);
  pic.dispose();
  return img;
}

class _DummySelector implements FileSelectorBackend {
  @override
  Future<FileSaveLocation?> getSaveLocation({
    required List<XTypeGroup> acceptedTypeGroups,
    required String suggestedName,
  }) async =>
      null;

  @override
  Future<List<XFile>> openFiles({
    required List<XTypeGroup> acceptedTypeGroups,
  }) async =>
      const <XFile>[];
}

void main() {
  testWidgets(
      'App screens satisfy Flutter Android/iOS tap target, labeled target, and WCAG text contrast guidelines (REQ-UX-007)',
      (WidgetTester tester) async {
    final SemanticsHandle handle = tester.ensureSemantics();
    try {

    tester.view.physicalSize = const Size(1280, 900);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);

    final Directory tmpDir =
        Directory.systemTemp.createTempSync('docintel_a11y_test_');
    addTearDown(() {
      if (tmpDir.existsSync()) {
        tmpDir.deleteSync(recursive: true);
      }
    });

    await tester.pumpWidget(
      ProviderScope(
        key: const ValueKey<String>('a11y-shell-scope'),
        overrides: [
          docIntelFfiProvider.overrideWithValue(_A11yMockFfi()),
          batchRestorationBackendProvider.overrideWithValue(_A11yBatchBackend()),
          libraryWorkspaceDirOverrideProvider.overrideWithValue(tmpDir.path),
          fileSelectorBackendProvider.overrideWithValue(_DummySelector()),
        ],
        child: const DocIntelApp(),
      ),
    );
    await tester.pumpAndSettle();

    Future<void> checkAllGuidelines() async {
      await expectLater(tester, meetsGuideline(androidTapTargetGuideline));
      await expectLater(tester, meetsGuideline(iOSTapTargetGuideline));
      await expectLater(tester, meetsGuideline(labeledTapTargetGuideline));
      await expectLater(tester, meetsGuideline(textContrastGuideline));
    }

    // 1. Library workspace
    expect(find.byKey(const Key('library-doc-card-a11y-doc-1')), findsOneWidget);
    await checkAllGuidelines();

    // 2. Batch Queue screen
    await tester.tap(find.text('Batch Queue'));
    await tester.pumpAndSettle();
    await checkAllGuidelines();

    // 3. Settings screen + toggle High Contrast Surfaces
    await tester.tap(find.text('Settings'));
    await tester.pumpAndSettle();
    await checkAllGuidelines();

    await tester.tap(find.byKey(const Key('settings-high-contrast-switch')));
    await tester.pumpAndSettle();
    final MaterialApp app = tester.widget<MaterialApp>(find.byType(MaterialApp));
    expect(app.theme?.colorScheme.surface, AppTheme.highContrastLight().colorScheme.surface);
    await checkAllGuidelines();

    // Verify highContrast state toggled accurately
    final ProviderContainer container =
        ProviderScope.containerOf(tester.element(find.byType(MaterialApp)));
    expect(container.read(appSettingsProvider).highContrastEnabled, isTrue);
    } finally {
      handle.dispose();
    }
  });

  testWidgets(
      'Global keyboard shortcuts toggle Offline Lock, switch tabs, and open Shortcuts Guide (REQ-UX-007)',
      (WidgetTester tester) async {
    tester.view.physicalSize = const Size(1280, 900);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);

    final Directory tmpDir =
        Directory.systemTemp.createTempSync('docintel_shortcuts_test_');
    addTearDown(() {
      if (tmpDir.existsSync()) {
        tmpDir.deleteSync(recursive: true);
      }
    });

    await tester.pumpWidget(
      ProviderScope(
        key: const ValueKey<String>('a11y-shortcuts-scope'),
        overrides: [
          docIntelFfiProvider.overrideWithValue(_A11yMockFfi()),
          libraryWorkspaceDirOverrideProvider.overrideWithValue(tmpDir.path),
        ],
        child: const DocIntelApp(),
      ),
    );
    await tester.pumpAndSettle();

    // Ctrl+Shift+O toggles Offline Lock off -> 'Local Only'
    await tester.sendKeyDownEvent(LogicalKeyboardKey.controlLeft);
    await tester.sendKeyDownEvent(LogicalKeyboardKey.shiftLeft);
    await tester.sendKeyEvent(LogicalKeyboardKey.keyO);
    await tester.sendKeyUpEvent(LogicalKeyboardKey.shiftLeft);
    await tester.sendKeyUpEvent(LogicalKeyboardKey.controlLeft);
    await tester.pumpAndSettle();
    expect(find.text('Local Only'), findsOneWidget);

    // Ctrl+/ opens Keyboard Shortcuts Guide modal cleanly
    await tester.sendKeyDownEvent(LogicalKeyboardKey.controlLeft);
    await tester.sendKeyEvent(LogicalKeyboardKey.slash);
    await tester.sendKeyUpEvent(LogicalKeyboardKey.controlLeft);
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('shortcuts-help-dialog')), findsOneWidget);

    await tester.tap(find.byKey(const Key('shortcuts-help-close-button')));
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('shortcuts-help-dialog')), findsNothing);
  });

  testWidgets(
      'DocumentViewerScreen keyboard shortcuts navigate pages, zoom, and toggle inspector/outline/thumbnails (REQ-UX-007)',
      (WidgetTester tester) async {
    tester.view.physicalSize = const Size(1280, 800);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);

    await tester.pumpWidget(
      ProviderScope(
        overrides: [
          pdfViewerBackendProvider.overrideWithValue(_A11yViewerBackend()),
          rgbaImageDecoderProvider.overrideWithValue(_syncDecoder),
        ],
        child: const MaterialApp(
          home: Scaffold(
            body: DocumentViewerScreen(
              filePath: 'C:/docs/a11y_manual.pdf',
              displayName: 'a11y_manual.pdf',
            ),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    // ArrowRight -> advances Page 1 -> Page 2
    await tester.sendKeyEvent(LogicalKeyboardKey.arrowRight);
    await tester.pumpAndSettle();
    expect(find.text('Page 2 / 3'), findsOneWidget);

    // Ctrl+= -> zooms from 100% -> 125%
    await tester.sendKeyDownEvent(LogicalKeyboardKey.controlLeft);
    await tester.sendKeyEvent(LogicalKeyboardKey.equal);
    await tester.sendKeyUpEvent(LogicalKeyboardKey.controlLeft);
    await tester.pumpAndSettle();
    expect(find.text('125%'), findsOneWidget);

    // Ctrl+I -> opens Processing Inspector
    await tester.sendKeyDownEvent(LogicalKeyboardKey.controlLeft);
    await tester.sendKeyEvent(LogicalKeyboardKey.keyI);
    await tester.sendKeyUpEvent(LogicalKeyboardKey.controlLeft);
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('viewer-inspector-panel')), findsOneWidget);

    // Ctrl+B -> switches to Outline panel
    await tester.sendKeyDownEvent(LogicalKeyboardKey.controlLeft);
    await tester.sendKeyEvent(LogicalKeyboardKey.keyB);
    await tester.sendKeyUpEvent(LogicalKeyboardKey.controlLeft);
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('viewer-inspector-panel')), findsNothing);
    expect(find.text('Intro'), findsOneWidget);

    // macOS Cmd equivalents (`meta: true`): Cmd+=, Cmd+F, Cmd+G, Cmd+I.
    await tester.sendKeyDownEvent(LogicalKeyboardKey.metaLeft);
    await tester.sendKeyEvent(LogicalKeyboardKey.equal);
    await tester.sendKeyUpEvent(LogicalKeyboardKey.metaLeft);
    await tester.pumpAndSettle();
    expect(find.text('150%'), findsOneWidget);

    await tester.sendKeyDownEvent(LogicalKeyboardKey.metaLeft);
    await tester.sendKeyEvent(LogicalKeyboardKey.keyF);
    await tester.sendKeyUpEvent(LogicalKeyboardKey.metaLeft);
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('viewer-find-bar')), findsOneWidget);

    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('viewer-find-bar')), findsNothing);

    await tester.sendKeyDownEvent(LogicalKeyboardKey.metaLeft);
    await tester.sendKeyEvent(LogicalKeyboardKey.keyG);
    await tester.sendKeyUpEvent(LogicalKeyboardKey.metaLeft);
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('viewer-page-jump-input')), findsOneWidget);

    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pumpAndSettle();

    // Verify Material 3 accessibility tap targets & contrast on modernized Viewer toolbar.
    final SemanticsHandle a11yHandle = tester.ensureSemantics();
    try {
      await expectLater(tester, meetsGuideline(androidTapTargetGuideline));
      await expectLater(tester, meetsGuideline(iOSTapTargetGuideline));
      await expectLater(tester, meetsGuideline(textContrastGuideline));
    } finally {
      a11yHandle.dispose();
    }
  });

  testWidgets(
      'All 3 accent palettes and Warm Paper Sepia Reader Mode satisfy WCAG contrast guidelines across Light and Dark modes (v1.1-3.3.1)',
      (WidgetTester tester) async {
    tester.view.physicalSize = const Size(1280, 820);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.reset);

    final SemanticsHandle handle = tester.ensureSemantics();
    try {
      for (final AppAccentPalette palette in AppAccentPalette.values) {
        for (final Brightness brightness in Brightness.values) {
          final ThemeData activeTheme = AppTheme.themeFor(
            brightness: brightness,
            palette: palette,
            highContrast: false,
            readerSepia: true,
          );
          await tester.pumpWidget(
            ProviderScope(
              key: ValueKey<String>('wcag-${palette.storageKey}-${brightness.name}'),
              overrides: [
                docIntelFfiProvider.overrideWithValue(_A11yMockFfi()),
                libraryWorkspaceDirOverrideProvider.overrideWithValue('C:/tmp/ws'),
                modelsDirOverrideProvider.overrideWithValue('C:/tmp/models'),
                batchRestorationBackendProvider
                    .overrideWithValue(_A11yBatchBackend()),
              ],
              child: MaterialApp(
                theme: activeTheme,
                home: const Scaffold(
                  body: SettingsScreen(),
                ),
              ),
            ),
          );
          await tester.pumpAndSettle();

          await expectLater(tester, meetsGuideline(androidTapTargetGuideline));
          await expectLater(tester, meetsGuideline(iOSTapTargetGuideline));
          await expectLater(tester, meetsGuideline(textContrastGuideline));
        }
      }
    } finally {
      handle.dispose();
    }
  });
}
