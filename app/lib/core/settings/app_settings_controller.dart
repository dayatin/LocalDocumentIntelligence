import 'package:flutter/foundation.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

/// Application privacy and runtime preferences.
///
/// Persisted to local SQLite `settings` table once `docintel-storage` FFI connects (Stage 1.5).
@immutable
class AppSettingsState {
  const AppSettingsState({
    this.offlineLockEnabled = true,
  });

  /// When true, even optional model/language-pack HTTPS downloads are blocked;
  /// models may only be imported from local files.
  final bool offlineLockEnabled;

  AppSettingsState copyWith({bool? offlineLockEnabled}) {
    return AppSettingsState(
      offlineLockEnabled: offlineLockEnabled ?? this.offlineLockEnabled,
    );
  }

  @override
  bool operator ==(Object other) {
    return other is AppSettingsState &&
        other.offlineLockEnabled == offlineLockEnabled;
  }

  @override
  int get hashCode => offlineLockEnabled.hashCode;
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
}

final NotifierProvider<AppSettingsController, AppSettingsState>
    appSettingsProvider =
    NotifierProvider<AppSettingsController, AppSettingsState>(
  AppSettingsController.new,
);
