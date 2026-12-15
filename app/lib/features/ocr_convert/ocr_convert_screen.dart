import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';

import '../../core/ffi/docintel_ffi_service.dart';
import '../../core/navigation/app_destinations.dart';
import '../../core/navigation/app_router.dart';
import '../../core/platform/file_picker_service.dart';
import '../../core/settings/processing_profile_controller.dart';
import '../../core/theme/app_tokens.dart';
import '../../core/widgets/adaptive_drop_zone.dart';
import '../batch/batch_ocr_centre_controller.dart';
import '../settings/processing_profile_panel.dart';
import 'ocr_convert_controller.dart';

/// Primary `OCR & Convert` workspace (`v1.2-3.1.1`).
///
/// Surfaces immediate, clearly labeled local OCR workflows:
/// OCR PDF, OCR Single Page, OCR Selected Pages, OCR Single Image, OCR Multiple Images,
/// Batch OCR handoff, and Create Searchable PDF + TXT/DOCX/JSON/CSV/Markdown/Figures.
class OcrConvertScreen extends ConsumerStatefulWidget {
  const OcrConvertScreen({super.key});

  @override
  ConsumerState<OcrConvertScreen> createState() => _OcrConvertScreenState();
}

class _OcrConvertScreenState extends ConsumerState<OcrConvertScreen> {
  final TextEditingController _singlePageController =
      TextEditingController(text: '1');
  final TextEditingController _selectedPagesController =
      TextEditingController(text: '1');

  @override
  void initState() {
    super.initState();
    Future<void>.microtask(() {
      if (mounted) {
        unawaited(ref.read(ocrConvertProvider.notifier).refreshEngineStatus());
        unawaited(ref.read(processingProfilesProvider.notifier).hydrate());
      }
    });
  }

  @override
  void dispose() {
    _singlePageController.dispose();
    _selectedPagesController.dispose();
    super.dispose();
  }

  String _basename(String path) {
    final List<String> parts = path.split(RegExp(r'[/\\]'));
    return parts.isEmpty ? path : parts.last;
  }

  @override
  Widget build(BuildContext context) {
    final OcrConvertState state = ref.watch(ocrConvertProvider);
    final OcrConvertController ctrl = ref.read(ocrConvertProvider.notifier);
    final FfiProcessingProfile activeProfile =
        ref.watch(processingProfilesProvider).workingProfile;
    final bool isPreserveOverlay =
        activeProfile.outputMode == FfiProfileOutputMode.preserveOriginalScan;
    final Set<String> activeExports = activeProfile.companionExportKeys;
    final ColorScheme scheme = Theme.of(context).colorScheme;
    final DocIntelSemanticColors semantic =
        Theme.of(context).extension<DocIntelSemanticColors>()!;

    return SingleChildScrollView(
      key: const Key('ocr-convert-scroll'),
      padding: const EdgeInsets.all(AppTokens.spaceLg),
      child: Center(
        child: ConstrainedBox(
          constraints: const BoxConstraints(maxWidth: 1120),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: <Widget>[
              // Header & live local engine status
              Card(
                child: Padding(
                  padding: const EdgeInsets.all(AppTokens.spaceMd),
                  child: Wrap(
                    spacing: AppTokens.spaceMd,
                    runSpacing: AppTokens.spaceSm,
                    alignment: WrapAlignment.spaceBetween,
                    crossAxisAlignment: WrapCrossAlignment.center,
                    children: <Widget>[
                      Column(
                        crossAxisAlignment: CrossAxisAlignment.start,
                        children: <Widget>[
                          Text(
                            'Universal Local OCR & Searchable PDF',
                            style: Theme.of(context).textTheme.titleLarge,
                          ),
                          const SizedBox(height: 4),
                          Text(
                            'Process PDFs, single pages, images, multi-page TIFFs, or entire folders 100% offline.',
                            style: Theme.of(context)
                                .textTheme
                                .bodyMedium
                                ?.copyWith(color: scheme.onSurfaceVariant),
                          ),
                        ],
                      ),
                      Chip(
                        key: const Key('ocr-convert-engine-chip'),
                        avatar: Icon(
                          state.ocrEngineReady
                              ? Icons.verified_outlined
                              : Icons.warning_amber_outlined,
                          size: 18,
                          color: state.ocrEngineReady
                              ? semantic.offlineVerified
                              : semantic.confidenceMedium,
                        ),
                        label: Text(
                          state.ocrEngineReady
                              ? 'Local OCR Ready (${state.activeBackend})'
                              : 'OCR Engine: ${state.activeBackend}',
                        ),
                      ),
                    ],
                  ),
                ),
              ),
              if (state.engineDiagnostic != null) ...<Widget>[
                const SizedBox(height: AppTokens.spaceSm),
                Card(
                  color: scheme.secondaryContainer,
                  child: Padding(
                    padding: const EdgeInsets.all(AppTokens.spaceSm),
                    child: Row(
                      children: <Widget>[
                        Icon(
                          Icons.info_outline,
                          color: scheme.onSecondaryContainer,
                        ),
                        const SizedBox(width: AppTokens.spaceSm),
                        Expanded(
                          child: Text(
                            state.engineDiagnostic!,
                            style: Theme.of(context)
                                .textTheme
                                .bodySmall
                                ?.copyWith(color: scheme.onSecondaryContainer),
                          ),
                        ),
                        TextButton(
                          key: const Key('ocr-convert-open-models'),
                          onPressed: () => context.go(AppDestination.models.path),
                          child: const Text('Open Models'),
                        ),
                      ],
                    ),
                  ),
                ),
              ],
              const SizedBox(height: AppTokens.spaceMd),

              // Mode Selector Card
              Card(
                child: Padding(
                  padding: const EdgeInsets.all(AppTokens.spaceMd),
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: <Widget>[
                      Text(
                        '1. Choose OCR Operation',
                        style: Theme.of(context).textTheme.titleMedium,
                      ),
                      const SizedBox(height: AppTokens.spaceSm),
                      Wrap(
                        spacing: AppTokens.spaceSm,
                        runSpacing: AppTokens.spaceSm,
                        children: <Widget>[
                          for (final OcrConvertMode m in OcrConvertMode.values)
                            ChoiceChip(
                              key: Key('ocr-mode-${m.name}'),
                              label: Text(m.label),
                              selected: state.mode == m,
                              onSelected: (_) => ctrl.setMode(m),
                            ),
                          ActionChip(
                            key: const Key('ocr-mode-batch-shortcut'),
                            avatar: const Icon(Icons.layers_outlined, size: 18),
                            label: const Text('Batch OCR'),
                            onPressed: () {
                              ref
                                  .read(batchWorkspaceTabProvider.notifier)
                                  .select(BatchWorkspaceTab.ocrBatchCentre);
                              context.go(AppDestination.batch.path);
                            },
                          ),
                        ],
                      ),
                      if (state.mode == OcrConvertMode.ocrSinglePage) ...<Widget>[
                        const SizedBox(height: AppTokens.spaceSm),
                        SizedBox(
                          width: 220,
                          child: TextField(
                            key: const Key('ocr-single-page-field'),
                            controller: _singlePageController,
                            keyboardType: TextInputType.number,
                            decoration: const InputDecoration(
                              labelText: 'Page Number (1-based)',
                              border: OutlineInputBorder(),
                              isDense: true,
                            ),
                            onChanged: (String v) {
                              final int? parsed = int.tryParse(v.trim());
                              if (parsed != null && parsed >= 1) {
                                ctrl.setSinglePageNumber(parsed);
                              }
                            },
                          ),
                        ),
                      ],
                      if (state.mode == OcrConvertMode.ocrSelectedPages) ...<Widget>[
                        const SizedBox(height: AppTokens.spaceSm),
                        SizedBox(
                          width: 320,
                          child: TextField(
                            key: const Key('ocr-selected-pages-field'),
                            controller: _selectedPagesController,
                            decoration: const InputDecoration(
                              labelText: 'Selected Pages (e.g. 1, 3-5, 8)',
                              border: OutlineInputBorder(),
                              isDense: true,
                            ),
                            onChanged: ctrl.setSelectedPagesExpr,
                          ),
                        ),
                      ],
                      if (state.mode == OcrConvertMode.ocrMultipleImages) ...<Widget>[
                        const SizedBox(height: AppTokens.spaceXs),
                        SwitchListTile(
                          key: const Key('ocr-combine-images-switch'),
                          contentPadding: EdgeInsets.zero,
                          title: const Text('Combine images into one searchable PDF'),
                          subtitle: const Text(
                            'Turn off to generate an individual searchable PDF per image.',
                          ),
                          value: activeProfile.combineImagesIntoPdf,
                          onChanged: ctrl.setCombineImagesIntoSinglePdf,
                        ),
                      ],
                    ],
                  ),
                ),
              ),
              const SizedBox(height: AppTokens.spaceMd),

              // Input Files & Drop Zone Card
              Card(
                child: Padding(
                  padding: const EdgeInsets.all(AppTokens.spaceMd),
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: <Widget>[
                      Row(
                        children: <Widget>[
                          Expanded(
                            child: Text(
                              '2. Select Local Files or Folder',
                              style: Theme.of(context).textTheme.titleMedium,
                            ),
                          ),
                          OutlinedButton.icon(
                            key: const Key('ocr-convert-add-files'),
                            onPressed: state.isRunning ? null : ctrl.pickInputFiles,
                            icon: const Icon(Icons.upload_file_outlined),
                            label: const Text('Add Files'),
                          ),
                          const SizedBox(width: AppTokens.spaceSm),
                          OutlinedButton.icon(
                            key: const Key('ocr-convert-add-folder'),
                            onPressed: state.isRunning ? null : ctrl.pickInputFolder,
                            icon: const Icon(Icons.create_new_folder_outlined),
                            label: const Text('Add Folder'),
                          ),
                          if (state.inputPaths.isNotEmpty) ...<Widget>[
                            const SizedBox(width: AppTokens.spaceSm),
                            TextButton(
                              key: const Key('ocr-convert-clear-inputs'),
                              onPressed: state.isRunning ? null : ctrl.clearInputs,
                              child: const Text('Clear'),
                            ),
                          ],
                        ],
                      ),
                      const SizedBox(height: AppTokens.spaceSm),
                      AdaptiveDocumentDropZone(
                        key: const Key('ocr-convert-drop-zone'),
                        title: 'Drop PDFs, PNG, JPG, TIFF, BMP, or WebP files here',
                        subtitle: 'Original files are never overwritten by default.',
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
                        onBrowsePressed: ctrl.pickInputFiles,
                        onFilesDropped: (List<SelectedDocumentFile> files) {
                          ctrl.addInputPaths(
                            files.map((SelectedDocumentFile f) => f.path).toList(),
                          );
                        },
                      ),
                      if (state.inputPaths.isNotEmpty) ...<Widget>[
                        const SizedBox(height: AppTokens.spaceSm),
                        Wrap(
                          spacing: AppTokens.spaceXs,
                          runSpacing: AppTokens.spaceXs,
                          children: <Widget>[
                            for (int i = 0; i < state.inputPaths.length; i++)
                              InputChip(
                                key: Key('ocr-input-chip-$i'),
                                label: Text(_basename(state.inputPaths[i])),
                                onDeleted: state.isRunning
                                    ? null
                                    : () => ctrl.removeInputAt(i),
                              ),
                          ],
                        ),
                      ],
                    ],
                  ),
                ),
              ),
              const SizedBox(height: AppTokens.spaceMd),

              // Output & Preprocessing Settings Card
              Card(
                child: Padding(
                  padding: const EdgeInsets.all(AppTokens.spaceMd),
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: <Widget>[
                      Text(
                        '3. Processing Profile, Output Formats & Language',
                        style: Theme.of(context).textTheme.titleMedium,
                      ),
                      const SizedBox(height: AppTokens.spaceSm),
                      const ProcessingProfileSelectorBar(),
                      const SizedBox(height: AppTokens.spaceSm),
                      Wrap(
                        spacing: AppTokens.spaceXs,
                        runSpacing: AppTokens.spaceXs,
                        children: <Widget>[
                          Chip(
                            avatar: const Icon(Icons.picture_as_pdf_outlined, size: 16),
                            label: Text(
                              isPreserveOverlay
                                  ? 'Original Scan Overlay PDF (Primary)'
                                  : 'Clean Digital PDF (Primary)',
                            ),
                          ),
                          for (final fmt in kProcessingCompanionOptions)
                            FilterChip(
                              key: Key('ocr-export-${fmt.key}'),
                              label: Text(fmt.label),
                              selected: activeExports.contains(fmt.key),
                              onSelected: (_) => ctrl.toggleAdditionalExport(fmt.key),
                            ),
                        ],
                      ),
                      const SizedBox(height: AppTokens.spaceSm),
                      Text(
                        'OCR Languages',
                        style: Theme.of(context).textTheme.labelLarge,
                      ),
                      const SizedBox(height: AppTokens.spaceXs),
                      Wrap(
                        spacing: AppTokens.spaceXs,
                        runSpacing: AppTokens.spaceXs,
                        children: <Widget>[
                          for (final lang in kProcessingLanguageOptions)
                            FilterChip(
                              key: Key('ocr-lang-${lang.code}'),
                              label: Text(lang.label),
                              selected: activeProfile.languages.contains(lang.code),
                              onSelected: (_) => ctrl.toggleLanguage(lang.code),
                            ),
                        ],
                      ),
                      const SizedBox(height: AppTokens.spaceSm),
                      Wrap(
                        spacing: AppTokens.spaceMd,
                        runSpacing: AppTokens.spaceSm,
                        crossAxisAlignment: WrapCrossAlignment.center,
                        children: <Widget>[
                          Row(
                            mainAxisSize: MainAxisSize.min,
                            children: <Widget>[
                              Switch(
                                key: const Key('ocr-preprocess-switch'),
                                value: activeProfile.hasAnyRestorationEnabled,
                                onChanged: ctrl.setEnablePreprocess,
                              ),
                              const Text('Photo-Safe Preprocessing'),
                            ],
                          ),
                          if (state.mode.isPdfMode)
                            Row(
                              mainAxisSize: MainAxisSize.min,
                              children: <Widget>[
                                Switch(
                                  key: const Key('ocr-force-all-switch'),
                                  value: activeProfile.forceOcrAllPages,
                                  onChanged: ctrl.setForceOcrAllPages,
                                ),
                                const Text('Force OCR on Digital Pages'),
                              ],
                            ),
                          Row(
                            mainAxisSize: MainAxisSize.min,
                            children: <Widget>[
                              Switch(
                                key: const Key('ocr-preserve-original-scan-switch'),
                                value: isPreserveOverlay,
                                onChanged: ctrl.setPreserveOriginalScan,
                              ),
                              const Text('Preserve Original Scan (3 Tr Overlay)'),
                            ],
                          ),
                          Row(
                            mainAxisSize: MainAxisSize.min,
                            children: <Widget>[
                              const Text('DPI: '),
                              DropdownButton<int>(
                                key: const Key('ocr-dpi-dropdown'),
                                value: <int>{100, 150, 200, 300, 400, 600}
                                        .contains(activeProfile.renderDpi)
                                    ? activeProfile.renderDpi
                                    : 200,
                                items: const <DropdownMenuItem<int>>[
                                  DropdownMenuItem<int>(value: 100, child: Text('100')),
                                  DropdownMenuItem<int>(value: 150, child: Text('150')),
                                  DropdownMenuItem<int>(value: 200, child: Text('200')),
                                  DropdownMenuItem<int>(value: 300, child: Text('300')),
                                  DropdownMenuItem<int>(value: 400, child: Text('400')),
                                  DropdownMenuItem<int>(value: 600, child: Text('600')),
                                ],
                                onChanged: (int? v) {
                                  if (v != null) {
                                    ctrl.setRenderDpi(v);
                                  }
                                },
                              ),
                            ],
                          ),
                          OutlinedButton.icon(
                            key: const Key('ocr-output-dir-button'),
                            onPressed: ctrl.pickOutputDirectory,
                            icon: const Icon(Icons.folder_open_outlined, size: 18),
                            label: Text(
                              state.outputDirPath.isEmpty
                                  ? 'Output Folder (Default)'
                                  : 'Out: ${_basename(state.outputDirPath)}',
                            ),
                          ),
                        ],
                      ),
                      const SizedBox(height: AppTokens.spaceMd),
                      Wrap(
                        spacing: AppTokens.spaceSm,
                        runSpacing: AppTokens.spaceSm,
                        children: <Widget>[
                          FilledButton.icon(
                            key: const Key('ocr-convert-run-button'),
                            onPressed:
                                state.isRunning ? null : ctrl.runOcrConversion,
                            icon: state.isRunning
                                ? const SizedBox(
                                    width: 16,
                                    height: 16,
                                    child: CircularProgressIndicator(strokeWidth: 2),
                                  )
                                : const Icon(Icons.auto_fix_high_outlined),
                            label: Text(
                              state.isRunning
                                  ? 'Processing Locally...'
                                  : (isPreserveOverlay
                                      ? 'Create Searchable Overlay PDF'
                                      : 'Create Clean Digital PDF'),
                            ),
                          ),
                          OutlinedButton.icon(
                            key: const Key('ocr-convert-send-batch'),
                            onPressed: state.isRunning
                                ? null
                                : () async {
                                    final int count =
                                        await ctrl.sendInputsToBatchQueue();
                                    if (count > 0 && context.mounted) {
                                      ref
                                          .read(batchWorkspaceTabProvider.notifier)
                                          .select(BatchWorkspaceTab.ocrBatchCentre);
                                      context.go(AppDestination.batch.path);
                                    }
                                  },
                            icon: const Icon(Icons.playlist_add_outlined),
                            label: const Text('Send to Batch Centre'),
                          ),
                        ],
                      ),
                    ],
                  ),
                ),
              ),

              // Feedback & Results Preview
              if (state.errorMessage != null) ...<Widget>[
                const SizedBox(height: AppTokens.spaceMd),
                Card(
                  color: scheme.errorContainer,
                  child: Padding(
                    padding: const EdgeInsets.all(AppTokens.spaceMd),
                    child: Text(
                      state.errorMessage!,
                      key: const Key('ocr-convert-error-text'),
                      style: TextStyle(color: scheme.onErrorContainer),
                    ),
                  ),
                ),
              ],
              if (state.statusMessage != null) ...<Widget>[
                const SizedBox(height: AppTokens.spaceSm),
                Text(
                  state.statusMessage!,
                  key: const Key('ocr-convert-status-text'),
                  style: Theme.of(context)
                      .textTheme
                      .bodyMedium
                      ?.copyWith(color: semantic.offlineVerified),
                ),
              ],
              if (state.outputPdfPaths.isNotEmpty ||
                  state.extractedTextPreview.isNotEmpty) ...<Widget>[
                const SizedBox(height: AppTokens.spaceMd),
                Card(
                  key: const Key('ocr-convert-results-card'),
                  child: Padding(
                    padding: const EdgeInsets.all(AppTokens.spaceMd),
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: <Widget>[
                        Row(
                          children: <Widget>[
                            Expanded(
                              child: Text(
                                'Generated Outputs & Extracted Text Preview',
                                style: Theme.of(context).textTheme.titleMedium,
                              ),
                            ),
                            if (state.validationPassed)
                              Chip(
                                avatar: Icon(
                                  Icons.check_circle_outline,
                                  size: 16,
                                  color: semantic.offlineVerified,
                                ),
                                label: const Text('Output Validated'),
                              ),
                            const SizedBox(width: AppTokens.spaceSm),
                            OutlinedButton.icon(
                              key: const Key('ocr-convert-copy-text'),
                              onPressed: state.extractedTextPreview.isEmpty
                                  ? null
                                  : () async {
                                      await Clipboard.setData(
                                        ClipboardData(
                                          text: state.extractedTextPreview,
                                        ),
                                      );
                                      if (context.mounted) {
                                        ScaffoldMessenger.of(context).showSnackBar(
                                          const SnackBar(
                                            content: Text('Copied extracted text.'),
                                          ),
                                        );
                                      }
                                    },
                              icon: const Icon(Icons.copy_outlined, size: 16),
                              label: const Text('Copy Text'),
                            ),
                          ],
                        ),
                        const SizedBox(height: AppTokens.spaceXs),
                        Text(
                          'Pages: ${state.pagesProcessed} · Cache hits: ${state.cacheHits} · '
                          'Time: ${(state.elapsedMs / 1000.0).toStringAsFixed(2)}s',
                          style: Theme.of(context)
                              .textTheme
                              .bodySmall
                              ?.copyWith(color: scheme.onSurfaceVariant),
                        ),
                        const SizedBox(height: AppTokens.spaceSm),
                        for (int i = 0; i < state.outputPdfPaths.length; i++)
                          ListTile(
                            dense: true,
                            contentPadding: EdgeInsets.zero,
                            leading: const Icon(Icons.picture_as_pdf_outlined),
                            title: Text(_basename(state.outputPdfPaths[i])),
                            subtitle: Text(state.outputPdfPaths[i]),
                            trailing: OutlinedButton.icon(
                              key: Key('ocr-open-output-pdf-$i'),
                              onPressed: () {
                                final String p = state.outputPdfPaths[i];
                                GoRouter.maybeOf(context)?.push(
                                  '/library/viewer',
                                  extra: ViewerLaunchArgs(
                                    filePath: p,
                                    displayName: _basename(p),
                                  ),
                                );
                              },
                              icon: const Icon(Icons.visibility_outlined, size: 16),
                              label: const Text('Open'),
                            ),
                          ),
                        for (final String p in state.companionOutputPaths)
                          ListTile(
                            dense: true,
                            contentPadding: EdgeInsets.zero,
                            leading: const Icon(Icons.description_outlined),
                            title: Text(_basename(p)),
                            subtitle: Text(p),
                          ),
                        if (state.extractedTextPreview.isNotEmpty) ...<Widget>[
                          const Divider(),
                          Container(
                            width: double.infinity,
                            constraints: const BoxConstraints(maxHeight: 260),
                            padding: const EdgeInsets.all(AppTokens.spaceSm),
                            decoration: BoxDecoration(
                              color: scheme.surfaceContainerLowest,
                              borderRadius:
                                  BorderRadius.circular(AppTokens.radiusSm),
                              border: Border.all(color: scheme.outlineVariant),
                            ),
                            child: SingleChildScrollView(
                              child: SelectableText(
                                state.extractedTextPreview,
                                key: const Key('ocr-convert-text-preview'),
                              ),
                            ),
                          ),
                        ],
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
