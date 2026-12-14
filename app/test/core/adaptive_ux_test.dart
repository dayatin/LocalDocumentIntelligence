import 'dart:io';

import 'package:docintel_app/app.dart';
import 'package:docintel_app/core/ffi/docintel_ffi_service.dart';
import 'package:docintel_app/core/platform/app_paths.dart';
import 'package:docintel_app/core/platform/file_picker_service.dart';
import 'package:docintel_app/core/theme/app_tokens.dart';
import 'package:docintel_app/core/widgets/adaptive_drop_zone.dart';
import 'package:docintel_app/features/library/library_controller.dart';
import 'package:flutter/gestures.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart';
import 'package:flutter_test/flutter_test.dart';

class _MockLibraryFfiService extends DocIntelFfiService {
  final List<FfiLibraryDocument> _docs = <FfiLibraryDocument>[];

  @override
  Future<void> ensureInitialized({ExternalLibrary? externalLibrary}) async {}

  @override
  Future<FfiLibraryWorkspaceOverview> getLibraryWorkspace({
    required String workspaceDir,
    String? tagFilter,
  }) async {
    return FfiLibraryWorkspaceOverview(
      documents: List<FfiLibraryDocument>.from(_docs),
      availableTags: const <String>[],
      indexedPageCount: _docs.length,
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
      id: 'ux-doc-${_docs.length + 1}',
      title: name,
      sourceHashSha256: 'feedface12345678' * 4,
      blobPath: 'sha256/fe/doc.blob',
      absoluteBlobPath: srcPath,
      pageCount: 1,
      mimeType: name.toLowerCase().endsWith('.png')
          ? 'image/png'
          : 'application/pdf',
      createdAt: PlatformInt64Util.from(1700000000),
      updatedAt: PlatformInt64Util.from(1700000001),
      tags: List<String>.from(tags),
    );
    _docs.add(doc);
    return doc;
  }

  @override
  Future<bool> deleteLibraryDocument({
    required String workspaceDir,
    required String docId,
  }) async {
    final int prev = _docs.length;
    _docs.removeWhere((FfiLibraryDocument d) => d.id == docId);
    return _docs.length < prev;
  }
}

void main() {
  testWidgets(
      'Expanded desktop MenuBar navigates branches, toggles Offline Lock, and accepts file drops (REQ-UX-006)',
      (WidgetTester tester) async {
    tester.view.physicalSize = const Size(1440, 900);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);

    final Directory tmpDir =
        Directory.systemTemp.createTempSync('docintel_ux_desktop_');
    addTearDown(() {
      if (tmpDir.existsSync()) {
        tmpDir.deleteSync(recursive: true);
      }
    });
    final File scanFile =
        File('${tmpDir.path}${Platform.pathSeparator}desktop_drop_scan.png')
          ..writeAsBytesSync(Uint8List(32));

    final _MockLibraryFfiService fakeFfi = _MockLibraryFfiService();
    await tester.pumpWidget(
      ProviderScope(
        key: const ValueKey<String>('ux-desktop-scope'),
        overrides: [
          docIntelFfiProvider.overrideWithValue(fakeFfi),
          libraryWorkspaceDirOverrideProvider.overrideWithValue(tmpDir.path),
          appPathResolverProvider.overrideWithValue(
            AppPathResolver.rootedAt(tmpDir),
          ),
        ],
        child: const DocIntelApp(),
      ),
    );
    await tester.pumpAndSettle();

    expect(find.byKey(const Key('desktop-menu-bar')), findsOneWidget);
    expect(find.byKey(const Key('mobile-shell-menu-button')), findsNothing);
    expect(find.byKey(const Key('library-drop-zone')), findsOneWidget);

    // Simulate OS native drop onto active Library drop zone over MethodChannel.
    final ByteData encoded = const StandardMethodCodec().encodeMethodCall(
      MethodCall('dropFiles', <String>[scanFile.path]),
    );
    await tester.binding.defaultBinaryMessenger.handlePlatformMessage(
      DesktopFileDropBridge.channel.name,
      encoded,
      (_) {},
    );
    await tester.pumpAndSettle();

    expect(find.byKey(const Key('library-doc-card-ux-doc-1')), findsOneWidget);

    // Right-click context menu on desktop document card -> Queue for Batch Restoration.
    await tester.tap(
      find.byKey(const Key('library-doc-card-ux-doc-1')),
      buttons: kSecondaryMouseButton,
    );
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('ctx-menu-send-batch')), findsOneWidget);

    await tester.tap(find.byKey(const Key('ctx-menu-send-batch')));
    await tester.pumpAndSettle();

    expect(find.byKey(const Key('batch-drop-zone')), findsOneWidget);
    expect(find.text('desktop_drop_scan.png'), findsOneWidget);

    // Desktop Privacy Menu -> Toggle Offline Lock.
    await tester.tap(find.byKey(const Key('desktop-menu-privacy')));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const Key('desktop-menu-toggle-offline')));
    await tester.pumpAndSettle();
    expect(find.text('Local Only'), findsOneWidget);

    // Desktop Navigate Menu -> Return to Library.
    await tester.tap(find.byKey(const Key('desktop-menu-navigate')));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const Key('desktop-menu-nav-library')));
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('library-drop-zone')), findsOneWidget);
    expect(tester.takeException(), isNull);
  });

  testWidgets(
      'Compact mobile and medium tablet viewports satisfy 48dp touch targets and quick-action menu without overflow',
      (WidgetTester tester) async {
    final Directory tmpDir =
        Directory.systemTemp.createTempSync('docintel_ux_touch_');
    addTearDown(() {
      if (tmpDir.existsSync()) {
        tmpDir.deleteSync(recursive: true);
      }
    });

    Future<void> verifyViewport(Size size, {required bool isCompact}) async {
      tester.view.physicalSize = size;
      tester.view.devicePixelRatio = 1.0;
      addTearDown(tester.view.resetPhysicalSize);
      addTearDown(tester.view.resetDevicePixelRatio);

      await tester.pumpWidget(
        ProviderScope(
          key: ValueKey<Size>(size),
          overrides: [
            docIntelFfiProvider.overrideWithValue(_MockLibraryFfiService()),
            libraryWorkspaceDirOverrideProvider.overrideWithValue(tmpDir.path),
            appPathResolverProvider.overrideWithValue(
              AppPathResolver.rootedAt(tmpDir),
            ),
          ],
          child: const DocIntelApp(),
        ),
      );
      await tester.pumpAndSettle();

      expect(find.byKey(const Key('desktop-menu-bar')), findsNothing);
      expect(find.byKey(const Key('mobile-shell-menu-button')), findsOneWidget);

      final Size dropSize =
          tester.getSize(find.byKey(const Key('library-drop-zone')));
      expect(dropSize.height, greaterThanOrEqualTo(AppTokens.minTouchTarget));

      final Size selectBtnSize = tester.getSize(
        find.byKey(const Key('library-select-document-button')),
      );
      expect(
        selectBtnSize.height,
        greaterThanOrEqualTo(AppTokens.minTouchTarget),
      );

      if (isCompact) {
        expect(find.byKey(const Key('adaptive-nav-bar')), findsOneWidget);
      } else {
        expect(find.byKey(const Key('adaptive-nav-rail')), findsOneWidget);
      }

      // Open compact/tablet shell actions menu & toggle Offline Lock cleanly.
      await tester.tap(find.byKey(const Key('mobile-shell-menu-button')));
      await tester.pumpAndSettle();
      expect(find.byKey(const Key('mobile-menu-offline')), findsOneWidget);
      await tester.tap(find.byKey(const Key('mobile-menu-offline')));
      await tester.pumpAndSettle();
      expect(find.text('Local Only'), findsOneWidget);
      expect(tester.takeException(), isNull);
    }

    await verifyViewport(const Size(390, 844), isCompact: true);
    await verifyViewport(const Size(820, 1180), isCompact: false);
  });

  testWidgets('Flutter DragTarget accepts internal SelectedDocumentFile drop',
      (WidgetTester tester) async {
    final List<SelectedDocumentFile> received = <SelectedDocumentFile>[];
    const SelectedDocumentFile sample = SelectedDocumentFile(
      name: 'scanned_page.tiff',
      path: 'C:/scans/scanned_page.tiff',
      sizeBytes: 2048,
    );

    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: Column(
            children: <Widget>[
              Draggable<SelectedDocumentFile>(
                key: const Key('test-drag-source'),
                data: sample,
                feedback: const Material(child: Text('Dragging scan')),
                child: const SizedBox(
                  width: 120,
                  height: 48,
                  child: Text('Drag Scan'),
                ),
              ),
              AdaptiveDocumentDropZone(
                key: const Key('test-drag-target'),
                title: 'Drop Zone',
                subtitle: 'TIFF / PNG',
                allowedExtensions: const <String>{'tiff', 'png'},
                onFilesDropped: received.addAll,
              ),
            ],
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    final Offset start = tester.getCenter(find.byKey(const Key('test-drag-source')));
    final Offset end = tester.getCenter(find.byKey(const Key('test-drag-target')));
    final TestGesture gesture = await tester.startGesture(start);
    await tester.pump(const Duration(milliseconds: 50));
    await gesture.moveTo(end);
    await tester.pump(const Duration(milliseconds: 50));
    await gesture.up();
    await tester.pumpAndSettle();

    expect(received, hasLength(1));
    expect(received.first.name, 'scanned_page.tiff');
  });

  testWidgets(
      'DesktopFileDropBridge normalizes file:// URIs, filters directories/extensions, and deduplicates over MethodChannel',
      (WidgetTester tester) async {
    final Directory tempDir = Directory.systemTemp.createTempSync('docintel_drop_bridge_');
    addTearDown(() {
      if (tempDir.existsSync()) {
        tempDir.deleteSync(recursive: true);
      }
    });

    final File pdfFile = File('${tempDir.path}/contract.pdf')
      ..writeAsBytesSync(const <int>[0x25, 0x50, 0x44, 0x46, 0x2D]); // 5 bytes
    final File pngFile = File('${tempDir.path}/scan.png')
      ..writeAsBytesSync(const <int>[1, 2, 3, 4, 5, 6, 7]); // 7 bytes
    final File txtFile = File('${tempDir.path}/notes.txt')
      ..writeAsStringSync('ignore');

    final List<SelectedDocumentFile> accepted = <SelectedDocumentFile>[];
    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: AdaptiveDocumentDropZone(
            key: const Key('bridge-drop-zone'),
            title: 'Desktop Drop Target',
            subtitle: 'PDF / PNG',
            allowedExtensions: const <String>{'pdf', 'png'},
            onFilesDropped: accepted.addAll,
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    int? channelReply;
    final ByteData encoded = const StandardMethodCodec().encodeMethodCall(
      MethodCall('dropFiles', <String>[
        '   ',
        tempDir.path,
        Uri.directory(tempDir.path).toString(),
        'file://untrusted-unc-host/share/secret.pdf',
        Uri.file(pdfFile.path).toString(),
        pdfFile.path, // duplicate after URI normalization
        '  ${pngFile.path}  ',
        txtFile.path, // disallowed extension
      ]),
    );
    await tester.binding.defaultBinaryMessenger.handlePlatformMessage(
      DesktopFileDropBridge.channel.name,
      encoded,
      (ByteData? reply) {
        if (reply != null) {
          channelReply = const StandardMethodCodec().decodeEnvelope(reply) as int?;
        }
      },
    );
    await tester.pumpAndSettle();

    expect(channelReply, 2);
    expect(accepted, hasLength(2));
    expect(accepted.map((SelectedDocumentFile f) => f.name), <String>[
      'contract.pdf',
      'scan.png',
    ]);
    expect(accepted[0].sizeBytes, 5);
    expect(accepted[1].sizeBytes, 7);
    expect(accepted[0].path, File(Uri.file(pdfFile.path).toFilePath()).path);
  });
}
