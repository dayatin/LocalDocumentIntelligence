import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../core/layout/breakpoints.dart';
import '../../core/navigation/adaptive_scaffold.dart';
import '../../core/settings/app_settings_controller.dart';
import '../../core/theme/app_tokens.dart';
import '../../core/theme/theme_controller.dart';

/// Application settings screen with live ThemeMode and Offline Lock controls.
class SettingsScreen extends ConsumerWidget {
  const SettingsScreen({super.key});

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final WindowSizeClass sizeClass = AdaptiveLayout.of(context);
    final ThemeMode themeMode = ref.watch(themeModeProvider);
    final AppSettingsState settings = ref.watch(appSettingsProvider);
    final TextTheme text = Theme.of(context).textTheme;

    return SingleChildScrollView(
      padding: AdaptiveLayout.contentPadding(sizeClass),
      child: Center(
        child: ConstrainedBox(
          constraints: const BoxConstraints(maxWidth: 880),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: <Widget>[
              Card(
                child: Padding(
                  padding: const EdgeInsets.all(AppTokens.spaceLg),
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: <Widget>[
                      Semantics(
                        header: true,
                        child: Text('Appearance & Accessibility', style: text.titleMedium),
                      ),
                      const SizedBox(height: AppTokens.spaceMd),
                      SegmentedButton<ThemeMode>(
                        key: const Key('settings-theme-segmented'),
                        segments: const <ButtonSegment<ThemeMode>>[
                          ButtonSegment<ThemeMode>(
                            value: ThemeMode.system,
                            icon: Icon(Icons.brightness_auto_outlined),
                            label: Text('System'),
                          ),
                          ButtonSegment<ThemeMode>(
                            value: ThemeMode.light,
                            icon: Icon(Icons.light_mode_outlined),
                            label: Text('Light'),
                          ),
                          ButtonSegment<ThemeMode>(
                            value: ThemeMode.dark,
                            icon: Icon(Icons.dark_mode_outlined),
                            label: Text('Dark'),
                          ),
                        ],
                        selected: <ThemeMode>{themeMode},
                        onSelectionChanged: (Set<ThemeMode> selection) {
                          if (selection.isNotEmpty) {
                            ref
                                .read(themeModeProvider.notifier)
                                .setThemeMode(selection.first);
                          }
                        },
                      ),
                      const SizedBox(height: AppTokens.spaceSm),
                      SwitchListTile(
                        key: const Key('settings-high-contrast-switch'),
                        contentPadding: EdgeInsets.zero,
                        title: const Text('High Contrast Surfaces'),
                        subtitle: const Text(
                          'Boost foreground, outline, and interactive control contrast for low-vision accessibility.',
                        ),
                        value: settings.highContrastEnabled,
                        onChanged: (bool value) => ref
                            .read(appSettingsProvider.notifier)
                            .setHighContrast(value),
                      ),
                    ],
                  ),
                ),
              ),
              const SizedBox(height: AppTokens.spaceMd),
              Card(
                child: SwitchListTile(
                  key: const Key('settings-offline-lock-switch'),
                  title: const Text('Offline Lock'),
                  subtitle: Text(
                    settings.isPersisted
                        ? 'Block all optional model and language-pack network downloads. Document processing is always 100% offline (persisted in SQLite).'
                        : 'Block all optional model and language-pack network downloads. Document processing is always 100% offline.',
                    key: const Key('settings-persistence-subtitle'),
                  ),
                  value: settings.offlineLockEnabled,
                  onChanged: (bool value) => ref
                      .read(appSettingsProvider.notifier)
                      .setOfflineLock(value),
                ),
              ),
              const SizedBox(height: AppTokens.spaceMd),
              Card(
                child: Padding(
                  padding: const EdgeInsets.all(AppTokens.spaceLg),
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: <Widget>[
                      Wrap(
                        spacing: AppTokens.spaceSm,
                        runSpacing: AppTokens.spaceXs,
                        alignment: WrapAlignment.spaceBetween,
                        crossAxisAlignment: WrapCrossAlignment.center,
                        children: <Widget>[
                          Semantics(
                            header: true,
                            child: Text('Keyboard Shortcuts', style: text.titleMedium),
                          ),
                          OutlinedButton.icon(
                            key: const Key('settings-shortcuts-guide-button'),
                            onPressed: () => showShortcutsHelpDialog(context),
                            icon: const Icon(Icons.keyboard_outlined),
                            label: const Text('Open Shortcuts Guide'),
                          ),
                        ],
                      ),
                      const SizedBox(height: AppTokens.spaceSm),
                      const Text('Ctrl+1..4 — Switch Library, Batch, Models, Settings'),
                      const Text('Ctrl+O — Import local documents · Ctrl+Shift+O — Toggle Offline Lock'),
                      const Text('Ctrl+Shift+T — Cycle System / Light / Dark theme · Ctrl+/ or F1 — Shortcuts Guide'),
                      const Text('Viewer: ArrowLeft/Right pages · Ctrl+I Inspector · Ctrl+B Outline · Ctrl+=/-/0 Zoom'),
                    ],
                  ),
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }
}
