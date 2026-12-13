import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../core/layout/breakpoints.dart';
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
                      Text('Appearance', style: text.titleMedium),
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
                    ],
                  ),
                ),
              ),
              const SizedBox(height: AppTokens.spaceMd),
              Card(
                child: SwitchListTile(
                  key: const Key('settings-offline-lock-switch'),
                  title: const Text('Offline Lock'),
                  subtitle: const Text(
                    'Block all optional model and language-pack network downloads. Document processing is always 100% offline.',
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
                      Text('Keyboard Shortcuts', style: text.titleMedium),
                      const SizedBox(height: AppTokens.spaceSm),
                      const Text('Ctrl+1..4 — Switch Library, Batch, Models, Settings'),
                      const Text('Ctrl+Shift+T — Cycle System / Light / Dark theme'),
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
