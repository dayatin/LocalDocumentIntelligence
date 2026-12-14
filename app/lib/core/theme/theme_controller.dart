import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../settings/app_settings_controller.dart';

/// Manages the active Material 3 [ThemeMode] across the application with SQLite persistence (`REQ-UX-008`).
class ThemeModeController extends Notifier<ThemeMode> {
  @override
  ThemeMode build() => ThemeMode.system;

  /// Applies a persisted theme mode loaded at startup without triggering a redundant write.
  void applyPersistedThemeMode(ThemeMode mode) {
    state = mode;
  }

  void setThemeMode(ThemeMode mode) {
    state = mode;
    unawaited(ref.read(appSettingsProvider.notifier).persistThemeMode(mode));
  }

  void cycleThemeMode() {
    final ThemeMode next = switch (state) {
      ThemeMode.system => ThemeMode.light,
      ThemeMode.light => ThemeMode.dark,
      ThemeMode.dark => ThemeMode.system,
    };
    state = next;
    unawaited(ref.read(appSettingsProvider.notifier).persistThemeMode(next));
  }
}

final NotifierProvider<ThemeModeController, ThemeMode> themeModeProvider =
    NotifierProvider<ThemeModeController, ThemeMode>(ThemeModeController.new);

/// Human-readable label and icon helpers for accessibility tooltips & controls.
extension ThemeModePresentation on ThemeMode {
  String get label => switch (this) {
        ThemeMode.system => 'System theme',
        ThemeMode.light => 'Light theme',
        ThemeMode.dark => 'Dark theme',
      };

  IconData get icon => switch (this) {
        ThemeMode.system => Icons.brightness_auto_outlined,
        ThemeMode.light => Icons.light_mode_outlined,
        ThemeMode.dark => Icons.dark_mode_outlined,
      };
}
