import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../core/ffi/docintel_ffi_service.dart';
import '../../core/layout/breakpoints.dart';
import '../../core/platform/file_picker_service.dart';
import '../../core/theme/app_tokens.dart';
import '../../core/widgets/adaptive_drop_zone.dart';
import '../../core/widgets/synchronized_comparison_view.dart';
import 'batch_ocr_centre_controller.dart';
import 'batch_ocr_centre_panel.dart';
import 'batch_restoration_controller.dart';

/// Offline streaming batch image restoration & before/after quality inspector (`REQ-IMG-008`, `REQ-UX-003`).
class BatchScreen extends ConsumerWidget {
  const BatchScreen({super.key});

  Future<void> _promptSavePreview(
    BuildContext context,
    WidgetRef ref,
    BatchRestorationState state,
  ) async {
    final String ext = state.outputFormat;
    final String baseName = state.hasPdfSource
        ? '${(state.pdfSourceTitle ?? "scan").replaceAll(RegExp(r'\.pdf$', caseSensitive: false), "")}_p${state.pdfPageIndex + 1}_restored.$ext'
        : 'scan_restored.$ext';
    final String? dst =
        await ref.read(filePickerServiceProvider).pickExportSavePath(
              suggestedName: baseName,
              extension: ext,
            );
    if (dst == null || dst.trim().isEmpty) {
      return;
    }
    await ref.read(batchRestorationProvider.notifier).saveCurrentPreviewToPath(dst);
  }

  Future<void> _promptExportPdf(
    BuildContext context,
    WidgetRef ref,
    BatchRestorationState state,
  ) async {
    final String baseName = state.hasPdfSource
        ? '${(state.pdfSourceTitle ?? "scan").replaceAll(RegExp(r'\.pdf$', caseSensitive: false), "")}_restored.pdf'
        : 'restored_scans.pdf';
    final String? dst =
        await ref.read(filePickerServiceProvider).pickExportSavePath(
              suggestedName: baseName,
              extension: 'pdf',
            );
    if (dst == null || dst.trim().isEmpty) {
      return;
    }
    await ref
        .read(batchRestorationProvider.notifier)
        .exportRestoredPdfToPath(dst, allPdfPages: true);
  }

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final WindowSizeClass sizeClass = AdaptiveLayout.of(context);
    final BatchWorkspaceTab activeTab = ref.watch(batchWorkspaceTabProvider);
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
              Align(
                alignment: Alignment.centerLeft,
                child: SegmentedButton<BatchWorkspaceTab>(
                  key: const Key('batch-workspace-tab-selector'),
                  segments: const <ButtonSegment<BatchWorkspaceTab>>[
                    ButtonSegment<BatchWorkspaceTab>(
                      value: BatchWorkspaceTab.imageRestoration,
                      icon: Icon(Icons.auto_fix_high_outlined),
                      label: Text('Image Restoration'),
                    ),
                    ButtonSegment<BatchWorkspaceTab>(
                      value: BatchWorkspaceTab.ocrBatchCentre,
                      icon: Icon(Icons.document_scanner_outlined),
                      label: Text('OCR Batch Centre'),
                    ),
                  ],
                  selected: <BatchWorkspaceTab>{activeTab},
                  onSelectionChanged: (Set<BatchWorkspaceTab> next) {
                    if (next.isNotEmpty) {
                      ref
                          .read(batchWorkspaceTabProvider.notifier)
                          .select(next.first);
                    }
                  },
                ),
              ),
              const SizedBox(height: AppTokens.spaceMd),
              if (activeTab == BatchWorkspaceTab.ocrBatchCentre)
                const BatchOcrCentrePanel()
              else ...<Widget>[
                _HeaderAndControlsCard(
                  state: state,
                  controller: ctrl,
                  onSavePreview: () => _promptSavePreview(context, ref, state),
                  onExportPdf: () => _promptExportPdf(context, ref, state),
                ),
                const SizedBox(height: AppTokens.spaceMd),
                if (state.statusMessage != null) ...<Widget>[
                  _StatusBanner(message: state.statusMessage!),
                  const SizedBox(height: AppTokens.spaceMd),
                ],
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
    required this.onSavePreview,
    required this.onExportPdf,
  });

  final BatchRestorationState state;
  final BatchRestorationController controller;
  final VoidCallback onSavePreview;
  final VoidCallback onExportPdf;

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
                    OutlinedButton.icon(
                      key: const Key('studio-load-pdf-btn'),
                      onPressed: state.isActiveJob || state.isExporting
                          ? null
                          : controller.pickPdfDocument,
                      icon: const Icon(Icons.picture_as_pdf_outlined),
                      label: const Text('Load PDF'),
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
            if (state.hasPdfSource) ...<Widget>[
              const SizedBox(height: AppTokens.spaceMd),
              Container(
                key: const Key('studio-pdf-bar'),
                width: double.infinity,
                padding: const EdgeInsets.all(AppTokens.spaceSm),
                decoration: BoxDecoration(
                  color: colors.surfaceContainerLow,
                  borderRadius: BorderRadius.circular(AppTokens.radiusSm),
                  border: Border.all(color: colors.outlineVariant),
                ),
                child: Wrap(
                  spacing: AppTokens.spaceSm,
                  runSpacing: AppTokens.spaceXs,
                  crossAxisAlignment: WrapCrossAlignment.center,
                  children: <Widget>[
                    Icon(Icons.picture_as_pdf_outlined, color: colors.primary),
                    Text(
                      '${state.pdfSourceTitle ?? "PDF Document"} · Page ${state.pdfPageIndex + 1} / ${state.pdfSourcePageCount}',
                      style: text.labelLarge,
                    ),
                    IconButton(
                      key: const Key('studio-pdf-prev-btn'),
                      tooltip: 'Previous PDF Page',
                      onPressed: state.isInspecting || state.pdfPageIndex <= 0
                          ? null
                          : () => controller.setPdfPageIndex(
                                state.pdfPageIndex - 1,
                              ),
                      icon: const Icon(Icons.chevron_left),
                    ),
                    IconButton(
                      key: const Key('studio-pdf-next-btn'),
                      tooltip: 'Next PDF Page',
                      onPressed: state.isInspecting ||
                              state.pdfPageIndex + 1 >= state.pdfSourcePageCount
                          ? null
                          : () => controller.setPdfPageIndex(
                                state.pdfPageIndex + 1,
                              ),
                      icon: const Icon(Icons.chevron_right),
                    ),
                    DropdownButton<int>(
                      key: const Key('studio-pdf-dpi-dropdown'),
                      value: state.pdfRenderDpi,
                      items: const <DropdownMenuItem<int>>[
                        DropdownMenuItem<int>(value: 100, child: Text('100 DPI')),
                        DropdownMenuItem<int>(value: 150, child: Text('150 DPI')),
                        DropdownMenuItem<int>(value: 200, child: Text('200 DPI')),
                        DropdownMenuItem<int>(value: 300, child: Text('300 DPI')),
                      ],
                      onChanged: state.isInspecting
                          ? null
                          : (int? v) {
                              if (v != null) {
                                controller.setPdfRenderDpi(v);
                              }
                            },
                    ),
                    TextButton.icon(
                      key: const Key('studio-pdf-close-btn'),
                      onPressed: controller.clearPdfSource,
                      icon: const Icon(Icons.close, size: 18),
                      label: const Text('Close PDF'),
                    ),
                  ],
                ),
              ),
            ],
            const SizedBox(height: AppTokens.spaceSm),
            _StudioTuningPanel(
              state: state,
              controller: controller,
              onSavePreview: onSavePreview,
              onExportPdf: onExportPdf,
            ),
          ],
        ),
      ),
    );
  }
}

class _StudioTuningPanel extends StatefulWidget {
  const _StudioTuningPanel({
    required this.state,
    required this.controller,
    required this.onSavePreview,
    required this.onExportPdf,
  });

  final BatchRestorationState state;
  final BatchRestorationController controller;
  final VoidCallback onSavePreview;
  final VoidCallback onExportPdf;

  @override
  State<_StudioTuningPanel> createState() => _StudioTuningPanelState();
}

class _StudioTuningPanelState extends State<_StudioTuningPanel> {
  bool _expanded = false;

  @override
  Widget build(BuildContext context) {
    final TextTheme text = Theme.of(context).textTheme;
    final ColorScheme colors = Theme.of(context).colorScheme;
    final BatchRestorationState state = widget.state;
    final BatchRestorationController controller = widget.controller;

    return Container(
      key: const Key('studio-tuning-panel'),
      decoration: BoxDecoration(
        borderRadius: BorderRadius.circular(AppTokens.radiusSm),
        border: Border.all(color: colors.outlineVariant),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: <Widget>[
          InkWell(
            key: const Key('studio-tuning-toggle'),
            borderRadius: BorderRadius.circular(AppTokens.radiusSm),
            onTap: () => setState(() => _expanded = !_expanded),
            child: Padding(
              padding: const EdgeInsets.symmetric(
                horizontal: AppTokens.spaceMd,
                vertical: AppTokens.spaceSm,
              ),
              child: ConstrainedBox(
                constraints: const BoxConstraints(minHeight: 32),
                child: Row(
                  children: <Widget>[
                    Icon(Icons.tune, size: 18, color: colors.primary),
                    const SizedBox(width: AppTokens.spaceSm),
                    Expanded(
                      child: Text(
                        'Tuning, Perspective & Export Options',
                        style: text.labelLarge,
                      ),
                    ),
                    Icon(
                      _expanded ? Icons.expand_less : Icons.expand_more,
                      color: colors.onSurfaceVariant,
                    ),
                  ],
                ),
              ),
            ),
          ),
          if (_expanded)
            Padding(
              padding: const EdgeInsets.fromLTRB(
                AppTokens.spaceMd,
                0,
                AppTokens.spaceMd,
                AppTokens.spaceMd,
              ),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: <Widget>[
                  const Divider(height: AppTokens.spaceSm),
                  _StudioSliderRow(
                    label:
                        'Sauvola sensitivity k (${state.sauvolaK.toStringAsFixed(2)})',
                    sliderKey: const Key('studio-sauvola-k-slider'),
                    value: state.sauvolaK,
                    min: 0.05,
                    max: 0.50,
                    onChanged: state.isActiveJob
                        ? null
                        : (double v) => controller.setTuning(sauvolaK: v),
                  ),
                  _StudioSliderRow(
                    label:
                        'Contrast gamma (${state.contrastGamma.toStringAsFixed(2)})',
                    sliderKey: const Key('studio-contrast-gamma-slider'),
                    value: state.contrastGamma,
                    min: 0.60,
                    max: 2.00,
                    onChanged: state.isActiveJob
                        ? null
                        : (double v) => controller.setTuning(contrastGamma: v),
                  ),
                  _StudioSliderRow(
                    label:
                        'Sharpen strength (${state.sharpenStrength.toStringAsFixed(2)})',
                    sliderKey: const Key('studio-sharpen-strength-slider'),
                    value: state.sharpenStrength,
                    min: 0.0,
                    max: 1.50,
                    onChanged: state.isActiveJob
                        ? null
                        : (double v) =>
                            controller.setTuning(sharpenStrength: v),
                  ),
                  const SizedBox(height: AppTokens.spaceXs),
                  Wrap(
                    spacing: AppTokens.spaceSm,
                    runSpacing: AppTokens.spaceXs,
                    crossAxisAlignment: WrapCrossAlignment.center,
                    children: <Widget>[
                      FilterChip(
                        key: const Key('studio-perspective-switch'),
                        label: const Text('Manual Perspective Quad'),
                        selected: state.useManualPerspective,
                        onSelected: state.isActiveJob
                            ? null
                            : (bool v) => controller.setTuning(
                                  useManualPerspective: v,
                                ),
                      ),
                      if (state.useManualPerspective)
                        TextButton.icon(
                          key: const Key('studio-perspective-reset-btn'),
                          onPressed: state.isActiveJob
                              ? null
                              : controller.resetManualQuad,
                          icon: const Icon(Icons.restart_alt, size: 18),
                          label: const Text('Reset Corners'),
                        ),
                    ],
                  ),
                  if (state.useManualPerspective)
                    _ManualPerspectiveCornerControls(
                      quad: state.manualQuad,
                      enabled: !state.isActiveJob,
                      onChanged: (FfiNormalizedQuad next) =>
                          controller.setTuning(manualQuad: next),
                    ),
                  const Divider(height: AppTokens.spaceMd),
                  Wrap(
                    key: const Key('studio-output-controls'),
                    spacing: AppTokens.spaceSm,
                    runSpacing: AppTokens.spaceXs,
                    crossAxisAlignment: WrapCrossAlignment.center,
                    children: <Widget>[
                      Text('Format:', style: text.labelMedium),
                      DropdownButton<String>(
                        key: const Key('studio-output-format-dropdown'),
                        value: state.outputFormat,
                        items: const <DropdownMenuItem<String>>[
                          DropdownMenuItem<String>(
                            value: 'png',
                            child: Text('PNG (Lossless)'),
                          ),
                          DropdownMenuItem<String>(
                            value: 'jpg',
                            child: Text('JPEG'),
                          ),
                          DropdownMenuItem<String>(
                            value: 'tiff',
                            child: Text('TIFF'),
                          ),
                          DropdownMenuItem<String>(
                            value: 'webp',
                            child: Text('WebP'),
                          ),
                        ],
                        onChanged: state.isActiveJob
                            ? null
                            : (String? v) {
                                if (v != null) {
                                  controller.setOutputFormat(v);
                                }
                              },
                      ),
                      FilterChip(
                        key: const Key('studio-reimport-checkbox'),
                        label: const Text('Re-import to Library'),
                        selected: state.autoReimportToLibrary,
                        onSelected: state.isExporting
                            ? null
                            : controller.setAutoReimportToLibrary,
                      ),
                      OutlinedButton.icon(
                        key: const Key('studio-save-preview-btn'),
                        onPressed: (state.hasPdfSource ||
                                    state.selectedPath != null) &&
                                !state.isExporting
                            ? widget.onSavePreview
                            : null,
                        icon: const Icon(Icons.save_alt_outlined),
                        label: const Text('Save Restored Image'),
                      ),
                      FilledButton.tonalIcon(
                        key: const Key('studio-export-pdf-btn'),
                        onPressed: (state.hasPdfSource ||
                                    state.queuedFiles.isNotEmpty) &&
                                !state.isExporting
                            ? widget.onExportPdf
                            : null,
                        icon: const Icon(Icons.picture_as_pdf_outlined),
                        label: const Text('Export Restored PDF'),
                      ),
                    ],
                  ),
                ],
              ),
            ),
        ],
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

class _StudioSliderRow extends StatelessWidget {
  const _StudioSliderRow({
    required this.label,
    required this.sliderKey,
    required this.value,
    required this.min,
    required this.max,
    required this.onChanged,
  });

  final String label;
  final Key sliderKey;
  final double value;
  final double min;
  final double max;
  final ValueChanged<double>? onChanged;

  @override
  Widget build(BuildContext context) {
    return Row(
      children: <Widget>[
        SizedBox(
          width: 190,
          child: Text(
            label,
            style: Theme.of(context).textTheme.bodySmall,
          ),
        ),
        Expanded(
          child: Slider(
            key: sliderKey,
            value: value.clamp(min, max),
            min: min,
            max: max,
            onChanged: onChanged,
          ),
        ),
      ],
    );
  }
}

class _ManualPerspectiveCornerControls extends StatelessWidget {
  const _ManualPerspectiveCornerControls({
    required this.quad,
    required this.enabled,
    required this.onChanged,
  });

  final FfiNormalizedQuad quad;
  final bool enabled;
  final ValueChanged<FfiNormalizedQuad> onChanged;

  @override
  Widget build(BuildContext context) {
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: <Widget>[
        _StudioSliderRow(
          label:
              'Top-Left Inset (${(quad.topLeftX * 100).round()}%, ${(quad.topLeftY * 100).round()}%)',
          sliderKey: const Key('studio-quad-tl-slider'),
          value: quad.topLeftX,
          min: 0.0,
          max: 0.35,
          onChanged: enabled
              ? (double v) => onChanged(
                    FfiNormalizedQuad(
                      topLeftX: v,
                      topLeftY: v,
                      topRightX: quad.topRightX,
                      topRightY: quad.topRightY,
                      bottomRightX: quad.bottomRightX,
                      bottomRightY: quad.bottomRightY,
                      bottomLeftX: quad.bottomLeftX,
                      bottomLeftY: quad.bottomLeftY,
                    ),
                  )
              : null,
        ),
        _StudioSliderRow(
          label:
              'Bottom-Right Extent (${(quad.bottomRightX * 100).round()}%, ${(quad.bottomRightY * 100).round()}%)',
          sliderKey: const Key('studio-quad-br-slider'),
          value: quad.bottomRightX,
          min: 0.65,
          max: 1.0,
          onChanged: enabled
              ? (double v) => onChanged(
                    FfiNormalizedQuad(
                      topLeftX: quad.topLeftX,
                      topLeftY: quad.topLeftY,
                      topRightX: quad.topRightX,
                      topRightY: quad.topRightY,
                      bottomRightX: v,
                      bottomRightY: v,
                      bottomLeftX: quad.bottomLeftX,
                      bottomLeftY: quad.bottomLeftY,
                    ),
                  )
              : null,
        ),
      ],
    );
  }
}

class _StatusBanner extends StatelessWidget {
  const _StatusBanner({required this.message});

  final String message;

  @override
  Widget build(BuildContext context) {
    final ColorScheme colors = Theme.of(context).colorScheme;
    return Material(
      key: const Key('studio-status-banner'),
      color: colors.primaryContainer,
      borderRadius: BorderRadius.circular(AppTokens.radiusMd),
      child: Padding(
        padding: const EdgeInsets.all(AppTokens.spaceSm),
        child: Row(
          children: <Widget>[
            Icon(Icons.check_circle_outline, color: colors.onPrimaryContainer),
            const SizedBox(width: AppTokens.spaceSm),
            Expanded(
              child: Text(
                message,
                style: TextStyle(color: colors.onPrimaryContainer),
              ),
            ),
          ],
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
