import 'dart:io';

import 'package:docintel_app/app.dart';
import 'package:docintel_app/core/ffi/docintel_ffi_service.dart';
import 'package:docintel_app/core/settings/app_settings_controller.dart';
import 'package:docintel_app/core/settings/processing_profile_controller.dart';
import 'package:docintel_app/core/theme/app_theme.dart';
import 'package:docintel_app/core/theme/app_tokens.dart';
import 'package:docintel_app/features/library/library_controller.dart';
import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart';
import 'package:flutter_test/flutter_test.dart';

class _InMemoryDurableStore extends AppSettingsStore {
  FfiAppSettings _persisted = const FfiAppSettings(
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
  FfiStorageCacheStats _storageStats = FfiStorageCacheStats(
    workspaceDir: '/tmp/docintel_workspace',
    libraryDbBytes: BigInt.from(24576),
    blobsDirBytes: BigInt.from(1048576),
    blobFileCount: 6,
    modelsDirBytes: BigInt.from(5242880),
    tileCacheUsedBytes: BigInt.from(65536),
    tileCacheMaxBytes: BigInt.from(67108864),
    tileCacheEntries: BigInt.from(12),
    openPdfHandles: 1,
  );
  int saveCalls = 0;
  int workspaceSaveCalls = 0;
  int clearCacheCalls = 0;
  int epBenchCalls = 0;
  bool returnNullEpBench = false;
  final List<FfiProcessingProfile> _profiles = buildCanonicalProcessingPresets();
  String _activeProfileId = kPresetIdCleanDigitalBook;

  @override
  Future<FfiProcessingProfilesSnapshot?> loadProcessingProfiles() async =>
      FfiProcessingProfilesSnapshot(
        profiles: List<FfiProcessingProfile>.from(_profiles),
        activeProfileId: _activeProfileId,
      );

  @override
  Future<FfiProcessingProfilesSnapshot?> saveProcessingProfile(
    FfiProcessingProfile profile, {
    bool setActive = true,
  }) async {
    final int idx =
        _profiles.indexWhere((FfiProcessingProfile p) => p.id == profile.id);
    if (idx >= 0) {
      _profiles[idx] = profile;
    } else {
      _profiles.add(profile);
    }
    if (setActive) {
      _activeProfileId = profile.id;
    }
    return loadProcessingProfiles();
  }

  @override
  Future<FfiProcessingProfilesSnapshot?> setActiveProcessingProfile(
    String profileId,
  ) async {
    if (_profiles.any((FfiProcessingProfile p) => p.id == profileId)) {
      _activeProfileId = profileId;
    }
    return loadProcessingProfiles();
  }

  @override
  Future<FfiProcessingProfilesSnapshot?> deleteProcessingProfile(
    String profileId,
  ) async {
    _profiles.removeWhere(
      (FfiProcessingProfile p) => p.id == profileId && !p.isBuiltin,
    );
    if (_activeProfileId == profileId) {
      _activeProfileId = kPresetIdCleanDigitalBook;
    }
    return loadProcessingProfiles();
  }

  @override
  Future<FfiAppSettings> load() async => _persisted;

  @override
  Future<FfiAppSettings> save(FfiAppSettings settings) async {
    saveCalls += 1;
    _persisted = settings;
    return _persisted;
  }

  @override
  Future<FfiWorkspaceSettings?> loadWorkspaceSettings() async =>
      _workspaceSettings;

  @override
  Future<FfiWorkspaceSettings?> saveWorkspaceSettings(
    FfiWorkspaceSettings settings,
  ) async {
    workspaceSaveCalls += 1;
    _workspaceSettings = settings;
    return _workspaceSettings;
  }

  @override
  Future<FfiStorageCacheStats?> loadStorageStats() async => _storageStats;

  @override
  Future<FfiTileCacheStats?> clearRuntimeCaches() async {
    clearCacheCalls += 1;
    _storageStats = FfiStorageCacheStats(
      workspaceDir: _storageStats.workspaceDir,
      libraryDbBytes: _storageStats.libraryDbBytes,
      blobsDirBytes: _storageStats.blobsDirBytes,
      blobFileCount: _storageStats.blobFileCount,
      modelsDirBytes: _storageStats.modelsDirBytes,
      tileCacheUsedBytes: BigInt.zero,
      tileCacheMaxBytes: _storageStats.tileCacheMaxBytes,
      tileCacheEntries: BigInt.zero,
      openPdfHandles: 0,
    );
    return FfiTileCacheStats(
      entryCount: BigInt.zero,
      residentBytes: BigInt.zero,
      maxBytes: _storageStats.tileCacheMaxBytes,
      hits: BigInt.zero,
      misses: BigInt.zero,
      evictions: BigInt.zero,
    );
  }

  @override
  Future<FfiEpBenchmarkReport?> runEpMicroBenchmark({
    String? preferredEp,
  }) async {
    epBenchCalls += 1;
    if (returnNullEpBench) {
      return null;
    }
    return FfiEpBenchmarkReport(
      requestedEp: preferredEp ?? 'auto',
      bestEp: 'XNNPACK',
      recommendedEpPref: 'xnnpack',
      ortAvailable: true,
      cpuMedianUs: BigInt.from(900),
      totalElapsedMs: 142.5,
      warmupRuns: 2,
      benchRuns: 10,
      candidates: <FfiEpBenchmarkEntry>[
        FfiEpBenchmarkEntry(
          provider: 'CPU',
          prefSlug: 'cpu',
          availableOnHost: true,
          executed: true,
          selected: false,
          medianUs: BigInt.from(900),
          speedupVsCpu: 1.0,
          parityPassed: true,
          maxAbsDiff: 0.0,
          statusNote: 'Deterministic CPU reference baseline',
        ),
        FfiEpBenchmarkEntry(
          provider: 'DirectML',
          prefSlug: 'directml',
          availableOnHost: false,
          executed: false,
          selected: false,
          medianUs: BigInt.zero,
          speedupVsCpu: 0.0,
          parityPassed: true,
          maxAbsDiff: 0.0,
          statusNote: 'Skipped: DirectML not supported on host OS/hardware',
        ),
        FfiEpBenchmarkEntry(
          provider: 'CoreML',
          prefSlug: 'coreml',
          availableOnHost: false,
          executed: false,
          selected: false,
          medianUs: BigInt.zero,
          speedupVsCpu: 0.0,
          parityPassed: true,
          maxAbsDiff: 0.0,
          statusNote: 'Skipped: CoreML not supported on host OS/hardware',
        ),
        FfiEpBenchmarkEntry(
          provider: 'XNNPACK',
          prefSlug: 'xnnpack',
          availableOnHost: true,
          executed: true,
          selected: true,
          medianUs: BigInt.from(420),
          speedupVsCpu: 2.14,
          parityPassed: true,
          maxAbsDiff: 0.000012,
          statusNote: '2.14x vs CPU · parity OK',
        ),
      ],
    );
  }
}

class _OfflineSafeMockFfi extends DocIntelFfiService {
  @override
  Future<void> ensureInitialized({ExternalLibrary? externalLibrary}) async {}

  @override
  Future<FfiLibraryWorkspaceOverview> getLibraryWorkspace({
    required String workspaceDir,
    String? tagFilter,
  }) async =>
      const FfiLibraryWorkspaceOverview(
        documents: <FfiLibraryDocument>[],
        availableTags: <String>[],
        indexedPageCount: 0,
      );

  @override
  Future<List<FfiInstalledModelRecord>> listInstalledModels({
    required String modelsDir,
  }) async =>
      const <FfiInstalledModelRecord>[];
}

void main() {
  testWidgets(
      'ThemeMode, High Contrast, and Offline Lock settings persist across simulated app restart and lock blocks downloads (REQ-UX-008, REQ-SEC-003)',
      (WidgetTester tester) async {
    tester.view.physicalSize = const Size(1280, 900);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);

    final Directory tmpDir =
        Directory.systemTemp.createTempSync('docintel_settings_restart_');
    addTearDown(() {
      if (tmpDir.existsSync()) {
        tmpDir.deleteSync(recursive: true);
      }
    });

    final _InMemoryDurableStore durableStore = _InMemoryDurableStore();

    // Launch Session #1
    await tester.pumpWidget(
      ProviderScope(
        key: const ValueKey<String>('session-1'),
        overrides: [
          docIntelFfiProvider.overrideWithValue(_OfflineSafeMockFfi()),
          libraryWorkspaceDirOverrideProvider.overrideWithValue(tmpDir.path),
          appSettingsStoreProvider.overrideWithValue(durableStore),
        ],
        child: const DocIntelApp(),
      ),
    );
    await tester.pumpAndSettle();

    // Navigate to Settings and change ThemeMode -> Dark, High Contrast -> ON, Offline Lock -> OFF.
    await tester.tap(find.text('Settings'));
    await tester.pumpAndSettle();

    await tester.tap(find.text('Dark'));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const Key('settings-high-contrast-switch')));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(const Key('settings-offline-lock-switch')));
    await tester.pumpAndSettle();

    expect(durableStore.saveCalls, greaterThanOrEqualTo(3));

    // Simulate full App Restart (brand-new ProviderScope reading from durableStore).
    await tester.pumpWidget(
      ProviderScope(
        key: const ValueKey<String>('session-2'),
        overrides: [
          docIntelFfiProvider.overrideWithValue(_OfflineSafeMockFfi()),
          libraryWorkspaceDirOverrideProvider.overrideWithValue(tmpDir.path),
          appSettingsStoreProvider.overrideWithValue(durableStore),
        ],
        child: const DocIntelApp(),
      ),
    );
    await tester.pumpAndSettle();

    final MaterialApp restartedApp =
        tester.widget<MaterialApp>(find.byType(MaterialApp));
    expect(restartedApp.themeMode, ThemeMode.dark);
    expect(
      restartedApp.darkTheme?.colorScheme.surface,
      AppTheme.highContrastDark().colorScheme.surface,
    );
    expect(find.text('Local Only'), findsOneWidget);

    // Re-enable Offline Lock -> restart Session #3 -> verify Models download controls remain locked.
    await tester.tap(find.text('Settings'));
    await tester.pumpAndSettle();
    expect(
      find.textContaining('persisted in SQLite'),
      findsOneWidget,
    );
    await tester.tap(find.byKey(const Key('settings-offline-lock-switch')));
    await tester.pumpAndSettle();

    await tester.pumpWidget(
      ProviderScope(
        key: const ValueKey<String>('session-3'),
        overrides: [
          docIntelFfiProvider.overrideWithValue(_OfflineSafeMockFfi()),
          libraryWorkspaceDirOverrideProvider.overrideWithValue(tmpDir.path),
          appSettingsStoreProvider.overrideWithValue(durableStore),
        ],
        child: const DocIntelApp(),
      ),
    );
    await tester.pumpAndSettle();

    expect(find.text('Offline Lock'), findsOneWidget);
    await tester.tap(find.text('Models'));
    await tester.pumpAndSettle();

    final FilledButton dlBtn = tester.widget<FilledButton>(
      find.byKey(const Key('models-download-button')),
    );
    expect(dlBtn.onPressed, isNull);
    final TextField urlField = tester.widget<TextField>(
      find.byKey(const Key('models-manifest-url-field')),
    );
    expect(urlField.enabled, isFalse);
  });

  testWidgets(
      'SettingsScreen persists EP, OCR DPI/languages, export defaults, shows storage/zero-egress stats, and clears cache (v2-5.2.1)',
      (WidgetTester tester) async {
    tester.view.physicalSize = const Size(1280, 900);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.reset);

    final Directory tmpDir =
        Directory.systemTemp.createTempSync('docintel_settings_v252_');
    addTearDown(() {
      if (tmpDir.existsSync()) {
        tmpDir.deleteSync(recursive: true);
      }
    });

    final _InMemoryDurableStore durableStore = _InMemoryDurableStore();

    await tester.pumpWidget(
      ProviderScope(
        key: const ValueKey<String>('settings-v252-session-1'),
        overrides: [
          docIntelFfiProvider.overrideWithValue(_OfflineSafeMockFfi()),
          libraryWorkspaceDirOverrideProvider.overrideWithValue(tmpDir.path),
          appSettingsStoreProvider.overrideWithValue(durableStore),
        ],
        child: const DocIntelApp(),
      ),
    );
    await tester.pumpAndSettle();

    await tester.tap(find.text('Settings'));
    await tester.pumpAndSettle();

    expect(find.byKey(const Key('settings-privacy-status-card')), findsOneWidget);
    expect(find.byKey(const Key('settings-zero-egress-summary')), findsOneWidget);
    expect(find.textContaining('9 core & FFI subsystems'), findsOneWidget);

    for (final Key target in <Key>[
      const Key('settings-ep-directml'),
      const Key('settings-ocr-dpi-200'),
      const Key('settings-ocr-lang-es'),
      const Key('settings-export-fmt-docx'),
    ]) {
      final Finder finder = find.byKey(target);
      await tester.ensureVisible(finder);
      await tester.tap(finder);
      await tester.pumpAndSettle();
    }

    expect(durableStore.workspaceSaveCalls, greaterThanOrEqualTo(4));

    final Finder tileStatFinder = find.byKey(const Key('settings-stat-tilecache'));
    await tester.ensureVisible(tileStatFinder);
    expect(find.byKey(const Key('settings-stat-db')), findsOneWidget);
    expect(find.byKey(const Key('settings-stat-blobs')), findsOneWidget);
    expect(find.byKey(const Key('settings-stat-models')), findsOneWidget);
    expect(find.textContaining('12 entries'), findsOneWidget);

    final Finder clearCacheBtn =
        find.byKey(const Key('settings-clear-cache-button'));
    await tester.ensureVisible(clearCacheBtn);
    await tester.tap(clearCacheBtn);
    await tester.pumpAndSettle();

    expect(durableStore.clearCacheCalls, equals(1));
    expect(find.textContaining('0 entries'), findsOneWidget);
    expect(find.byKey(const Key('settings-status-message')), findsOneWidget);

    // Simulated restart: verify persisted workspace preferences hydrate cleanly.
    await tester.pumpWidget(
      ProviderScope(
        key: const ValueKey<String>('settings-v252-session-2'),
        overrides: [
          docIntelFfiProvider.overrideWithValue(_OfflineSafeMockFfi()),
          libraryWorkspaceDirOverrideProvider.overrideWithValue(tmpDir.path),
          appSettingsStoreProvider.overrideWithValue(durableStore),
        ],
        child: const DocIntelApp(),
      ),
    );
    await tester.pumpAndSettle();

    await tester.tap(find.text('Settings'));
    await tester.pumpAndSettle();

    expect(
      tester.widget<ChoiceChip>(find.byKey(const Key('settings-ep-directml'))).selected,
      isTrue,
    );
    expect(
      tester.widget<ChoiceChip>(find.byKey(const Key('settings-ocr-dpi-200'))).selected,
      isTrue,
    );
    expect(
      tester.widget<FilterChip>(find.byKey(const Key('settings-ocr-lang-es'))).selected,
      isTrue,
    );
    expect(
      tester.widget<ChoiceChip>(find.byKey(const Key('settings-export-fmt-docx'))).selected,
      isTrue,
    );
    expect(tester.takeException(), isNull);
  });

  testWidgets(
      'SettingsScreen 1-second EP Micro-Benchmark compares latency/parity, applies fastest EP, and handles errors cleanly (v1.1-2.3.1)',
      (WidgetTester tester) async {
    tester.view.physicalSize = const Size(1280, 900);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.reset);

    final Directory tmpDir =
        Directory.systemTemp.createTempSync('docintel_settings_ep_bench_');
    addTearDown(() {
      if (tmpDir.existsSync()) {
        tmpDir.deleteSync(recursive: true);
      }
    });

    final _InMemoryDurableStore durableStore = _InMemoryDurableStore();

    await tester.pumpWidget(
      ProviderScope(
        key: const ValueKey<String>('settings-ep-bench-scope'),
        overrides: [
          docIntelFfiProvider.overrideWithValue(_OfflineSafeMockFfi()),
          libraryWorkspaceDirOverrideProvider.overrideWithValue(tmpDir.path),
          appSettingsStoreProvider.overrideWithValue(durableStore),
        ],
        child: const DocIntelApp(),
      ),
    );
    await tester.pumpAndSettle();

    await tester.tap(find.text('Settings'));
    await tester.pumpAndSettle();

    // Unavailable error diagnostic surfaced when benchmark store returns null.
    durableStore.returnNullEpBench = true;
    final Finder benchBtn =
        find.byKey(const Key('settings-run-ep-bench-button'));
    await tester.ensureVisible(benchBtn);
    await tester.tap(benchBtn);
    await tester.pumpAndSettle();
    expect(durableStore.epBenchCalls, equals(1));
    expect(find.byKey(const Key('settings-ep-benchmark-error')), findsOneWidget);

    // Live benchmark pass renders CPU vs accelerator latency, speedup, parity, and applies fastest EP.
    durableStore.returnNullEpBench = false;
    await tester.tap(benchBtn);
    await tester.pumpAndSettle();

    expect(durableStore.epBenchCalls, equals(2));
    expect(find.byKey(const Key('settings-ep-benchmark-error')), findsNothing);
    expect(
      find.byKey(const Key('settings-ep-benchmark-results')),
      findsOneWidget,
    );
    expect(
      find.textContaining('Fastest: XNNPACK'),
      findsOneWidget,
    );
    expect(find.byKey(const Key('settings-ep-bench-row-cpu')), findsOneWidget);
    expect(
      find.byKey(const Key('settings-ep-bench-row-xnnpack')),
      findsOneWidget,
    );
    expect(find.textContaining('2.14x vs CPU'), findsOneWidget);

    final Finder applyBtn =
        find.byKey(const Key('settings-apply-best-ep-button'));
    await tester.ensureVisible(applyBtn);
    await tester.tap(applyBtn);
    await tester.pumpAndSettle();

    expect(
      tester
          .widget<ChoiceChip>(find.byKey(const Key('settings-ep-xnnpack')))
          .selected,
      isTrue,
    );
    expect(find.byKey(const Key('settings-apply-best-ep-button')), findsNothing);

    // Verify compact mobile width renders benchmark panel without overflow.
    tester.view.physicalSize = const Size(390, 844);
    await tester.pumpAndSettle();
    expect(
      find.byKey(const Key('settings-ep-benchmark-results')),
      findsOneWidget,
    );
    expect(tester.takeException(), isNull);
  });

  testWidgets(
      'SettingsScreen switches Accent Palettes and Warm Paper Sepia Reader Mode persisting across restart (v1.1-3.3.1)',
      (WidgetTester tester) async {
    final _InMemoryDurableStore durableStore = _InMemoryDurableStore();

    tester.view.physicalSize = const Size(1280, 820);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.reset);

    await tester.pumpWidget(
      ProviderScope(
        key: const ValueKey<String>('palette-sepia-boot-1'),
        overrides: [
          appSettingsStoreProvider.overrideWithValue(durableStore),
          docIntelFfiProvider.overrideWithValue(_OfflineSafeMockFfi()),
          libraryWorkspaceDirOverrideProvider.overrideWithValue('C:/tmp/ws'),
          modelsDirOverrideProvider.overrideWithValue('C:/tmp/models'),
        ],
        child: const DocIntelApp(),
      ),
    );
    await tester.pumpAndSettle();

    await tester.tap(find.text('Settings'));
    await tester.pumpAndSettle();

    expect(
      tester
          .widget<ChoiceChip>(
              find.byKey(const Key('settings-palette-slate-indigo')))
          .selected,
      isTrue,
    );

    // Select Warm Paper Sepia palette + enable Reader Mode switch.
    final Finder sepiaChip = find.byKey(const Key('settings-palette-warm-sepia'));
    await tester.ensureVisible(sepiaChip);
    await tester.tap(sepiaChip);
    await tester.pumpAndSettle();

    final Finder sepiaSwitch =
        find.byKey(const Key('settings-reader-sepia-switch'));
    await tester.ensureVisible(sepiaSwitch);
    await tester.tap(sepiaSwitch);
    await tester.pumpAndSettle();

    expect(durableStore._persisted.accentPalette, 'warm_sepia');
    expect(durableStore._persisted.readerSepiaEnabled, isTrue);

    final MaterialApp liveApp =
        tester.widget<MaterialApp>(find.byType(MaterialApp));
    expect(
      liveApp.theme?.colorScheme.surface,
      AppTheme.light(
        palette: AppAccentPalette.warmSepia,
        readerSepia: true,
      ).colorScheme.surface,
    );
    expect(
      liveApp.theme?.extension<DocIntelReaderColors>()?.readerSepiaActive,
      isTrue,
    );

    // Also verify Emerald Privacy selection.
    final Finder emeraldChip =
        find.byKey(const Key('settings-palette-emerald-privacy'));
    await tester.ensureVisible(emeraldChip);
    await tester.tap(emeraldChip);
    await tester.pumpAndSettle();
    expect(durableStore._persisted.accentPalette, 'emerald_privacy');

    // Simulated cold restart hydrates Emerald Privacy + Reader Sepia directly from persisted store.
    await tester.pumpWidget(
      ProviderScope(
        key: const ValueKey<String>('palette-sepia-boot-2'),
        overrides: [
          appSettingsStoreProvider.overrideWithValue(durableStore),
          docIntelFfiProvider.overrideWithValue(_OfflineSafeMockFfi()),
          libraryWorkspaceDirOverrideProvider.overrideWithValue('C:/tmp/ws'),
          modelsDirOverrideProvider.overrideWithValue('C:/tmp/models'),
        ],
        child: const DocIntelApp(),
      ),
    );
    await tester.pumpAndSettle();

    await tester.tap(find.text('Settings'));
    await tester.pumpAndSettle();

    expect(
      tester
          .widget<ChoiceChip>(
              find.byKey(const Key('settings-palette-emerald-privacy')))
          .selected,
      isTrue,
    );
    expect(
      tester.widget<SwitchListTile>(sepiaSwitch).value,
      isTrue,
    );
    expect(tester.takeException(), isNull);
  });

  testWidgets(
      'SettingsScreen switches built-in presets, edits full ProcessingProfile controls, and persists Custom preset across restart (4.1.2)',
      (WidgetTester tester) async {
    tester.view.physicalSize = const Size(1280, 900);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.reset);

    final _InMemoryDurableStore durableStore = _InMemoryDurableStore();

    await tester.pumpWidget(
      ProviderScope(
        key: const ValueKey<String>('profiles-settings-boot-1'),
        overrides: [
          appSettingsStoreProvider.overrideWithValue(durableStore),
          docIntelFfiProvider.overrideWithValue(_OfflineSafeMockFfi()),
          libraryWorkspaceDirOverrideProvider.overrideWithValue('C:/tmp/ws'),
          modelsDirOverrideProvider.overrideWithValue('C:/tmp/models'),
        ],
        child: const DocIntelApp(),
      ),
    );
    await tester.pumpAndSettle();

    await tester.tap(find.text('Settings'));
    await tester.pumpAndSettle();

    final Finder profilesCard =
        find.byKey(const Key('settings-processing-profiles-card'));
    await tester.ensureVisible(profilesCard);
    expect(profilesCard, findsOneWidget);

    // Switch to Archival High-Accuracy built-in preset.
    final Finder archivalChip =
        find.byKey(const Key('profile-chip-$kPresetIdArchivalHighAccuracy'));
    await tester.ensureVisible(archivalChip);
    await tester.tap(archivalChip);
    await tester.pumpAndSettle();
    expect(durableStore._activeProfileId, kPresetIdArchivalHighAccuracy);

    // Toggle adaptive B&W threshold & JPEG compression -> marks working profile as Custom.
    final Finder thresholdChip =
        find.byKey(const Key('profile-restore-adaptive-threshold'));
    await tester.ensureVisible(thresholdChip);
    await tester.tap(thresholdChip);
    await tester.pumpAndSettle();

    final Finder saveCustomBtn =
        find.byKey(const Key('profile-editor-save-custom'));
    await tester.ensureVisible(saveCustomBtn);
    await tester.tap(saveCustomBtn);
    await tester.pumpAndSettle();

    await tester.enterText(
      find.byKey(const Key('profile-custom-name-input')),
      'Custom Legal B&W',
    );
    await tester.tap(find.byKey(const Key('profile-custom-save-confirm')));
    await tester.pumpAndSettle();

    expect(
      durableStore._profiles
          .any((FfiProcessingProfile p) => p.name == 'Custom Legal B&W'),
      isTrue,
    );
    final String savedCustomId = durableStore._activeProfileId;

    // Cold restart hydrates the persisted custom SQLite profile automatically.
    await tester.pumpWidget(
      ProviderScope(
        key: const ValueKey<String>('profiles-settings-boot-2'),
        overrides: [
          appSettingsStoreProvider.overrideWithValue(durableStore),
          docIntelFfiProvider.overrideWithValue(_OfflineSafeMockFfi()),
          libraryWorkspaceDirOverrideProvider.overrideWithValue('C:/tmp/ws'),
          modelsDirOverrideProvider.overrideWithValue('C:/tmp/models'),
        ],
        child: const DocIntelApp(),
      ),
    );
    await tester.pumpAndSettle();

    await tester.tap(find.text('Settings'));
    await tester.pumpAndSettle();

    final Finder persistedCustomChip =
        find.byKey(Key('profile-chip-$savedCustomId'));
    await tester.ensureVisible(persistedCustomChip);
    expect(tester.widget<ChoiceChip>(persistedCustomChip).selected, isTrue);

    // Delete custom profile reverts cleanly to Clean Digital Book.
    final Finder deleteBtn =
        find.byKey(const Key('profile-delete-custom-button'));
    await tester.ensureVisible(deleteBtn);
    await tester.tap(deleteBtn);
    await tester.pumpAndSettle();
    expect(find.byKey(Key('profile-chip-$savedCustomId')), findsNothing);
    expect(tester.takeException(), isNull);
  });
}
