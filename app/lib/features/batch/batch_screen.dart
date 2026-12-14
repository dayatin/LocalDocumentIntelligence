import 'dart:ui' as ui;

import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../core/ffi/docintel_ffi_service.dart';
import '../../core/layout/breakpoints.dart';
import '../../core/platform/file_picker_service.dart';
import '../../core/theme/app_tokens.dart';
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
    if (state.isRunning) {
      statusTitle = 'Processing ${state.queuedFiles.length} local scans';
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
                    Text(statusTitle, style: text.titleLarge),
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
                      onPressed: state.isRunning ? null : controller.pickImages,
                      icon: const Icon(Icons.add_photo_alternate_outlined),
                      label: const Text('Add Scans'),
                    ),
                    FilledButton.icon(
                      key: const Key('batch-run-btn'),
                      onPressed:
                          state.isRunning || state.queuedFiles.isEmpty
                              ? null
                              : () => controller.runBatch(),
                      icon: state.isRunning
                          ? const SizedBox(
                              width: 16,
                              height: 16,
                              child: CircularProgressIndicator(strokeWidth: 2),
                            )
                          : const Icon(Icons.auto_fix_high_outlined),
                      label: const Text('Run Batch'),
                    ),
                    OutlinedButton.icon(
                      key: const Key('batch-cancel-btn'),
                      onPressed:
                          state.isRunning ? controller.cancelActiveBatch : null,
                      icon: const Icon(Icons.cancel_outlined),
                      label: const Text('Cancel'),
                    ),
                    IconButton(
                      key: const Key('batch-clear-btn'),
                      tooltip: 'Clear Queue',
                      onPressed: state.isRunning || state.queuedFiles.isEmpty
                          ? null
                          : controller.clearQueue,
                      icon: const Icon(Icons.delete_sweep_outlined),
                    ),
                  ],
                ),
              ],
            ),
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
                    onSelected: state.isRunning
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
                  onSelected: state.isRunning
                      ? null
                      : (bool v) => controller.setStageFlags(enableAutoCrop: v),
                ),
                FilterChip(
                  label: const Text('Deskew'),
                  selected: state.enableDeskew,
                  onSelected: state.isRunning
                      ? null
                      : (bool v) => controller.setStageFlags(enableDeskew: v),
                ),
                FilterChip(
                  label: const Text('Denoise'),
                  selected: state.enableDenoise,
                  onSelected: state.isRunning
                      ? null
                      : (bool v) => controller.setStageFlags(enableDenoise: v),
                ),
                FilterChip(
                  label: const Text('Shadow Removal'),
                  selected: state.enableShadowRemoval,
                  onSelected: state.isRunning
                      ? null
                      : (bool v) =>
                          controller.setStageFlags(enableShadowRemoval: v),
                ),
                FilterChip(
                  label: const Text('Sharpen'),
                  selected: state.enableSharpen,
                  onSelected: state.isRunning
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
    final Map<String, FfiBatchImageOutcome> outcomesByInput =
        <String, FfiBatchImageOutcome>{
      if (state.summary != null)
        for (final FfiBatchImageOutcome o in state.summary!.outcomes)
          o.inputPath: o,
    };

    return Card(
      child: Padding(
        padding: const EdgeInsets.all(AppTokens.spaceMd),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: <Widget>[
            Text('Batch Queue & Results', style: text.titleMedium),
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
                  final bool isSelected = state.selectedPath == file.path;

                  String subtitle =
                      '${(file.sizeBytes / 1024).toStringAsFixed(1)} KB';
                  if (outcome != null) {
                    if (outcome.succeeded && outcome.metrics != null) {
                      final FfiComparisonQualityMetrics m = outcome.metrics!;
                      subtitle =
                          '${outcome.widthPx}x${outcome.heightPx} · PSNR ${m.psnrDb.toStringAsFixed(1)} dB · SSIM ${m.ssim.toStringAsFixed(3)} · ${outcome.elapsedMs.toStringAsFixed(0)} ms';
                    } else {
                      subtitle = outcome.errorMessage ?? 'Failed';
                    }
                  }

                  return ListTile(
                    selected: isSelected,
                    contentPadding: EdgeInsets.zero,
                    leading: Icon(
                      outcome == null
                          ? Icons.image_outlined
                          : (outcome.succeeded
                              ? Icons.check_circle_outline
                              : Icons.error_outline),
                      color: outcome == null
                          ? colors.primary
                          : (outcome.succeeded ? Colors.green : colors.error),
                    ),
                    title: Text(
                      file.name,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                    ),
                    subtitle: Text(
                      subtitle,
                      maxLines: 2,
                      overflow: TextOverflow.ellipsis,
                    ),
                    trailing: TextButton(
                      key: Key('inspect-item-$index'),
                      onPressed: state.isInspecting
                          ? null
                          : () => controller.inspectImagePath(file.path),
                      child: const Text('Inspect'),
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
                SegmentedButton<bool>(
                  segments: const <ButtonSegment<bool>>[
                    ButtonSegment<bool>(
                      value: false,
                      label: Text('Split'),
                      icon: Icon(Icons.compare_outlined),
                    ),
                    ButtonSegment<bool>(
                      value: true,
                      label: Text('Side-by-Side'),
                      icon: Icon(Icons.view_column_outlined),
                    ),
                  ],
                  selected: <bool>{state.sideBySide},
                  onSelectionChanged: (Set<bool> selection) {
                    if (selection.isNotEmpty) {
                      controller.setSideBySide(selection.first);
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
              if (state.sideBySide)
                _SideBySidePreview(
                  before: state.beforeImage!,
                  after: state.afterImage!,
                )
              else ...<Widget>[
                _SplitComparisonCanvas(
                  before: state.beforeImage!,
                  after: state.afterImage!,
                  split: state.splitPosition,
                  onChanged: controller.setSplitPosition,
                ),
                Slider(
                  key: const Key('comparison-split-slider'),
                  value: state.splitPosition,
                  onChanged: controller.setSplitPosition,
                ),
              ],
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

class _SplitComparisonCanvas extends StatelessWidget {
  const _SplitComparisonCanvas({
    required this.before,
    required this.after,
    required this.split,
    required this.onChanged,
  });

  final ui.Image before;
  final ui.Image after;
  final double split;
  final ValueChanged<double> onChanged;

  @override
  Widget build(BuildContext context) {
    final ColorScheme colors = Theme.of(context).colorScheme;
    final double aspect = before.width > 0 && before.height > 0
        ? before.width / before.height
        : 1.33;

    return AspectRatio(
      aspectRatio: aspect.clamp(0.5, 2.2),
      child: LayoutBuilder(
        builder: (BuildContext context, BoxConstraints constraints) {
          final double width = constraints.maxWidth;
          final double dividerX = (width * split).clamp(0.0, width);
          return GestureDetector(
            onHorizontalDragUpdate: (DragUpdateDetails d) {
              if (width > 0) {
                onChanged((d.localPosition.dx / width).clamp(0.0, 1.0));
              }
            },
            child: ClipRRect(
              borderRadius: BorderRadius.circular(AppTokens.radiusMd),
              child: Stack(
                fit: StackFit.expand,
                children: <Widget>[
                  RawImage(image: before, fit: BoxFit.contain),
                  ClipRect(
                    clipper: _LeftSplitClipper(fraction: split),
                    child: RawImage(image: after, fit: BoxFit.contain),
                  ),
                  Positioned(
                    left: (dividerX - 1).clamp(0.0, width - 2),
                    top: 0,
                    bottom: 0,
                    child: Container(width: 2, color: colors.primary),
                  ),
                  const Positioned(
                    left: 8,
                    top: 8,
                    child: _BadgeChip(label: 'AFTER'),
                  ),
                  const Positioned(
                    right: 8,
                    top: 8,
                    child: _BadgeChip(label: 'BEFORE'),
                  ),
                ],
              ),
            ),
          );
        },
      ),
    );
  }
}

class _SideBySidePreview extends StatelessWidget {
  const _SideBySidePreview({
    required this.before,
    required this.after,
  });

  final ui.Image before;
  final ui.Image after;

  @override
  Widget build(BuildContext context) {
    return Row(
      children: <Widget>[
        Expanded(
          child: Column(
            children: <Widget>[
              Text('Before', style: Theme.of(context).textTheme.labelMedium),
              const SizedBox(height: AppTokens.spaceXs),
              ClipRRect(
                borderRadius: BorderRadius.circular(AppTokens.radiusSm),
                child: RawImage(image: before, fit: BoxFit.contain),
              ),
            ],
          ),
        ),
        const SizedBox(width: AppTokens.spaceSm),
        Expanded(
          child: Column(
            children: <Widget>[
              Text('After', style: Theme.of(context).textTheme.labelMedium),
              const SizedBox(height: AppTokens.spaceXs),
              ClipRRect(
                borderRadius: BorderRadius.circular(AppTokens.radiusSm),
                child: RawImage(image: after, fit: BoxFit.contain),
              ),
            ],
          ),
        ),
      ],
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

class _BadgeChip extends StatelessWidget {
  const _BadgeChip({required this.label});

  final String label;

  @override
  Widget build(BuildContext context) {
    return DecoratedBox(
      decoration: BoxDecoration(
        color: Colors.black.withValues(alpha: 0.65),
        borderRadius: BorderRadius.circular(4),
      ),
      child: Padding(
        padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 2),
        child: Text(
          label,
          style: Theme.of(context).textTheme.labelSmall?.copyWith(
                color: Colors.white,
                fontWeight: FontWeight.w600,
              ),
        ),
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

class _LeftSplitClipper extends CustomClipper<Rect> {
  const _LeftSplitClipper({required this.fraction});

  final double fraction;

  @override
  Rect getClip(Size size) {
    final double w = (size.width * fraction.clamp(0.0, 1.0)).clamp(0.0, size.width);
    return Rect.fromLTWH(0, 0, w, size.height);
  }

  @override
  bool shouldReclip(_LeftSplitClipper oldClipper) =>
      oldClipper.fraction != fraction;
}
