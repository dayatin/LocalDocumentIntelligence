import 'dart:async';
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
  _TestFileSelectorBackend(this.pickedPath, {this.pickedName = 'manifest.json'});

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

class _FakeModelsFfiService extends DocIntelFfiService {
  final List<FfiInstalledModelRecord> _installed = <FfiInstalledModelRecord>[];
  FfiAppSettings _appSettings = const FfiAppSettings(
    offlineLockEnabled: true,
    themeMode: 'system',
    highContrastEnabled: false,
    accentPalette: 'slate_indigo',
    readerSepiaEnabled: false,
  );
  FfiWorkspaceSettings _workspaceSettings = const FfiWorkspaceSettings(
    preferredEp: 'auto',
    defaultOcrDpi: 150,
    defaultOcrLanguages: <String>['en'],
    defaultExportFormat: 'pdf',
    zeroEgressVerified: true,
    offlineSubsystemCount: 9,
  );
  bool lastDownloadCalled = false;
  bool simulatedTesseractAvailable = false;
  FfiModelPackageKind? lastSingleImportKind;
  String? lastCancelledJobId;
  bool holdDownloadForCancel = false;
  bool simulateIncompleteStream = false;
  Completer<void>? _cancelGate;

  @override
  Future<FfiAppSettings> getAppSettings({required String workspaceDir}) async =>
      _appSettings;

  @override
  Future<FfiAppSettings> saveAppSettings({
    required String workspaceDir,
    required FfiAppSettings settings,
  }) async {
    _appSettings = settings;
    return settings;
  }

  @override
  Future<FfiWorkspaceSettings> getWorkspaceSettings({
    required String workspaceDir,
  }) async =>
      _workspaceSettings;

  @override
  Future<FfiWorkspaceSettings> saveWorkspaceSettings({
    required String workspaceDir,
    required FfiWorkspaceSettings settings,
  }) async {
    _workspaceSettings = settings;
    return settings;
  }

  @override
  Future<FfiHardwareCapabilityReport> probeHardwareCapabilities() async {
    return FfiHardwareCapabilityReport(
      deviceTier: FfiDeviceTier.standardMobileOrLaptop,
      recommendedModelTier: FfiModelPackageTier.standard,
      os: 'windows',
      arch: 'x86_64',
      logicalCores: 8,
      physicalCoresEst: 4,
      totalRamMb: BigInt.from(8192),
      availableRamMb: BigInt.from(4096),
      memoryLoadPct: 50,
      simdFeatures: const <String>['avx2'],
      hasFastSimd: true,
      directmlSupported: true,
      coremlSupported: false,
      xnnpackSupported: true,
      npuDetected: false,
      availableProviders: const <String>['DirectML', 'XNNPACK', 'CPU'],
      adapterLabels: const <String>['Integrated GPU'],
      ortAvailable: true,
      ortLibraryPath: '/fake/onnxruntime.dll',
      peakRssBudgetMb: 900,
      tileCacheBudgetMb: 256,
      recommendedWorkers: 4,
      classificationReason: 'Test desktop profile',
    );
  }

  @override
  Future<FfiOcrEngineStatus> getOcrEngineStatus({
    required String modelsDir,
  }) async {
    final List<String> readyIds = _installed
        .map((FfiInstalledModelRecord r) => r.packageId)
        .toList();
    final bool paddleReady = readyIds.isNotEmpty;
    final bool anyReady = paddleReady || simulatedTesseractAvailable;
    return FfiOcrEngineStatus(
      ready: anyReady,
      ortAvailable: true,
      ortLibraryPath: '/fake/onnxruntime.dll',
      tesseractAvailable: simulatedTesseractAvailable,
      tesseractBinaryPath:
          simulatedTesseractAvailable ? 'C:/Program Files/Tesseract-OCR/tesseract.exe' : null,
      readyPackIds: readyIds,
      supportedLanguages: paddleReady
          ? const <String>['en']
          : (simulatedTesseractAvailable ? const <String>['en', 'fr'] : const <String>[]),
      activeBackend: paddleReady
          ? 'paddle_ort_v1'
          : (simulatedTesseractAvailable ? 'tesseract_cli_v1' : 'unavailable'),
      diagnosticMessage: paddleReady
          ? null
          : (simulatedTesseractAvailable
              ? 'Using local Tesseract fallback (2 language(s) ready).'
              : 'Install an OCR bundle to enable offline recognition.'),
    );
  }

  @override
  Future<List<FfiCuratedStarterPack>> listCuratedStarterPacks() async {
    return const <FfiCuratedStarterPack>[
      FfiCuratedStarterPack(
        packageId: 'ppocr-v4-en-tiny',
        displayName: 'PaddleOCR v4 English (Compact INT8)',
        description: 'Fast offline English OCR.',
        version: '4.0.0',
        kind: FfiModelPackageKind.ocrBundle,
        tier: FfiModelPackageTier.tiny,
        license: 'Apache-2.0',
        languages: <String>['en', 'latin'],
        estimatedSizeMb: 12,
        manifestUrl: 'https://models.example.org/ppocr-v4-en-tiny/manifest.json',
      ),
      FfiCuratedStarterPack(
        packageId: 'ppocr-v4-multi-standard',
        displayName: 'PaddleOCR v4 Multilingual (Standard)',
        description: 'Balanced multilingual OCR pack.',
        version: '4.1.0',
        kind: FfiModelPackageKind.ocrBundle,
        tier: FfiModelPackageTier.standard,
        license: 'Apache-2.0',
        languages: <String>['en', 'de', 'fr'],
        estimatedSizeMb: 28,
        manifestUrl: 'https://models.example.org/ppocr-v4-multi-standard/manifest.json',
      ),
    ];
  }

  @override
  Future<String> computeFileSha256({required String path}) async {
    return '0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef';
  }

  @override
  Future<bool> cancelJob(String jobId) async {
    lastCancelledJobId = jobId;
    if (_cancelGate != null && !_cancelGate!.isCompleted) {
      _cancelGate!.complete();
    }
    return true;
  }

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
  Future<FfiInstalledModelRecord> importOfflineModelFile({
    required String modelsDir,
    required String packageId,
    required String version,
    required String license,
    required FfiModelPackageKind kind,
    required FfiModelPackageTier tier,
    required String onnxPath,
    required String expectedSha256,
  }) async {
    lastSingleImportKind = kind;
    final FfiInstalledModelRecord rec = FfiInstalledModelRecord(
      packageId: packageId,
      version: version,
      kind: kind,
      tier: tier,
      license: license,
      languages: const <String>['en'],
      installDir: '$modelsDir/packages/$packageId/$version',
      source: FfiModelInstallSource.offlineLocalFile,
      totalBytes: BigInt.from(1024),
      verifiedSha256: expectedSha256,
      signerKeyId: null,
      signatureVerified: false,
      installedAtEpochSecs: BigInt.from(1700000002),
    );
    _installed.add(rec);
    return rec;
  }

  @override
  Stream<FfiModelDownloadEvent> streamDownloadVerifiedModelBundle({
    required String jobId,
    required String modelsDir,
    required String manifestUrl,
    required bool offlineLockEnabled,
    required bool userOptInConfirmed,
  }) async* {
    lastDownloadCalled = true;
    yield FfiModelDownloadEvent.started(jobId: jobId, manifestUrl: manifestUrl);
    yield FfiModelDownloadEvent.progress(
      jobId: jobId,
      packageId: 'dl-pack-standard',
      fileRelPath: 'det.onnx',
      bytesDownloaded: BigInt.from(2048),
      totalBytes: BigInt.from(4096),
      resumedFromBytes: BigInt.zero,
    );
    if (holdDownloadForCancel) {
      _cancelGate = Completer<void>();
      await _cancelGate!.future;
      throw StateError('Cancelled download job $jobId');
    }
    if (simulateIncompleteStream) {
      return;
    }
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
    yield FfiModelDownloadEvent.finished(jobId: jobId, record: rec);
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
      expect(find.text('1. Import local PDF / scans'), findsOneWidget);
      expect(tester.takeException(), isNull);
    }

    // Trigger offline bundle import cleanly on last mounted tree.
    await tester.tap(find.byKey(const Key('models-import-offline-button')));
    await tester.pumpAndSettle();

    expect(
      find.byKey(const Key('model-item-ppocr-v4-latin-tiny')),
      findsOneWidget,
    );
    expect(
      find.descendant(
        of: find.byKey(const Key('model-item-ppocr-v4-latin-tiny')),
        matching: find.textContaining('Apache-2.0'),
      ),
      findsOneWidget,
    );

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
    final Finder urlFieldFinder =
        find.byKey(const Key('models-manifest-url-field'));
    await tester.ensureVisible(urlFieldFinder);
    await tester.pumpAndSettle();
    await tester.enterText(
      urlFieldFinder,
      'https://models.example.org/manifest.json',
    );
    final Finder optInFinder = find.byKey(const Key('models-optin-checkbox'));
    await tester.ensureVisible(optInFinder);
    await tester.pumpAndSettle();
    await tester.tap(optInFinder);
    await tester.pumpAndSettle();

    final Finder dlBtnFinder = find.byKey(const Key('models-download-button'));
    await tester.ensureVisible(dlBtnFinder);
    await tester.pumpAndSettle();
    final FilledButton dlBtn = tester.widget<FilledButton>(dlBtnFinder);
    expect(dlBtn.onPressed, isNotNull);

    await tester.tap(dlBtnFinder);
    await tester.pumpAndSettle();

    expect(fakeFfi.lastDownloadCalled, isTrue);
    expect(find.byKey(const Key('model-item-dl-pack-standard')), findsOneWidget);
    expect(tester.takeException(), isNull);
  });

  testWidgets(
      'ModelsScreen renders hardware readiness, curated starter packs, streaming progress cancel, and kind/auto-SHA import',
      (WidgetTester tester) async {
    final Directory tmpRoot =
        Directory.systemTemp.createTempSync('docintel_models_v2_');
    addTearDown(() {
      if (tmpRoot.existsSync()) {
        tmpRoot.deleteSync(recursive: true);
      }
    });

    final AppPaths testPaths = _syncTestPaths(tmpRoot);
    final File dummyOnnx =
        File('${tmpRoot.path}${Platform.pathSeparator}table_rec.onnx')
          ..writeAsBytesSync(<int>[1, 2, 3, 4]);
    final _FakeModelsFfiService fakeFfi = _FakeModelsFfiService();

    await tester.pumpWidget(
      ProviderScope(
        overrides: [
          docIntelFfiProvider.overrideWithValue(fakeFfi),
          appPathsProvider.overrideWith((Ref ref) async => testPaths),
          fileSelectorBackendProvider.overrideWithValue(
            _TestFileSelectorBackend(
              dummyOnnx.path,
              pickedName: 'table_rec.onnx',
            ),
          ),
        ],
        child: MaterialApp(
          theme: AppTheme.light(),
          home: const Scaffold(body: ModelsScreen()),
        ),
      ),
    );
    await tester.pumpAndSettle();

    // 1. Hardware capability summary & curated starter packs rendered.
    expect(find.byKey(const Key('models-hardware-summary')), findsOneWidget);
    expect(find.byKey(const Key('models-device-tier-chip')), findsOneWidget);
    expect(find.textContaining('DirectML, XNNPACK, CPU'), findsOneWidget);
    expect(find.byKey(const Key('models-ocr-readiness-chip')), findsOneWidget);
    expect(find.byKey(const Key('models-starter-packs-card')), findsOneWidget);
    expect(find.text('Recommended'), findsOneWidget);

    // 2. Staging a curated pack manifest populates the HTTPS URL field.
    final Finder useUrlFinder =
        find.byKey(const Key('starter-pack-use-ppocr-v4-multi-standard'));
    await tester.ensureVisible(useUrlFinder);
    await tester.pumpAndSettle();
    await tester.tap(useUrlFinder);
    await tester.pumpAndSettle();
    final Finder urlFieldFinder =
        find.byKey(const Key('models-manifest-url-field'));
    await tester.ensureVisible(urlFieldFinder);
    await tester.pumpAndSettle();
    final TextField urlField = tester.widget<TextField>(urlFieldFinder);
    expect(
      urlField.controller?.text,
      contains('ppocr-v4-multi-standard/manifest.json'),
    );

    // 3. Single ONNX import auto-populates SHA-256 and respects Package Kind selection.
    final Finder importBtnFinder =
        find.byKey(const Key('models-import-offline-button'));
    await tester.ensureVisible(importBtnFinder);
    await tester.pumpAndSettle();
    await tester.tap(importBtnFinder);
    await tester.pumpAndSettle();
    expect(find.text('Offline Model Verification'), findsOneWidget);
    final TextField shaField = tester.widget<TextField>(
      find.widgetWithText(TextField, 'Expected SHA-256 (64 hex)'),
    );
    expect(shaField.controller?.text.length, 64);

    await tester.tap(find.byKey(const Key('single-import-kind-dropdown')));
    await tester.pumpAndSettle();
    await tester.tap(find.text('layoutOrTable').last);
    await tester.pumpAndSettle();
    await tester.tap(find.text('Import'));
    await tester.pumpAndSettle();
    expect(fakeFfi.lastSingleImportKind, FfiModelPackageKind.layoutOrTable);

    // 4. Streaming HTTPS download displays live progress bar and supports cooperative cancel.
    final BuildContext ctx = tester.element(find.byType(ModelsScreen));
    ProviderScope.containerOf(ctx)
        .read(appSettingsProvider.notifier)
        .setOfflineLock(false);
    await tester.pumpAndSettle();

    final Finder optInBox = find.byKey(const Key('models-optin-checkbox'));
    await tester.ensureVisible(optInBox);
    await tester.pumpAndSettle();
    await tester.tap(optInBox);
    await tester.pumpAndSettle();

    fakeFfi.holdDownloadForCancel = true;
    final Finder dlBtn = find.byKey(const Key('models-download-button'));
    await tester.ensureVisible(dlBtn);
    await tester.pumpAndSettle();
    await tester.tap(dlBtn);
    await tester.pump();
    await tester.pump();

    expect(
      find.byKey(const Key('models-download-progress-card')),
      findsOneWidget,
    );
    expect(find.textContaining('2.0 KiB / 4.0 KiB'), findsOneWidget);

    final Finder cancelDlBtn =
        find.byKey(const Key('models-download-cancel-button'));
    await tester.ensureVisible(cancelDlBtn);
    await tester.pumpAndSettle();
    await tester.tap(cancelDlBtn);
    await tester.pumpAndSettle();
    expect(fakeFfi.lastCancelledJobId, isNotNull);
    expect(
      find.byKey(const Key('models-download-progress-card')),
      findsNothing,
    );
    expect(tester.takeException(), isNull);
  });

  testWidgets(
      'ModelsScreen one-click OCR remediation handles inline Offline Lock toggle, detected Tesseract activation, starter pack unlock+download, and instant readiness refresh (1.1.2)',
      (WidgetTester tester) async {
    final Directory tmpRoot =
        Directory.systemTemp.createTempSync('docintel_models_remediate_');
    addTearDown(() {
      if (tmpRoot.existsSync()) {
        tmpRoot.deleteSync(recursive: true);
      }
    });

    final AppPaths testPaths = _syncTestPaths(tmpRoot);
    final _FakeModelsFfiService fakeFfi = _FakeModelsFfiService()
      ..simulatedTesseractAvailable = true;

    await tester.pumpWidget(
      ProviderScope(
        key: const ValueKey<String>('models-remediate-112-scope'),
        overrides: [
          docIntelFfiProvider.overrideWithValue(fakeFfi),
          appPathsProvider.overrideWith((Ref ref) async => testPaths),
        ],
        child: MaterialApp(
          theme: AppTheme.light(),
          home: const Scaffold(body: ModelsScreen()),
        ),
      ),
    );
    await tester.pumpAndSettle();

    // 1. Remediation card renders Tesseract detected chip & inline Offline Lock toggle.
    expect(find.byKey(const Key('models-remediation-card')), findsOneWidget);
    expect(find.byKey(const Key('models-tesseract-detected-chip')), findsOneWidget);
    expect(find.byKey(const Key('models-inline-offline-lock-switch')), findsOneWidget);

    // 2. Activating detected Tesseract refreshes OCR readiness cleanly.
    final Finder useTessBtn =
        find.byKey(const Key('models-use-tesseract-button'));
    await tester.ensureVisible(useTessBtn);
    await tester.tap(useTessBtn);
    await tester.pumpAndSettle();
    expect(find.textContaining('Local Tesseract CLI active'), findsOneWidget);

    // 3. One-click Unlock & Download Starter Pack disables Offline Lock, downloads, and upgrades OCR status to paddle_ort_v1.
    final Finder downloadRecBtn =
        find.byKey(const Key('models-remediate-download-button'));
    await tester.ensureVisible(downloadRecBtn);
    await tester.tap(downloadRecBtn);
    await tester.pumpAndSettle();

    expect(fakeFfi.lastDownloadCalled, isTrue);
    expect(find.textContaining('OCR Ready (paddle_ort_v1)'), findsOneWidget);
    expect(find.byKey(const Key('models-remediation-card')), findsNothing);
    expect(tester.takeException(), isNull);
  });

  testWidgets(
      'Curated Starter Pack Download button works without scrolling to bottom opt-in checkbox and never fakes completion on empty stream',
      (WidgetTester tester) async {
    final Directory tmpRoot =
        Directory.systemTemp.createTempSync('docintel_models_curated_direct_');
    addTearDown(() {
      if (tmpRoot.existsSync()) {
        tmpRoot.deleteSync(recursive: true);
      }
    });

    final AppPaths testPaths = _syncTestPaths(tmpRoot);
    final _FakeModelsFfiService fakeFfi = _FakeModelsFfiService()
      ..simulateIncompleteStream = true;

    await tester.pumpWidget(
      ProviderScope(
        key: const ValueKey<String>('models-curated-direct-scope'),
        overrides: [
          docIntelFfiProvider.overrideWithValue(fakeFfi),
          appPathsProvider.overrideWith((Ref ref) async => testPaths),
        ],
        child: MaterialApp(
          theme: AppTheme.light(),
          home: const Scaffold(body: ModelsScreen()),
        ),
      ),
    );
    await tester.pumpAndSettle();

    // 1. Direct starter-pack Download is enabled without checking the lower custom-URL checkbox.
    final Finder starterDownloadBtn =
        find.byKey(const Key('starter-pack-download-ppocr-v4-en-tiny'));
    await tester.ensureVisible(starterDownloadBtn);
    await tester.tap(starterDownloadBtn);
    await tester.pumpAndSettle();

    // When no Finished event arrives, never show misleading 'Model download completed.'.
    expect(fakeFfi.lastDownloadCalled, isTrue);
    expect(find.text('Model download completed.'), findsNothing);
    expect(find.byKey(const Key('models-error-banner')), findsOneWidget);

    // 2. Retry with complete stream succeeds cleanly.
    fakeFfi.simulateIncompleteStream = false;
    await tester.ensureVisible(starterDownloadBtn);
    await tester.tap(starterDownloadBtn);
    await tester.pumpAndSettle();

    expect(find.byKey(const Key('models-status-banner')), findsOneWidget);
    expect(find.textContaining('OCR Ready (paddle_ort_v1)'), findsOneWidget);
    expect(tester.takeException(), isNull);
  });
}
