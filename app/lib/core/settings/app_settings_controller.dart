import 'dart:async';
import 'dart:io';

import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../features/library/library_controller.dart';
import '../ffi/docintel_ffi_service.dart';
import '../platform/app_paths.dart';
import '../theme/app_tokens.dart';
import '../theme/theme_controller.dart';

/// Persistence contract for application privacy & appearance preferences (`REQ-UX-008`, `REQ-SEC-003`).
abstract class AppSettingsStore {
  Future<FfiAppSettings> load();
  Future<FfiAppSettings> save(FfiAppSettings settings);

  Future<FfiWorkspaceSettings?> loadWorkspaceSettings() async => null;
  Future<FfiWorkspaceSettings?> saveWorkspaceSettings(
    FfiWorkspaceSettings settings,
  ) async =>
      settings;
  Future<FfiStorageCacheStats?> loadStorageStats() async => null;
  Future<FfiTileCacheStats?> clearRuntimeCaches() async => null;
  Future<FfiEpBenchmarkReport?> runEpMicroBenchmark({
    String? preferredEp,
  }) async =>
      null;
  Future<FfiProcessingProfilesSnapshot?> loadProcessingProfiles() async => null;
  Future<FfiProcessingProfilesSnapshot?> saveProcessingProfile(
    FfiProcessingProfile profile, {
    bool setActive = true,
  }) async =>
      null;
  Future<FfiProcessingProfilesSnapshot?> setActiveProcessingProfile(
    String profileId,
  ) async =>
      null;
  Future<FfiProcessingProfilesSnapshot?> deleteProcessingProfile(
    String profileId,
  ) async =>
      null;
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

  Future<String> _resolveModelsDir() async {
    final String? override = _ref.read(modelsDirOverrideProvider);
    if (override != null && override.trim().isNotEmpty) {
      return override.trim();
    }
    final AppPaths paths = await _ref.read(appPathsProvider.future);
    return '${paths.modelsDir.path}${Platform.pathSeparator}registry';
  }

  @override
  Future<FfiWorkspaceSettings?> loadWorkspaceSettings() async {
    final String wsDir = await _resolveWorkspaceDir();
    return _ref.read(docIntelFfiProvider).getWorkspaceSettings(
          workspaceDir: wsDir,
        );
  }

  @override
  Future<FfiWorkspaceSettings?> saveWorkspaceSettings(
    FfiWorkspaceSettings settings,
  ) async {
    final String wsDir = await _resolveWorkspaceDir();
    return _ref.read(docIntelFfiProvider).saveWorkspaceSettings(
          workspaceDir: wsDir,
          settings: settings,
        );
  }

  @override
  Future<FfiStorageCacheStats?> loadStorageStats() async {
    final String wsDir = await _resolveWorkspaceDir();
    final String modelsDir = await _resolveModelsDir();
    return _ref.read(docIntelFfiProvider).getStorageAndCacheStats(
          workspaceDir: wsDir,
          modelsDir: modelsDir,
        );
  }

  @override
  Future<FfiTileCacheStats?> clearRuntimeCaches() async {
    return _ref.read(docIntelFfiProvider).clearRuntimeCaches();
  }

  @override
  Future<FfiEpBenchmarkReport?> runEpMicroBenchmark({
    String? preferredEp,
  }) async {
    return _ref
        .read(docIntelFfiProvider)
        .runEpMicroBenchmark(preferredEp: preferredEp);
  }

  @override
  Future<FfiProcessingProfilesSnapshot?> loadProcessingProfiles() async {
    final String wsDir = await _resolveWorkspaceDir();
    return _ref
        .read(docIntelFfiProvider)
        .getProcessingProfiles(workspaceDir: wsDir);
  }

  @override
  Future<FfiProcessingProfilesSnapshot?> saveProcessingProfile(
    FfiProcessingProfile profile, {
    bool setActive = true,
  }) async {
    final String wsDir = await _resolveWorkspaceDir();
    return _ref.read(docIntelFfiProvider).saveProcessingProfile(
          workspaceDir: wsDir,
          profile: profile,
          setActive: setActive,
        );
  }

  @override
  Future<FfiProcessingProfilesSnapshot?> setActiveProcessingProfile(
    String profileId,
  ) async {
    final String wsDir = await _resolveWorkspaceDir();
    return _ref.read(docIntelFfiProvider).setActiveProcessingProfile(
          workspaceDir: wsDir,
          profileId: profileId,
        );
  }

  @override
  Future<FfiProcessingProfilesSnapshot?> deleteProcessingProfile(
    String profileId,
  ) async {
    final String wsDir = await _resolveWorkspaceDir();
    return _ref.read(docIntelFfiProvider).deleteProcessingProfile(
          workspaceDir: wsDir,
          profileId: profileId,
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

/// Application privacy and runtime preferences (`REQ-UX-008`, `REQ-SEC-003`, `v1.1-3.3.1`).
@immutable
class AppSettingsState {
  const AppSettingsState({
    this.offlineLockEnabled = true,
    this.highContrastEnabled = false,
    this.accentPalette = AppAccentPalette.slateIndigo,
    this.readerSepiaEnabled = false,
    this.isHydrated = false,
    this.isPersisted = false,
    this.preferredEp = 'auto',
    this.defaultOcrDpi = 150,
    this.defaultOcrLanguages = const <String>['en'],
    this.defaultExportFormat = 'pdf',
    this.zeroEgressVerified = true,
    this.offlineSubsystemCount = 8,
    this.storageStats,
    this.isClearingCaches = false,
    this.settingsStatusMessage,
    this.epBenchmarkReport,
    this.isRunningEpBenchmark = false,
    this.epBenchmarkError,
  });

  /// When true, even optional model/language-pack HTTPS downloads are blocked;
  /// models may only be imported from local files.
  final bool offlineLockEnabled;

  /// Enables enhanced-contrast surface/border palette (`REQ-UX-007`).
  final bool highContrastEnabled;

  /// Active Material 3 accent palette (`Slate Indigo`, `Emerald Privacy`, or `Warm Paper Sepia`).
  final AppAccentPalette accentPalette;

  /// Enables warm paper sepia tint across the Document Viewer reading canvas (`v1.1-3.3.1`).
  final bool readerSepiaEnabled;

  /// True once startup hydration from persistent storage has finished.
  final bool isHydrated;

  /// True when settings are verified stored in persistent local SQLite.
  final bool isPersisted;

  final String preferredEp;
  final int defaultOcrDpi;
  final List<String> defaultOcrLanguages;
  final String defaultExportFormat;
  final bool zeroEgressVerified;
  final int offlineSubsystemCount;
  final FfiStorageCacheStats? storageStats;
  final bool isClearingCaches;
  final String? settingsStatusMessage;
  final FfiEpBenchmarkReport? epBenchmarkReport;
  final bool isRunningEpBenchmark;
  final String? epBenchmarkError;

  AppSettingsState copyWith({
    bool? offlineLockEnabled,
    bool? highContrastEnabled,
    AppAccentPalette? accentPalette,
    bool? readerSepiaEnabled,
    bool? isHydrated,
    bool? isPersisted,
    String? preferredEp,
    int? defaultOcrDpi,
    List<String>? defaultOcrLanguages,
    String? defaultExportFormat,
    bool? zeroEgressVerified,
    int? offlineSubsystemCount,
    FfiStorageCacheStats? storageStats,
    bool? isClearingCaches,
    String? settingsStatusMessage,
    bool clearStatusMessage = false,
    FfiEpBenchmarkReport? epBenchmarkReport,
    bool? isRunningEpBenchmark,
    String? epBenchmarkError,
    bool clearEpBenchmarkError = false,
  }) {
    return AppSettingsState(
      offlineLockEnabled: offlineLockEnabled ?? this.offlineLockEnabled,
      highContrastEnabled: highContrastEnabled ?? this.highContrastEnabled,
      accentPalette: accentPalette ?? this.accentPalette,
      readerSepiaEnabled: readerSepiaEnabled ?? this.readerSepiaEnabled,
      isHydrated: isHydrated ?? this.isHydrated,
      isPersisted: isPersisted ?? this.isPersisted,
      preferredEp: preferredEp ?? this.preferredEp,
      defaultOcrDpi: defaultOcrDpi ?? this.defaultOcrDpi,
      defaultOcrLanguages: defaultOcrLanguages ?? this.defaultOcrLanguages,
      defaultExportFormat: defaultExportFormat ?? this.defaultExportFormat,
      zeroEgressVerified: zeroEgressVerified ?? this.zeroEgressVerified,
      offlineSubsystemCount:
          offlineSubsystemCount ?? this.offlineSubsystemCount,
      storageStats: storageStats ?? this.storageStats,
      isClearingCaches: isClearingCaches ?? this.isClearingCaches,
      settingsStatusMessage: clearStatusMessage
          ? null
          : (settingsStatusMessage ?? this.settingsStatusMessage),
      epBenchmarkReport: epBenchmarkReport ?? this.epBenchmarkReport,
      isRunningEpBenchmark:
          isRunningEpBenchmark ?? this.isRunningEpBenchmark,
      epBenchmarkError: clearEpBenchmarkError
          ? null
          : (epBenchmarkError ?? this.epBenchmarkError),
    );
  }

  @override
  bool operator ==(Object other) {
    return other is AppSettingsState &&
        other.offlineLockEnabled == offlineLockEnabled &&
        other.highContrastEnabled == highContrastEnabled &&
        other.accentPalette == accentPalette &&
        other.readerSepiaEnabled == readerSepiaEnabled &&
        other.isHydrated == isHydrated &&
        other.isPersisted == isPersisted &&
        other.preferredEp == preferredEp &&
        other.defaultOcrDpi == defaultOcrDpi &&
        other.defaultExportFormat == defaultExportFormat &&
        other.zeroEgressVerified == zeroEgressVerified &&
        other.offlineSubsystemCount == offlineSubsystemCount &&
        other.isClearingCaches == isClearingCaches &&
        other.settingsStatusMessage == settingsStatusMessage &&
        other.epBenchmarkReport == epBenchmarkReport &&
        other.isRunningEpBenchmark == isRunningEpBenchmark &&
        other.epBenchmarkError == epBenchmarkError &&
        other.storageStats == storageStats &&
        _stringListsEqual(other.defaultOcrLanguages, defaultOcrLanguages);
  }

  @override
  int get hashCode => Object.hash(
        offlineLockEnabled,
        highContrastEnabled,
        accentPalette,
        readerSepiaEnabled,
        isHydrated,
        isPersisted,
        preferredEp,
        defaultOcrDpi,
        defaultExportFormat,
        zeroEgressVerified,
        offlineSubsystemCount,
        isClearingCaches,
        settingsStatusMessage,
        epBenchmarkReport,
        isRunningEpBenchmark,
        epBenchmarkError,
        storageStats,
        Object.hashAll(defaultOcrLanguages),
      );

  static bool _stringListsEqual(List<String> a, List<String> b) {
    if (a.length != b.length) {
      return false;
    }
    for (int i = 0; i < a.length; i++) {
      if (a[i] != b[i]) {
        return false;
      }
    }
    return true;
  }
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
        accentPalette: AppAccentPaletteX.fromStorageKey(loaded.accentPalette),
        readerSepiaEnabled: loaded.readerSepiaEnabled,
        isHydrated: true,
        isPersisted: true,
      );
      ref
          .read(themeModeProvider.notifier)
          .applyPersistedThemeMode(themeModeFromStorageString(loaded.themeMode));
      try {
        final FfiWorkspaceSettings? ws =
            await store.loadWorkspaceSettings();
        final FfiStorageCacheStats? stats = await store.loadStorageStats();
        if (!ref.mounted) {
          return;
        }
        state = state.copyWith(
          preferredEp: ws?.preferredEp ?? state.preferredEp,
          defaultOcrDpi: ws?.defaultOcrDpi ?? state.defaultOcrDpi,
          defaultOcrLanguages:
              ws?.defaultOcrLanguages ?? state.defaultOcrLanguages,
          defaultExportFormat:
              ws?.defaultExportFormat ?? state.defaultExportFormat,
          zeroEgressVerified:
              ws?.zeroEgressVerified ?? state.zeroEgressVerified,
          offlineSubsystemCount:
              ws?.offlineSubsystemCount ?? state.offlineSubsystemCount,
          storageStats: stats ?? state.storageStats,
        );
      } catch (_) {
        // Headless mocks without workspace settings remain functional.
      }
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
          accentPalette: state.accentPalette.storageKey,
          readerSepiaEnabled: state.readerSepiaEnabled,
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

  Future<void> setAccentPalette(AppAccentPalette palette) async {
    state = state.copyWith(accentPalette: palette);
    await _persist();
  }

  Future<void> setReaderSepia(bool enabled) async {
    state = state.copyWith(readerSepiaEnabled: enabled);
    await _persist();
  }

  Future<void> toggleReaderSepia() async {
    state = state.copyWith(readerSepiaEnabled: !state.readerSepiaEnabled);
    await _persist();
  }

  Future<void> persistThemeMode(ThemeMode mode) => _persist(themeOverride: mode);

  Future<void> _persistWorkspace() async {
    try {
      final AppSettingsStore store = ref.read(appSettingsStoreProvider);
      final FfiWorkspaceSettings? saved = await store.saveWorkspaceSettings(
        FfiWorkspaceSettings(
          preferredEp: state.preferredEp,
          defaultOcrDpi: state.defaultOcrDpi,
          defaultOcrLanguages: state.defaultOcrLanguages,
          defaultExportFormat: state.defaultExportFormat,
          zeroEgressVerified: state.zeroEgressVerified,
          offlineSubsystemCount: state.offlineSubsystemCount,
        ),
      );
      if (ref.mounted && saved != null) {
        state = state.copyWith(
          preferredEp: saved.preferredEp,
          defaultOcrDpi: saved.defaultOcrDpi,
          defaultOcrLanguages: saved.defaultOcrLanguages,
          defaultExportFormat: saved.defaultExportFormat,
          zeroEgressVerified: saved.zeroEgressVerified,
          offlineSubsystemCount: saved.offlineSubsystemCount,
        );
      }
    } catch (_) {
      // Non-fatal in headless test environments.
    }
  }

  Future<void> setPreferredEp(String ep) async {
    state = state.copyWith(preferredEp: ep, clearStatusMessage: true);
    await _persistWorkspace();
  }

  Future<void> setDefaultOcrDpi(int dpi) async {
    state = state.copyWith(defaultOcrDpi: dpi, clearStatusMessage: true);
    await _persistWorkspace();
  }

  Future<void> toggleDefaultOcrLanguage(String lang) async {
    final String norm = lang.trim().toLowerCase();
    final List<String> next = List<String>.from(state.defaultOcrLanguages);
    if (next.contains(norm)) {
      if (next.length > 1) {
        next.remove(norm);
      }
    } else {
      next.add(norm);
    }
    state = state.copyWith(
      defaultOcrLanguages: next,
      clearStatusMessage: true,
    );
    await _persistWorkspace();
  }

  Future<void> setDefaultExportFormat(String format) async {
    state = state.copyWith(
      defaultExportFormat: format,
      clearStatusMessage: true,
    );
    await _persistWorkspace();
  }

  Future<void> refreshStorageStats() async {
    try {
      final FfiStorageCacheStats? stats =
          await ref.read(appSettingsStoreProvider).loadStorageStats();
      if (ref.mounted && stats != null) {
        state = state.copyWith(storageStats: stats);
      }
    } catch (_) {
      // Safe fallback when workspace store isn't available.
    }
  }

  Future<void> clearRuntimeCaches() async {
    state = state.copyWith(
      isClearingCaches: true,
      clearStatusMessage: true,
    );
    try {
      final AppSettingsStore store = ref.read(appSettingsStoreProvider);
      await store.clearRuntimeCaches();
      final FfiStorageCacheStats? stats = await store.loadStorageStats();
      if (ref.mounted) {
        state = state.copyWith(
          isClearingCaches: false,
          storageStats: stats ?? state.storageStats,
          settingsStatusMessage: 'Cleared TileCache & PDF path session caches.',
        );
      }
    } catch (err) {
      if (ref.mounted) {
        state = state.copyWith(
          isClearingCaches: false,
          settingsStatusMessage: 'Cache clear failed: $err',
        );
      }
    }
  }

  /// Runs a ~1-second hardware EP micro-benchmark via `docintel-ai`'s `EpWarmupSpec` (`v1.1-2.3.1`).
  Future<void> runEpMicroBenchmark() async {
    if (state.isRunningEpBenchmark) {
      return;
    }
    state = state.copyWith(
      isRunningEpBenchmark: true,
      clearEpBenchmarkError: true,
    );
    try {
      final FfiEpBenchmarkReport? report = await ref
          .read(appSettingsStoreProvider)
          .runEpMicroBenchmark(preferredEp: state.preferredEp);
      if (!ref.mounted) {
        return;
      }
      if (report == null) {
        state = state.copyWith(
          isRunningEpBenchmark: false,
          epBenchmarkError: 'ONNX Runtime EP benchmark unavailable in current host harness.',
        );
        return;
      }
      state = state.copyWith(
        isRunningEpBenchmark: false,
        epBenchmarkReport: report,
      );
    } catch (err) {
      if (ref.mounted) {
        state = state.copyWith(
          isRunningEpBenchmark: false,
          epBenchmarkError: 'EP micro-benchmark failed: $err',
        );
      }
    }
  }
}

final NotifierProvider<AppSettingsController, AppSettingsState>
    appSettingsProvider =
    NotifierProvider<AppSettingsController, AppSettingsState>(
  AppSettingsController.new,
);
