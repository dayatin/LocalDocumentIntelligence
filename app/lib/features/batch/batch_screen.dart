import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../core/ffi/docintel_ffi_service.dart';
import '../../core/layout/breakpoints.dart';
import '../../core/platform/file_picker_service.dart';
import '../../core/theme/app_tokens.dart';
import '../../core/widgets/adaptive_drop_zone.dart';
import '../../core/widgets/synchronized_comparison_view.dart';
import 'batch_restoration_controller.dart';

/// Offline streaming batch image restoration & before/after quality inspector (`REQ-IMG-008`, `REQ-UX-003`).
class BatchScreen extends ConsumerWidget {
  const BatchScreen({super.key});

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final WindowSizeClass sizeClass = AdaptiveLayout.of(context);
    final BatchRestorationState state = ref.watch(batchRestorationProvider);
    final BatchRestorationController ctrl =
        ref.read(batchRestorationProvider.notifier);

    return SingleChildScrollView(
      padding: AdaptiveLayout.contentPadding(sizeClass),
      child: Center(
        child: ConstrainedBox(
          constraints: const BoxConstraints(maxWidth: 1120),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: <Widget>[
              _HeaderAndControlsCard(state: state, controller: ctrl),
              const SizedBox(height: AppTokens.spaceMd),
              if (state.errorMessage != null) ...<Widget>[
                _ErrorBanner(message: state.errorMessage!),
                const SizedBox(height: AppTokens.spaceMd),
              ],
              if (sizeClass == WindowSizeClass.expanded)
                Row(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: <Widget>[
                    Expanded(
                      flex: 5,
                      child: _QueueAndSummaryCard(state: state, controller: ctrl),
                    ),
                    const SizedBox(width: AppTokens.spaceMd),
                    Expanded(
                      flex: 7,
                      child: _ComparisonInspectorCard(state: state, controller: ctrl),
                    ),
                  ],
                )
              else ...<Widget>[
                _QueueAndSummaryCard(state: state, controller: ctrl),
                const SizedBox(height: AppTokens.spaceMd),
                _ComparisonInspectorCard(state: state, controller: ctrl),
              ],
            ],
          ),
        ),
      ),
    );
  }
}

class _HeaderAndControlsCard extends StatelessWidget {
  const _HeaderAndControlsCard({
    required this.state,
    required this.controller,
  });

  final BatchRestorationState state;
  final BatchRestorationController controller;

  @override
  Widget build(BuildContext context) {
    final TextTheme text = Theme.of(context).textTheme;
    final ColorScheme colors = Theme.of(context).colorScheme;

    String statusTitle;
    if (state.isPaused) {
      statusTitle =
          'Batch paused: ${state.completedCount}/${state.totalCount} restored';
    } else if (state.isRunning) {
      statusTitle = state.totalCount > 0
          ? 'Processing ${state.completedCount}/${state.totalCount} local scans'
          : 'Processing ${state.queuedFiles.length} local scans';
    } else if (state.queuePhase == BatchQueuePhase.cancelled &&
        state.summary != null) {
      final FfiBatchRestorationSummary s = state.summary!;
      statusTitle =
          'Batch cancelled: ${s.succeededCount}/${s.total} restored (${s.failedCount} stopped)';
    } else if (state.summary != null) {
      final FfiBatchRestorationSummary s = state.summary!;
      statusTitle =
          'Batch complete: ${s.succeededCount}/${s.total} restored (${s.effectiveWorkers} workers, ${s.totalElapsedMs.toStringAsFixed(0)} ms)';
    } else if (state.queuedFiles.isNotEmpty) {
      statusTitle = '${state.queuedFiles.length} local scans queued';
    } else {
      statusTitle = 'No active processing jobs';
    }

    return Card(
      child: Padding(
        padding: const EdgeInsets.all(AppTokens.spaceLg),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: <Widget>[
            Wrap(
              spacing: AppTokens.spaceSm,
              runSpacing: AppTokens.spaceSm,
              alignment: WrapAlignment.spaceBetween,
              crossAxisAlignment: WrapCrossAlignment.center,
              children: <Widget>[
                Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: <Widget>[
                    Semantics(
                      header: true,
                      liveRegion: true,
                      child: Text(statusTitle, style: text.titleLarge),
                    ),
                    const SizedBox(height: AppTokens.spaceXs),
                    Text(
                      'Streaming pure-Rust restoration pipeline with bounded concurrency, cooperative cancellation, and aligned before/after quality metrics.',
                      style: text.bodyMedium?.copyWith(
                        color: colors.onSurfaceVariant,
                      ),
                    ),
                  ],
                ),
                Wrap(
                  spacing: AppTokens.spaceSm,
                  runSpacing: AppTokens.spaceXs,
                  children: <Widget>[
                    OutlinedButton.icon(
                      key: const Key('batch-add-scans-btn'),
                      onPressed:
                          state.isActiveJob ? null : controller.pickImages,
                      icon: const Icon(Icons.add_photo_alternate_outlined),
                      label: const Text('Add Scans'),
                    ),
                    if (state.isRunning)
                      OutlinedButton.icon(
                        key: const Key('batch-pause-btn'),
                        onPressed: controller.pauseActiveBatch,
                        icon: const Icon(Icons.pause_outlined),
                        label: const Text('Pause'),
                      )
                    else if (state.isPaused)
                      FilledButton.icon(
                        key: const Key('batch-resume-btn'),
                        onPressed: controller.resumeActiveBatch,
                        icon: const Icon(Icons.play_arrow_outlined),
                        label: const Text('Resume'),
                      )
                    else
                      FilledButton.icon(
                        key: const Key('batch-run-btn'),
                        onPressed: state.queuedFiles.isEmpty
                            ? null
                            : () => controller.runBatch(),
                        icon: const Icon(Icons.auto_fix_high_outlined),
                        label: const Text('Run Batch'),
                      ),
                    OutlinedButton.icon(
                      key: const Key('batch-cancel-btn'),
                      onPressed: state.isActiveJob
                          ? controller.cancelActiveBatch
                          : null,
                      icon: const Icon(Icons.cancel_outlined),
                      label: const Text('Cancel'),
                    ),
                    IconButton(
                      key: const Key('batch-clear-btn'),
                      tooltip: 'Clear Queue',
                      onPressed:
                          state.isActiveJob || state.queuedFiles.isEmpty
                              ? null
                              : controller.clearQueue,
                      icon: const Icon(Icons.delete_sweep_outlined),
                    ),
                  ],
                ),
              ],
            ),
            if (state.isActiveJob || state.totalCount > 0) ...<Widget>[
              const SizedBox(height: AppTokens.spaceSm),
              Row(
                children: <Widget>[
                  Expanded(
                    child: LinearProgressIndicator(
                      key: const Key('batch-progress-bar'),
                      value: state.totalCount > 0 ? state.progressFraction : null,
                      minHeight: 6,
                      borderRadius: BorderRadius.circular(3),
                    ),
                  ),
                  const SizedBox(width: AppTokens.spaceSm),
                  Text(
                    '${state.completedCount}/${state.totalCount} (${(state.progressFraction * 100).round()}%)',
                    key: const Key('batch-progress-label'),
                    style: text.labelMedium,
                  ),
                ],
              ),
            ],
            const SizedBox(height: AppTokens.spaceMd),
            Text('Preset', style: text.labelLarge),
            const SizedBox(height: AppTokens.spaceXs),
            Wrap(
              spacing: AppTokens.spaceXs,
              runSpacing: AppTokens.spaceXs,
              children: <Widget>[
                for (final (FfiRestorationPreset p, String label) in const <
                    (FfiRestorationPreset, String)>[
                  (FfiRestorationPreset.balancedDocument, 'Balanced'),
                  (FfiRestorationPreset.crispScanBinarized, 'Sauvola B&W'),
                  (FfiRestorationPreset.grayscaleArchival, 'Grayscale'),
                  (FfiRestorationPreset.fastEnhanceOnly, 'Fast'),
                ])
                  ChoiceChip(
                    key: Key('preset-${p.name}'),
                    label: Text(label),
                    selected: state.preset == p,
                    onSelected: state.isActiveJob
                        ? null
                        : (_) => controller.selectPreset(p),
                  ),
              ],
            ),
            const SizedBox(height: AppTokens.spaceSm),
            Text('Pipeline Stages', style: text.labelLarge),
            const SizedBox(height: AppTokens.spaceXs),
            Wrap(
              spacing: AppTokens.spaceXs,
              runSpacing: AppTokens.spaceXs,
              children: <Widget>[
                FilterChip(
                  label: const Text('Auto Crop'),
                  selected: state.enableAutoCrop,
                  onSelected: state.isActiveJob
                      ? null
                      : (bool v) => controller.setStageFlags(enableAutoCrop: v),
                ),
                FilterChip(
                  label: const Text('Deskew'),
                  selected: state.enableDeskew,
                  onSelected: state.isActiveJob
                      ? null
                      : (bool v) => controller.setStageFlags(enableDeskew: v),
                ),
                FilterChip(
                  label: const Text('Denoise'),
                  selected: state.enableDenoise,
                  onSelected: state.isActiveJob
                      ? null
                      : (bool v) => controller.setStageFlags(enableDenoise: v),
                ),
                FilterChip(
                  label: const Text('Shadow Removal'),
                  selected: state.enableShadowRemoval,
                  onSelected: state.isActiveJob
                      ? null
                      : (bool v) =>
                          controller.setStageFlags(enableShadowRemoval: v),
                ),
                FilterChip(
                  label: const Text('Sharpen'),
                  selected: state.enableSharpen,
                  onSelected: state.isActiveJob
                      ? null
                      : (bool v) => controller.setStageFlags(enableSharpen: v),
                ),
              ],
            ),
          ],
        ),
      ),
    );
  }
}

class _QueueAndSummaryCard extends StatelessWidget {
  const _QueueAndSummaryCard({
    required this.state,
    required this.controller,
  });

  final BatchRestorationState state;
  final BatchRestorationController controller;

  @override
  Widget build(BuildContext context) {
    final TextTheme text = Theme.of(context).textTheme;
    final ColorScheme colors = Theme.of(context).colorScheme;
    final DocIntelSemanticColors semantic =
        Theme.of(context).extension<DocIntelSemanticColors>() ??
            DocIntelSemanticColors.light;
    final Map<String, FfiBatchImageOutcome> outcomesByInput =
        <String, FfiBatchImageOutcome>{
      if (state.summary != null)
        for (final FfiBatchImageOutcome o in state.summary!.outcomes)
          o.inputPath: o,
      ...state.itemOutcomes,
    };

    return Card(
      child: Padding(
        padding: const EdgeInsets.all(AppTokens.spaceMd),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: <Widget>[
            Text('Batch Queue & Results', style: text.titleMedium),
            const SizedBox(height: AppTokens.spaceSm),
            AdaptiveDocumentDropZone(
              key: const Key('batch-drop-zone'),
              title: 'Drop image scans to queue',
              subtitle: 'Accepts PNG, JPEG, TIFF, WebP · tap to browse',
              allowedExtensions: const <String>{
                'png',
                'jpg',
                'jpeg',
                'tif',
                'tiff',
                'webp',
              },
              enabled: !state.isActiveJob,
              onBrowsePressed:
                  state.isActiveJob ? null : controller.pickImages,
              onFilesDropped: controller.addFiles,
            ),
            const SizedBox(height: AppTokens.spaceSm),
            if (state.queuedFiles.isEmpty)
              Padding(
                padding: const EdgeInsets.symmetric(vertical: AppTokens.spaceLg),
                child: Center(
                  child: Text(
                    'Add PNG, JPEG, TIFF, or WebP images to run offline restoration.',
                    style: text.bodyMedium?.copyWith(color: colors.onSurfaceVariant),
                    textAlign: TextAlign.center,
                  ),
                ),
              )
            else
              ListView.separated(
                shrinkWrap: true,
                physics: const NeverScrollableScrollPhysics(),
                itemCount: state.queuedFiles.length,
                separatorBuilder: (_, _) => const Divider(height: 1),
                itemBuilder: (BuildContext context, int index) {
                  final SelectedDocumentFile file = state.queuedFiles[index];
                  final FfiBatchImageOutcome? outcome = outcomesByInput[file.path];
                  final BatchItemStatus itemStatus =
                      state.itemStatuses[file.path] ??
                          (outcome == null
                              ? BatchItemStatus.queued
                              : (outcome.succeeded
                                  ? BatchItemStatus.completed
                                  : BatchItemStatus.failed));
                  final bool isSelected = state.selectedPath == file.path;

                  final (String statusLabel, IconData statusIcon, Color statusColor) =
                      switch (itemStatus) {
                    BatchItemStatus.queued => (
                        'Queued',
                        Icons.image_outlined,
                        colors.primary,
                      ),
                    BatchItemStatus.running => (
                        'Running',
                        Icons.autorenew_outlined,
                        colors.primary,
                      ),
                    BatchItemStatus.paused => (
                        'Paused',
                        Icons.pause_circle_outline,
                        semantic.confidenceMedium,
                      ),
                    BatchItemStatus.completed => (
                        'Restored',
                        Icons.check_circle_outline,
                        semantic.confidenceHigh,
                      ),
                    BatchItemStatus.cancelled => (
                        'Cancelled',
                        Icons.cancel_outlined,
                        colors.onSurfaceVariant,
                      ),
                    BatchItemStatus.failed => (
                        'Failed',
                        Icons.error_outline,
                        colors.error,
                      ),
                  };

                  String subtitle =
                      '$statusLabel · ${(file.sizeBytes / 1024).toStringAsFixed(1)} KB';
                  if (outcome != null) {
                    if (outcome.succeeded && outcome.metrics != null) {
                      final FfiComparisonQualityMetrics m = outcome.metrics!;
                      subtitle =
                          '$statusLabel · ${outcome.widthPx}x${outcome.heightPx} · PSNR ${m.psnrDb.toStringAsFixed(1)} dB · SSIM ${m.ssim.toStringAsFixed(3)} · ${outcome.elapsedMs.toStringAsFixed(0)} ms';
                    } else {
                      subtitle =
                          '$statusLabel · ${outcome.errorMessage ?? 'Failed'}';
                    }
                  }

                  return ListTile(
                    selected: isSelected,
                    contentPadding: EdgeInsets.zero,
                    horizontalTitleGap: 8,
                    minLeadingWidth: 24,
                    leading: Icon(statusIcon, color: statusColor),
                    title: Wrap(
                      spacing: AppTokens.spaceXs,
                      runSpacing: 2,
                      crossAxisAlignment: WrapCrossAlignment.center,
                      children: <Widget>[
                        Text(
                          file.name,
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                        ),
                        Text(
                          statusLabel,
                          key: Key('queue-item-status-$index'),
                          style: text.labelSmall?.copyWith(
                            color: statusColor,
                            fontWeight: FontWeight.w600,
                          ),
                        ),
                      ],
                    ),
                    subtitle: Text(
                      subtitle,
                      maxLines: 2,
                      overflow: TextOverflow.ellipsis,
                    ),
                    trailing: Row(
                      mainAxisSize: MainAxisSize.min,
                      children: <Widget>[
                        TextButton(
                          key: Key('inspect-item-$index'),
                          style: TextButton.styleFrom(
                            visualDensity: VisualDensity.compact,
                            padding: const EdgeInsets.symmetric(
                              horizontal: AppTokens.spaceXs,
                            ),
                          ),
                          onPressed: state.isInspecting
                              ? null
                              : () => controller.inspectImagePath(file.path),
                          child: const Text('Inspect'),
                        ),
                        IconButton(
                          key: Key('remove-item-$index'),
                          tooltip: 'Remove ${file.name} from queue',
                          onPressed: state.isActiveJob
                              ? null
                              : () => controller.removeFileAt(index),
                          icon: const Icon(Icons.close, size: 18),
                        ),
                      ],
                    ),
                  );
                },
              ),
          ],
        ),
      ),
    );
  }
}

class _ComparisonInspectorCard extends StatelessWidget {
  const _ComparisonInspectorCard({
    required this.state,
    required this.controller,
  });

  final BatchRestorationState state;
  final BatchRestorationController controller;

  @override
  Widget build(BuildContext context) {
    final TextTheme text = Theme.of(context).textTheme;
    final ColorScheme colors = Theme.of(context).colorScheme;
    final FfiImageComparisonResult? comp = state.comparison;

    return Card(
      child: Padding(
        padding: const EdgeInsets.all(AppTokens.spaceMd),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: <Widget>[
            Wrap(
              spacing: AppTokens.spaceSm,
              runSpacing: AppTokens.spaceXs,
              alignment: WrapAlignment.spaceBetween,
              crossAxisAlignment: WrapCrossAlignment.center,
              children: <Widget>[
                Text('Before / After Inspector', style: text.titleMedium),
                SegmentedButton<ComparisonViewMode>(
                  segments: const <ButtonSegment<ComparisonViewMode>>[
                    ButtonSegment<ComparisonViewMode>(
                      value: ComparisonViewMode.split,
                      label: Text('Split'),
                      icon: Icon(Icons.compare_outlined),
                    ),
                    ButtonSegment<ComparisonViewMode>(
                      value: ComparisonViewMode.sideBySide,
                      label: Text('Side-by-Side'),
                      icon: Icon(Icons.view_column_outlined),
                    ),
                    ButtonSegment<ComparisonViewMode>(
                      value: ComparisonViewMode.overlay,
                      label: Text('Overlay'),
                      icon: Icon(Icons.layers_outlined),
                    ),
                  ],
                  selected: <ComparisonViewMode>{state.comparisonMode},
                  onSelectionChanged: (Set<ComparisonViewMode> selection) {
                    if (selection.isNotEmpty) {
                      controller.setComparisonMode(selection.first);
                    }
                  },
                ),
              ],
            ),
            const SizedBox(height: AppTokens.spaceMd),
            if (state.isInspecting)
              const Padding(
                padding: EdgeInsets.all(AppTokens.spaceXl),
                child: Center(child: CircularProgressIndicator()),
              )
            else if (comp == null ||
                state.beforeImage == null ||
                state.afterImage == null)
              Container(
                height: 220,
                decoration: BoxDecoration(
                  color: colors.surfaceContainerHighest,
                  borderRadius: BorderRadius.circular(AppTokens.radiusMd),
                ),
                alignment: Alignment.center,
                padding: const EdgeInsets.all(AppTokens.spaceMd),
                child: Text(
                  'Run Batch or click Inspect on any scan to compare aligned before/after images and quality metrics.',
                  style: text.bodyMedium?.copyWith(color: colors.onSurfaceVariant),
                  textAlign: TextAlign.center,
                ),
              )
            else ...<Widget>[
              SynchronizedComparisonView(
                beforeImage: state.beforeImage!,
                afterImage: state.afterImage!,
                mode: state.comparisonMode,
                splitPosition: state.splitPosition,
                overlayOpacity: state.overlayOpacity,
                syncZoomEnabled: state.syncZoomEnabled,
                onSplitChanged: controller.setSplitPosition,
                onOverlayOpacityChanged: controller.setOverlayOpacity,
                onSyncZoomChanged: controller.setSyncZoomEnabled,
              ),
              const SizedBox(height: AppTokens.spaceSm),
              _QualityMetricsGrid(
                metrics: comp.metrics,
                timings: comp.timings,
              ),
            ],
          ],
        ),
      ),
    );
  }
}

class _QualityMetricsGrid extends StatelessWidget {
  const _QualityMetricsGrid({
    required this.metrics,
    required this.timings,
  });

  final FfiComparisonQualityMetrics metrics;
  final FfiStageTimingsReport timings;

  @override
  Widget build(BuildContext context) {
    return Wrap(
      spacing: AppTokens.spaceSm,
      runSpacing: AppTokens.spaceSm,
      children: <Widget>[
        _MetricPill(
          label: 'PSNR / SSIM',
          value:
              '${metrics.psnrDb.toStringAsFixed(1)} dB · ${metrics.ssim.toStringAsFixed(3)}',
        ),
        _MetricPill(
          label: 'Contrast Span',
          value:
              '${metrics.contrastSpanBefore.toStringAsFixed(0)} → ${metrics.contrastSpanAfter.toStringAsFixed(0)}',
        ),
        _MetricPill(
          label: 'Paper Stddev',
          value:
              '${metrics.bgUniformityStddevBefore.toStringAsFixed(1)} → ${metrics.bgUniformityStddevAfter.toStringAsFixed(1)}',
        ),
        _MetricPill(
          label: 'Edge Acutance',
          value:
              '${metrics.edgeGradientBefore.toStringAsFixed(1)} → ${metrics.edgeGradientAfter.toStringAsFixed(1)}',
        ),
        _MetricPill(
          label: 'Deskew / Total',
          value:
              '${metrics.detectedSkewDeg.toStringAsFixed(2)}° · ${timings.totalMs.toStringAsFixed(1)} ms',
        ),
      ],
    );
  }
}

class _MetricPill extends StatelessWidget {
  const _MetricPill({required this.label, required this.value});

  final String label;
  final String value;

  @override
  Widget build(BuildContext context) {
    final ColorScheme colors = Theme.of(context).colorScheme;
    final TextTheme text = Theme.of(context).textTheme;
    return Container(
      padding: const EdgeInsets.symmetric(
        horizontal: AppTokens.spaceSm,
        vertical: AppTokens.spaceXs,
      ),
      decoration: BoxDecoration(
        color: colors.surfaceContainerHighest,
        borderRadius: BorderRadius.circular(AppTokens.radiusSm),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        mainAxisSize: MainAxisSize.min,
        children: <Widget>[
          Text(
            label,
            style: text.labelSmall?.copyWith(color: colors.onSurfaceVariant),
          ),
          Text(value, style: text.labelLarge),
        ],
      ),
    );
  }
}

class _ErrorBanner extends StatelessWidget {
  const _ErrorBanner({required this.message});

  final String message;

  @override
  Widget build(BuildContext context) {
    final ColorScheme colors = Theme.of(context).colorScheme;
    return Material(
      color: colors.errorContainer,
      borderRadius: BorderRadius.circular(AppTokens.radiusMd),
      child: Padding(
        padding: const EdgeInsets.all(AppTokens.spaceSm),
        child: Row(
          children: <Widget>[
            Icon(Icons.error_outline, color: colors.onErrorContainer),
            const SizedBox(width: AppTokens.spaceSm),
            Expanded(
              child: Text(
                message,
                style: TextStyle(color: colors.onErrorContainer),
              ),
            ),
          ],
        ),
      ),
    );
  }
}
