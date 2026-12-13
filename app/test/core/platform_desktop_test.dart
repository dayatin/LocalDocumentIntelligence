import 'dart:io';

import 'package:docintel_app/app.dart';
import 'package:docintel_app/core/platform/app_paths.dart';
import 'package:docintel_app/core/platform/file_picker_service.dart';
import 'package:file_selector/file_selector.dart';
import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';

class _TestFileSelectorBackend implements FileSelectorBackend {
  _TestFileSelectorBackend({
    required this.filesToReturn,
    this.saveLocationToReturn,
  });

  final List<XFile> filesToReturn;
  final FileSaveLocation? saveLocationToReturn;

  List<XTypeGroup>? lastOpenGroups;
  String? lastSuggestedSaveName;

  @override
  Future<List<XFile>> openFiles({
    required List<XTypeGroup> acceptedTypeGroups,
  }) async {
    lastOpenGroups = acceptedTypeGroups;
    return filesToReturn;
  }

  @override
  Future<FileSaveLocation?> getSaveLocation({
    required List<XTypeGroup> acceptedTypeGroups,
    required String suggestedName,
  }) async {
    lastSuggestedSaveName = suggestedName;
    return saveLocationToReturn;
  }
}

void main() {
  group('AppPathResolver and RAII workspace cleanup', () {
    test('creates app-private directories and cleans up temp workspace even on error',
        () async {
      final Directory sandbox = await Directory.systemTemp.createTemp(
        'docintel_paths_test_',
      );
      addTearDown(() async {
        if (await sandbox.exists()) {
          await sandbox.delete(recursive: true);
        }
      });

      final AppPathResolver resolver = AppPathResolver.rootedAt(sandbox);
      final AppPaths paths = await resolver.resolve();

      expect(await paths.dataDir.exists(), isTrue);
      expect(await paths.modelsDir.exists(), isTrue);
      expect(await paths.cacheDir.exists(), isTrue);
      expect(await paths.tempDir.exists(), isTrue);

      late Directory capturedSuccessWs;
      final String result = await paths.withTempWorkspace(
        'job/1:ok',
        (Directory ws) async {
          capturedSuccessWs = ws;
          final File scratch = File('${ws.path}${Platform.pathSeparator}a.bin');
          await scratch.writeAsBytes(<int>[1, 2, 3]);
          expect(await scratch.exists(), isTrue);
          return 'done';
        },
      );
      expect(result, 'done');
      expect(await capturedSuccessWs.exists(), isFalse);

      late Directory capturedFailWs;
      await expectLater(
        paths.withTempWorkspace('job_fail', (Directory ws) async {
          capturedFailWs = ws;
          await File('${ws.path}${Platform.pathSeparator}b.bin')
              .writeAsBytes(<int>[9]);
          throw StateError('simulated processing failure');
        }),
        throwsStateError,
      );
      expect(await capturedFailWs.exists(), isFalse);

      // Verify purgeStaleTempDirs removes leftover directories
      final Directory stale = Directory(
        '${paths.tempDir.path}${Platform.pathSeparator}stale_leftover',
      );
      await stale.create(recursive: true);
      final int purged = await paths.purgeStaleTempDirs();
      expect(purged, 1);
      expect(await stale.exists(), isFalse);
    });
  });

  group('FilePickerService and LibraryScreen document selection', () {
    test('picks local files with supported extensions and resolves save path',
        () async {
      final Directory tempDir =
          await Directory.systemTemp.createTemp('docintel_picker_test_');
      addTearDown(() async {
        if (await tempDir.exists()) {
          await tempDir.delete(recursive: true);
        }
      });

      final File sample =
          File('${tempDir.path}${Platform.pathSeparator}invoice.pdf');
      await sample.writeAsBytes(List<int>.filled(128, 0x25));

      final _TestFileSelectorBackend backend = _TestFileSelectorBackend(
        filesToReturn: <XFile>[XFile(sample.path, name: 'invoice.pdf')],
        saveLocationToReturn: FileSaveLocation(
          '${tempDir.path}${Platform.pathSeparator}export.docx',
        ),
      );
      final FilePickerService picker = FilePickerService(backend);

      final List<SelectedDocumentFile> picked = await picker.pickDocuments();
      expect(picked, hasLength(1));
      expect(picked.first.name, 'invoice.pdf');
      expect(picked.first.sizeBytes, 128);
      expect(
        backend.lastOpenGroups?.first.extensions,
        containsAll(<String>['pdf', 'png', 'jpg', 'tiff', 'webp']),
      );

      final String? savePath = await picker.pickExportSavePath(
        suggestedName: 'export.docx',
        extension: 'docx',
      );
      expect(savePath, endsWith('export.docx'));
      expect(backend.lastSuggestedSaveName, 'export.docx');
    });

    testWidgets('tapping Select Local Document displays chosen file details in LibraryScreen',
        (WidgetTester tester) async {
      final Directory tempDir =
          Directory.systemTemp.createTempSync('docintel_ui_picker_test_');
      addTearDown(() {
        if (tempDir.existsSync()) {
          tempDir.deleteSync(recursive: true);
        }
      });

      final File sample =
          File('${tempDir.path}${Platform.pathSeparator}contract.pdf');
      sample.writeAsBytesSync(List<int>.filled(256, 0x41));

      final _TestFileSelectorBackend backend = _TestFileSelectorBackend(
        filesToReturn: <XFile>[XFile(sample.path, name: 'contract.pdf')],
      );

      await tester.pumpWidget(
        ProviderScope(
          overrides: [
            fileSelectorBackendProvider.overrideWithValue(backend),
          ],
          child: const DocIntelApp(),
        ),
      );
      await tester.pumpAndSettle();

      await tester.tap(find.byKey(const Key('library-select-document-button')));
      await tester.pumpAndSettle();

      expect(
        find.byKey(const Key('library-selected-files-card')),
        findsOneWidget,
      );
      expect(find.text('contract.pdf'), findsOneWidget);
      expect(find.text('256 bytes'), findsOneWidget);
    });
  });
}
