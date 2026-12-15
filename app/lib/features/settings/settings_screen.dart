import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../core/ffi/docintel_ffi_service.dart';
import '../../core/layout/breakpoints.dart';
import '../../core/navigation/adaptive_scaffold.dart';
import '../../core/settings/app_settings_controller.dart';
import '../../core/settings/processing_profile_controller.dart';
import '../../core/theme/app_tokens.dart';
import '../../core/theme/theme_controller.dart';
import 'processing_profile_panel.dart';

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
        unawaited(ref.read(processingProfilesProvider.notifier).hydrate());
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
                      const SizedBox(height: AppTokens.spaceMd),
                      Text(
                        'Accent Palette',
                        style: text.labelLarge,
                      ),
                      const SizedBox(height: AppTokens.spaceSm),
                      Wrap(
                        key: const Key('settings-accent-palette-group'),
                        spacing: AppTokens.spaceSm,
                        runSpacing: AppTokens.spaceSm,
                        children: AppAccentPalette.values
                            .map((AppAccentPalette palette) {
                          final bool selected =
                              settings.accentPalette == palette;
                          final Key chipKey = switch (palette) {
                            AppAccentPalette.slateIndigo =>
                              const Key('settings-palette-slate-indigo'),
                            AppAccentPalette.emeraldPrivacy =>
                              const Key('settings-palette-emerald-privacy'),
                            AppAccentPalette.warmSepia =>
                              const Key('settings-palette-warm-sepia'),
                          };
                          return ChoiceChip(
                            key: chipKey,
                            selected: selected,
                            onSelected: (bool value) {
                              if (value) {
                                ctrl.setAccentPalette(palette);
                              }
                            },
                            avatar: CircleAvatar(
                              backgroundColor: palette.seedColor,
                              radius: 8,
                            ),
                            label: Text(palette.label),
                            tooltip: palette.subtitle,
                          );
                        }).toList(growable: false),
                      ),
                      const SizedBox(height: AppTokens.spaceSm),
                      SwitchListTile(
                        key: const Key('settings-reader-sepia-switch'),
                        contentPadding: EdgeInsets.zero,
                        title: const Text('Warm Paper Sepia Reader Mode'),
                        subtitle: const Text(
                          'Soften page paper backgrounds (#FAF3E4) with warm sepia tinting for long-form PDF reading.',
                        ),
                        value: settings.readerSepiaEnabled,
                        onChanged: ctrl.setReaderSepia,
                      ),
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
                          ])
                            ChoiceChip(
                              key: Key('settings-ep-$id'),
                              label: Text(label),
                              selected: settings.preferredEp == id,
                              onSelected: (_) => ctrl.setPreferredEp(id),
                            ),
                        ],
                      ),
                      const SizedBox(height: AppTokens.spaceSm),
                      Wrap(
                        spacing: AppTokens.spaceXs,
                        runSpacing: AppTokens.spaceXs,
                        crossAxisAlignment: WrapCrossAlignment.center,
                        children: <Widget>[
                          FilledButton.tonalIcon(
                            key: const Key('settings-run-ep-bench-button'),
                            onPressed: settings.isRunningEpBenchmark
                                ? null
                                : ctrl.runEpMicroBenchmark,
                            icon: settings.isRunningEpBenchmark
                                ? const SizedBox(
                                    width: 16,
                                    height: 16,
                                    child: CircularProgressIndicator(
                                      strokeWidth: 2,
                                    ),
                                  )
                                : const Icon(Icons.speed_outlined, size: 18),
                            label: Text(
                              settings.isRunningEpBenchmark
                                  ? 'Running 1s Benchmark...'
                                  : 'Run 1-Second EP Benchmark',
                            ),
                          ),
                          if (settings.epBenchmarkReport != null &&
                              settings.epBenchmarkReport!.recommendedEpPref !=
                                  settings.preferredEp)
                            OutlinedButton.icon(
                              key: const Key('settings-apply-best-ep-button'),
                              onPressed: () {
                                final String bestPref =
                                    settings.epBenchmarkReport!.recommendedEpPref;
                                ctrl.setPreferredEp(bestPref);
                                ref
                                    .read(processingProfilesProvider.notifier)
                                    .updateWorkingProfile(
                                      (FfiProcessingProfile p) => p.copyWith(
                                        epPreference:
                                            epPreferenceFromSlug(bestPref),
                                      ),
                                    );
                              },
                              icon: const Icon(
                                Icons.auto_fix_high_outlined,
                                size: 16,
                              ),
                              label: Text(
                                'Use Fastest (${settings.epBenchmarkReport!.bestEp})',
                              ),
                            ),
                        ],
                      ),
                      if (settings.epBenchmarkError != null) ...<Widget>[
                        const SizedBox(height: AppTokens.spaceXs),
                        Text(
                          settings.epBenchmarkError!,
                          key: const Key('settings-ep-benchmark-error'),
                          style: text.bodySmall?.copyWith(color: colors.error),
                        ),
                      ],
                      if (settings.epBenchmarkReport != null) ...<Widget>[
                        const SizedBox(height: AppTokens.spaceSm),
                        _EpMicroBenchmarkPanel(
                          report: settings.epBenchmarkReport!,
                          tabular: tabular,
                          semantic: semantic,
                        ),
                      ],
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
                key: const Key('settings-processing-profiles-card'),
                child: Padding(
                  padding: const EdgeInsets.all(AppTokens.spaceLg),
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: <Widget>[
                      Semantics(
                        header: true,
                        child: Text(
                          'Processing Profiles & Pipeline Presets',
                          style: text.titleMedium,
                        ),
                      ),
                      const SizedBox(height: 4),
                      Text(
                        'Configure accuracy tier, photo-safe image restoration, layout/table/figure rules, output synthesis mode, compression, EP, and concurrency across SQLite presets.',
                        style: text.bodySmall?.copyWith(
                          color: colors.onSurfaceVariant,
                        ),
                      ),
                      const SizedBox(height: AppTokens.spaceMd),
                      const ProcessingProfileEditorPanel(),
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

class _EpMicroBenchmarkPanel extends StatelessWidget {
  const _EpMicroBenchmarkPanel({
    required this.report,
    required this.tabular,
    required this.semantic,
  });

  final FfiEpBenchmarkReport report;
  final List<FontFeature> tabular;
  final DocIntelSemanticColors semantic;

  String _formatLatency(BigInt us) {
    final int val = us.toInt();
    if (val >= 1000) {
      return '${(val / 1000.0).toStringAsFixed(2)} ms';
    }
    return '$val µs';
  }

  @override
  Widget build(BuildContext context) {
    final ColorScheme colors = Theme.of(context).colorScheme;
    final TextTheme text = Theme.of(context).textTheme;

    return Container(
      key: const Key('settings-ep-benchmark-results'),
      padding: const EdgeInsets.all(AppTokens.spaceSm),
      decoration: BoxDecoration(
        color: colors.surfaceContainerHighest.withValues(alpha: 0.45),
        borderRadius: BorderRadius.circular(AppTokens.radiusMd),
        border: Border.all(color: colors.outlineVariant),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: <Widget>[
          Wrap(
            spacing: AppTokens.spaceSm,
            runSpacing: 4,
            alignment: WrapAlignment.spaceBetween,
            children: <Widget>[
              Text(
                'Hardware EP Micro-Benchmark (${report.warmupRuns} warmup + ${report.benchRuns} timed runs)',
                style: text.labelLarge,
              ),
              Text(
                'Fastest: ${report.bestEp} · CPU: ${_formatLatency(report.cpuMedianUs)} · Total: ${report.totalElapsedMs.toStringAsFixed(0)} ms',
                key: const Key('settings-ep-benchmark-summary'),
                style: text.bodySmall?.copyWith(
                  color: semantic.offlineVerified,
                  fontWeight: FontWeight.w600,
                  fontFeatures: tabular,
                ),
              ),
            ],
          ),
          const SizedBox(height: AppTokens.spaceXs),
          for (final FfiEpBenchmarkEntry entry in report.candidates)
            Padding(
              padding: const EdgeInsets.only(top: 6),
              child: Container(
                key: Key('settings-ep-bench-row-${entry.prefSlug}'),
                padding: const EdgeInsets.symmetric(
                  horizontal: 10,
                  vertical: 8,
                ),
                decoration: BoxDecoration(
                  color: entry.selected
                      ? colors.primaryContainer.withValues(alpha: 0.55)
                      : colors.surface,
                  borderRadius: BorderRadius.circular(AppTokens.radiusSm),
                  border: Border.all(
                    color: entry.selected
                        ? colors.primary
                        : colors.outlineVariant,
                  ),
                ),
                child: Wrap(
                  spacing: 10,
                  runSpacing: 4,
                  crossAxisAlignment: WrapCrossAlignment.center,
                  children: <Widget>[
                    Text(
                      entry.provider,
                      style: text.labelLarge?.copyWith(
                        fontWeight: FontWeight.w700,
                      ),
                    ),
                    if (entry.selected)
                      Container(
                        padding: const EdgeInsets.symmetric(
                          horizontal: 6,
                          vertical: 2,
                        ),
                        decoration: BoxDecoration(
                          color: colors.primary,
                          borderRadius: BorderRadius.circular(4),
                        ),
                        child: Text(
                          'Fastest',
                          style: text.labelSmall?.copyWith(
                            color: colors.onPrimary,
                            fontWeight: FontWeight.w700,
                          ),
                        ),
                      ),
                    if (entry.executed)
                      Text(
                        '${_formatLatency(entry.medianUs)} · ${entry.speedupVsCpu.toStringAsFixed(2)}x vs CPU · ${entry.parityPassed ? 'Parity OK' : 'Parity Drift'} (diff ${entry.maxAbsDiff.toStringAsExponential(1)})',
                        style: text.bodySmall?.copyWith(fontFeatures: tabular),
                      )
                    else
                      Text(
                        entry.statusNote,
                        style: text.bodySmall?.copyWith(
                          color: colors.onSurfaceVariant,
                        ),
                      ),
                  ],
                ),
              ),
            ),
        ],
      ),
    );
  }
}
