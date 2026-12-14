import 'dart:io';

import 'package:docintel_app/app.dart';
import 'package:docintel_app/core/ffi/docintel_ffi_service.dart';
import 'package:docintel_app/core/settings/app_settings_controller.dart';
import 'package:docintel_app/core/theme/app_theme.dart';
import 'package:docintel_app/features/library/library_controller.dart';
import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart';
import 'package:flutter_test/flutter_test.dart';

class _InMemoryDurableStore implements AppSettingsStore {
  FfiAppSettings _persisted = const FfiAppSettings(
    offlineLockEnabled: true,
    themeMode: 'system',
    highContrastEnabled: false,
  );
  int saveCalls = 0;

  @override
  Future<FfiAppSettings> load() async => _persisted;

  @override
  Future<FfiAppSettings> save(FfiAppSettings settings) async {
    saveCalls += 1;
    _persisted = settings;
    return _persisted;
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
}
