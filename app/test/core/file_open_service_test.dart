import 'dart:io';
import 'dart:ui' as ui;

import 'package:docintel_app/app.dart';
import 'package:docintel_app/core/ffi/docintel_ffi_service.dart';
import 'package:docintel_app/core/platform/app_paths.dart';
import 'package:docintel_app/core/platform/file_open_service.dart';
import 'package:docintel_app/features/library/library_controller.dart';
import 'package:docintel_app/features/viewer/document_viewer_controller.dart';
import 'package:docintel_app/features/viewer/document_viewer_screen.dart';
import 'package:docintel_app/features/viewer/rgba_image_decoder.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart';
import 'package:flutter_test/flutter_test.dart';

Future<ui.Image> _syncTestImageDecoder(
  Uint8List rgbaBytes,
  int width,
  int height,
) async {
  final ui.PictureRecorder recorder = ui.PictureRecorder();
  final Canvas canvas = Canvas(recorder);
  canvas.drawRect(
    Rect.fromLTWH(0, 0, width.toDouble(), height.toDouble()),
    Paint()..color = const Color(0xFFDDE5FF),
  );
  final ui.Picture picture = recorder.endRecording();
  final ui.Image image = picture.toImageSync(width, height);
  picture.dispose();
  return image;
}

class _DeepLinkMockFfiService extends DocIntelFfiService {
  final List<FfiLibraryDocument> importedDocs = <FfiLibraryDocument>[];

  @override
  Future<void> ensureInitialized({ExternalLibrary? externalLibrary}) async {}

  @override
  Future<FfiLibraryWorkspaceOverview> getLibraryWorkspace({
    required String workspaceDir,
    String? tagFilter,
  }) async {
    return FfiLibraryWorkspaceOverview(
      documents: List<FfiLibraryDocument>.from(importedDocs),
      availableTags: const <String>[],
      indexedPageCount: importedDocs.length,
    );
  }

  @override
  Future<FfiLibraryDocument> importLibraryDocument({
    required String workspaceDir,
    required String srcPath,
    String? title,
    List<String> tags = const <String>[],
  }) async {
    final String name = title ?? srcPath.split(RegExp(r'[/\\]')).last;
    final FfiLibraryDocument doc = FfiLibraryDocument(
      id: 'dl-doc-${importedDocs.length + 1}',
      title: name,
      sourceHashSha256: 'deadbeef12345678' * 4,
      blobPath: 'sha256/de/$name',
      absoluteBlobPath: srcPath,
      pageCount: 1,
      mimeType: name.toLowerCase().endsWith('.png')
          ? 'image/png'
          : 'application/pdf',
      createdAt: PlatformInt64Util.from(1700000010),
      updatedAt: PlatformInt64Util.from(1700000011),
      tags: List<String>.from(tags),
    );
    importedDocs.add(doc);
    return doc;
  }

  @override
  Future<FfiOcrEngineStatus> getOcrEngineStatus({
    required String modelsDir,
  }) async {
    return const FfiOcrEngineStatus(
      ready: false,
      ortAvailable: false,
      tesseractAvailable: false,
      activeBackend: 'Unavailable',
      readyPackIds: <String>[],
      supportedLanguages: <String>[],
    );
  }
}

class _DeepLinkPdfBackend extends FfiPdfViewerBackend {
  _DeepLinkPdfBackend(super.ffi);

  @override
  Future<FfiOpenedPdfDocument> openDocument(String path) async {
    return const FfiOpenedPdfDocument(
      docId: 'opened-dl-doc',
      pageCount: 1,
      pageSizesPt: <FfiPdfPageSizePt>[
        FfiPdfPageSizePt(widthPt: 595.0, heightPt: 842.0),
      ],
      metadata: FfiPdfMetadata(title: 'Deep Link Doc', author: 'DocIntel'),
      bookmarks: <FfiPdfBookmark>[],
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
  }) async {
    return FfiRenderedPdfBitmap(
      width: 4,
      height: 4,
      rgbaBytes: Uint8List.fromList(List<int>.filled(4 * 4 * 4, 225)),
    );
  }

  @override
  Future<FfiViewportTileBatch> renderViewportTiles({
    required String docId,
    required int pageIndex,
    required int dpi,
    int tileSizePx = 512,
  }) async {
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
    return const <FfiPdfAnnotation>[];
  }

  @override
  Future<FfiPageProcessingInspection> inspectPageProcessing({
    required String path,
    required int pageIndex,
  }) async {
    return FfiPageProcessingInspection(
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
  }
}

void main() {
  test(
      'FileOpenBridge.normalizeDocumentPaths accepts local PDFs/images, decodes file:// URIs, and rejects flags/UNC/remote/unsupported',
      () {
    final Directory tmp =
        Directory.systemTemp.createTempSync('docintel_file_open_unit_');
    addTearDown(() {
      if (tmp.existsSync()) {
        tmp.deleteSync(recursive: true);
      }
    });

    final File pdf = File('${tmp.path}/invoice.pdf')
      ..writeAsBytesSync(const <int>[0x25, 0x50, 0x44, 0x46]);
    final File tiff = File('${tmp.path}/scan_01.tiff')
      ..writeAsBytesSync(const <int>[1, 2, 3, 4]);
    final File ignored = File('${tmp.path}/readme.txt')
      ..writeAsStringSync('not a doc');

    final List<String> resolved = FileOpenBridge.normalizeDocumentPaths(<String>[
      '',
      '--enable-software-rendering',
      '-v',
      tmp.path,
      'https://example.com/leak.pdf',
      'file://unc-host/share/secret.pdf',
      r'\\server\share\invoice.pdf',
      ignored.path,
      '${tmp.path}/missing.pdf',
      Uri.file(pdf.path).toString(),
      pdf.path, // duplicate after normalization
      '  ${tiff.path}  ',
    ]);

    expect(resolved, hasLength(2));
    expect(resolved[0], File(Uri.file(pdf.path).toFilePath()).path);
    expect(resolved[1], File(Uri.file(tiff.path).toFilePath()).path);
  });

  testWidgets(
      'DocIntelApp launches straight into DocumentViewerScreen when CLI file arg is passed (v1.1-1.2.1)',
      (WidgetTester tester) async {
    tester.view.physicalSize = const Size(1280, 800);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);

    final Directory tmp =
        Directory.systemTemp.createTempSync('docintel_cli_launch_');
    addTearDown(() {
      if (tmp.existsSync()) {
        tmp.deleteSync(recursive: true);
      }
    });

    final File pdfFile = File('${tmp.path}/cli_opened.pdf')
      ..writeAsBytesSync(const <int>[0x25, 0x50, 0x44, 0x46, 0x2D]);
    final _DeepLinkMockFfiService mockFfi = _DeepLinkMockFfiService();

    await tester.pumpWidget(
      ProviderScope(
        overrides: [
          initialFileOpenArgsProvider.overrideWithValue(<String>[
            '--verbose',
            pdfFile.path,
          ]),
          docIntelFfiProvider.overrideWithValue(mockFfi),
          pdfViewerBackendProvider.overrideWithValue(_DeepLinkPdfBackend(mockFfi)),
          rgbaImageDecoderProvider.overrideWithValue(_syncTestImageDecoder),
          libraryWorkspaceDirOverrideProvider.overrideWithValue(tmp.path),
          appPathResolverProvider.overrideWithValue(
            AppPathResolver.rootedAt(tmp),
          ),
        ],
        child: const DocIntelApp(),
      ),
    );
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 50));
    await tester.pumpAndSettle();

    expect(mockFfi.importedDocs, hasLength(1));
    expect(find.byType(DocumentViewerScreen), findsOneWidget);
    expect(find.text('cli_opened.pdf'), findsWidgets);
    expect(tester.takeException(), isNull);
  });

  testWidgets(
      'FileOpenBridge opens files pushed at runtime over dev.docintel/file_open straight into DocumentViewerScreen (v1.1-1.2.1)',
      (WidgetTester tester) async {
    tester.view.physicalSize = const Size(1280, 800);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);

    final Directory tmp =
        Directory.systemTemp.createTempSync('docintel_os_open_');
    addTearDown(() {
      if (tmp.existsSync()) {
        tmp.deleteSync(recursive: true);
      }
    });

    final File openedPdf = File('${tmp.path}/finder_open.pdf')
      ..writeAsBytesSync(const <int>[0x25, 0x50, 0x44, 0x46, 0x2D]);
    final _DeepLinkMockFfiService mockFfi = _DeepLinkMockFfiService();

    await tester.pumpWidget(
      ProviderScope(
        overrides: [
          docIntelFfiProvider.overrideWithValue(mockFfi),
          pdfViewerBackendProvider.overrideWithValue(_DeepLinkPdfBackend(mockFfi)),
          rgbaImageDecoderProvider.overrideWithValue(_syncTestImageDecoder),
          libraryWorkspaceDirOverrideProvider.overrideWithValue(tmp.path),
          appPathResolverProvider.overrideWithValue(
            AppPathResolver.rootedAt(tmp),
          ),
        ],
        child: const DocIntelApp(),
      ),
    );
    await tester.pump();
    await tester.pumpAndSettle();

    expect(find.byType(DocumentViewerScreen), findsNothing);

    int? channelReply;
    final ByteData callBytes = const StandardMethodCodec().encodeMethodCall(
      MethodCall('openFiles', <String>[
        Uri.file(openedPdf.path).toString(),
      ]),
    );
    await tester.binding.defaultBinaryMessenger.handlePlatformMessage(
      FileOpenBridge.channel.name,
      callBytes,
      (ByteData? reply) {
        if (reply != null) {
          channelReply = const StandardMethodCodec().decodeEnvelope(reply) as int?;
        }
      },
    );
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 50));
    await tester.pumpAndSettle();

    expect(channelReply, 1);
    expect(mockFfi.importedDocs, hasLength(1));
    expect(find.byType(DocumentViewerScreen), findsOneWidget);
    expect(find.text('finder_open.pdf'), findsWidgets);
    expect(tester.takeException(), isNull);
  });

  testWidgets(
      'DocIntelApp consumes queued native pending files on startup (macOS Finder cold launch) into DocumentViewerScreen (v1.1-1.2.1)',
      (WidgetTester tester) async {
    tester.view.physicalSize = const Size(1280, 800);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);

    final Directory tmp =
        Directory.systemTemp.createTempSync('docintel_pending_open_');
    addTearDown(() {
      if (tmp.existsSync()) {
        tmp.deleteSync(recursive: true);
      }
    });

    final File pendingPdf = File('${tmp.path}/finder_cold_launch.pdf')
      ..writeAsBytesSync(const <int>[0x25, 0x50, 0x44, 0x46, 0x2D]);
    tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
      FileOpenBridge.channel,
      (MethodCall call) async {
        if (call.method == 'consumePendingFiles') {
          return <String>[pendingPdf.path];
        }
        return null;
      },
    );
    addTearDown(() {
      tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        FileOpenBridge.channel,
        null,
      );
    });

    final _DeepLinkMockFfiService mockFfi = _DeepLinkMockFfiService();
    await tester.pumpWidget(
      ProviderScope(
        overrides: [
          docIntelFfiProvider.overrideWithValue(mockFfi),
          pdfViewerBackendProvider.overrideWithValue(_DeepLinkPdfBackend(mockFfi)),
          rgbaImageDecoderProvider.overrideWithValue(_syncTestImageDecoder),
          libraryWorkspaceDirOverrideProvider.overrideWithValue(tmp.path),
          appPathResolverProvider.overrideWithValue(
            AppPathResolver.rootedAt(tmp),
          ),
        ],
        child: const DocIntelApp(),
      ),
    );
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 50));
    await tester.pumpAndSettle();

    expect(mockFfi.importedDocs, hasLength(1));
    expect(find.byType(DocumentViewerScreen), findsOneWidget);
    expect(find.text('finder_cold_launch.pdf'), findsWidgets);
    expect(tester.takeException(), isNull);
  });
}
