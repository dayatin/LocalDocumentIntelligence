import 'dart:async';
import 'dart:io';
import 'dart:ui' as ui;

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';

import '../../core/config/app_info.dart';
import '../../core/ffi/docintel_ffi_service.dart';
import '../../core/layout/breakpoints.dart';
import '../../core/navigation/app_destinations.dart';
import '../../core/navigation/app_router.dart';
import '../../core/platform/file_picker_service.dart';
import '../../core/settings/app_settings_controller.dart';
import '../../core/theme/app_tokens.dart';
import '../../core/widgets/adaptive_drop_zone.dart';
import '../../core/widgets/zero_egress_quickstart_card.dart';
import '../batch/batch_restoration_controller.dart';
import '../models/models_controller.dart';
import 'library_controller.dart';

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

/// Local document library, SQLite/FTS5 search, tagging, and workspace manager (`REQ-UX-001`, `7.1.1`).
class LibraryScreen extends ConsumerStatefulWidget {
  const LibraryScreen({super.key});

  @override
  ConsumerState<LibraryScreen> createState() => _LibraryScreenState();
}

class _LibraryScreenState extends ConsumerState<LibraryScreen> {
  final TextEditingController _searchController = TextEditingController();
  final FocusNode _searchFocusNode = FocusNode();

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (mounted) {
        ref.read(libraryControllerProvider.notifier).refresh(quiet: true);
      }
    });
  }

  @override
  void dispose() {
    _searchController.dispose();
    _searchFocusNode.dispose();
    super.dispose();
  }

  Future<void> _selectDocuments() async {
    final List<SelectedDocumentFile> files =
        await ref.read(filePickerServiceProvider).pickDocuments();
    await _importDocumentsList(files);
  }

  Future<void> _importDocumentsList(List<SelectedDocumentFile> files) async {
    if (files.isNotEmpty) {
      ref.read(selectedDocumentsProvider.notifier).setFiles(files);
      await ref
          .read(libraryControllerProvider.notifier)
          .importPickedFiles(files);
    }
  }

  Future<void> _showDocumentContextMenu(
    FfiLibraryDocument doc,
    Offset globalPosition,
  ) async {
    final RenderObject? overlayObj =
        Overlay.of(context).context.findRenderObject();
    if (overlayObj is! RenderBox) {
      return;
    }
    final Size overlaySize = overlayObj.size;
    final String? action = await showMenu<String>(
      context: context,
      position: RelativeRect.fromRect(
        Rect.fromLTWH(globalPosition.dx, globalPosition.dy, 1, 1),
        Offset.zero & overlaySize,
      ),
      items: <PopupMenuEntry<String>>[
        const PopupMenuItem<String>(
          key: Key('ctx-menu-open-viewer'),
          value: 'open',
          child: ListTile(
            dense: true,
            contentPadding: EdgeInsets.zero,
            leading: Icon(Icons.visibility_outlined),
            title: Text('Open in Viewer'),
          ),
        ),
        const PopupMenuItem<String>(
          key: Key('ctx-menu-run-ocr'),
          value: 'ocr',
          child: ListTile(
            dense: true,
            contentPadding: EdgeInsets.zero,
            leading: Icon(Icons.document_scanner_outlined),
            title: Text('Run Local OCR'),
          ),
        ),
        if (doc.mimeType == 'application/pdf')
          const PopupMenuItem<String>(
            key: Key('ctx-menu-export-searchable'),
            value: 'searchable',
            child: ListTile(
              dense: true,
              contentPadding: EdgeInsets.zero,
              leading: Icon(Icons.picture_as_pdf_outlined),
              title: Text('Export Searchable PDF'),
            ),
          ),
        const PopupMenuItem<String>(
          key: Key('ctx-menu-send-batch'),
          value: 'batch',
          child: ListTile(
            dense: true,
            contentPadding: EdgeInsets.zero,
            leading: Icon(Icons.layers_outlined),
            title: Text('Queue for Batch Restoration'),
          ),
        ),
        const PopupMenuItem<String>(
          key: Key('ctx-menu-edit-tags'),
          value: 'tags',
          child: ListTile(
            dense: true,
            contentPadding: EdgeInsets.zero,
            leading: Icon(Icons.sell_outlined),
            title: Text('Edit Tags'),
          ),
        ),
        const PopupMenuDivider(),
        PopupMenuItem<String>(
          key: const Key('ctx-menu-delete'),
          value: 'delete',
          child: ListTile(
            dense: true,
            contentPadding: EdgeInsets.zero,
            leading: Icon(
              Icons.delete_outline,
              color: Theme.of(context).colorScheme.error,
            ),
            title: Text(
              'Delete Document',
              style: TextStyle(color: Theme.of(context).colorScheme.error),
            ),
          ),
        ),
      ],
    );
    if (!mounted || action == null) {
      return;
    }
    switch (action) {
      case 'open':
        final LibraryState libState = ref.read(libraryControllerProvider);
        _openDocumentInViewer(
          path: doc.absoluteBlobPath,
          displayName: doc.title,
          mimeType: doc.mimeType,
          docId: doc.id,
          workspaceDirPath: libState.workspaceDirPath,
        );
      case 'ocr':
        await ref.read(libraryControllerProvider.notifier).runOcrForDocument(doc);
      case 'searchable':
        await _promptAndExportSearchablePdf(doc);
      case 'batch':
        final bool isPdf = doc.mimeType.toLowerCase().contains('pdf') ||
            doc.title.toLowerCase().endsWith('.pdf');
        if (isPdf) {
          await ref.read(batchRestorationProvider.notifier).loadPdfSource(
                path: doc.absoluteBlobPath,
                title: doc.title,
                pageCount: doc.pageCount > 0 ? doc.pageCount : 1,
                docId: doc.id,
              );
        } else {
          final File ioFile = File(doc.absoluteBlobPath);
          ref.read(batchRestorationProvider.notifier).addFiles(
            <SelectedDocumentFile>[
              SelectedDocumentFile(
                name: doc.title,
                path: doc.absoluteBlobPath,
                sizeBytes: ioFile.existsSync() ? ioFile.lengthSync() : 0,
              ),
            ],
          );
          await ref
              .read(batchRestorationProvider.notifier)
              .inspectImagePath(doc.absoluteBlobPath);
        }
        if (mounted) {
          context.go('/batch');
        }
      case 'tags':
        await _showEditTagsDialog(doc);
      case 'delete':
        await _confirmAndDeleteDocument(doc);
    }
  }

  Future<void> _confirmAndDeleteDocument(FfiLibraryDocument doc) async {
    final bool? confirmed = await showDialog<bool>(
      context: context,
      builder: (BuildContext dialogContext) => AlertDialog(
        key: Key('delete-confirm-dialog-${doc.id}'),
        title: const Text('Delete Document?'),
        content: Text(
          'Remove "${doc.title}" from the local workspace index and blob store? This cannot be undone.',
        ),
        actions: <Widget>[
          TextButton(
            key: Key('cancel-delete-doc-${doc.id}'),
            onPressed: () => Navigator.of(dialogContext).pop(false),
            child: const Text('Cancel'),
          ),
          FilledButton(
            key: Key('confirm-delete-doc-${doc.id}'),
            style: FilledButton.styleFrom(
              backgroundColor: Theme.of(dialogContext).colorScheme.error,
              foregroundColor: Theme.of(dialogContext).colorScheme.onError,
            ),
            onPressed: () => Navigator.of(dialogContext).pop(true),
            child: const Text('Delete'),
          ),
        ],
      ),
    );
    if (confirmed == true && mounted) {
      await ref.read(libraryControllerProvider.notifier).deleteDocument(doc.id);
    }
  }

  Future<void> _showEditTagsDialog(FfiLibraryDocument doc) async {
    final List<String>? result = await showDialog<List<String>>(
      context: context,
      builder: (BuildContext ctx) => _EditTagsDialog(doc: doc),
    );
    if (result != null && mounted) {
      await ref.read(libraryControllerProvider.notifier).updateTags(doc.id, result);
    }
  }

  Future<void> _promptAndExportSearchablePdf(FfiLibraryDocument doc) async {
    final String rawStem = doc.title.replaceAll(
      RegExp(r'\.pdf$', caseSensitive: false),
      '',
    );
    final String stem = rawStem.trim().isEmpty ? 'document' : rawStem.trim();
    final String? dstPath =
        await ref.read(filePickerServiceProvider).pickExportSavePath(
              suggestedName: '${stem}_searchable.pdf',
              extension: 'pdf',
            );
    if (!mounted || dstPath == null || dstPath.trim().isEmpty) {
      return;
    }
    await ref
        .read(libraryControllerProvider.notifier)
        .exportDocumentAsSearchablePdf(doc, dstPath: dstPath.trim());
  }

  Future<void> _promptAndMergePdfs(List<FfiLibraryDocument> allDocs) async {
    final List<FfiLibraryDocument> pdfDocs = allDocs
        .where((FfiLibraryDocument d) => d.mimeType == 'application/pdf')
        .toList();
    if (pdfDocs.length < 2) {
      return;
    }
    final (List<FfiLibraryDocument> chosen, bool importMerged)? selection =
        await showDialog<(List<FfiLibraryDocument>, bool)>(
      context: context,
      builder: (BuildContext ctx) => _MergePdfsDialog(pdfDocs: pdfDocs),
    );
    if (!mounted || selection == null || selection.$1.length < 2) {
      return;
    }
    final String? dstPath =
        await ref.read(filePickerServiceProvider).pickExportSavePath(
              suggestedName: 'merged_documents.pdf',
              extension: 'pdf',
            );
    if (!mounted || dstPath == null || dstPath.trim().isEmpty) {
      return;
    }
    await ref.read(libraryControllerProvider.notifier).mergePdfDocuments(
          docs: selection.$1,
          dstPath: dstPath.trim(),
          importMerged: selection.$2,
        );
  }

  Future<void> _promptAndQueueBatchOcr(List<FfiLibraryDocument> allDocs) async {
    if (allDocs.isEmpty) {
      return;
    }
    final (List<FfiLibraryDocument> chosen, bool skipEmbedded)? selection =
        await showDialog<(List<FfiLibraryDocument>, bool)>(
      context: context,
      builder: (BuildContext ctx) => _BatchOcrQueueDialog(docs: allDocs),
    );
    if (!mounted || selection == null || selection.$1.isEmpty) {
      return;
    }
    await ref.read(libraryControllerProvider.notifier).enqueueBatchOcr(
          selection.$1,
          skipPagesWithEmbeddedText: selection.$2,
        );
  }

  Future<void> _promptAndSplitPdf(FfiLibraryDocument doc) async {
    final String rawStem = doc.title
        .replaceAll(RegExp(r'\.pdf$', caseSensitive: false), '')
        .trim()
        .replaceAll(RegExp(r'[^A-Za-z0-9._-]'), '_');
    final String initialStem = rawStem.isEmpty ? 'split_doc' : rawStem;
    final (String stem, int pagesPerChunk)? cfg =
        await showDialog<(String, int)>(
      context: context,
      builder: (BuildContext ctx) => _SplitPdfDialog(
        docTitle: doc.title,
        initialStem: initialStem,
        totalPages: doc.pageCount,
      ),
    );
    if (!mounted || cfg == null) {
      return;
    }
    final String? saveAnchor =
        await ref.read(filePickerServiceProvider).pickExportSavePath(
              suggestedName: '${cfg.$1}_part_001.pdf',
              extension: 'pdf',
            );
    if (!mounted || saveAnchor == null || saveAnchor.trim().isEmpty) {
      return;
    }
    final String dstDir = File(saveAnchor.trim()).parent.path;
    await ref.read(libraryControllerProvider.notifier).splitPdfDocument(
          doc: doc,
          dstDir: dstDir,
          fileStem: cfg.$1,
          pagesPerChunk: cfg.$2,
        );
  }

  Future<void> _mergeSelectedPdfs(List<FfiLibraryDocument> selectedDocs) async {
    final List<FfiLibraryDocument> pdfDocs = selectedDocs
        .where((FfiLibraryDocument d) => d.mimeType == 'application/pdf')
        .toList(growable: false);
    if (pdfDocs.length < 2) {
      return;
    }
    final String? dstPath =
        await ref.read(filePickerServiceProvider).pickExportSavePath(
              suggestedName: 'merged_selected.pdf',
              extension: 'pdf',
            );
    if (!mounted || dstPath == null || dstPath.trim().isEmpty) {
      return;
    }
    await ref.read(libraryControllerProvider.notifier).mergePdfDocuments(
          docs: pdfDocs,
          dstPath: dstPath.trim(),
          importMerged: true,
        );
  }

  Future<void> _promptAndBatchExportSelected() async {
    final String? saveAnchor =
        await ref.read(filePickerServiceProvider).pickExportSavePath(
              suggestedName: 'docintel_batch_export.md',
              extension: 'md',
            );
    if (!mounted || saveAnchor == null || saveAnchor.trim().isEmpty) {
      return;
    }
    final String dstDir = File(saveAnchor.trim()).parent.path;
    await ref
        .read(libraryControllerProvider.notifier)
        .exportSelectedDocumentsMarkdown(dstDir);
  }

  Future<void> _handleLibraryImportOcrBundle() async {
    final ModelsController modelsCtrl =
        ref.read(modelsControllerProvider.notifier);
    final SelectedDocumentFile? picked = await modelsCtrl.pickPackageFile();
    if (picked == null || !mounted) {
      return;
    }
    if (picked.name.toLowerCase().endsWith('.json')) {
      await modelsCtrl.importOfflineBundleFromManifestPath(picked.path);
    } else {
      GoRouter.maybeOf(context)?.go(AppDestination.models.path);
    }
  }

  Widget _buildOcrRemediationCard({
    required BuildContext context,
    required ColorScheme colors,
    required TextTheme text,
    required LibraryState lib,
    required LibraryController ctrl,
  }) {
    final FfiOcrEngineStatus ocr = lib.ocrEngineStatus!;
    final AppSettingsState settings = ref.watch(appSettingsProvider);
    final ModelsState modelState = ref.watch(modelsControllerProvider);
    final ModelsController modelsCtrl =
        ref.read(modelsControllerProvider.notifier);
    final bool needsSetup = !ocr.ready;
    final bool busy = lib.isBusy || modelState.isBusy;

    return Card(
      key: const Key('library-ocr-remediation-card'),
      color: needsSetup
          ? colors.errorContainer.withValues(alpha: 0.45)
          : colors.secondaryContainer.withValues(alpha: 0.45),
      child: Padding(
        padding: const EdgeInsets.all(AppTokens.spaceMd),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: <Widget>[
            Row(
              children: <Widget>[
                Icon(
                  needsSetup
                      ? Icons.document_scanner_outlined
                      : Icons.auto_fix_high_outlined,
                  color: needsSetup ? colors.error : colors.secondary,
                ),
                const SizedBox(width: AppTokens.spaceSm),
                Expanded(
                  child: Text(
                    needsSetup
                        ? 'Local OCR Engine Needs Setup'
                        : 'Using Tesseract Fallback (${ocr.supportedLanguages.length} lang(s))',
                    style: text.titleSmall,
                  ),
                ),
                IconButton(
                  key: const Key('library-remediate-refresh-button'),
                  tooltip: 'Refresh OCR Readiness',
                  onPressed: busy ? null : () => ctrl.refreshOcrStatus(),
                  icon: const Icon(Icons.refresh, size: 18),
                ),
              ],
            ),
            const SizedBox(height: AppTokens.spaceXs),
            Text(
              ocr.diagnosticMessage ??
                  'Import a verified offline OCR bundle, download a starter pack, or install Tesseract locally.',
              style: text.bodySmall,
            ),
            const SizedBox(height: AppTokens.spaceXs),
            SwitchListTile.adaptive(
              key: const Key('library-remediate-offline-lock-switch'),
              dense: true,
              contentPadding: EdgeInsets.zero,
              title: const Text('Offline Lock'),
              subtitle: Text(
                settings.offlineLockEnabled
                    ? 'On — only local bundle imports permitted'
                    : 'Off — signed starter pack downloads permitted',
                style: text.bodySmall?.copyWith(color: colors.onSurfaceVariant),
              ),
              value: settings.offlineLockEnabled,
              onChanged: busy
                  ? null
                  : (bool next) => ref
                      .read(appSettingsProvider.notifier)
                      .setOfflineLock(next),
            ),
            if (modelState.statusMessage != null) ...<Widget>[
              Text(
                modelState.statusMessage!,
                style: text.bodySmall?.copyWith(color: colors.primary),
              ),
              const SizedBox(height: AppTokens.spaceXs),
            ],
            if (modelState.errorMessage != null) ...<Widget>[
              Text(
                modelState.errorMessage!,
                style: text.bodySmall?.copyWith(color: colors.error),
              ),
              const SizedBox(height: AppTokens.spaceXs),
            ],
            Wrap(
              spacing: AppTokens.spaceSm,
              runSpacing: AppTokens.spaceXs,
              children: <Widget>[
                FilledButton.icon(
                  key: const Key('library-remediate-import-button'),
                  onPressed: busy ? null : _handleLibraryImportOcrBundle,
                  icon: const Icon(Icons.folder_open_outlined, size: 18),
                  label: const Text('Import OCR Bundle'),
                ),
                FilledButton.tonalIcon(
                  key: const Key('library-remediate-download-button'),
                  onPressed: busy
                      ? null
                      : () => modelsCtrl.downloadRecommendedStarterPack(
                            offlineLockEnabled: settings.offlineLockEnabled,
                            unlockOfflineLock: settings.offlineLockEnabled,
                          ),
                  icon: Icon(
                    settings.offlineLockEnabled
                        ? Icons.lock_open_outlined
                        : Icons.cloud_download_outlined,
                    size: 18,
                  ),
                  label: Text(
                    settings.offlineLockEnabled
                        ? 'Unlock & Download Starter Pack'
                        : 'Download Starter Pack',
                  ),
                ),
                if (ocr.tesseractAvailable)
                  OutlinedButton.icon(
                    key: const Key('library-remediate-use-tesseract-button'),
                    onPressed:
                        busy ? null : modelsCtrl.activateTesseractFallback,
                    icon: const Icon(Icons.terminal_outlined, size: 18),
                    label: Text(
                      'Use Tesseract (${ocr.supportedLanguages.isEmpty ? 'default' : ocr.supportedLanguages.join(', ')})',
                    ),
                  ),
                TextButton.icon(
                  key: const Key('library-remediate-open-models-button'),
                  onPressed: () =>
                      GoRouter.maybeOf(context)?.go(AppDestination.models.path),
                  icon: const Icon(Icons.memory_outlined, size: 18),
                  label: const Text('Open Models'),
                ),
              ],
            ),
          ],
        ),
      ),
    );
  }

  Future<void> _confirmAndDeleteSelectedDocuments(int count) async {
    final bool? confirmed = await showDialog<bool>(
      context: context,
      builder: (BuildContext dialogContext) => AlertDialog(
        key: const Key('library-batch-delete-dialog'),
        title: Text('Delete $count Selected Document${count == 1 ? '' : 's'}?'),
        content: const Text(
          'Remove all selected documents from the local SQLite index and SHA-256 blob store? This cannot be undone.',
        ),
        actions: <Widget>[
          TextButton(
            onPressed: () => Navigator.of(dialogContext).pop(false),
            child: const Text('Cancel'),
          ),
          FilledButton(
            key: const Key('confirm-batch-delete-button'),
            style: FilledButton.styleFrom(
              backgroundColor: Theme.of(dialogContext).colorScheme.error,
              foregroundColor: Theme.of(dialogContext).colorScheme.onError,
            ),
            onPressed: () => Navigator.of(dialogContext).pop(true),
            child: const Text('Delete Selected'),
          ),
        ],
      ),
    );
    if (confirmed == true && mounted) {
      await ref
          .read(libraryControllerProvider.notifier)
          .deleteSelectedDocuments();
    }
  }

  Widget _buildDocumentCard({
    required FfiLibraryDocument doc,
    required LibraryState lib,
    required LibraryController ctrl,
    required ColorScheme colors,
    required TextTheme text,
  }) {
    final double devicePixelRatio = MediaQuery.devicePixelRatioOf(context);
    final bool isSelected = lib.selectedDocumentIds.contains(doc.id);
    return _DocumentPosterCard(
      doc: doc,
      coverThumb: lib.coverThumbnails[doc.id],
      isSelected: isSelected,
      isBusy: lib.isBusy,
      pendingOcrPages: lib.pendingOcrPages,
      indexedPageCount: lib.indexedPageCount,
      totalDocumentPages: lib.totalDocumentPages,
      onEnsureThumbnail: () => ctrl.ensureCoverThumbnail(
        doc,
        devicePixelRatio: devicePixelRatio,
      ),
      onToggleSelected: () => ctrl.toggleDocumentSelection(doc.id),
      onContextMenu: (Offset globalPosition) =>
          _showDocumentContextMenu(doc, globalPosition),
      onOpenViewer: () => _openDocumentInViewer(
        path: doc.absoluteBlobPath,
        displayName: doc.title,
        mimeType: doc.mimeType,
        docId: doc.id,
        workspaceDirPath: lib.workspaceDirPath,
      ),
      onRunOcr: () => ctrl.runOcrForDocument(doc),
      onExportSearchable: () => _promptAndExportSearchablePdf(doc),
      onSplitPdf: () => _promptAndSplitPdf(doc),
      onEditTags: () => _showEditTagsDialog(doc),
      onDelete: () => _confirmAndDeleteDocument(doc),
      colors: colors,
      text: text,
    );
  }

  void _openDocumentInViewer({
    required String path,
    required String displayName,
    int initialPageIndex = 0,
    String? mimeType,
    String? docId,
    String? workspaceDirPath,
  }) {
    context.goNamed(
      'viewer',
      extra: ViewerLaunchArgs(
        filePath: path,
        displayName: displayName,
        initialPageIndex: initialPageIndex,
        mimeType: mimeType,
        docId: docId,
        workspaceDirPath: workspaceDirPath,
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    final WindowSizeClass sizeClass = AdaptiveLayout.of(context);
    final ColorScheme colors = Theme.of(context).colorScheme;
    final TextTheme text = Theme.of(context).textTheme;
    final DocIntelSemanticColors semantic =
        Theme.of(context).extension<DocIntelSemanticColors>() ??
            DocIntelSemanticColors.light;
    final List<SelectedDocumentFile> selected =
        ref.watch(selectedDocumentsProvider);
    final LibraryState lib = ref.watch(libraryControllerProvider);
    final LibraryController ctrl = ref.read(libraryControllerProvider.notifier);

    return CallbackShortcuts(
      bindings: <ShortcutActivator, VoidCallback>{
        const SingleActivator(LogicalKeyboardKey.keyF, control: true): () {
          _searchFocusNode.requestFocus();
        },
        const SingleActivator(LogicalKeyboardKey.keyF, meta: true): () {
          _searchFocusNode.requestFocus();
        },
      },
      child: SingleChildScrollView(
        padding: AdaptiveLayout.contentPadding(sizeClass),
        child: Center(
          child: ConstrainedBox(
            constraints: const BoxConstraints(maxWidth: 1200),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: <Widget>[
                Card(
                  child: Padding(
                    padding: const EdgeInsets.all(AppTokens.spaceMd),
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
                              child: Semantics(
                                header: true,
                                child: Text(
                                  AppInfo.appSubtitle,
                                  style: text.titleLarge,
                                ),
                              ),
                            ),
                            IconButton(
                              key: const Key('library-refresh-button'),
                              tooltip: 'Refresh local workspace index',
                              onPressed: lib.isBusy || lib.isLoading
                                  ? null
                                  : () => ctrl.refresh(),
                              icon: const Icon(Icons.refresh_outlined),
                            ),
                          ],
                        ),
                        const SizedBox(height: AppTokens.spaceSm),
                        Text(
                          'Your local document workspace is ready. All PDF rendering, image restoration, OCR, FTS5 search, and AI inference execute 100% locally with zero document-data egress.',
                          style: text.bodyMedium?.copyWith(
                            color: colors.onSurfaceVariant,
                          ),
                        ),
                        const SizedBox(height: AppTokens.spaceSm),
                        Wrap(
                          spacing: AppTokens.spaceSm,
                          runSpacing: AppTokens.spaceSm,
                          crossAxisAlignment: WrapCrossAlignment.center,
                          children: <Widget>[
                            FilledButton.icon(
                              key: const Key('library-select-document-button'),
                              onPressed: lib.isBusy ? null : _selectDocuments,
                              icon: const Icon(Icons.file_open_outlined),
                              label: const Text('Select Local Document'),
                            ),
                            OutlinedButton.icon(
                              key: const Key('library-merge-pdfs-button'),
                              onPressed: !lib.isBusy &&
                                      lib.documents
                                              .where((FfiLibraryDocument d) =>
                                                  d.mimeType ==
                                                  'application/pdf')
                                              .length >=
                                          2
                                  ? () => _promptAndMergePdfs(lib.documents)
                                  : null,
                              icon: const Icon(Icons.merge_type_outlined),
                              label: const Text('Merge PDFs'),
                            ),
                            OutlinedButton.icon(
                              key: const Key('library-batch-ocr-button'),
                              onPressed: lib.isBusy || lib.documents.isEmpty
                                  ? null
                                  : () => _promptAndQueueBatchOcr(lib.documents),
                              icon: const Icon(Icons.playlist_add_check_outlined),
                              label: const Text('Batch OCR Queue'),
                            ),
                            Chip(
                              key: const Key('library-index-summary-chip'),
                              avatar: const Icon(Icons.storage_outlined, size: 18),
                              label: Text(
                                lib.documents.isEmpty
                                    ? '0 docs · 0 indexed pages'
                                    : (lib.pendingOcrPages > 0
                                        ? '${lib.documents.length} docs · ${lib.indexedPageCount} / ${lib.totalDocumentPages} indexed · ${lib.pendingOcrPages} pending OCR'
                                        : '${lib.documents.length} docs · ${lib.indexedPageCount} / ${lib.totalDocumentPages} indexed'),
                                style: const TextStyle(
                                  fontFeatures: <ui.FontFeature>[
                                    ui.FontFeature.tabularFigures(),
                                  ],
                                ),
                              ),
                            ),
                            if (lib.ocrEngineStatus != null)
                              ActionChip(
                                key: const Key('library-ocr-backend-chip'),
                                avatar: Icon(
                                  lib.ocrEngineStatus!.ready
                                      ? Icons.check_circle_outline
                                      : Icons.warning_amber_outlined,
                                  size: 18,
                                  color: lib.ocrEngineStatus!.ready
                                      ? semantic.offlineVerified
                                      : colors.error,
                                ),
                                label: Text(
                                  lib.ocrEngineStatus!.ready
                                      ? 'OCR Ready · ${lib.ocrEngineStatus!.activeBackend}'
                                      : 'OCR Needs Bundle',
                                ),
                                onPressed: () => GoRouter.maybeOf(context)
                                    ?.go(AppDestination.models.path),
                              ),
                          ],
                        ),
                        const SizedBox(height: AppTokens.spaceSm),
                        AdaptiveDocumentDropZone(
                          key: const Key('library-drop-zone'),
                          title: 'Drop local PDFs or image scans here',
                          subtitle:
                              'Accepts PDF, PNG, JPEG, TIFF, and WebP · tap to browse',
                          allowedExtensions: const <String>{
                            'pdf',
                            'png',
                            'jpg',
                            'jpeg',
                            'tif',
                            'tiff',
                            'webp',
                          },
                          enabled: !lib.isBusy,
                          onBrowsePressed: _selectDocuments,
                          onFilesDropped: (List<SelectedDocumentFile> files) {
                            unawaited(_importDocumentsList(files));
                          },
                        ),
                      ],
                    ),
                  ),
                ),
                const SizedBox(height: AppTokens.spaceSm),
                Card(
                  key: const Key('library-search-workspace-card'),
                  child: Padding(
                    padding: const EdgeInsets.all(AppTokens.spaceMd),
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.stretch,
                      children: <Widget>[
                        Text('Workspace & Local FTS5 Search', style: text.titleMedium),
                        const SizedBox(height: AppTokens.spaceSm),
                        Row(
                          children: <Widget>[
                            Expanded(
                              child: Semantics(
                                label: 'Search local FTS5 document index',
                                child: TextField(
                                  key: const Key('library-search-input'),
                                  controller: _searchController,
                                  focusNode: _searchFocusNode,
                                  textInputAction: TextInputAction.search,
                                  decoration: const InputDecoration(
                                    prefixIcon: Icon(Icons.search),
                                    hintText: 'Search indexed text, titles, or tags offline (Ctrl+F)...',
                                    border: OutlineInputBorder(),
                                    isDense: true,
                                  ),
                                  onSubmitted: (String value) => ctrl.searchFts(value),
                                ),
                              ),
                            ),
                            const SizedBox(width: AppTokens.spaceSm),
                            FilledButton(
                              key: const Key('library-search-submit-button'),
                              onPressed: lib.isLoading
                                  ? null
                                  : () => ctrl.searchFts(_searchController.text),
                              child: const Text('Search'),
                            ),
                            if (_searchController.text.isNotEmpty ||
                                lib.searchQuery.isNotEmpty) ...<Widget>[
                              const SizedBox(width: AppTokens.spaceXs),
                              IconButton(
                                key: const Key('library-clear-search-button'),
                                tooltip: 'Clear search',
                                onPressed: () {
                                  _searchController.clear();
                                  ctrl.searchFts('');
                                },
                                icon: const Icon(Icons.close),
                              ),
                            ],
                          ],
                        ),
                        if (lib.availableTags.isNotEmpty) ...<Widget>[
                          const SizedBox(height: AppTokens.spaceMd),
                          Wrap(
                            spacing: AppTokens.spaceSm,
                            runSpacing: AppTokens.spaceXs,
                            children: <Widget>[
                              FilterChip(
                                key: const Key('library-tag-filter-all'),
                                label: const Text('All Tags'),
                                selected: lib.selectedTagFilter == null,
                                onSelected: (_) => ctrl.setTagFilter(null),
                              ),
                              for (final String tag in lib.availableTags)
                                FilterChip(
                                  key: Key('library-tag-chip-$tag'),
                                  label: Text(tag),
                                  selected: lib.selectedTagFilter?.toLowerCase() ==
                                      tag.toLowerCase(),
                                  onSelected: (_) => ctrl.setTagFilter(
                                    lib.selectedTagFilter?.toLowerCase() ==
                                            tag.toLowerCase()
                                        ? null
                                        : tag,
                                  ),
                                ),
                            ],
                          ),
                        ],
                        if (lib.statusMessage != null) ...<Widget>[
                          const SizedBox(height: AppTokens.spaceSm),
                          Text(
                            lib.statusMessage!,
                            style: text.bodySmall?.copyWith(
                              color: semantic.offlineVerified,
                            ),
                          ),
                        ],
                        if (lib.errorMessage != null) ...<Widget>[
                          const SizedBox(height: AppTokens.spaceSm),
                          Text(
                            lib.errorMessage!,
                            style: text.bodySmall?.copyWith(color: colors.error),
                          ),
                        ],
                      ],
                    ),
                  ),
                ),
                if (lib.ocrEngineStatus != null &&
                    (!lib.ocrEngineStatus!.ready ||
                        lib.ocrEngineStatus!.activeBackend ==
                            'tesseract_cli_v1')) ...<Widget>[
                  const SizedBox(height: AppTokens.spaceSm),
                  _buildOcrRemediationCard(
                    context: context,
                    colors: colors,
                    text: text,
                    lib: lib,
                    ctrl: ctrl,
                  ),
                ],
                if (lib.batchOcrQueue.isNotEmpty) ...<Widget>[
                  const SizedBox(height: AppTokens.spaceMd),
                  _buildBatchOcrQueueCard(
                    context: context,
                    colors: colors,
                    text: text,
                    lib: lib,
                    ctrl: ctrl,
                  ),
                ],
                if (lib.activeOcrJobId != null) ...<Widget>[
                  const SizedBox(height: AppTokens.spaceMd),
                  Card(
                    key: const Key('library-ocr-progress-card'),
                    color: colors.secondaryContainer,
                    child: Padding(
                      padding: const EdgeInsets.all(AppTokens.spaceMd),
                      child: Column(
                        crossAxisAlignment: CrossAxisAlignment.start,
                        children: <Widget>[
                          Row(
                            children: <Widget>[
                              Icon(
                                Icons.document_scanner_outlined,
                                color: colors.onSecondaryContainer,
                              ),
                              const SizedBox(width: AppTokens.spaceSm),
                              Expanded(
                                child: Text(
                                  'Running Offline OCR: ${lib.activeOcrDocTitle ?? ''} (${lib.activeOcrCompleted} / ${lib.activeOcrTotal} pages)',
                                  style: text.titleSmall?.copyWith(
                                    color: colors.onSecondaryContainer,
                                  ),
                                ),
                              ),
                              if (lib.activeOcrEngineId != null) ...<Widget>[
                                Chip(
                                  label: Text(lib.activeOcrEngineId!),
                                  visualDensity: VisualDensity.compact,
                                ),
                                const SizedBox(width: AppTokens.spaceSm),
                              ],
                              OutlinedButton.icon(
                                key: const Key('library-ocr-cancel-button'),
                                onPressed: ctrl.cancelActiveOcr,
                                icon: const Icon(Icons.cancel_outlined, size: 18),
                                label: const Text('Cancel'),
                              ),
                            ],
                          ),
                          const SizedBox(height: AppTokens.spaceSm),
                          LinearProgressIndicator(
                            value: lib.activeOcrTotal > 0
                                ? (lib.activeOcrCompleted / lib.activeOcrTotal)
                                    .clamp(0.0, 1.0)
                                : null,
                          ),
                        ],
                      ),
                    ),
                  ),
                ],
                if (lib.searchQuery.trim().isNotEmpty) ...<Widget>[
                  const SizedBox(height: AppTokens.spaceMd),
                  Card(
                    key: const Key('library-search-hits-card'),
                    child: Padding(
                      padding: const EdgeInsets.all(AppTokens.spaceLg),
                      child: Column(
                        crossAxisAlignment: CrossAxisAlignment.start,
                        children: <Widget>[
                          Text(
                            'FTS5 Search Results (${lib.searchHits.length})',
                            style: text.titleMedium,
                          ),
                          const SizedBox(height: AppTokens.spaceSm),
                          if (lib.searchHits.isEmpty)
                            Text(
                              'No local pages matched "${lib.searchQuery.trim()}".',
                              style: text.bodyMedium?.copyWith(
                                color: colors.onSurfaceVariant,
                              ),
                            )
                          else
                            for (final FfiLibrarySearchHit hit in lib.searchHits)
                              ListTile(
                                contentPadding: EdgeInsets.zero,
                                leading: const Icon(Icons.find_in_page_outlined),
                                title: Text('${hit.title} — Page ${hit.pageIndex + 1}'),
                                subtitle: Text(hit.snippet),
                                trailing: FilledButton.tonalIcon(
                                  key: Key(
                                    'open-hit-viewer-${hit.docId}-${hit.pageIndex}',
                                  ),
                                  onPressed: () {
                                    final FfiLibraryDocument? doc = lib.documents
                                        .cast<FfiLibraryDocument?>()
                                        .firstWhere(
                                          (FfiLibraryDocument? d) =>
                                              d?.id == hit.docId,
                                          orElse: () => null,
                                        );
                                    if (doc != null) {
                                      _openDocumentInViewer(
                                        path: doc.absoluteBlobPath,
                                        displayName: doc.title,
                                        initialPageIndex: hit.pageIndex,
                                        mimeType: doc.mimeType,
                                        docId: doc.id,
                                        workspaceDirPath: lib.workspaceDirPath,
                                      );
                                    }
                                  },
                                  icon: const Icon(Icons.visibility_outlined),
                                  label: const Text('Open'),
                                ),
                              ),
                        ],
                      ),
                    ),
                  ),
                ],
                Builder(
                  builder: (BuildContext context) {
                    final List<SelectedDocumentFile> unimported = selected
                        .where(
                          (SelectedDocumentFile f) => !lib.documents.any(
                            (FfiLibraryDocument d) =>
                                d.absoluteBlobPath == f.path ||
                                d.title.toLowerCase() == f.name.toLowerCase(),
                          ),
                        )
                        .toList(growable: false);
                    if (unimported.isEmpty) {
                      return const SizedBox.shrink();
                    }
                    return Column(
                      crossAxisAlignment: CrossAxisAlignment.stretch,
                      children: <Widget>[
                        const SizedBox(height: AppTokens.spaceMd),
                        Card(
                          key: const Key('library-selected-files-card'),
                          child: Padding(
                            padding: const EdgeInsets.all(AppTokens.spaceLg),
                            child: Column(
                              crossAxisAlignment: CrossAxisAlignment.start,
                              children: <Widget>[
                                Text(
                                  'Selected Local Documents',
                                  style: text.titleMedium,
                                ),
                                const SizedBox(height: AppTokens.spaceSm),
                                for (final SelectedDocumentFile file in unimported)
                                  ListTile(
                                    contentPadding: EdgeInsets.zero,
                                    leading: const Icon(Icons.description_outlined),
                                    title: Text(file.name),
                                    subtitle: Text('${file.sizeBytes} bytes'),
                                    trailing: FilledButton.tonalIcon(
                                      key: Key('open-viewer-${file.name}'),
                                      onPressed: () async {
                                        final FfiLibraryDocument? imported =
                                            File(file.path).existsSync()
                                                ? await ctrl.importFilePath(
                                                    file.path,
                                                  )
                                                : null;
                                        if (!context.mounted) {
                                          return;
                                        }
                                        if (imported != null) {
                                          _openDocumentInViewer(
                                            path: imported.absoluteBlobPath,
                                            displayName: imported.title,
                                            mimeType: imported.mimeType,
                                            docId: imported.id,
                                            workspaceDirPath: ref
                                                .read(libraryControllerProvider)
                                                .workspaceDirPath,
                                          );
                                        } else {
                                          context.goNamed('viewer', extra: file);
                                        }
                                      },
                                      icon: const Icon(Icons.visibility_outlined),
                                      label: const Text('Open Viewer'),
                                    ),
                                  ),
                              ],
                            ),
                          ),
                        ),
                      ],
                    );
                  },
                ),
                if (lib.documents.isEmpty && !lib.isLoading) ...<Widget>[
                  const SizedBox(height: AppTokens.spaceMd),
                  ZeroEgressQuickstartCard(
                    key: const Key('library-empty-quickstart-card'),
                    title: 'Zero-Egress Offline Quickstart',
                    subtitle:
                        'Your local document workspace is empty. Import PDFs or scans below to get started 100% offline:',
                    primaryActionLabel: 'Select Local Document',
                    primaryActionKey:
                        const Key('library-quickstart-import-button'),
                    onPrimaryAction: lib.isBusy ? null : _selectDocuments,
                  ),
                ],
                if (lib.documents.isNotEmpty) ...<Widget>[
                  const SizedBox(height: AppTokens.spaceMd),
                  Card(
                    key: const Key('library-workspace-documents-card'),
                    child: Padding(
                      padding: const EdgeInsets.all(AppTokens.spaceMd),
                      child: Builder(
                        builder: (BuildContext context) {
                          final int cols = AdaptiveLayout.gridColumns(sizeClass);
                          final List<FfiLibraryDocument> selectedDocs =
                              lib.selectedDocuments;
                          final int selectedPdfCount = selectedDocs
                              .where(
                                (FfiLibraryDocument d) =>
                                    d.mimeType == 'application/pdf',
                              )
                              .length;
                          return Column(
                            crossAxisAlignment: CrossAxisAlignment.start,
                            children: <Widget>[
                              Wrap(
                                spacing: AppTokens.spaceSm,
                                runSpacing: AppTokens.spaceXs,
                                crossAxisAlignment: WrapCrossAlignment.center,
                                alignment: WrapAlignment.spaceBetween,
                                children: <Widget>[
                                  Text(
                                    'Workspace Documents (${lib.documents.length})',
                                    style: text.titleMedium?.copyWith(
                                      fontFeatures: const <ui.FontFeature>[
                                        ui.FontFeature.tabularFigures(),
                                      ],
                                    ),
                                  ),
                                  TextButton.icon(
                                    key: const Key(
                                      'library-select-all-docs-button',
                                    ),
                                    onPressed:
                                        selectedDocs.length == lib.documents.length
                                            ? ctrl.clearDocumentSelection
                                            : ctrl.selectAllDocuments,
                                    icon: Icon(
                                      selectedDocs.length == lib.documents.length
                                          ? Icons.deselect_outlined
                                          : Icons.select_all_outlined,
                                      size: 18,
                                    ),
                                    label: Text(
                                      selectedDocs.length == lib.documents.length
                                          ? 'Deselect All'
                                          : 'Select All',
                                    ),
                                  ),
                                ],
                              ),
                              if (selectedDocs.isNotEmpty) ...<Widget>[
                                const SizedBox(height: AppTokens.spaceSm),
                                Container(
                                  key: const Key('library-multiselect-bar'),
                                  padding: const EdgeInsets.symmetric(
                                    horizontal: AppTokens.spaceMd,
                                    vertical: AppTokens.spaceSm,
                                  ),
                                  decoration: BoxDecoration(
                                    color: colors.primaryContainer,
                                    borderRadius: BorderRadius.circular(
                                      AppTokens.radiusMd,
                                    ),
                                    border: Border.all(
                                      color: colors.primary.withValues(alpha: 0.4),
                                    ),
                                  ),
                                  child: Wrap(
                                    spacing: AppTokens.spaceXs,
                                    runSpacing: AppTokens.spaceXs,
                                    crossAxisAlignment:
                                        WrapCrossAlignment.center,
                                    children: <Widget>[
                                      Text(
                                        '${selectedDocs.length} selected',
                                        style: text.labelLarge?.copyWith(
                                          color: colors.onPrimaryContainer,
                                          fontWeight: FontWeight.w700,
                                          fontFeatures: const <ui.FontFeature>[
                                            ui.FontFeature.tabularFigures(),
                                          ],
                                        ),
                                      ),
                                      FilledButton.tonalIcon(
                                        key: const Key(
                                          'library-multiselect-ocr-btn',
                                        ),
                                        onPressed: lib.isBusy
                                            ? null
                                            : () => ctrl.enqueueBatchOcr(
                                                  selectedDocs,
                                                ),
                                        icon: const Icon(
                                          Icons.document_scanner_outlined,
                                          size: 16,
                                        ),
                                        label: const Text('Batch OCR'),
                                      ),
                                      OutlinedButton.icon(
                                        key: const Key(
                                          'library-multiselect-merge-btn',
                                        ),
                                        onPressed:
                                            !lib.isBusy && selectedPdfCount >= 2
                                                ? () => _mergeSelectedPdfs(
                                                      selectedDocs,
                                                    )
                                                : null,
                                        icon: const Icon(
                                          Icons.merge_type_outlined,
                                          size: 16,
                                        ),
                                        label: Text(
                                          'Merge ($selectedPdfCount)',
                                        ),
                                      ),
                                      OutlinedButton.icon(
                                        key: const Key(
                                          'library-multiselect-export-btn',
                                        ),
                                        onPressed:
                                            !lib.isBusy && selectedPdfCount >= 1
                                                ? _promptAndBatchExportSelected
                                                : null,
                                        icon: const Icon(
                                          Icons.download_outlined,
                                          size: 16,
                                        ),
                                        label: const Text('Export MD'),
                                      ),
                                      OutlinedButton.icon(
                                        key: const Key(
                                          'library-multiselect-delete-btn',
                                        ),
                                        onPressed: lib.isBusy
                                            ? null
                                            : () =>
                                                _confirmAndDeleteSelectedDocuments(
                                                  selectedDocs.length,
                                                ),
                                        icon: Icon(
                                          Icons.delete_outline,
                                          size: 16,
                                          color: colors.error,
                                        ),
                                        label: Text(
                                          'Delete (${selectedDocs.length})',
                                          style: TextStyle(color: colors.error),
                                        ),
                                      ),
                                      TextButton(
                                        key: const Key(
                                          'library-multiselect-clear-btn',
                                        ),
                                        onPressed: ctrl.clearDocumentSelection,
                                        child: const Text('Clear'),
                                      ),
                                    ],
                                  ),
                                ),
                              ],
                              const SizedBox(height: AppTokens.spaceSm),
                              if (cols == 1)
                                Column(
                                  key: const Key('library-doc-grid-cols-1'),
                                  crossAxisAlignment: CrossAxisAlignment.stretch,
                                  children: <Widget>[
                                    for (final FfiLibraryDocument doc
                                        in lib.documents)
                                      Padding(
                                        padding: const EdgeInsets.only(
                                          bottom: AppTokens.spaceSm,
                                        ),
                                        child: _buildDocumentCard(
                                          doc: doc,
                                          lib: lib,
                                          ctrl: ctrl,
                                          colors: colors,
                                          text: text,
                                        ),
                                      ),
                                  ],
                                )
                              else
                                Column(
                                  key: Key('library-doc-grid-cols-$cols'),
                                  crossAxisAlignment: CrossAxisAlignment.stretch,
                                  children: <Widget>[
                                    for (int rowStart = 0;
                                        rowStart < lib.documents.length;
                                        rowStart += cols)
                                      Padding(
                                        padding: const EdgeInsets.only(
                                          bottom: AppTokens.spaceSm,
                                        ),
                                        child: Row(
                                          crossAxisAlignment:
                                              CrossAxisAlignment.start,
                                          children: <Widget>[
                                            for (int c = 0; c < cols; c++) ...<Widget>[
                                              if (c > 0)
                                                const SizedBox(
                                                  width: AppTokens.spaceSm,
                                                ),
                                              Expanded(
                                                child: rowStart + c <
                                                        lib.documents.length
                                                    ? _buildDocumentCard(
                                                        doc: lib.documents[
                                                            rowStart + c],
                                                        lib: lib,
                                                        ctrl: ctrl,
                                                        colors: colors,
                                                        text: text,
                                                      )
                                                    : const SizedBox.shrink(),
                                              ),
                                            ],
                                          ],
                                        ),
                                      ),
                                  ],
                                ),
                            ],
                          );
                        },
                      ),
                    ),
                  ),
                ],
              ],
            ),
          ),
        ),
      ),
    );
  }
}

class _EditTagsDialog extends StatefulWidget {
  const _EditTagsDialog({required this.doc});

  final FfiLibraryDocument doc;

  @override
  State<_EditTagsDialog> createState() => _EditTagsDialogState();
}

class _EditTagsDialogState extends State<_EditTagsDialog> {
  late final TextEditingController _controller;

  @override
  void initState() {
    super.initState();
    _controller = TextEditingController(text: widget.doc.tags.join(', '));
  }

  @override
  void dispose() {
    _controller.dispose();
    super.dispose();
  }

  List<String> _parseCsv(String raw) {
    return raw
        .split(',')
        .map((String s) => s.trim())
        .where((String s) => s.isNotEmpty)
        .toList(growable: false);
  }

  @override
  Widget build(BuildContext context) {
    return AlertDialog(
      title: Text('Tags — ${widget.doc.title}'),
      content: TextField(
        key: Key('edit-tags-input-${widget.doc.id}'),
        controller: _controller,
        autofocus: true,
        decoration: const InputDecoration(
          labelText: 'Comma-separated tags',
          hintText: 'Invoice, Finance, Confidential',
          border: OutlineInputBorder(),
        ),
        onSubmitted: (String val) {
          Navigator.of(context).pop(_parseCsv(val));
        },
      ),
      actions: <Widget>[
        TextButton(
          onPressed: () => Navigator.of(context).pop(),
          child: const Text('Cancel'),
        ),
        FilledButton(
          key: Key('save-tags-${widget.doc.id}'),
          onPressed: () => Navigator.of(context).pop(_parseCsv(_controller.text)),
          child: const Text('Save Tags'),
        ),
      ],
    );
  }
}

class _MergePdfsDialog extends StatefulWidget {
  const _MergePdfsDialog({required this.pdfDocs});

  final List<FfiLibraryDocument> pdfDocs;

  @override
  State<_MergePdfsDialog> createState() => _MergePdfsDialogState();
}

class _MergePdfsDialogState extends State<_MergePdfsDialog> {
  late final List<FfiLibraryDocument> _orderedDocs;
  late final Set<String> _selectedIds;
  bool _importMerged = true;

  @override
  void initState() {
    super.initState();
    _orderedDocs = List<FfiLibraryDocument>.from(widget.pdfDocs);
    _selectedIds = _orderedDocs.map((FfiLibraryDocument d) => d.id).toSet();
  }

  void _move(int index, int delta) {
    final int next = index + delta;
    if (next < 0 || next >= _orderedDocs.length) {
      return;
    }
    setState(() {
      final FfiLibraryDocument item = _orderedDocs.removeAt(index);
      _orderedDocs.insert(next, item);
    });
  }

  @override
  Widget build(BuildContext context) {
    final List<FfiLibraryDocument> chosen = _orderedDocs
        .where((FfiLibraryDocument d) => _selectedIds.contains(d.id))
        .toList(growable: false);
    return AlertDialog(
      key: const Key('library-merge-dialog'),
      title: const Text('Merge Local PDFs'),
      content: SizedBox(
        width: 420,
        child: SingleChildScrollView(
          child: Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: <Widget>[
              for (int i = 0; i < _orderedDocs.length; i++)
                CheckboxListTile(
                  key: Key('merge-select-${_orderedDocs[i].id}'),
                  value: _selectedIds.contains(_orderedDocs[i].id),
                  title: Text(_orderedDocs[i].title),
                  subtitle: Text('${_orderedDocs[i].pageCount} pages'),
                  secondary: Row(
                    mainAxisSize: MainAxisSize.min,
                    children: <Widget>[
                      IconButton(
                        tooltip: 'Move earlier',
                        onPressed: i > 0 ? () => _move(i, -1) : null,
                        icon: const Icon(Icons.arrow_upward, size: 18),
                      ),
                      IconButton(
                        tooltip: 'Move later',
                        onPressed: i + 1 < _orderedDocs.length
                            ? () => _move(i, 1)
                            : null,
                        icon: const Icon(Icons.arrow_downward, size: 18),
                      ),
                    ],
                  ),
                  onChanged: (bool? v) {
                    setState(() {
                      if (v == true) {
                        _selectedIds.add(_orderedDocs[i].id);
                      } else {
                        _selectedIds.remove(_orderedDocs[i].id);
                      }
                    });
                  },
                ),
              CheckboxListTile(
                key: const Key('merge-import-checkbox'),
                value: _importMerged,
                title: const Text('Import merged PDF into Library'),
                onChanged: (bool? v) =>
                    setState(() => _importMerged = v ?? true),
              ),
            ],
          ),
        ),
      ),
      actions: <Widget>[
        TextButton(
          onPressed: () => Navigator.of(context).pop(),
          child: const Text('Cancel'),
        ),
        FilledButton(
          key: const Key('confirm-merge-pdfs-button'),
          onPressed: chosen.length >= 2
              ? () => Navigator.of(context).pop((chosen, _importMerged))
              : null,
          child: Text('Merge (${chosen.length})'),
        ),
      ],
    );
  }
}

class _SplitPdfDialog extends StatefulWidget {
  const _SplitPdfDialog({
    required this.docTitle,
    required this.initialStem,
    required this.totalPages,
  });

  final String docTitle;
  final String initialStem;
  final int totalPages;

  @override
  State<_SplitPdfDialog> createState() => _SplitPdfDialogState();
}

class _SplitPdfDialogState extends State<_SplitPdfDialog> {
  late final TextEditingController _stemCtrl;
  late final TextEditingController _chunkCtrl;

  @override
  void initState() {
    super.initState();
    _stemCtrl = TextEditingController(text: widget.initialStem);
    _chunkCtrl = TextEditingController(text: '2');
  }

  @override
  void dispose() {
    _stemCtrl.dispose();
    _chunkCtrl.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final int? chunk = int.tryParse(_chunkCtrl.text.trim());
    final bool valid = _stemCtrl.text.trim().isNotEmpty &&
        chunk != null &&
        chunk > 0;
    return AlertDialog(
      key: const Key('library-split-dialog'),
      title: Text('Split ${widget.docTitle} (${widget.totalPages}p)'),
      content: Column(
        mainAxisSize: MainAxisSize.min,
        children: <Widget>[
          TextField(
            key: const Key('split-stem-input'),
            controller: _stemCtrl,
            decoration: const InputDecoration(
              labelText: 'Output file prefix',
              border: OutlineInputBorder(),
            ),
            onChanged: (_) => setState(() {}),
          ),
          const SizedBox(height: AppTokens.spaceSm),
          TextField(
            key: const Key('split-chunk-input'),
            controller: _chunkCtrl,
            keyboardType: TextInputType.number,
            decoration: const InputDecoration(
              labelText: 'Pages per chunk',
              border: OutlineInputBorder(),
            ),
            onChanged: (_) => setState(() {}),
          ),
        ],
      ),
      actions: <Widget>[
        TextButton(
          onPressed: () => Navigator.of(context).pop(),
          child: const Text('Cancel'),
        ),
        FilledButton(
          key: const Key('confirm-split-pdf-button'),
          onPressed: valid
              ? () => Navigator.of(context).pop(
                    (_stemCtrl.text.trim(), int.parse(_chunkCtrl.text.trim())),
                  )
              : null,
          child: const Text('Split'),
        ),
      ],
    );
  }
}

Widget _buildBatchOcrQueueCard({
  required BuildContext context,
  required ColorScheme colors,
  required TextTheme text,
  required LibraryState lib,
  required LibraryController ctrl,
}) {
  final int total = lib.batchOcrQueue.length;
  final int completed = lib.batchOcrCompletedDocs.clamp(0, total);
  final double progress =
      total > 0 ? (completed / total).clamp(0.0, 1.0) : 0.0;

  return Card(
    key: const Key('library-batch-ocr-queue-card'),
    color: colors.secondaryContainer,
    child: Padding(
      padding: const EdgeInsets.all(AppTokens.spaceMd),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: <Widget>[
          Row(
            children: <Widget>[
              Icon(
                Icons.playlist_add_check_outlined,
                color: colors.onSecondaryContainer,
              ),
              const SizedBox(width: AppTokens.spaceSm),
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: <Widget>[
                    Text(
                      lib.isBatchOcrRunning
                          ? 'Batch OCR Queue running ($completed/$total docs)'
                          : 'Batch OCR Queue summary ($completed/$total docs)',
                      style: text.titleSmall?.copyWith(
                        color: colors.onSecondaryContainer,
                      ),
                    ),
                    Text(
                      lib.batchOcrEngineId == null
                          ? 'Queued via BoundedJobScheduler (100% offline)'
                          : 'Engine: ${lib.batchOcrEngineId} · Indexed pages: ${lib.indexedPageCount}',
                      style: text.bodySmall?.copyWith(
                        color: colors.onSecondaryContainer,
                      ),
                    ),
                  ],
                ),
              ),
              if (lib.isBatchOcrRunning)
                OutlinedButton.icon(
                  key: const Key('library-batch-ocr-cancel-button'),
                  onPressed: ctrl.cancelBatchOcr,
                  icon: const Icon(Icons.cancel_outlined, size: 18),
                  label: const Text('Cancel Queue'),
                )
              else
                TextButton.icon(
                  key: const Key('library-batch-ocr-dismiss-button'),
                  onPressed: ctrl.clearBatchOcrQueue,
                  icon: const Icon(Icons.close, size: 18),
                  label: const Text('Dismiss'),
                ),
            ],
          ),
          const SizedBox(height: AppTokens.spaceSm),
          LinearProgressIndicator(
            value: lib.isBatchOcrRunning && completed == 0 ? null : progress,
          ),
          const SizedBox(height: AppTokens.spaceSm),
          Wrap(
            spacing: 6,
            runSpacing: 6,
            children: <Widget>[
              for (final BatchOcrQueueItem item in lib.batchOcrQueue)
                Container(
                  key: Key('batch-ocr-item-${item.docId}'),
                  padding: const EdgeInsets.symmetric(
                    horizontal: 10,
                    vertical: 6,
                  ),
                  decoration: BoxDecoration(
                    color: colors.surface,
                    borderRadius: BorderRadius.circular(8),
                    border: Border.all(color: colors.outlineVariant),
                  ),
                  child: Text(
                    _formatBatchItemLabel(item),
                    style: text.labelMedium,
                  ),
                ),
            ],
          ),
        ],
      ),
    ),
  );
}

String _formatBatchItemLabel(BatchOcrQueueItem item) {
  final String statusTag = switch (item.status) {
    BatchOcrItemStatus.queued => 'Queued',
    BatchOcrItemStatus.running => 'Running',
    BatchOcrItemStatus.completed =>
      'Indexed (${item.processedPages} OCR, ${item.skippedPages} kept)',
    BatchOcrItemStatus.failed =>
      item.errorMessage == null ? 'Failed' : 'Failed (${item.failedPages}p)',
    BatchOcrItemStatus.cancelled => 'Cancelled',
  };
  return '${item.docTitle} · $statusTag';
}

class _BatchOcrQueueDialog extends StatefulWidget {
  const _BatchOcrQueueDialog({required this.docs});

  final List<FfiLibraryDocument> docs;

  @override
  State<_BatchOcrQueueDialog> createState() => _BatchOcrQueueDialogState();
}

class _BatchOcrQueueDialogState extends State<_BatchOcrQueueDialog> {
  final Set<String> _selectedIds = <String>{};
  bool _skipEmbedded = true;

  @override
  void initState() {
    super.initState();
    for (final FfiLibraryDocument doc in widget.docs) {
      _selectedIds.add(doc.id);
    }
  }

  @override
  Widget build(BuildContext context) {
    final List<FfiLibraryDocument> orderedSelected = widget.docs
        .where((FfiLibraryDocument d) => _selectedIds.contains(d.id))
        .toList();

    return AlertDialog(
      key: const Key('library-batch-ocr-dialog'),
      title: const Text('Queue Multi-Document Batch OCR'),
      content: SizedBox(
        width: 440,
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: <Widget>[
            Wrap(
              spacing: 8,
              runSpacing: 8,
              children: <Widget>[
                ActionChip(
                  key: const Key('batch-ocr-select-all-btn'),
                  label: const Text('Select All'),
                  onPressed: () {
                    setState(() {
                      _selectedIds.addAll(
                        widget.docs.map((FfiLibraryDocument d) => d.id),
                      );
                    });
                  },
                ),
                ActionChip(
                  key: const Key('batch-ocr-clear-btn'),
                  label: const Text('Clear'),
                  onPressed: () {
                    setState(() {
                      _selectedIds.clear();
                    });
                  },
                ),
              ],
            ),
            const SizedBox(height: AppTokens.spaceXs),
            Flexible(
              child: ConstrainedBox(
                constraints: const BoxConstraints(maxHeight: 240),
                child: ListView.builder(
                  shrinkWrap: true,
                  itemCount: widget.docs.length,
                  itemBuilder: (BuildContext ctx, int idx) {
                    final FfiLibraryDocument doc = widget.docs[idx];
                    final bool checked = _selectedIds.contains(doc.id);
                    return CheckboxListTile(
                      key: Key('batch-ocr-select-${doc.id}'),
                      value: checked,
                      dense: true,
                      title: Text(doc.title, maxLines: 1, overflow: TextOverflow.ellipsis),
                      subtitle: Text(
                        '${doc.pageCount} page${doc.pageCount == 1 ? '' : 's'} · ${doc.mimeType}',
                      ),
                      onChanged: (bool? v) {
                        setState(() {
                          if (v == true) {
                            _selectedIds.add(doc.id);
                          } else {
                            _selectedIds.remove(doc.id);
                          }
                        });
                      },
                    );
                  },
                ),
              ),
            ),
            SwitchListTile(
              key: const Key('batch-ocr-skip-embedded-switch'),
              contentPadding: EdgeInsets.zero,
              title: const Text('Skip pages with embedded text'),
              value: _skipEmbedded,
              onChanged: (bool v) => setState(() => _skipEmbedded = v),
            ),
          ],
        ),
      ),
      actions: <Widget>[
        TextButton(
          onPressed: () => Navigator.of(context).pop(),
          child: const Text('Cancel'),
        ),
        FilledButton(
          key: const Key('confirm-batch-ocr-button'),
          onPressed: orderedSelected.isEmpty
              ? null
              : () => Navigator.of(context).pop(
                    (orderedSelected, _skipEmbedded),
                  ),
          child: Text('Start Batch OCR (${orderedSelected.length})'),
        ),
      ],
    );
  }
}

class _DocumentPosterCard extends StatefulWidget {
  const _DocumentPosterCard({
    required this.doc,
    required this.coverThumb,
    required this.isSelected,
    required this.isBusy,
    required this.pendingOcrPages,
    required this.indexedPageCount,
    required this.totalDocumentPages,
    required this.onEnsureThumbnail,
    required this.onToggleSelected,
    required this.onContextMenu,
    required this.onOpenViewer,
    required this.onRunOcr,
    required this.onExportSearchable,
    required this.onSplitPdf,
    required this.onEditTags,
    required this.onDelete,
    required this.colors,
    required this.text,
  });

  final FfiLibraryDocument doc;
  final ui.Image? coverThumb;
  final bool isSelected;
  final bool isBusy;
  final int pendingOcrPages;
  final int indexedPageCount;
  final int totalDocumentPages;
  final Future<void> Function() onEnsureThumbnail;
  final VoidCallback onToggleSelected;
  final ValueChanged<Offset> onContextMenu;
  final VoidCallback onOpenViewer;
  final VoidCallback onRunOcr;
  final VoidCallback onExportSearchable;
  final VoidCallback onSplitPdf;
  final VoidCallback onEditTags;
  final VoidCallback onDelete;
  final ColorScheme colors;
  final TextTheme text;

  @override
  State<_DocumentPosterCard> createState() => _DocumentPosterCardState();
}

class _DocumentPosterCardState extends State<_DocumentPosterCard> {
  bool _hovered = false;
  bool _requestedThumb = false;

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    if (!_requestedThumb || widget.coverThumb == null) {
      _requestedThumb = true;
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (mounted) {
          unawaited(widget.onEnsureThumbnail());
        }
      });
    }
  }

  @override
  Widget build(BuildContext context) {
    final FfiLibraryDocument doc = widget.doc;
    final ColorScheme colors = widget.colors;
    final TextTheme text = widget.text;
    final DocIntelSemanticColors semantic =
        Theme.of(context).extension<DocIntelSemanticColors>() ??
            DocIntelSemanticColors.light;
    final bool isPdf = doc.mimeType == 'application/pdf';
    // [V1.1-LOW-2] Scope status pill cleanly to this document's own page count / OCR state.
    final bool fullyIndexed =
        widget.pendingOcrPages == 0 && widget.indexedPageCount > 0;
    final int docPendingPages =
        widget.pendingOcrPages > 0 ? doc.pageCount.clamp(1, widget.pendingOcrPages) : 0;
    final String shortSha = doc.sourceHashSha256.length >= 10
        ? doc.sourceHashSha256.substring(0, 10)
        : doc.sourceHashSha256;

    return MouseRegion(
      onEnter: (_) => setState(() => _hovered = true),
      onExit: (_) => setState(() => _hovered = false),
      child: GestureDetector(
        excludeFromSemantics: true,
        onSecondaryTapDown: (TapDownDetails details) =>
            widget.onContextMenu(details.globalPosition),
        onLongPressStart: (LongPressStartDetails details) =>
            widget.onContextMenu(details.globalPosition),
        child: Card(
          key: Key('library-doc-card-${doc.id}'),
          margin: EdgeInsets.zero,
          elevation: widget.isSelected ? 4 : (_hovered ? 3 : 1),
          clipBehavior: Clip.antiAlias,
          color: colors.surfaceContainerLow,
          shape: RoundedRectangleBorder(
            borderRadius: BorderRadius.circular(AppTokens.radiusMd),
            side: BorderSide(
              color: widget.isSelected
                  ? colors.primary
                  : (_hovered
                      ? colors.primary.withValues(alpha: 0.55)
                      : colors.outlineVariant),
              width: widget.isSelected ? 2 : 1,
            ),
          ),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: <Widget>[
              SizedBox(
                height: 96,
                child: Container(
                  color: colors.surfaceContainerHighest,
                  child: Stack(
                    fit: StackFit.expand,
                    children: <Widget>[
                      if (widget.coverThumb != null)
                        RawImage(
                          key: Key('library-doc-thumb-${doc.id}'),
                          image: widget.coverThumb,
                          fit: BoxFit.cover,
                          filterQuality: FilterQuality.medium,
                        )
                      else
                        Center(
                          key: Key('library-doc-thumb-placeholder-${doc.id}'),
                          child: Icon(
                            isPdf
                                ? Icons.picture_as_pdf_outlined
                                : Icons.image_outlined,
                            size: 32,
                            color: colors.onSurfaceVariant,
                          ),
                        ),
                      Positioned(
                        top: 4,
                        left: 4,
                        child: Material(
                          color: colors.surface.withValues(alpha: 0.88),
                          borderRadius: BorderRadius.circular(8),
                          child: Checkbox(
                            key: Key('library-doc-select-${doc.id}'),
                            semanticLabel: 'Select ${doc.title}',
                            value: widget.isSelected,
                            onChanged: (_) => widget.onToggleSelected(),
                          ),
                        ),
                      ),
                      Positioned(
                        top: 6,
                        right: 6,
                        child: _PosterPill(
                          label:
                              '${isPdf ? 'PDF' : 'SCAN'} · ${doc.pageCount}p',
                          backgroundColor:
                              colors.surface.withValues(alpha: 0.9),
                          foregroundColor: colors.onSurface,
                        ),
                      ),
                      Positioned(
                        bottom: 6,
                        left: 6,
                        child: _PosterPill(
                          key: Key('library-doc-status-pill-${doc.id}'),
                          label: fullyIndexed
                              ? 'Indexed'
                              : (docPendingPages > 0
                                  ? 'OCR Pending (${docPendingPages}p)'
                                  : 'Local Sealed'),
                          backgroundColor: fullyIndexed
                              ? semantic.offlineVerified.withValues(alpha: 0.92)
                              : colors.secondaryContainer
                                  .withValues(alpha: 0.92),
                          foregroundColor: fullyIndexed
                              ? colors.onPrimary
                              : colors.onSecondaryContainer,
                        ),
                      ),
                    ],
                  ),
                ),
              ),
              Padding(
                padding: const EdgeInsets.fromLTRB(12, 10, 12, 10),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: <Widget>[
                    Row(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: <Widget>[
                        Expanded(
                          child: Column(
                            crossAxisAlignment: CrossAxisAlignment.start,
                            children: <Widget>[
                              Text(
                                doc.title,
                                style: text.titleSmall,
                                maxLines: 1,
                                overflow: TextOverflow.ellipsis,
                              ),
                              Text(
                                '${doc.pageCount}p · ${doc.mimeType} · $shortSha',
                                style: text.bodySmall?.copyWith(
                                  color: colors.onSurfaceVariant,
                                  fontFeatures: const <ui.FontFeature>[
                                    ui.FontFeature.tabularFigures(),
                                  ],
                                ),
                              ),
                            ],
                          ),
                        ),
                        Builder(
                          builder: (BuildContext btnCtx) => IconButton(
                            key: Key('doc-context-menu-${doc.id}'),
                            tooltip: 'Document actions menu',
                            onPressed: () {
                              final RenderObject? ro = btnCtx.findRenderObject();
                              if (ro is RenderBox) {
                                final Offset pos = ro.localToGlobal(
                                  ro.size.bottomRight(Offset.zero),
                                );
                                widget.onContextMenu(pos);
                              }
                            },
                            icon: const Icon(Icons.more_vert),
                          ),
                        ),
                      ],
                    ),
                    if (doc.tags.isNotEmpty) ...<Widget>[
                      const SizedBox(height: 6),
                      Wrap(
                        spacing: 4,
                        runSpacing: 4,
                        children: <Widget>[
                          for (final String t in doc.tags)
                            Chip(
                              label: Text(t),
                              visualDensity: VisualDensity.compact,
                            ),
                        ],
                      ),
                    ],
                    const SizedBox(height: 6),
                    Wrap(
                      spacing: 4,
                      runSpacing: 4,
                      crossAxisAlignment: WrapCrossAlignment.center,
                      children: <Widget>[
                        FilledButton.tonalIcon(
                          key: Key('open-doc-viewer-${doc.id}'),
                          onPressed: widget.onOpenViewer,
                          icon: const Icon(Icons.visibility_outlined, size: 18),
                          label: const Text('Open Viewer'),
                        ),
                        IconButton(
                          key: Key('run-ocr-${doc.id}'),
                          tooltip: 'Run OCR',
                          onPressed: widget.isBusy ? null : widget.onRunOcr,
                          icon: const Icon(Icons.document_scanner_outlined),
                        ),
                        if (isPdf)
                          IconButton(
                            key: Key('export-searchable-${doc.id}'),
                            tooltip: 'Export Searchable PDF',
                            onPressed: widget.isBusy
                                ? null
                                : widget.onExportSearchable,
                            icon: const Icon(Icons.picture_as_pdf_outlined),
                          ),
                        if (isPdf)
                          IconButton(
                            key: Key('split-pdf-${doc.id}'),
                            tooltip: 'Split PDF',
                            onPressed: widget.isBusy ? null : widget.onSplitPdf,
                            icon: const Icon(Icons.call_split_outlined),
                          ),
                        IconButton(
                          key: Key('edit-tags-${doc.id}'),
                          tooltip: 'Edit Tags',
                          onPressed: widget.isBusy ? null : widget.onEditTags,
                          icon: const Icon(Icons.sell_outlined),
                        ),
                        IconButton(
                          key: Key('delete-doc-${doc.id}'),
                          tooltip: 'Delete Document',
                          onPressed: widget.isBusy ? null : widget.onDelete,
                          icon: Icon(Icons.delete_outline, color: colors.error),
                        ),
                      ],
                    ),
                  ],
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }
}

class _PosterPill extends StatelessWidget {
  const _PosterPill({
    super.key,
    required this.label,
    required this.backgroundColor,
    required this.foregroundColor,
  });

  final String label;
  final Color backgroundColor;
  final Color foregroundColor;

  @override
  Widget build(BuildContext context) {
    return Container(
      padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 3),
      decoration: BoxDecoration(
        color: backgroundColor,
        borderRadius: BorderRadius.circular(999),
      ),
      child: Text(
        label,
        style: Theme.of(context).textTheme.labelSmall?.copyWith(
              color: foregroundColor,
              fontWeight: FontWeight.w700,
              fontFeatures: const <ui.FontFeature>[
                ui.FontFeature.tabularFigures(),
              ],
            ),
      ),
    );
  }
}
