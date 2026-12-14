import 'dart:async';
import 'dart:io';

import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../features/library/library_controller.dart';
import '../ffi/docintel_ffi_service.dart';
import '../platform/app_paths.dart';
import '../theme/theme_controller.dart';

/// Persistence contract for application privacy & appearance preferences (`REQ-UX-008`, `REQ-SEC-003`).
abstract class AppSettingsStore {
  Future<FfiAppSettings> load();
  Future<FfiAppSettings> save(FfiAppSettings settings);
}

/// Production SQLite-backed store delegating to `docintel-ffi` -> `docintel-storage`.
class FfiAppSettingsStore implements AppSettingsStore {
  FfiAppSettingsStore(this._ref);

  final Ref _ref;

  Future<String> _resolveWorkspaceDir() async {
    final String? override = _ref.read(libraryWorkspaceDirOverrideProvider);
    if (override != null && override.trim().isNotEmpty) {
      return override.trim();
    }
    final AppPaths paths = await _ref.read(appPathsProvider.future);
    return '${paths.dataDir.path}${Platform.pathSeparator}library_workspace';
  }

  @override
  Future<FfiAppSettings> load() async {
    final String wsDir = await _resolveWorkspaceDir();
    return _ref.read(docIntelFfiProvider).getAppSettings(workspaceDir: wsDir);
  }

  @override
  Future<FfiAppSettings> save(FfiAppSettings settings) async {
    final String wsDir = await _resolveWorkspaceDir();
    return _ref.read(docIntelFfiProvider).saveAppSettings(
          workspaceDir: wsDir,
          settings: settings,
        );
  }
}

final Provider<AppSettingsStore> appSettingsStoreProvider =
    Provider<AppSettingsStore>((Ref ref) => FfiAppSettingsStore(ref));

String themeModeToStorageString(ThemeMode mode) => switch (mode) {
      ThemeMode.system => 'system',
      ThemeMode.light => 'light',
      ThemeMode.dark => 'dark',
    };

ThemeMode themeModeFromStorageString(String raw) =>
    switch (raw.trim().toLowerCase()) {
      'light' => ThemeMode.light,
      'dark' => ThemeMode.dark,
      _ => ThemeMode.system,
    };

/// Application privacy and runtime preferences (`REQ-UX-008`, `REQ-SEC-003`).
@immutable
class AppSettingsState {
  const AppSettingsState({
    this.offlineLockEnabled = true,
    this.highContrastEnabled = false,
    this.isHydrated = false,
    this.isPersisted = false,
  });

  /// When true, even optional model/language-pack HTTPS downloads are blocked;
  /// models may only be imported from local files.
  final bool offlineLockEnabled;

  /// Enables enhanced-contrast surface/border palette (`REQ-UX-007`).
  final bool highContrastEnabled;

  /// True once startup hydration from persistent storage has finished.
  final bool isHydrated;

  /// True when settings are verified stored in persistent local SQLite.
  final bool isPersisted;

  AppSettingsState copyWith({
    bool? offlineLockEnabled,
    bool? highContrastEnabled,
    bool? isHydrated,
    bool? isPersisted,
  }) {
    return AppSettingsState(
      offlineLockEnabled: offlineLockEnabled ?? this.offlineLockEnabled,
      highContrastEnabled: highContrastEnabled ?? this.highContrastEnabled,
      isHydrated: isHydrated ?? this.isHydrated,
      isPersisted: isPersisted ?? this.isPersisted,
    );
  }

  @override
  bool operator ==(Object other) {
    return other is AppSettingsState &&
        other.offlineLockEnabled == offlineLockEnabled &&
        other.highContrastEnabled == highContrastEnabled &&
        other.isHydrated == isHydrated &&
        other.isPersisted == isPersisted;
  }

  @override
  int get hashCode =>
      offlineLockEnabled.hashCode ^
      highContrastEnabled.hashCode ^
      isHydrated.hashCode ^
      isPersisted.hashCode;
}

class AppSettingsController extends Notifier<AppSettingsState> {
  @override
  AppSettingsState build() => const AppSettingsState();

  /// Restores persisted SQLite settings on app launch without failing headless shells.
  Future<void> hydrate() async {
    try {
      final AppSettingsStore store = ref.read(appSettingsStoreProvider);
      final FfiAppSettings loaded = await store.load();
      if (!ref.mounted) {
        return;
      }
      state = state.copyWith(
        offlineLockEnabled: loaded.offlineLockEnabled,
        highContrastEnabled: loaded.highContrastEnabled,
        isHydrated: true,
        isPersisted: true,
      );
      ref
          .read(themeModeProvider.notifier)
          .applyPersistedThemeMode(themeModeFromStorageString(loaded.themeMode));
    } catch (_) {
      if (ref.mounted) {
        state = state.copyWith(isHydrated: true, isPersisted: false);
      }
    }
  }

  Future<void> _persist({ThemeMode? themeOverride}) async {
    try {
      final AppSettingsStore store = ref.read(appSettingsStoreProvider);
      final ThemeMode activeTheme =
          themeOverride ?? ref.read(themeModeProvider);
      await store.save(
        FfiAppSettings(
          offlineLockEnabled: state.offlineLockEnabled,
          themeMode: themeModeToStorageString(activeTheme),
          highContrastEnabled: state.highContrastEnabled,
        ),
      );
      if (ref.mounted) {
        state = state.copyWith(isPersisted: true);
      }
    } catch (_) {
      // Safe non-fatal fallback when FFI bridge or app paths are unavailable in headless unit tests.
    }
  }

  Future<void> setOfflineLock(bool enabled) async {
    state = state.copyWith(offlineLockEnabled: enabled);
    await _persist();
  }

  Future<void> toggleOfflineLock() async {
    state = state.copyWith(offlineLockEnabled: !state.offlineLockEnabled);
    await _persist();
  }

  Future<void> setHighContrast(bool enabled) async {
    state = state.copyWith(highContrastEnabled: enabled);
    await _persist();
  }

  Future<void> persistThemeMode(ThemeMode mode) => _persist(themeOverride: mode);
}

final NotifierProvider<AppSettingsController, AppSettingsState>
    appSettingsProvider =
    NotifierProvider<AppSettingsController, AppSettingsState>(
  AppSettingsController.new,
);
