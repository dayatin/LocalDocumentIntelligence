import 'package:flutter/foundation.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

/// Application privacy and runtime preferences.
///
/// Persisted to local SQLite `settings` table once `docintel-storage` FFI connects (Stage 1.5).
@immutable
class AppSettingsState {
  const AppSettingsState({
    this.offlineLockEnabled = true,
    this.highContrastEnabled = false,
  });

  /// When true, even optional model/language-pack HTTPS downloads are blocked;
  /// models may only be imported from local files.
  final bool offlineLockEnabled;

  /// Enables enhanced-contrast surface/border palette (`REQ-UX-007`).
  final bool highContrastEnabled;

  AppSettingsState copyWith({
    bool? offlineLockEnabled,
    bool? highContrastEnabled,
  }) {
    return AppSettingsState(
      offlineLockEnabled: offlineLockEnabled ?? this.offlineLockEnabled,
      highContrastEnabled: highContrastEnabled ?? this.highContrastEnabled,
    );
  }

  @override
  bool operator ==(Object other) {
    return other is AppSettingsState &&
        other.offlineLockEnabled == offlineLockEnabled &&
        other.highContrastEnabled == highContrastEnabled;
  }

  @override
  int get hashCode =>
      offlineLockEnabled.hashCode ^ highContrastEnabled.hashCode;
}

class AppSettingsController extends Notifier<AppSettingsState> {
  @override
  AppSettingsState build() => const AppSettingsState();

  void setOfflineLock(bool enabled) {
    state = state.copyWith(offlineLockEnabled: enabled);
  }

  void toggleOfflineLock() {
    state = state.copyWith(offlineLockEnabled: !state.offlineLockEnabled);
  }

  void setHighContrast(bool enabled) {
    state = state.copyWith(highContrastEnabled: enabled);
  }
}

final NotifierProvider<AppSettingsController, AppSettingsState>
    appSettingsProvider =
    NotifierProvider<AppSettingsController, AppSettingsState>(
  AppSettingsController.new,
);
