import 'dart:io';

import 'package:docintel_app/core/ffi/docintel_ffi_service.dart';
import 'package:docintel_app/core/platform/app_paths.dart';
import 'package:docintel_app/core/platform/file_picker_service.dart';
import 'package:docintel_app/core/settings/app_settings_controller.dart';
import 'package:docintel_app/core/theme/app_theme.dart';
import 'package:docintel_app/features/models/models_screen.dart';
import 'package:file_selector/file_selector.dart';
import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';

class _TestFileSelectorBackend implements FileSelectorBackend {
  _TestFileSelectorBackend(this.pickedPath);

  final String pickedPath;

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
    return <XFile>[XFile(pickedPath, name: 'manifest.json')];
  }
}

class _FakeModelsFfiService extends DocIntelFfiService {
  final List<FfiInstalledModelRecord> _installed = <FfiInstalledModelRecord>[];
  bool lastDownloadCalled = false;

  @override
  Future<List<FfiInstalledModelRecord>> listInstalledModels({
    required String modelsDir,
  }) async {
    return List<FfiInstalledModelRecord>.from(_installed);
  }

  @override
  Future<FfiInstalledModelRecord> importOfflineModelBundle({
    required String modelsDir,
    required String bundleDir,
  }) async {
    final FfiInstalledModelRecord rec = FfiInstalledModelRecord(
      packageId: 'ppocr-v4-latin-tiny',
      version: '4.0.0',
      kind: FfiModelPackageKind.ocrBundle,
      tier: FfiModelPackageTier.tiny,
      license: 'Apache-2.0',
      languages: const <String>['en'],
      installDir: '$modelsDir/packages/ppocr-v4-latin-tiny',
      source: FfiModelInstallSource.offlineLocalFile,
      totalBytes: BigInt.from(2048),
      verifiedSha256: 'a'.padRight(64, 'b'),
      signerKeyId: 'docintel-release-1',
      signatureVerified: true,
      installedAtEpochSecs: BigInt.from(1700000000),
    );
    _installed.add(rec);
    return rec;
  }

  @override
  Future<FfiInstalledModelRecord> rollbackModelPackage({
    required String modelsDir,
    required String packageId,
    String? targetVersion,
  }) async {
    final int idx = _installed
        .indexWhere((FfiInstalledModelRecord r) => r.packageId == packageId);
    final FfiInstalledModelRecord prev = _installed[idx];
    final FfiInstalledModelRecord rolled = FfiInstalledModelRecord(
      packageId: prev.packageId,
      version: targetVersion ?? '3.9.0',
      kind: prev.kind,
      tier: prev.tier,
      license: prev.license,
      languages: prev.languages,
      installDir: prev.installDir,
      source: prev.source,
      totalBytes: prev.totalBytes,
      verifiedSha256: prev.verifiedSha256,
      signerKeyId: prev.signerKeyId,
      signatureVerified: prev.signatureVerified,
      installedAtEpochSecs: prev.installedAtEpochSecs,
    );
    _installed[idx] = rolled;
    return rolled;
  }

  @override
  Future<FfiInstalledModelRecord> verifyInstalledModel({
    required String modelsDir,
    required String packageId,
  }) async {
    return _installed
        .firstWhere((FfiInstalledModelRecord r) => r.packageId == packageId);
  }

  @override
  Future<void> removeInstalledModel({
    required String modelsDir,
    required String packageId,
  }) async {
    _installed
        .removeWhere((FfiInstalledModelRecord r) => r.packageId == packageId);
  }

  @override
  Future<FfiInstalledModelRecord> downloadVerifiedModelBundle({
    required String modelsDir,
    required String manifestUrl,
    required bool offlineLockEnabled,
    required bool userOptInConfirmed,
  }) async {
    lastDownloadCalled = true;
    final FfiInstalledModelRecord rec = FfiInstalledModelRecord(
      packageId: 'dl-pack-standard',
      version: '1.1.0',
      kind: FfiModelPackageKind.languagePack,
      tier: FfiModelPackageTier.standard,
      license: 'MIT',
      languages: const <String>['de'],
      installDir: '$modelsDir/packages/dl-pack-standard',
      source: FfiModelInstallSource.optInHttpsDownload,
      totalBytes: BigInt.from(4096),
      verifiedSha256: 'c'.padRight(64, 'd'),
      signerKeyId: 'docintel-release-1',
      signatureVerified: true,
      installedAtEpochSecs: BigInt.from(1700000001),
    );
    _installed.add(rec);
    return rec;
  }
}

AppPaths _syncTestPaths(Directory tmpRoot) {
  final String sep = Platform.pathSeparator;
  final AppPaths paths = AppPaths(
    dataDir: Directory('${tmpRoot.path}${sep}data'),
    modelsDir: Directory('${tmpRoot.path}${sep}models'),
    cacheDir: Directory('${tmpRoot.path}${sep}cache'),
    tempDir: Directory('${tmpRoot.path}${sep}tmp'),
  );
  paths.dataDir.createSync(recursive: true);
  paths.modelsDir.createSync(recursive: true);
  paths.cacheDir.createSync(recursive: true);
  paths.tempDir.createSync(recursive: true);
  return paths;
}

void main() {
  testWidgets(
      'ModelsScreen renders zero overflow across viewports, enforces Offline Lock, and imports offline bundle',
      (WidgetTester tester) async {
    final Directory tmpRoot =
        Directory.systemTemp.createTempSync('docintel_models_ui_');
    addTearDown(() {
      if (tmpRoot.existsSync()) {
        tmpRoot.deleteSync(recursive: true);
      }
    });

    final AppPaths testPaths = _syncTestPaths(tmpRoot);
    final File dummyManifest =
        File('${tmpRoot.path}${Platform.pathSeparator}manifest.json');
    dummyManifest.writeAsStringSync('{}');

    final _FakeModelsFfiService fakeFfi = _FakeModelsFfiService();

    for (final Size viewport in const <Size>[
      Size(1280, 800),
      Size(390, 844),
    ]) {
      tester.view.physicalSize = viewport;
      tester.view.devicePixelRatio = 1.0;
      addTearDown(tester.view.resetPhysicalSize);
      addTearDown(tester.view.resetDevicePixelRatio);

      await tester.pumpWidget(
        ProviderScope(
          overrides: [
            docIntelFfiProvider.overrideWithValue(fakeFfi),
            appPathsProvider.overrideWith((Ref ref) async => testPaths),
            fileSelectorBackendProvider.overrideWithValue(
              _TestFileSelectorBackend(dummyManifest.path),
            ),
          ],
          child: MaterialApp(
            theme: AppTheme.light(),
            home: const Scaffold(body: ModelsScreen()),
          ),
        ),
      );
      await tester.pumpAndSettle();

      final FilledButton downloadBtn = tester.widget<FilledButton>(
        find.byKey(const Key('models-download-button')),
      );
      expect(downloadBtn.onPressed, isNull);
      expect(find.byKey(const Key('models-empty-state')), findsOneWidget);
      expect(tester.takeException(), isNull);
    }

    // Trigger offline bundle import cleanly on last mounted tree.
    await tester.tap(find.byKey(const Key('models-import-offline-button')));
    await tester.pumpAndSettle();

    expect(
      find.byKey(const Key('model-item-ppocr-v4-latin-tiny')),
      findsOneWidget,
    );
    expect(find.textContaining('Apache-2.0'), findsOneWidget);

    // Verify action works and emits status banner.
    final Finder verifyBtn =
        find.byKey(const Key('verify-model-ppocr-v4-latin-tiny'));
    await tester.ensureVisible(verifyBtn);
    await tester.pumpAndSettle();
    await tester.tap(verifyBtn);
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('models-status-banner')), findsOneWidget);

    // Rollback action switches cleanly to prior verified version (3.9.0).
    final Finder rollbackBtn =
        find.byKey(const Key('rollback-model-ppocr-v4-latin-tiny'));
    await tester.ensureVisible(rollbackBtn);
    await tester.pumpAndSettle();
    await tester.tap(rollbackBtn);
    await tester.pumpAndSettle();
    expect(find.textContaining('(3.9.0)'), findsOneWidget);

    // Remove action uninstalls cleanly back to empty state.
    final Finder removeBtn =
        find.byKey(const Key('remove-model-ppocr-v4-latin-tiny'));
    await tester.ensureVisible(removeBtn);
    await tester.pumpAndSettle();
    await tester.tap(removeBtn);
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('models-empty-state')), findsOneWidget);
  });

  testWidgets(
      'ModelsScreen allows opt-in HTTPS download only when Offline Lock is disabled and consent checked',
      (WidgetTester tester) async {
    final Directory tmpRoot =
        Directory.systemTemp.createTempSync('docintel_models_optin_');
    addTearDown(() {
      if (tmpRoot.existsSync()) {
        tmpRoot.deleteSync(recursive: true);
      }
    });

    final AppPaths testPaths = _syncTestPaths(tmpRoot);
    final _FakeModelsFfiService fakeFfi = _FakeModelsFfiService();

    await tester.pumpWidget(
      ProviderScope(
        overrides: [
          docIntelFfiProvider.overrideWithValue(fakeFfi),
          appPathsProvider.overrideWith((Ref ref) async => testPaths),
        ],
        child: MaterialApp(
          theme: AppTheme.dark(),
          home: const Scaffold(body: ModelsScreen()),
        ),
      ),
    );
    await tester.pumpAndSettle();

    // Disable Offline Lock through AppSettingsController.
    final BuildContext ctx = tester.element(find.byType(ModelsScreen));
    ProviderScope.containerOf(ctx)
        .read(appSettingsProvider.notifier)
        .setOfflineLock(false);
    await tester.pumpAndSettle();

    // Enter HTTPS URL and check opt-in consent box.
    await tester.enterText(
      find.byKey(const Key('models-manifest-url-field')),
      'https://models.example.org/manifest.json',
    );
    await tester.tap(find.byKey(const Key('models-optin-checkbox')));
    await tester.pumpAndSettle();

    final FilledButton dlBtn = tester.widget<FilledButton>(
      find.byKey(const Key('models-download-button')),
    );
    expect(dlBtn.onPressed, isNotNull);

    await tester.tap(find.byKey(const Key('models-download-button')));
    await tester.pumpAndSettle();

    expect(fakeFfi.lastDownloadCalled, isTrue);
    expect(find.byKey(const Key('model-item-dl-pack-standard')), findsOneWidget);
    expect(tester.takeException(), isNull);
  });
}
