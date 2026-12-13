import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';

import '../../core/config/app_info.dart';
import '../../core/layout/breakpoints.dart';
import '../../core/platform/file_picker_service.dart';
import '../../core/theme/app_tokens.dart';

class SelectedDocumentsNotifier extends Notifier<List<SelectedDocumentFile>> {
  @override
  List<SelectedDocumentFile> build() => const <SelectedDocumentFile>[];

  void setFiles(List<SelectedDocumentFile> files) {
    state = files;
  }
}

final NotifierProvider<SelectedDocumentsNotifier, List<SelectedDocumentFile>>
    selectedDocumentsProvider =
    NotifierProvider<SelectedDocumentsNotifier, List<SelectedDocumentFile>>(
  SelectedDocumentsNotifier.new,
);

/// Local document library workspace (connected to SQLite/FTS5 in Stage 1.5 / 7.1).
class LibraryScreen extends ConsumerWidget {
  const LibraryScreen({super.key});

  Future<void> _selectDocuments(WidgetRef ref) async {
    final List<SelectedDocumentFile> files =
        await ref.read(filePickerServiceProvider).pickDocuments();
    if (files.isNotEmpty) {
      ref.read(selectedDocumentsProvider.notifier).setFiles(files);
    }
  }

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final WindowSizeClass sizeClass = AdaptiveLayout.of(context);
    final ColorScheme colors = Theme.of(context).colorScheme;
    final TextTheme text = Theme.of(context).textTheme;
    final DocIntelSemanticColors semantic =
        Theme.of(context).extension<DocIntelSemanticColors>() ??
            DocIntelSemanticColors.light;
    final List<SelectedDocumentFile> selected =
        ref.watch(selectedDocumentsProvider);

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
                      Row(
                        children: <Widget>[
                          Icon(
                            Icons.shield_outlined,
                            color: semantic.offlineVerified,
                            semanticLabel: 'Local-first privacy shield',
                          ),
                          const SizedBox(width: AppTokens.spaceSm),
                          Expanded(
                            child: Text(
                              AppInfo.appSubtitle,
                              style: text.titleLarge,
                            ),
                          ),
                        ],
                      ),
                      const SizedBox(height: AppTokens.spaceMd),
                      Text(
                        'Your local document workspace is ready. All PDF rendering, image restoration, OCR, and AI inference execute 100% locally with zero document-data egress.',
                        style: text.bodyMedium?.copyWith(
                          color: colors.onSurfaceVariant,
                        ),
                      ),
                      const SizedBox(height: AppTokens.spaceMd),
                      Wrap(
                        spacing: AppTokens.spaceSm,
                        runSpacing: AppTokens.spaceSm,
                        children: AppInfo.targetPlatforms
                            .map((String platform) => Chip(label: Text(platform)))
                            .toList(growable: false),
                      ),
                      const SizedBox(height: AppTokens.spaceMd),
                      FilledButton.icon(
                        key: const Key('library-select-document-button'),
                        onPressed: () => _selectDocuments(ref),
                        icon: const Icon(Icons.file_open_outlined),
                        label: const Text('Select Local Document'),
                      ),
                    ],
                  ),
                ),
              ),
              if (selected.isNotEmpty) ...<Widget>[
                const SizedBox(height: AppTokens.spaceMd),
                Card(
                  key: const Key('library-selected-files-card'),
                  child: Padding(
                    padding: const EdgeInsets.all(AppTokens.spaceLg),
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: <Widget>[
                        Text('Selected Local Documents', style: text.titleMedium),
                        const SizedBox(height: AppTokens.spaceSm),
                        for (final SelectedDocumentFile file in selected)
                          ListTile(
                            contentPadding: EdgeInsets.zero,
                            leading: const Icon(Icons.description_outlined),
                            title: Text(file.name),
                            subtitle: Text('${file.sizeBytes} bytes'),
                            trailing: FilledButton.tonalIcon(
                              key: Key('open-viewer-${file.name}'),
                              onPressed: () =>
                                  context.goNamed('viewer', extra: file),
                              icon: const Icon(Icons.visibility_outlined),
                              label: const Text('Open Viewer'),
                            ),
                          ),
                      ],
                    ),
                  ),
                ),
              ],
            ],
          ),
        ),
      ),
    );
  }
}
