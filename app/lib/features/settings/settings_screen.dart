import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../core/ffi/docintel_ffi_service.dart';
import '../../core/layout/breakpoints.dart';
import '../../core/navigation/adaptive_scaffold.dart';
import '../../core/settings/app_settings_controller.dart';
import '../../core/theme/app_tokens.dart';
import '../../core/theme/theme_controller.dart';

/// Application settings screen with Appearance, Offline Lock, EP/OCR/Export defaults,
/// live SQLite/blob/TileCache telemetry, and verifiable zero-egress privacy status.
class SettingsScreen extends ConsumerStatefulWidget {
  const SettingsScreen({super.key});

  @override
  ConsumerState<SettingsScreen> createState() => _SettingsScreenState();
}

class _SettingsScreenState extends ConsumerState<SettingsScreen> {
  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (mounted) {
        ref.read(appSettingsProvider.notifier).refreshStorageStats();
      }
    });
  }

  String _formatBytes(BigInt bytes) {
    final int b = bytes.toInt();
    if (b < 1024) {
      return '$b B';
    }
    if (b < 1024 * 1024) {
      return '${(b / 1024).toStringAsFixed(1)} KB';
    }
    return '${(b / (1024 * 1024)).toStringAsFixed(2)} MB';
  }

  @override
  Widget build(BuildContext context) {
    final WindowSizeClass sizeClass = AdaptiveLayout.of(context);
    final ThemeMode themeMode = ref.watch(themeModeProvider);
    final AppSettingsState settings = ref.watch(appSettingsProvider);
    final AppSettingsController ctrl = ref.read(appSettingsProvider.notifier);
    final ColorScheme colors = Theme.of(context).colorScheme;
    final TextTheme text = Theme.of(context).textTheme;
    final DocIntelSemanticColors semantic =
        Theme.of(context).extension<DocIntelSemanticColors>() ??
            DocIntelSemanticColors.light;
    const List<FontFeature> tabular = <FontFeature>[
      FontFeature.tabularFigures(),
    ];
    final FfiStorageCacheStats? stats = settings.storageStats;

    return SingleChildScrollView(
      padding: AdaptiveLayout.contentPadding(sizeClass),
      child: Center(
        child: ConstrainedBox(
          constraints: const BoxConstraints(maxWidth: 920),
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
                        child: Text(
                          'Appearance & Accessibility',
                          style: text.titleMedium,
                        ),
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
                        onChanged: ctrl.setHighContrast,
                      ),
                    ],
                  ),
                ),
              ),
              const SizedBox(height: AppTokens.spaceMd),
              Card(
                key: const Key('settings-privacy-status-card'),
                child: Column(
                  children: <Widget>[
                    SwitchListTile(
                      key: const Key('settings-offline-lock-switch'),
                      title: const Text('Offline Lock'),
                      subtitle: Text(
                        settings.isPersisted
                            ? 'Block all optional model and language-pack network downloads. Document processing is always 100% offline (persisted in SQLite).'
                            : 'Block all optional model and language-pack network downloads. Document processing is always 100% offline.',
                        key: const Key('settings-persistence-subtitle'),
                      ),
                      value: settings.offlineLockEnabled,
                      onChanged: ctrl.setOfflineLock,
                    ),
                    const Divider(height: 1),
                    Padding(
                      padding: const EdgeInsets.all(AppTokens.spaceMd),
                      child: Row(
                        children: <Widget>[
                          Icon(
                            Icons.verified_user_outlined,
                            color: semantic.offlineVerified,
                          ),
                          const SizedBox(width: AppTokens.spaceSm),
                          Expanded(
                            child: Text(
                              settings.zeroEgressVerified
                                  ? 'Zero-Egress Guarantee Active: ${settings.offlineSubsystemCount} core & FFI subsystems compiled with zero network crates; document bytes never leave this device.'
                                  : 'Offline subsystem verification pending.',
                              key: const Key('settings-zero-egress-summary'),
                              style: text.bodySmall?.copyWith(
                                fontFeatures: tabular,
                              ),
                            ),
                          ),
                        ],
                      ),
                    ),
                  ],
                ),
              ),
              const SizedBox(height: AppTokens.spaceMd),
              Card(
                key: const Key('settings-processing-defaults-card'),
                child: Padding(
                  padding: const EdgeInsets.all(AppTokens.spaceLg),
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: <Widget>[
                      Semantics(
                        header: true,
                        child: Text(
                          'AI Runtime, OCR & Export Defaults',
                          style: text.titleMedium,
                        ),
                      ),
                      const SizedBox(height: AppTokens.spaceSm),
                      Text(
                        'Preferred ONNX Execution Provider',
                        style: text.labelLarge,
                      ),
                      const SizedBox(height: AppTokens.spaceXs),
                      Wrap(
                        spacing: AppTokens.spaceXs,
                        runSpacing: AppTokens.spaceXs,
                        children: <Widget>[
                          for (final (String id, String label) in <(String, String)>[
                            ('auto', 'Auto'),
                            ('cpu', 'CPU'),
                            ('directml', 'DirectML'),
                            ('coreml', 'CoreML'),
                            ('xnnpack', 'XNNPACK'),
                            ('nnapi', 'NNAPI'),
                          ])
                            ChoiceChip(
                              key: Key('settings-ep-$id'),
                              label: Text(label),
                              selected: settings.preferredEp == id,
                              onSelected: (_) => ctrl.setPreferredEp(id),
                            ),
                        ],
                      ),
                      const SizedBox(height: AppTokens.spaceMd),
                      Text('Default OCR Resolution (DPI)', style: text.labelLarge),
                      const SizedBox(height: AppTokens.spaceXs),
                      Wrap(
                        spacing: AppTokens.spaceXs,
                        runSpacing: AppTokens.spaceXs,
                        children: <Widget>[
                          for (final int dpi in <int>[100, 150, 200, 300])
                            ChoiceChip(
                              key: Key('settings-ocr-dpi-$dpi'),
                              label: Text(
                                '$dpi DPI',
                                style: const TextStyle(fontFeatures: tabular),
                              ),
                              selected: settings.defaultOcrDpi == dpi,
                              onSelected: (_) => ctrl.setDefaultOcrDpi(dpi),
                            ),
                        ],
                      ),
                      const SizedBox(height: AppTokens.spaceMd),
                      Text('Default OCR Languages', style: text.labelLarge),
                      const SizedBox(height: AppTokens.spaceXs),
                      Wrap(
                        spacing: AppTokens.spaceXs,
                        runSpacing: AppTokens.spaceXs,
                        children: <Widget>[
                          for (final (String code, String label) in <(String, String)>[
                            ('en', 'English (en)'),
                            ('es', 'Spanish (es)'),
                            ('fr', 'French (fr)'),
                            ('de', 'German (de)'),
                          ])
                            FilterChip(
                              key: Key('settings-ocr-lang-$code'),
                              label: Text(label),
                              selected:
                                  settings.defaultOcrLanguages.contains(code),
                              onSelected: (_) =>
                                  ctrl.toggleDefaultOcrLanguage(code),
                            ),
                        ],
                      ),
                      const SizedBox(height: AppTokens.spaceMd),
                      Text('Default Document Export Format', style: text.labelLarge),
                      const SizedBox(height: AppTokens.spaceXs),
                      Wrap(
                        spacing: AppTokens.spaceXs,
                        runSpacing: AppTokens.spaceXs,
                        children: <Widget>[
                          for (final (String id, String label) in <(String, String)>[
                            ('pdf', 'Archival PDF'),
                            ('searchable_pdf', 'Searchable PDF'),
                            ('docx', 'Word (.docx)'),
                            ('markdown', 'Markdown'),
                            ('json', 'Structured JSON'),
                          ])
                            ChoiceChip(
                              key: Key('settings-export-fmt-$id'),
                              label: Text(label),
                              selected: settings.defaultExportFormat == id,
                              onSelected: (_) => ctrl.setDefaultExportFormat(id),
                            ),
                        ],
                      ),
                    ],
                  ),
                ),
              ),
              const SizedBox(height: AppTokens.spaceMd),
              Card(
                key: const Key('settings-storage-cache-card'),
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
                            child: Text(
                              'Storage & Runtime Caches',
                              style: text.titleMedium,
                            ),
                          ),
                          Wrap(
                            spacing: AppTokens.spaceXs,
                            children: <Widget>[
                              OutlinedButton.icon(
                                key: const Key('settings-refresh-storage-button'),
                                onPressed: settings.isClearingCaches
                                    ? null
                                    : ctrl.refreshStorageStats,
                                icon: const Icon(Icons.refresh, size: 18),
                                label: const Text('Refresh Stats'),
                              ),
                              FilledButton.tonalIcon(
                                key: const Key('settings-clear-cache-button'),
                                onPressed: settings.isClearingCaches
                                    ? null
                                    : ctrl.clearRuntimeCaches,
                                icon: const Icon(
                                  Icons.cleaning_services_outlined,
                                  size: 18,
                                ),
                                label: const Text('Clear Runtime Cache'),
                              ),
                            ],
                          ),
                        ],
                      ),
                      const SizedBox(height: AppTokens.spaceSm),
                      if (stats == null)
                        Text(
                          'Local storage metrics hydrate from your workspace SQLite database and TileCache.',
                          style: text.bodyMedium?.copyWith(
                            color: colors.onSurfaceVariant,
                          ),
                        )
                      else ...<Widget>[
                        Wrap(
                          spacing: AppTokens.spaceSm,
                          runSpacing: AppTokens.spaceXs,
                          children: <Widget>[
                            Chip(
                              key: const Key('settings-stat-db'),
                              label: Text(
                                'SQLite Index: ${_formatBytes(stats.libraryDbBytes)}',
                                style: const TextStyle(fontFeatures: tabular),
                              ),
                            ),
                            Chip(
                              key: const Key('settings-stat-blobs'),
                              label: Text(
                                'Document Blobs: ${_formatBytes(stats.blobsDirBytes)} (${stats.blobFileCount} files)',
                                style: const TextStyle(fontFeatures: tabular),
                              ),
                            ),
                            Chip(
                              key: const Key('settings-stat-models'),
                              label: Text(
                                'Models Registry: ${_formatBytes(stats.modelsDirBytes)}',
                                style: const TextStyle(fontFeatures: tabular),
                              ),
                            ),
                            Chip(
                              key: const Key('settings-stat-tilecache'),
                              label: Text(
                                'TileCache RAM: ${_formatBytes(stats.tileCacheUsedBytes)} / ${_formatBytes(stats.tileCacheMaxBytes)} (${stats.tileCacheEntries} entries)',
                                style: const TextStyle(fontFeatures: tabular),
                              ),
                            ),
                          ],
                        ),
                      ],
                      if (settings.settingsStatusMessage != null) ...<Widget>[
                        const SizedBox(height: AppTokens.spaceXs),
                        Text(
                          settings.settingsStatusMessage!,
                          key: const Key('settings-status-message'),
                          style: text.bodySmall?.copyWith(
                            color: semantic.offlineVerified,
                          ),
                        ),
                      ],
                    ],
                  ),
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
                            child: Text(
                              'Keyboard Shortcuts',
                              style: text.titleMedium,
                            ),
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
                      const Text(
                        'Ctrl / Cmd + 1..4 — Switch Library, Batch, Models, Settings',
                      ),
                      const Text(
                        'Ctrl / Cmd + O — Import local documents · Ctrl / Cmd + Shift + O — Toggle Offline Lock',
                      ),
                      const Text(
                        'Ctrl / Cmd + Shift + T — Cycle Theme · Ctrl / Cmd + / or F1 — Shortcuts Guide',
                      ),
                      const Text(
                        'Viewer: ArrowLeft/Right pages · Ctrl / Cmd + F Find · Ctrl / Cmd + G Page Jump · Ctrl / Cmd + I/B/T Panels · =/-/0 Zoom',
                      ),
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
