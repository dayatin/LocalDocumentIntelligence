import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../core/ffi/generated/api.dart' as ffi_api;
import '../../core/platform/file_picker_service.dart';
import '../../core/settings/processing_profile_controller.dart';
import '../../core/theme/app_tokens.dart';
import '../../core/widgets/adaptive_drop_zone.dart';
import '../settings/processing_profile_panel.dart';
import 'batch_ocr_centre_controller.dart';

/// Dedicated Batch Processing Centre UI backed by persistent SQLite `batch_ocr_tasks` (`v1.2-3.2.1`).
class BatchOcrCentrePanel extends ConsumerStatefulWidget {
  const BatchOcrCentrePanel({super.key});

  @override
  ConsumerState<BatchOcrCentrePanel> createState() =>
      _BatchOcrCentrePanelState();
}

class _BatchOcrCentrePanelState extends ConsumerState<BatchOcrCentrePanel> {
  @override
  void initState() {
    super.initState();
    Future<void>.microtask(() {
      if (mounted) {
        unawaited(ref.read(batchOcrCentreProvider.notifier).refreshTasks());
        unawaited(ref.read(processingProfilesProvider.notifier).hydrate());
      }
    });
  }

  String _basename(String path) {
    final List<String> parts = path.split(RegExp(r'[/\\]'));
    return parts.isEmpty ? path : parts.last;
  }

  String _formatEta(double? secs) {
    if (secs == null || !secs.isFinite || secs <= 0) {
      return '—';
    }
    if (secs < 60) {
      return '${secs.ceil()}s';
    }
    final int mins = (secs / 60).floor();
    final int rem = (secs % 60).round();
    return '${mins}m ${rem}s';
  }

  @override
  Widget build(BuildContext context) {
    final BatchOcrCentreState state = ref.watch(batchOcrCentreProvider);
    final BatchOcrCentreController ctrl =
        ref.read(batchOcrCentreProvider.notifier);
    final ColorScheme scheme = Theme.of(context).colorScheme;
    final DocIntelSemanticColors semantic =
        Theme.of(context).extension<DocIntelSemanticColors>()!;

    return Column(
      key: const Key('batch-ocr-centre-panel'),
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: <Widget>[
        // Controls & Metrics Header Card
        Card(
          child: Padding(
            padding: const EdgeInsets.all(AppTokens.spaceMd),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: <Widget>[
                Text(
                  'Batch OCR Processing Centre',
                  style: Theme.of(context).textTheme.titleLarge,
                ),
                const SizedBox(height: 4),
                Text(
                  'Process mixed PDFs, images, multi-page TIFFs, and folders offline with per-document error isolation and crash recovery.',
                  style: Theme.of(context)
                      .textTheme
                      .bodyMedium
                      ?.copyWith(color: scheme.onSurfaceVariant),
                ),
                const SizedBox(height: AppTokens.spaceMd),
                Wrap(
                  spacing: AppTokens.spaceSm,
                  runSpacing: AppTokens.spaceSm,
                  children: <Widget>[
                    OutlinedButton.icon(
                      key: const Key('batch-ocr-add-files'),
                      onPressed: state.isRunning ? null : ctrl.addFiles,
                      icon: const Icon(Icons.upload_file_outlined),
                      label: const Text('Add Files'),
                    ),
                    OutlinedButton.icon(
                      key: const Key('batch-ocr-add-folder'),
                      onPressed: state.isRunning ? null : ctrl.addFolder,
                      icon: const Icon(Icons.create_new_folder_outlined),
                      label: const Text('Add Folder'),
                    ),
                    FilledButton.icon(
                      key: const Key('batch-ocr-start-all'),
                      onPressed: (state.isRunning || state.tasks.isEmpty)
                          ? null
                          : ctrl.startAll,
                      icon: const Icon(Icons.play_arrow_outlined),
                      label: const Text('Start All'),
                    ),
                    OutlinedButton.icon(
                      key: const Key('batch-ocr-pause'),
                      onPressed: state.isRunning ? ctrl.pauseBatch : null,
                      icon: const Icon(Icons.pause_outlined),
                      label: const Text('Pause'),
                    ),
                    OutlinedButton.icon(
                      key: const Key('batch-ocr-resume'),
                      onPressed: (!state.isRunning &&
                              (state.isPaused || state.pausedCount > 0))
                          ? ctrl.resumeBatch
                          : null,
                      icon: const Icon(Icons.play_circle_outline),
                      label: const Text('Resume'),
                    ),
                    OutlinedButton.icon(
                      key: const Key('batch-ocr-cancel'),
                      onPressed: state.isRunning ? ctrl.cancelBatch : null,
                      icon: const Icon(Icons.stop_circle_outlined),
                      label: const Text('Cancel'),
                    ),
                    OutlinedButton.icon(
                      key: const Key('batch-ocr-retry-failed'),
                      onPressed: (!state.isRunning && state.failedCount > 0)
                          ? ctrl.retryFailedAndRun
                          : null,
                      icon: const Icon(Icons.refresh_outlined),
                      label: Text('Retry Failed (${state.failedCount})'),
                    ),
                    OutlinedButton.icon(
                      key: const Key('batch-ocr-open-output'),
                      onPressed: ctrl.openOutputFolder,
                      icon: const Icon(Icons.folder_open_outlined),
                      label: const Text('Open Output Folder'),
                    ),
                    OutlinedButton.icon(
                      key: const Key('batch-ocr-export-results'),
                      onPressed:
                          state.tasks.isEmpty ? null : ctrl.exportResultsSummary,
                      icon: const Icon(Icons.download_outlined),
                      label: const Text('Export Results'),
                    ),
                  ],
                ),
                const SizedBox(height: AppTokens.spaceMd),
                Wrap(
                  spacing: AppTokens.spaceSm,
                  runSpacing: AppTokens.spaceXs,
                  children: <Widget>[
                    Chip(label: Text('Queued: ${state.queuedCount}')),
                    Chip(label: Text('Completed: ${state.completedCount}')),
                    Chip(label: Text('Failed: ${state.failedCount}')),
                    Chip(
                      label: Text(
                        'Speed: ${state.pagesPerSec.toStringAsFixed(2)} p/s',
                      ),
                    ),
                    Chip(
                      label: Text(
                        'ETA: ${_formatEta(state.estimatedRemainingSecs)}',
                      ),
                    ),
                    if (state.outputDirPath.isNotEmpty)
                      ActionChip(
                        avatar: const Icon(Icons.folder_outlined, size: 16),
                        label: Text('Out: ${_basename(state.outputDirPath)}'),
                        onPressed: ctrl.pickOutputFolder,
                      ),
                  ],
                ),
                const SizedBox(height: AppTokens.spaceSm),
                const ProcessingProfileSelectorBar(),
              ],
            ),
          ),
        ),
        const SizedBox(height: AppTokens.spaceMd),

        // Drop Zone
        AdaptiveDocumentDropZone(
          key: const Key('batch-ocr-drop-zone'),
          title: 'Drop mixed PDFs, PNG, JPG, TIFF, BMP, or WebP files here',
          subtitle: 'Tasks persist in local SQLite and survive app restarts.',
          allowedExtensions: const <String>{
            'pdf',
            'png',
            'jpg',
            'jpeg',
            'tif',
            'tiff',
            'bmp',
            'webp',
          },
          onBrowsePressed: ctrl.addFiles,
          onFilesDropped: (List<SelectedDocumentFile> files) {
            unawaited(
              ctrl.enqueuePaths(
                files.map((SelectedDocumentFile f) => f.path).toList(),
                recursive: false,
              ),
            );
          },
        ),

        if (state.errorMessage != null) ...<Widget>[
          const SizedBox(height: AppTokens.spaceSm),
          Card(
            color: scheme.errorContainer,
            child: Padding(
              padding: const EdgeInsets.all(AppTokens.spaceSm),
              child: Text(
                state.errorMessage!,
                style: TextStyle(color: scheme.onErrorContainer),
              ),
            ),
          ),
        ],
        if (state.statusMessage != null) ...<Widget>[
          const SizedBox(height: AppTokens.spaceSm),
          Text(
            state.statusMessage!,
            key: const Key('batch-ocr-status-text'),
            style: Theme.of(context)
                .textTheme
                .bodyMedium
                ?.copyWith(color: semantic.offlineVerified),
          ),
        ],
        const SizedBox(height: AppTokens.spaceMd),

        // Persistent Task Queue Table / Cards
        Card(
          child: Padding(
            padding: const EdgeInsets.all(AppTokens.spaceMd),
            child: state.tasks.isEmpty
                ? Padding(
                    padding: const EdgeInsets.symmetric(vertical: AppTokens.spaceLg),
                    child: Center(
                      child: Text(
                        'No documents in the OCR batch queue yet. Add files, add a folder, or drop documents above.',
                        style: Theme.of(context)
                            .textTheme
                            .bodyMedium
                            ?.copyWith(color: scheme.onSurfaceVariant),
                      ),
                    ),
                  )
                : Column(
                    crossAxisAlignment: CrossAxisAlignment.stretch,
                    children: <Widget>[
                      Text(
                        'Queued & Processed Documents (${state.tasks.length})',
                        style: Theme.of(context).textTheme.titleMedium,
                      ),
                      const SizedBox(height: AppTokens.spaceSm),
                      for (final ffi_api.FfiBatchOcrTask task in state.tasks)
                        _BatchOcrTaskRow(
                          task: task,
                          basename: _basename,
                          canRemove: !state.isRunning,
                          onRemove: () => ctrl.removeTask(task.taskId),
                        ),
                    ],
                  ),
          ),
        ),
      ],
    );
  }
}

class _BatchOcrTaskRow extends StatelessWidget {
  const _BatchOcrTaskRow({
    required this.task,
    required this.basename,
    required this.canRemove,
    required this.onRemove,
  });

  final ffi_api.FfiBatchOcrTask task;
  final String Function(String) basename;
  final bool canRemove;
  final VoidCallback onRemove;

  @override
  Widget build(BuildContext context) {
    final ColorScheme scheme = Theme.of(context).colorScheme;
    final double progress = task.pageCount > 0
        ? (task.completedPages / task.pageCount).clamp(0.0, 1.0)
        : (task.status == 'completed' ? 1.0 : 0.0);

    return Container(
      key: Key('batch-ocr-task-${task.taskId}'),
      margin: const EdgeInsets.only(bottom: AppTokens.spaceSm),
      padding: const EdgeInsets.all(AppTokens.spaceSm),
      decoration: BoxDecoration(
        color: scheme.surfaceContainerLowest,
        borderRadius: BorderRadius.circular(AppTokens.radiusSm),
        border: Border.all(color: scheme.outlineVariant),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: <Widget>[
          Row(
            children: <Widget>[
              Expanded(
                child: Text(
                  basename(task.inputPath),
                  style: Theme.of(context).textTheme.titleSmall,
                  overflow: TextOverflow.ellipsis,
                ),
              ),
              Chip(
                label: Text(task.inputKind.toUpperCase()),
                visualDensity: VisualDensity.compact,
              ),
              const SizedBox(width: AppTokens.spaceXs),
              Chip(
                label: Text(task.status.toUpperCase()),
                visualDensity: VisualDensity.compact,
              ),
              IconButton(
                key: Key('batch-ocr-remove-${task.taskId}'),
                tooltip: 'Remove task from queue',
                onPressed: canRemove ? onRemove : null,
                icon: const Icon(Icons.delete_outline, size: 18),
              ),
            ],
          ),
          const SizedBox(height: 4),
          Text(
            'Mode: ${task.modeLabel} · Pages: ${task.pageCount} · '
            'OK: ${task.completedPages} · Failed: ${task.failedPages} · '
            'Speed: ${task.pagesPerSec.toStringAsFixed(2)} p/s',
            style: Theme.of(context)
                .textTheme
                .bodySmall
                ?.copyWith(color: scheme.onSurfaceVariant),
          ),
          const SizedBox(height: 6),
          LinearProgressIndicator(value: progress),
          if (task.outputPdfPath != null) ...<Widget>[
            const SizedBox(height: 4),
            Text(
              'Output: ${task.outputPdfPath}',
              style: Theme.of(context).textTheme.bodySmall,
              overflow: TextOverflow.ellipsis,
            ),
          ],
          if (task.errorMessage != null) ...<Widget>[
            const SizedBox(height: 4),
            Text(
              'Error: ${task.errorMessage}',
              style: Theme.of(context)
                  .textTheme
                  .bodySmall
                  ?.copyWith(color: scheme.error),
            ),
          ],
        ],
      ),
    );
  }
}
