import 'dart:async';
import 'dart:io';
import 'dart:math' as math;
import 'dart:ui' as ui;

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';

import '../../core/ffi/docintel_ffi_service.dart';
import '../../core/layout/breakpoints.dart';
import '../../core/platform/file_picker_service.dart';
import '../../core/settings/app_settings_controller.dart';
import '../../core/settings/processing_profile_controller.dart';
import '../../core/theme/app_tokens.dart';
import '../../core/widgets/ocr_uncertainty_indicator.dart';
import '../../core/widgets/synchronized_comparison_view.dart';
import '../batch/batch_restoration_controller.dart';
import '../library/library_controller.dart';
import '../ocr_convert/ocr_convert_controller.dart'
    show parseOneBasedPageSelection;
import '../settings/processing_profile_panel.dart';
import 'document_viewer_controller.dart';

/// Adaptive interactive PDF viewer screen with progressive tile rendering, zoom/pan,
/// lazy page thumbnails, outline/bookmark drawer, and desktop keyboard navigation.
class DocumentViewerScreen extends ConsumerStatefulWidget {
  const DocumentViewerScreen({
    required this.filePath,
    required this.displayName,
    this.initialPageIndex = 0,
    this.mimeType,
    this.docId,
    this.workspaceDirPath,
    super.key,
  });

  final String filePath;
  final String displayName;
  final int initialPageIndex;
  final String? mimeType;
  final String? docId;
  final String? workspaceDirPath;

  @override
  ConsumerState<DocumentViewerScreen> createState() =>
      _DocumentViewerScreenState();
}

class _DocumentViewerScreenState extends ConsumerState<DocumentViewerScreen> {
  final TransformationController _transformController =
      TransformationController();
  final FocusNode _viewerFocusNode = FocusNode(debugLabel: 'DocumentViewer');
  final TextEditingController _pageJumpCtrl = TextEditingController();
  final FocusNode _pageJumpFocusNode = FocusNode(debugLabel: 'PageJumpInput');
  final TextEditingController _findCtrl = TextEditingController();
  final FocusNode _findFocusNode = FocusNode(debugLabel: 'ViewerFindInput');
  bool _isEditingPageJump = false;
  double _fitWidthScaleRatio = 1.35;
  Size _viewportSize = Size.zero;
  ComparisonViewMode _diffComparisonMode = ComparisonViewMode.sideBySide;
  double _diffSplitPosition = 0.5;
  bool _diffSyncZoom = true;

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted) {
        return;
      }
      ref.read(documentViewerProvider.notifier).openDocument(
            path: widget.filePath,
            displayName: widget.displayName,
            initialPageIndex: widget.initialPageIndex,
            mimeType: widget.mimeType,
            docId: widget.docId,
            workspaceDirPath: widget.workspaceDirPath,
          );
      unawaited(ref.read(processingProfilesProvider.notifier).hydrate());
    });
  }

  @override
  void didUpdateWidget(covariant DocumentViewerScreen oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.filePath != widget.filePath ||
        oldWidget.initialPageIndex != widget.initialPageIndex ||
        oldWidget.mimeType != widget.mimeType ||
        oldWidget.docId != widget.docId) {
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (!mounted) {
          return;
        }
        ref.read(documentViewerProvider.notifier).openDocument(
              path: widget.filePath,
              displayName: widget.displayName,
              initialPageIndex: widget.initialPageIndex,
              mimeType: widget.mimeType,
              docId: widget.docId,
              workspaceDirPath: widget.workspaceDirPath,
            );
      });
    }
  }

  @override
  void dispose() {
    _transformController.dispose();
    _viewerFocusNode.dispose();
    _pageJumpCtrl.dispose();
    _pageJumpFocusNode.dispose();
    _findCtrl.dispose();
    _findFocusNode.dispose();
    super.dispose();
  }

  void _applyZoom(double zoom, {ViewerFitMode fitMode = ViewerFitMode.custom}) {
    final double clamped = zoom.clamp(
      DocumentViewerController.minZoom,
      DocumentViewerController.maxZoom,
    );
    // Scale around viewport center so zoomed pages never drift off-screen into dark margins (`5.1.3`).
    if (_viewportSize.width > 0 && _viewportSize.height > 0 && clamped > 1.0) {
      final Matrix4 current = _transformController.value;
      final double oldScale = current.getMaxScaleOnAxis().clamp(0.1, 10.0);
      final double oldTx = current.storage[12];
      final double oldTy = current.storage[13];
      final double vw = _viewportSize.width;
      final double vh = _viewportSize.height;
      final double focalX = (vw * 0.5 - oldTx) / oldScale;
      final double focalY = (vh * 0.5 - oldTy) / oldScale;
      final double minTx = math.min(0.0, vw * (1.0 - clamped));
      final double minTy = math.min(0.0, vh * (1.0 - clamped));
      final double tx = (vw * 0.5 - clamped * focalX).clamp(minTx, 0.0);
      final double ty = (vh * 0.5 - clamped * focalY).clamp(minTy, 0.0);
      _transformController.value = Matrix4.identity()
        ..translateByDouble(tx, ty, 0.0, 1.0)
        ..scaleByDouble(clamped, clamped, 1.0, 1.0);
    } else {
      _transformController.value = Matrix4.diagonal3Values(clamped, clamped, 1.0);
    }
    ref.read(documentViewerProvider.notifier).setZoom(clamped, fitMode: fitMode);
  }

  void _stepZoom(double delta) {
    _applyZoom(ref.read(documentViewerProvider).zoom + delta);
  }

  void _applyFitWidth() {
    final double target = _fitWidthScaleRatio.clamp(
      DocumentViewerController.minZoom,
      DocumentViewerController.maxZoom,
    );
    _applyZoom(target, fitMode: ViewerFitMode.fitWidth);
  }

  void _applyFitPage() {
    _applyZoom(1.0, fitMode: ViewerFitMode.fitPage);
  }

  void _startPageJump(DocumentViewerState viewState) {
    if (viewState.pageCount <= 0) {
      return;
    }
    setState(() {
      _isEditingPageJump = true;
      _pageJumpCtrl.text = '${viewState.currentPageIndex + 1}';
      _pageJumpCtrl.selection = TextSelection(
        baseOffset: 0,
        extentOffset: _pageJumpCtrl.text.length,
      );
    });
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (mounted) {
        _pageJumpFocusNode.requestFocus();
      }
    });
  }

  void _commitPageJump() {
    final int? parsed = int.tryParse(_pageJumpCtrl.text.trim());
    setState(() => _isEditingPageJump = false);
    if (parsed != null) {
      unawaited(
        ref.read(documentViewerProvider.notifier).jumpToOneBasedPage(parsed),
      );
    }
    _viewerFocusNode.requestFocus();
  }

  void _openDocSearch() {
    final DocumentViewerController ctrl =
        ref.read(documentViewerProvider.notifier);
    final DocumentViewerState st = ref.read(documentViewerProvider);
    ctrl.openDocSearchBar();
    _findCtrl.text = st.docSearchQuery;
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (mounted) {
        _findFocusNode.requestFocus();
      }
    });
  }

  Future<void> _promptAndAddNote(double normX, double normY) async {
    final String? noteText = await showDialog<String>(
      context: context,
      builder: (BuildContext dialogContext) => const _NoteEntryDialog(),
    );
    if (!mounted || noteText == null || noteText.isEmpty) {
      return;
    }
    await ref.read(documentViewerProvider.notifier).addNoteAnnotation(
          x: normX,
          y: normY,
          contents: noteText,
        );
  }

  Future<void> _promptAndApplyRedactions(DocumentViewerState viewState) async {
    final int count = viewState.stagedRedactions.length;
    if (count == 0 || viewState.document == null) {
      return;
    }
    final _RedactionCommitMode? mode = await showDialog<_RedactionCommitMode>(
      context: context,
      builder: (BuildContext dialogContext) =>
          _ConfirmRedactionDialog(regionCount: count),
    );
    if (!mounted || mode == null) {
      return;
    }

    String? copyDstPath;
    if (mode == _RedactionCommitMode.saveCopy) {
      final String rawBase = widget.displayName.replaceAll(
        RegExp(r'\.pdf$', caseSensitive: false),
        '',
      );
      final String stem = rawBase.trim().isEmpty ? 'document' : rawBase.trim();
      copyDstPath = await ref.read(filePickerServiceProvider).pickExportSavePath(
            suggestedName: '${stem}_redacted.pdf',
            extension: 'pdf',
          );
      if (!mounted || copyDstPath == null || copyDstPath.trim().isEmpty) {
        return;
      }
    }

    final AppSettingsState appSettings = ref.read(appSettingsProvider);
    final FfiPdfRedactionResult? result = await ref
        .read(documentViewerProvider.notifier)
        .commitStagedRedactions(
          dstPath: copyDstPath?.trim(),
          rasterDpi: appSettings.defaultOcrDpi.clamp(72, 300),
        );
    if (!mounted || result == null) {
      return;
    }
    ScaffoldMessenger.of(context).showSnackBar(
      SnackBar(
        content: Text(
          copyDstPath != null
              ? 'Saved permanently redacted PDF (${result.appliedBoxes} regions).'
              : 'Applied permanent redaction to ${result.burnedPages} page(s) (${result.strippedTextOperators} text ops stripped).',
        ),
      ),
    );
  }

  Future<void> _runOcrCurrentPage() async {
    final String modelsDir =
        await ref.read(libraryControllerProvider.notifier).resolveModelsDir();
    if (!mounted) {
      return;
    }
    final FfiProcessingProfile profile =
        ref.read(processingProfilesProvider).workingProfile;
    final FfiOcrPageResult? res = await ref
        .read(documentViewerProvider.notifier)
        .runOcrCurrentPage(
          modelsDir: modelsDir,
          languages: profile.languages,
          dpi: profile.renderDpi,
        );
    if (!mounted) {
      return;
    }
    if (res != null && res.indexedInFts) {
      await ref.read(libraryControllerProvider.notifier).refresh(quiet: true);
    }
  }

  Future<void> _runOcrFullDocument() async {
    final LibraryController libCtrl =
        ref.read(libraryControllerProvider.notifier);
    final String modelsDir = await libCtrl.resolveModelsDir();
    if (!mounted) {
      return;
    }
    final FfiProcessingProfile profile =
        ref.read(processingProfilesProvider).workingProfile;
    final FfiOcrDocumentSummary? summary = await ref
        .read(documentViewerProvider.notifier)
        .runOcrFullDocument(
          modelsDir: modelsDir,
          languages: profile.languages,
          dpi: profile.renderDpi,
        );
    if (!mounted) {
      return;
    }
    if (summary != null) {
      await libCtrl.refresh(quiet: true);
    }
  }

  Future<void> _promptAndExportSearchablePdf(
    DocumentViewerState viewState, {
    List<int>? pageIndices,
    bool? preserveOriginalScan,
  }) async {
    if (viewState.filePath == null ||
        (!viewState.isImageDocument && viewState.document == null)) {
      return;
    }
    final FfiProcessingProfile activeProfile =
        ref.read(processingProfilesProvider).workingProfile;
    final bool effectivePreserveScan = preserveOriginalScan ??
        (activeProfile.outputMode == FfiProfileOutputMode.preserveOriginalScan);
    final bool defaultsToEnhancedMrc = !effectivePreserveScan &&
        activeProfile.preset == FfiProcessingPresetKind.cleanDigitalBook;
    final String rawBase = viewState.displayName.replaceAll(
      RegExp(r'\.(pdf|png|jpe?g|tiff?|bmp|webp)$', caseSensitive: false),
      '',
    );
    final String stem = rawBase.trim().isEmpty ? 'document' : rawBase.trim();
    final String variantSuffix = effectivePreserveScan
        ? 'searchable.pdf'
        : (defaultsToEnhancedMrc
            ? 'enhanced_searchable.pdf'
            : 'clean_digital.pdf');
    final String suffix = (pageIndices != null && pageIndices.isNotEmpty)
        ? '_selected_${pageIndices.length}p_$variantSuffix'
        : '_$variantSuffix';
    final String? dstPath =
        await ref.read(filePickerServiceProvider).pickExportSavePath(
              suggestedName: '$stem$suffix',
              extension: 'pdf',
            );
    if (!mounted || dstPath == null || dstPath.trim().isEmpty) {
      return;
    }
    final String modelsDir =
        await ref.read(libraryControllerProvider.notifier).resolveModelsDir();
    if (!mounted) {
      return;
    }
    final FfiSearchablePdfExportResult? res = await ref
        .read(documentViewerProvider.notifier)
        .exportAsSearchablePdf(
          dstPath: dstPath.trim(),
          modelsDir: modelsDir,
          languages: activeProfile.languages,
          dpi: activeProfile.renderDpi,
          pageIndices: pageIndices,
          preserveOriginalScan: effectivePreserveScan,
          profile: activeProfile,
        );
    if (!mounted || res == null) {
      return;
    }
    ScaffoldMessenger.of(context).showSnackBar(
      SnackBar(
        content: Text(
          effectivePreserveScan
              ? 'Exported Searchable Overlay PDF (${res.ocrPagesApplied}/${res.pageCount} OCR pages)'
              : (defaultsToEnhancedMrc
                  ? 'Exported Enhanced #FFFFFF 3 Tr PDF (${res.ocrPagesApplied}/${res.pageCount} OCR pages)'
                  : 'Exported Clean Digital PDF (${res.ocrPagesApplied}/${res.pageCount} OCR pages)'),
        ),
      ),
    );
  }

  Future<void> _promptAndOcrSelectedPages(DocumentViewerState viewState) async {
    if (viewState.isImageDocument || viewState.document == null) {
      return;
    }
    final int totalPages = viewState.document!.pageCount;
    String rangeInput = '${viewState.currentPageIndex + 1}';
    final String? expr = await showDialog<String>(
      context: context,
      builder: (BuildContext ctx) => AlertDialog(
        title: const Text('OCR Selected Pages'),
        content: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.start,
          children: <Widget>[
            Text(
              'Enter 1-based page numbers or ranges (1–$totalPages), e.g. 1, 3-5:',
            ),
            const SizedBox(height: AppTokens.spaceSm),
            TextFormField(
              key: const Key('viewer-ocr-selected-pages-input'),
              initialValue: rangeInput,
              autofocus: true,
              decoration: const InputDecoration(
                labelText: 'Pages',
                border: OutlineInputBorder(),
              ),
              onChanged: (String v) => rangeInput = v,
            ),
          ],
        ),
        actions: <Widget>[
          TextButton(
            onPressed: () => Navigator.of(ctx).pop(),
            child: const Text('Cancel'),
          ),
          FilledButton(
            key: const Key('viewer-ocr-selected-pages-confirm'),
            onPressed: () => Navigator.of(ctx).pop(rangeInput),
            child: const Text('Continue'),
          ),
        ],
      ),
    );
    if (!mounted || expr == null || expr.trim().isEmpty) {
      return;
    }
    final List<int> indices = parseOneBasedPageSelection(expr)
        .where((int p) => p >= 0 && p < totalPages)
        .toList();
    if (indices.isEmpty) {
      ScaffoldMessenger.of(context).showSnackBar(
        SnackBar(
          content: Text('No valid pages within 1–$totalPages were specified.'),
        ),
      );
      return;
    }
    await _promptAndExportSearchablePdf(viewState, pageIndices: indices);
  }

  Future<void> _showExtractedTextDialog(DocumentViewerState viewState) async {
    final FfiPageProcessingInspection? report = viewState.pageInspection;
    final String extracted = report == null
        ? ''
        : report.blocks
            .map((FfiInspectorOverlayBlock b) => b.textPreview.trim())
            .where((String s) => s.isNotEmpty)
            .join('\n\n');
    await showDialog<void>(
      context: context,
      builder: (BuildContext ctx) => AlertDialog(
        title: Text(
          'Extracted Text — Page ${viewState.currentPageIndex + 1}',
        ),
        content: SizedBox(
          width: 560,
          child: extracted.isEmpty
              ? const Text(
                  'No text extracted on this page yet. Run "OCR Current Page" to recover text locally.',
                )
              : ConstrainedBox(
                  constraints: const BoxConstraints(maxHeight: 360),
                  child: SingleChildScrollView(
                    child: SelectableText(
                      extracted,
                      key: const Key('viewer-extracted-text-content'),
                    ),
                  ),
                ),
        ),
        actions: <Widget>[
          if (extracted.isNotEmpty)
            OutlinedButton.icon(
              key: const Key('viewer-extracted-text-copy'),
              onPressed: () async {
                await Clipboard.setData(ClipboardData(text: extracted));
                if (ctx.mounted) {
                  ScaffoldMessenger.of(ctx).showSnackBar(
                    const SnackBar(content: Text('Copied extracted text.')),
                  );
                }
              },
              icon: const Icon(Icons.copy_outlined, size: 16),
              label: const Text('Copy Text'),
            ),
          if (extracted.isNotEmpty)
            OutlinedButton.icon(
              key: const Key('viewer-extracted-text-export'),
              onPressed: () async {
                final String? dst = await ref
                    .read(filePickerServiceProvider)
                    .pickExportSavePath(
                      suggestedName:
                          'page_${viewState.currentPageIndex + 1}_text.txt',
                      extension: 'txt',
                    );
                if (dst != null && dst.trim().isNotEmpty) {
                  await File(dst.trim()).writeAsString(extracted);
                  if (ctx.mounted) {
                    ScaffoldMessenger.of(ctx).showSnackBar(
                      SnackBar(content: Text('Saved extracted text to $dst')),
                    );
                  }
                }
              },
              icon: const Icon(Icons.download_outlined, size: 16),
              label: const Text('Export TXT'),
            ),
          TextButton(
            onPressed: () => Navigator.of(ctx).pop(),
            child: const Text('Close'),
          ),
        ],
      ),
    );
  }

  Future<String> _resolveModelsDirSafe() async {
    try {
      return await ref
          .read(libraryControllerProvider.notifier)
          .resolveModelsDir()
          .timeout(const Duration(seconds: 2));
    } catch (_) {
      return '';
    }
  }

  Future<void> _selectViewerCanvasMode(ViewerCanvasMode mode) async {
    final String modelsDir = await _resolveModelsDirSafe();
    if (!mounted) {
      return;
    }
    final FfiProcessingProfile profile =
        ref.read(processingProfilesProvider).workingProfile;
    await ref.read(documentViewerProvider.notifier).setCanvasMode(
          mode,
          modelsDir: modelsDir,
          languages: profile.languages,
          dpi: profile.renderDpi,
          runOcrIfMissing: false,
        );
  }

  Future<void> _toggleDiagOverlay({
    bool? ocrLines,
    bool? layoutRegions,
    bool? figures,
    bool? tables,
    bool? transformHud,
  }) async {
    final String modelsDir = await _resolveModelsDirSafe();
    if (!mounted) {
      return;
    }
    final FfiProcessingProfile profile =
        ref.read(processingProfilesProvider).workingProfile;
    await ref.read(documentViewerProvider.notifier).toggleDiagnosticOverlay(
          ocrLines: ocrLines,
          layoutRegions: layoutRegions,
          figures: figures,
          tables: tables,
          transformHud: transformHud,
          modelsDir: modelsDir,
          languages: profile.languages,
          dpi: profile.renderDpi,
        );
  }

  Future<void> _promptAndExportEnhancedPdf(DocumentViewerState viewState) async {
    if (viewState.document == null && !viewState.isImageDocument) {
      return;
    }
    final String rawBase = widget.displayName.replaceAll(
      RegExp(r'\.[^.]+$'),
      '',
    );
    final String stem = rawBase.trim().isEmpty ? 'document' : rawBase.trim();
    final String? dstPath =
        await ref.read(filePickerServiceProvider).pickExportSavePath(
              suggestedName: '${stem}_enhanced_p${viewState.currentPageIndex + 1}.pdf',
              extension: 'pdf',
            );
    if (!mounted || dstPath == null || dstPath.trim().isEmpty) {
      return;
    }
    final String modelsDir =
        await ref.read(libraryControllerProvider.notifier).resolveModelsDir();
    if (!mounted) {
      return;
    }
    final FfiProcessingProfile profile =
        ref.read(processingProfilesProvider).workingProfile;
    final FfiEnhancedScanPageResult? res = await ref
        .read(documentViewerProvider.notifier)
        .exportEnhancedScanSearchablePdf(
          dstPath: dstPath.trim(),
          modelsDir: modelsDir,
          languages: profile.languages,
          dpi: profile.renderDpi,
        );
    if (!mounted || res == null) {
      return;
    }
    ScaffoldMessenger.of(context).showSnackBar(
      SnackBar(
        content: Text(
          'Exported Enhanced #FFFFFF 3 Tr Searchable PDF (${res.selectableWords.length} word spans)',
        ),
      ),
    );
  }

  Future<void> _toggleReconstructPanel(DocumentViewerState viewState) async {
    final DocumentViewerController controller =
        ref.read(documentViewerProvider.notifier);
    final bool opening = !viewState.showReconstructPanel;
    controller.toggleReconstructPanel();
    if (!opening ||
        viewState.filePath == null ||
        viewState.isImageDocument ||
        viewState.document == null ||
        viewState.reconstructReport != null ||
        viewState.isReconstructing) {
      return;
    }
    final String modelsDir =
        await ref.read(libraryControllerProvider.notifier).resolveModelsDir();
    if (!mounted) {
      return;
    }
    final FfiProcessingProfile profile =
        ref.read(processingProfilesProvider).workingProfile;
    await controller.runReconstructionPreview(
      modelsDir: modelsDir,
      languages: profile.languages,
      profile: profile,
    );
  }

  Future<void> _refreshReconstructionPreview() async {
    final String modelsDir =
        await ref.read(libraryControllerProvider.notifier).resolveModelsDir();
    if (!mounted) {
      return;
    }
    final FfiProcessingProfile profile =
        ref.read(processingProfilesProvider).workingProfile;
    await ref
        .read(documentViewerProvider.notifier)
        .runReconstructionPreview(
          modelsDir: modelsDir,
          languages: profile.languages,
          profile: profile,
        );
  }

  Future<void> _promptAndExportReconstructed(
    DocumentViewerState viewState,
    FfiReconstructFormat format,
  ) async {
    if (viewState.filePath == null ||
        viewState.isImageDocument ||
        viewState.document == null) {
      return;
    }
    final String rawBase = viewState.displayName.replaceAll(
      RegExp(r'\.pdf$', caseSensitive: false),
      '',
    );
    final String stem = rawBase.trim().isEmpty ? 'document' : rawBase.trim();
    final (String suffix, String ext, String label) = switch (format) {
      FfiReconstructFormat.docx => ('_reconstructed.docx', 'docx', 'DOCX'),
      FfiReconstructFormat.reconstructedPdf =>
        ('_editable.pdf', 'pdf', 'Editable PDF'),
      FfiReconstructFormat.markdown => ('_reconstructed.md', 'md', 'Markdown'),
      FfiReconstructFormat.html => ('_reconstructed.html', 'html', 'HTML5'),
      FfiReconstructFormat.diffJson => ('_diff.json', 'json', 'Diff JSON'),
      FfiReconstructFormat.csvTables => ('_tables.csv', 'csv', 'CSV Tables'),
      FfiReconstructFormat.tsvTables => ('_tables.tsv', 'tsv', 'TSV Tables'),
      FfiReconstructFormat.xlsxTables =>
        ('_tables.xlsx', 'xlsx', 'XLSX Workbook'),
    };
    final String? dstPath =
        await ref.read(filePickerServiceProvider).pickExportSavePath(
              suggestedName: '$stem$suffix',
              extension: ext,
            );
    if (!mounted || dstPath == null || dstPath.trim().isEmpty) {
      return;
    }
    final String modelsDir =
        await ref.read(libraryControllerProvider.notifier).resolveModelsDir();
    if (!mounted) {
      return;
    }
    final FfiProcessingProfile profile =
        ref.read(processingProfilesProvider).workingProfile;
    final FfiReconstructExportResult? res = await ref
        .read(documentViewerProvider.notifier)
        .exportReconstructedArtifact(
          dstPath: dstPath.trim(),
          format: format,
          modelsDir: modelsDir,
          languages: profile.languages,
          profile: profile,
        );
    if (!mounted || res == null) {
      return;
    }
    ScaffoldMessenger.of(context).showSnackBar(
      SnackBar(
        content: Text(
          'Exported $label (${(res.outputBytes.toInt() / 1024).ceil()} KB)',
        ),
      ),
    );
  }

  Future<void> _toggleLocalAiPanel(DocumentViewerState viewState) async {
    final DocumentViewerController controller =
        ref.read(documentViewerProvider.notifier);
    final bool opening = !viewState.showLocalAiPanel;
    controller.toggleLocalAiPanel();
    if (!opening ||
        viewState.filePath == null ||
        (viewState.document == null && !viewState.isImageDocument) ||
        viewState.localAiReport != null ||
        viewState.isAnalyzingLocalAi) {
      return;
    }
    final String modelsDir =
        await ref.read(libraryControllerProvider.notifier).resolveModelsDir();
    if (!mounted) {
      return;
    }
    await controller.runLocalAiAnalysis(modelsDir: modelsDir);
  }

  Future<void> _selectRightDrawerTab(
    ViewerInspectorTab tab,
    DocumentViewerState viewState,
  ) async {
    final DocumentViewerController controller =
        ref.read(documentViewerProvider.notifier);
    switch (tab) {
      case ViewerInspectorTab.outline:
        controller.toggleOutline();
      case ViewerInspectorTab.inspector:
        controller.toggleInspector();
      case ViewerInspectorTab.reconstruct:
        await _toggleReconstructPanel(viewState);
      case ViewerInspectorTab.localAi:
        await _toggleLocalAiPanel(viewState);
      case ViewerInspectorTab.annotations:
        controller.toggleAnnotationsPanel();
    }
  }

  Future<void> _refreshLocalAiAnalysis() async {
    final String modelsDir =
        await ref.read(libraryControllerProvider.notifier).resolveModelsDir();
    if (!mounted) {
      return;
    }
    await ref
        .read(documentViewerProvider.notifier)
        .runLocalAiAnalysis(modelsDir: modelsDir);
  }

  Future<void> _promptAndSplitCurrentPdf(
    DocumentViewerState viewState,
    int pagesPerChunk,
  ) async {
    if (viewState.filePath == null ||
        viewState.isImageDocument ||
        viewState.document == null) {
      return;
    }
    final String rawBase = viewState.displayName.replaceAll(
      RegExp(r'\.pdf$', caseSensitive: false),
      '',
    );
    final String cleanStem =
        (rawBase.trim().isEmpty ? 'document' : rawBase.trim())
            .replaceAll(RegExp(r'[^A-Za-z0-9._-]'), '_');
    final String? saveAnchor =
        await ref.read(filePickerServiceProvider).pickExportSavePath(
              suggestedName: '${cleanStem}_part_001.pdf',
              extension: 'pdf',
            );
    if (!mounted || saveAnchor == null || saveAnchor.trim().isEmpty) {
      return;
    }
    final String dstDir = File(saveAnchor.trim()).parent.path;
    final FfiPdfSplitResult? res = await ref
        .read(documentViewerProvider.notifier)
        .splitCurrentPdf(
          dstDir: dstDir,
          fileStem: cleanStem,
          pagesPerChunk: pagesPerChunk,
        );
    if (!mounted || res == null) {
      return;
    }
    ScaffoldMessenger.of(context).showSnackBar(
      SnackBar(
        content: Text('Split into ${res.totalParts} PDF chunk(s)'),
      ),
    );
  }

  Future<void> _promptAndExport(DocumentViewerState viewState) async {
    final String? srcPath = viewState.filePath;
    if (srcPath == null || viewState.document == null) {
      return;
    }
    final String rawBase = viewState.displayName.replaceAll(
      RegExp(r'\.pdf$', caseSensitive: false),
      '',
    );
    final String initialStem = rawBase.trim().isEmpty ? 'exported' : rawBase.trim();

    final String defaultExport = ref.read(appSettingsProvider).defaultExportFormat;
    final FfiPdfExportFormat initialExportFormat = switch (defaultExport) {
      'markdown' => FfiPdfExportFormat.markdown,
      'json' => FfiPdfExportFormat.json,
      _ => FfiPdfExportFormat.pdfArchival,
    };

    final ({FfiPdfExportFormat format, String stem, bool includeAnnots})? spec =
        await showDialog<({FfiPdfExportFormat format, String stem, bool includeAnnots})>(
      context: context,
      builder: (BuildContext dialogContext) => _ExportDocumentDialog(
        initialStem: initialStem,
        initialFormat: initialExportFormat,
      ),
    );
    if (!mounted || spec == null) {
      return;
    }

    final String ext = switch (spec.format) {
      FfiPdfExportFormat.pdfArchival => 'pdf',
      FfiPdfExportFormat.png => 'png',
      FfiPdfExportFormat.jpeg => 'jpg',
      FfiPdfExportFormat.tiff => 'tiff',
      FfiPdfExportFormat.text => 'txt',
      FfiPdfExportFormat.markdown => 'md',
      FfiPdfExportFormat.json => 'json',
    };
    final String? pickedPath =
        await ref.read(filePickerServiceProvider).pickExportSavePath(
              suggestedName: '${spec.stem}_export.$ext',
              extension: ext,
            );
    if (!mounted || pickedPath == null || pickedPath.trim().isEmpty) {
      return;
    }

    final bool perPageMulti = (spec.format == FfiPdfExportFormat.png ||
            spec.format == FfiPdfExportFormat.jpeg ||
            spec.format == FfiPdfExportFormat.tiff) &&
        viewState.pageCount > 1;
    final File pickedFile = File(pickedPath.trim());
    final String dstTarget = perPageMulti
        ? '${pickedFile.parent.path}${Platform.pathSeparator}export_${spec.stem}_$ext'
        : pickedPath.trim();

    final List<FfiExportedFile> artifacts =
        await ref.read(documentViewerProvider.notifier).exportDocument(
              dstPathOrDir: dstTarget,
              fileStem: spec.stem,
              options: FfiPdfExportOptions(
                format: spec.format,
                pageIndices: null,
                dpi: 150,
                jpegQuality: 90,
                includeArchivalXmp: true,
                includeAnnotations: spec.includeAnnots,
              ),
            );
    if (!mounted || artifacts.isEmpty) {
      return;
    }
    final int totalBytes = artifacts.fold<int>(
      0,
      (int sum, FfiExportedFile f) => sum + f.byteLen.toInt(),
    );
    ScaffoldMessenger.of(context).showSnackBar(
      SnackBar(
        content: Text(
          'Exported ${artifacts.length} file(s) (${(totalBytes / 1024).ceil()} KB)',
        ),
      ),
    );
  }

  Future<void> _promptAndEditMetadata(DocumentViewerState viewState) async {
    final FfiOpenedPdfDocument? doc = viewState.document;
    if (doc == null) {
      return;
    }
    final FfiPdfMetadataPatch? patch = await showDialog<FfiPdfMetadataPatch>(
      context: context,
      builder: (BuildContext dialogContext) => _EditMetadataDialog(
        current: doc.metadata,
      ),
    );
    if (!mounted || patch == null) {
      return;
    }
    await ref.read(documentViewerProvider.notifier).updateMetadata(patch);
    if (!mounted) {
      return;
    }
    ScaffoldMessenger.of(context).showSnackBar(
      const SnackBar(content: Text('Updated PDF metadata atomically.')),
    );
  }

  Future<void> _promptAndExtractPages(DocumentViewerState viewState) async {
    final String? srcPath = viewState.filePath;
    final int pageCount = viewState.pageCount;
    if (srcPath == null || pageCount < 1) {
      return;
    }
    final ({int startPage, int endPage, String stem})? spec =
        await showDialog<({int startPage, int endPage, String stem})>(
      context: context,
      builder: (BuildContext dialogContext) => _ExtractPagesDialog(
        pageCount: pageCount,
        initialPage: viewState.currentPageIndex,
      ),
    );
    if (!mounted || spec == null) {
      return;
    }
    final String? dstPath =
        await ref.read(filePickerServiceProvider).pickExportSavePath(
              suggestedName: '${spec.stem}_pages.pdf',
              extension: 'pdf',
            );
    if (!mounted || dstPath == null || dstPath.trim().isEmpty) {
      return;
    }
    final int extractedCount =
        await ref.read(documentViewerProvider.notifier).extractPageRange(
              dstPath: dstPath.trim(),
              startPage: spec.startPage,
              endPage: spec.endPage,
            );
    if (!mounted || extractedCount <= 0) {
      return;
    }
    ScaffoldMessenger.of(context).showSnackBar(
      SnackBar(
        content: Text('Extracted $extractedCount page(s) to ${File(dstPath).uri.pathSegments.last}'),
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    final DocumentViewerState viewState = ref.watch(documentViewerProvider);
    final DocumentViewerController controller =
        ref.read(documentViewerProvider.notifier);
    final WindowSizeClass sizeClass = AdaptiveLayout.of(context);
    final ColorScheme colors = Theme.of(context).colorScheme;
    final TextTheme text = Theme.of(context).textTheme;
    final AppSettingsState appSettings = ref.watch(appSettingsProvider);
    final DocIntelReaderColors? themeReaderColors =
        Theme.of(context).extension<DocIntelReaderColors>();
    final DocIntelReaderColors readerColors = (themeReaderColors != null &&
            themeReaderColors.readerSepiaActive ==
                appSettings.readerSepiaEnabled)
        ? themeReaderColors
        : DocIntelReaderColors.resolve(
            brightness: Theme.of(context).brightness,
            palette: appSettings.accentPalette,
            readerSepia: appSettings.readerSepiaEnabled,
            highContrast: appSettings.highContrastEnabled,
          );
    final bool isCompact = sizeClass == WindowSizeClass.compact;

    final Map<ShortcutActivator, VoidCallback> shortcuts =
        <ShortcutActivator, VoidCallback>{
      const SingleActivator(LogicalKeyboardKey.arrowLeft): controller.previousPage,
      const SingleActivator(LogicalKeyboardKey.pageUp): controller.previousPage,
      const SingleActivator(LogicalKeyboardKey.arrowRight): controller.nextPage,
      const SingleActivator(LogicalKeyboardKey.pageDown): controller.nextPage,
      const SingleActivator(LogicalKeyboardKey.equal, control: true): () =>
          _stepZoom(0.25),
      const SingleActivator(LogicalKeyboardKey.equal, meta: true): () =>
          _stepZoom(0.25),
      const SingleActivator(LogicalKeyboardKey.minus, control: true): () =>
          _stepZoom(-0.25),
      const SingleActivator(LogicalKeyboardKey.minus, meta: true): () =>
          _stepZoom(-0.25),
      const SingleActivator(LogicalKeyboardKey.digit0, control: true):
          _applyFitPage,
      const SingleActivator(LogicalKeyboardKey.digit0, meta: true):
          _applyFitPage,
      const SingleActivator(LogicalKeyboardKey.keyI, control: true):
          controller.toggleInspector,
      const SingleActivator(LogicalKeyboardKey.keyI, meta: true):
          controller.toggleInspector,
      const SingleActivator(LogicalKeyboardKey.keyB, control: true):
          controller.toggleOutline,
      const SingleActivator(LogicalKeyboardKey.keyB, meta: true):
          controller.toggleOutline,
      const SingleActivator(LogicalKeyboardKey.keyT, control: true):
          controller.toggleThumbnails,
      const SingleActivator(LogicalKeyboardKey.keyT, meta: true):
          controller.toggleThumbnails,
      const SingleActivator(LogicalKeyboardKey.keyF, control: true):
          _openDocSearch,
      const SingleActivator(LogicalKeyboardKey.keyF, meta: true):
          _openDocSearch,
      const SingleActivator(LogicalKeyboardKey.keyG, control: true): () =>
          _startPageJump(viewState),
      const SingleActivator(LogicalKeyboardKey.keyG, meta: true): () =>
          _startPageJump(viewState),
      const SingleActivator(LogicalKeyboardKey.escape): () {
        if (_isEditingPageJump) {
          setState(() => _isEditingPageJump = false);
          _viewerFocusNode.requestFocus();
          return;
        }
        if (viewState.showSearchBar) {
          controller.closeDocSearchBar();
          _viewerFocusNode.requestFocus();
          return;
        }
        controller.setAnnotationTool(ViewerAnnotationTool.pan);
      },
    };

    return CallbackShortcuts(
      bindings: shortcuts,
      child: Focus(
        focusNode: _viewerFocusNode,
        autofocus: true,
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: <Widget>[
            Material(
              color: colors.surfaceContainerLow,
              child: Padding(
                padding: const EdgeInsets.symmetric(
                  horizontal: AppTokens.spaceSm,
                  vertical: AppTokens.spaceXs,
                ),
                child: Builder(
                  builder: (BuildContext context) {
                    final Widget backAndTitle = Row(
                      children: <Widget>[
                        IconButton(
                          key: const Key('viewer-back-button'),
                          tooltip: 'Back to Library',
                          onPressed: () {
                            if (context.canPop()) {
                              context.pop();
                            } else {
                              context.go('/library');
                            }
                          },
                          icon: const Icon(Icons.arrow_back),
                        ),
                        const SizedBox(width: AppTokens.spaceXs),
                        Expanded(
                          child: Column(
                            crossAxisAlignment: CrossAxisAlignment.start,
                            children: <Widget>[
                              Text(
                                viewState.displayName,
                                style: text.titleSmall,
                                overflow: TextOverflow.ellipsis,
                              ),
                              if (viewState.document?.metadata.title != null &&
                                  viewState.document!.metadata.title!.isNotEmpty)
                                Text(
                                  viewState.document!.metadata.title!,
                                  style: text.labelSmall?.copyWith(
                                    color: colors.onSurfaceVariant,
                                  ),
                                  overflow: TextOverflow.ellipsis,
                                ),
                            ],
                          ),
                        ),
                      ],
                    );

                    final bool enabledDocOrImg =
                        viewState.document != null || viewState.isImageDocument;
                    final bool canRunOcr = enabledDocOrImg &&
                        !viewState.isRunningOcr &&
                        !viewState.isSavingAnnotation;

                    void handleMoreAction(String action) {
                      switch (action) {
                        case 'find':
                          if (viewState.showSearchBar) {
                            controller.closeDocSearchBar();
                          } else {
                            _openDocSearch();
                          }
                        case 'thumbnails':
                          controller.toggleThumbnails();
                        case 'annotations':
                          controller.toggleAnnotationsPanel();
                        case 'outline':
                          controller.toggleOutline();
                        case 'inspector':
                          if (viewState.document != null) {
                            controller.toggleInspector();
                          }
                        case 'reconstruct':
                          if (viewState.document != null &&
                              !viewState.isImageDocument) {
                            _toggleReconstructPanel(viewState);
                          }
                        case 'local_ai':
                          if (enabledDocOrImg) {
                            _toggleLocalAiPanel(viewState);
                          }
                        case 'rot_l':
                          controller.rotateCurrentPage(-90);
                        case 'rot_r':
                          controller.rotateCurrentPage(90);
                        case 'move_up':
                          controller.moveCurrentPage(-1);
                        case 'move_down':
                          controller.moveCurrentPage(1);
                        case 'delete':
                          controller.deleteCurrentPage();
                        case 'extract':
                          _promptAndExtractPages(viewState);
                        case 'meta':
                          _promptAndEditMetadata(viewState);
                        case 'sepia':
                          ref
                              .read(appSettingsProvider.notifier)
                              .toggleReaderSepia();
                        case 'studio':
                          final String? targetPath = viewState.filePath;
                          if (targetPath == null) {
                            return;
                          }
                          if (viewState.isImageDocument) {
                            final File ioFile = File(targetPath);
                            ref
                                .read(batchRestorationProvider.notifier)
                                .addFiles(
                              <SelectedDocumentFile>[
                                SelectedDocumentFile(
                                  name: viewState.displayName,
                                  path: targetPath,
                                  sizeBytes: ioFile.existsSync()
                                      ? ioFile.lengthSync()
                                      : 0,
                                ),
                              ],
                            );
                          } else {
                            ref
                                .read(batchRestorationProvider.notifier)
                                .loadPdfSource(
                                  path: targetPath,
                                  title: viewState.displayName,
                                  pageCount: viewState.pageCount > 0
                                      ? viewState.pageCount
                                      : 1,
                                  initialPageIndex:
                                      viewState.currentPageIndex,
                                  docId: viewState.workspaceDocId,
                                );
                          }
                          context.go('/batch');
                      }
                    }

                    final Widget navigationCluster = _ToolbarCluster(
                      key: const Key('viewer-toolbar-cluster-navigation'),
                      tooltip: 'Navigation (Page X / Y)',
                      compact: isCompact,
                      children: <Widget>[
                        IconButton(
                          key: const Key('viewer-prev-page-button'),
                          tooltip: 'Previous page',
                          onPressed: viewState.currentPageIndex > 0
                              ? controller.previousPage
                              : null,
                          icon: const Icon(Icons.chevron_left),
                        ),
                        if (_isEditingPageJump)
                          Row(
                            mainAxisSize: MainAxisSize.min,
                            children: <Widget>[
                              SizedBox(
                                width: 52,
                                child: TextField(
                                  key: const Key('viewer-page-jump-input'),
                                  controller: _pageJumpCtrl,
                                  focusNode: _pageJumpFocusNode,
                                  keyboardType: TextInputType.number,
                                  textAlign: TextAlign.center,
                                  style: text.labelLarge,
                                  decoration: const InputDecoration(
                                    isDense: true,
                                    contentPadding: EdgeInsets.symmetric(
                                      horizontal: 6,
                                      vertical: 6,
                                    ),
                                    border: OutlineInputBorder(),
                                  ),
                                  onSubmitted: (_) => _commitPageJump(),
                                ),
                              ),
                              Padding(
                                padding:
                                    const EdgeInsets.symmetric(horizontal: 6),
                                child: Text(
                                  '/ ${viewState.pageCount}',
                                  style: text.labelLarge,
                                ),
                              ),
                            ],
                          )
                        else
                          Tooltip(
                            message: 'Jump to page (Ctrl/Cmd+G)',
                            child: TextButton(
                              key: const Key('viewer-page-indicator'),
                              onPressed: viewState.pageCount > 0
                                  ? () => _startPageJump(viewState)
                                  : null,
                              style: TextButton.styleFrom(
                                minimumSize: const Size(48, 48),
                                padding:
                                    const EdgeInsets.symmetric(horizontal: 4),
                              ),
                              child: Text(
                                viewState.pageCount > 0
                                    ? 'Page ${viewState.currentPageIndex + 1} / ${viewState.pageCount}'
                                    : 'Page —',
                                style: text.labelLarge?.copyWith(
                                  fontFeatures: const <FontFeature>[
                                    FontFeature.tabularFigures(),
                                  ],
                                ),
                              ),
                            ),
                          ),
                        IconButton(
                          key: const Key('viewer-next-page-button'),
                          tooltip: 'Next page',
                          onPressed: viewState.currentPageIndex + 1 <
                                  viewState.pageCount
                              ? controller.nextPage
                              : null,
                          icon: const Icon(Icons.chevron_right),
                        ),
                      ],
                    );

                    final Widget zoomCluster = _ToolbarCluster(
                      key: const Key('viewer-toolbar-cluster-zoom'),
                      tooltip: 'Zoom & Fit',
                      compact: isCompact,
                      children: <Widget>[
                        IconButton(
                          key: const Key('viewer-zoom-out-button'),
                          tooltip: 'Zoom out',
                          onPressed:
                              viewState.zoom > DocumentViewerController.minZoom
                                  ? () => _stepZoom(-0.25)
                                  : null,
                          icon: const Icon(Icons.zoom_out),
                        ),
                        Tooltip(
                          message: 'Reset zoom to 100%',
                          child: ActionChip(
                            key: const Key('viewer-zoom-reset-button'),
                            labelPadding:
                                const EdgeInsets.symmetric(horizontal: 2),
                            padding: const EdgeInsets.symmetric(horizontal: 4),
                            label: Text(
                              '${(viewState.zoom * 100).round()}%',
                              style: const TextStyle(
                                fontFeatures: <FontFeature>[
                                  FontFeature.tabularFigures(),
                                ],
                              ),
                            ),
                            onPressed: _applyFitPage,
                          ),
                        ),
                        IconButton(
                          key: const Key('viewer-zoom-in-button'),
                          tooltip: 'Zoom in',
                          onPressed:
                              viewState.zoom < DocumentViewerController.maxZoom
                                  ? () => _stepZoom(0.25)
                                  : null,
                          icon: const Icon(Icons.zoom_in),
                        ),
                        IconButton(
                          key: const Key('viewer-fit-width-button'),
                          tooltip: 'Fit width',
                          isSelected:
                              viewState.fitMode == ViewerFitMode.fitWidth,
                          onPressed:
                              viewState.pageCount > 0 ? _applyFitWidth : null,
                          icon: const Icon(Icons.fit_screen_outlined),
                        ),
                        IconButton(
                          key: const Key('viewer-fit-page-button'),
                          tooltip: 'Fit whole page',
                          isSelected:
                              viewState.fitMode == ViewerFitMode.fitPage,
                          onPressed:
                              viewState.pageCount > 0 ? _applyFitPage : null,
                          icon: const Icon(Icons.crop_free_outlined),
                        ),
                      ],
                    );

                    final Widget actionsCluster = _ToolbarCluster(
                      key: const Key('viewer-toolbar-cluster-actions'),
                      tooltip: 'Primary Actions (OCR, Export, More)',
                      compact: isCompact,
                      children: <Widget>[
                        PopupMenuButton<String>(
                          key: const Key('viewer-ocr-menu-button'),
                          tooltip: 'Local OCR & Searchable PDF',
                          enabled: canRunOcr,
                          onSelected: (String action) {
                            switch (action) {
                              case 'page':
                                _runOcrCurrentPage();
                              case 'selected':
                                _promptAndOcrSelectedPages(viewState);
                              case 'all':
                                _runOcrFullDocument();
                              case 'searchable':
                                _promptAndExportSearchablePdf(viewState);
                              case 'searchable_scan':
                                _promptAndExportSearchablePdf(
                                  viewState,
                                  preserveOriginalScan: true,
                                );
                              case 'text':
                                _showExtractedTextDialog(viewState);
                            }
                          },
                          itemBuilder: (BuildContext context) =>
                              <PopupMenuEntry<String>>[
                            const PopupMenuItem<String>(
                              key: Key('viewer-ocr-page-menuitem'),
                              value: 'page',
                              child: ListTile(
                                dense: true,
                                contentPadding: EdgeInsets.zero,
                                leading: Icon(Icons.document_scanner_outlined),
                                title: Text('OCR Current Page'),
                              ),
                            ),
                            if (!viewState.isImageDocument &&
                                viewState.document != null)
                              const PopupMenuItem<String>(
                                key: Key('viewer-ocr-selected-menuitem'),
                                value: 'selected',
                                child: ListTile(
                                  dense: true,
                                  contentPadding: EdgeInsets.zero,
                                  leading: Icon(Icons.filter_none_outlined),
                                  title: Text('OCR Selected Pages...'),
                                ),
                              ),
                            if (!viewState.isImageDocument &&
                                viewState.workspaceDocId != null)
                              const PopupMenuItem<String>(
                                key: Key('viewer-ocr-all-menuitem'),
                                value: 'all',
                                child: ListTile(
                                  dense: true,
                                  contentPadding: EdgeInsets.zero,
                                  leading: Icon(Icons.auto_stories_outlined),
                                  title: Text('OCR Full Document (FTS5)'),
                                ),
                              ),
                            if (enabledDocOrImg)
                              const PopupMenuItem<String>(
                                key: Key('viewer-export-searchable-menuitem'),
                                value: 'searchable',
                                child: ListTile(
                                  dense: true,
                                  contentPadding: EdgeInsets.zero,
                                  leading: Icon(Icons.picture_as_pdf_outlined),
                                  title: Text('Export Clean Digital PDF'),
                                ),
                              ),
                            if (enabledDocOrImg)
                              const PopupMenuItem<String>(
                                key: Key('viewer-export-preserve-scan-menuitem'),
                                value: 'searchable_scan',
                                child: ListTile(
                                  dense: true,
                                  contentPadding: EdgeInsets.zero,
                                  leading: Icon(Icons.layers_outlined),
                                  title: Text(
                                    'Export Searchable PDF (Preserve Original Scan)',
                                  ),
                                ),
                              ),
                            const PopupMenuItem<String>(
                              key: Key('viewer-view-extracted-text-menuitem'),
                              value: 'text',
                              child: ListTile(
                                dense: true,
                                contentPadding: EdgeInsets.zero,
                                leading: Icon(Icons.text_snippet_outlined),
                                title: Text('View Extracted Text'),
                              ),
                            ),
                          ],
                          child: ConstrainedBox(
                            constraints: const BoxConstraints(
                              minWidth: 48,
                              minHeight: 48,
                            ),
                            child: Padding(
                              padding: const EdgeInsets.symmetric(
                                horizontal: 6,
                              ),
                              child: Row(
                                mainAxisSize: MainAxisSize.min,
                                children: <Widget>[
                                  Icon(
                                    Icons.document_scanner_outlined,
                                    size: 18,
                                    color: canRunOcr
                                        ? colors.primary
                                        : colors.onSurface.withValues(
                                            alpha: 0.38,
                                          ),
                                  ),
                                  const SizedBox(width: 4),
                                  Text(
                                    'OCR',
                                    style: text.labelLarge?.copyWith(
                                      color: canRunOcr
                                          ? colors.onSurface
                                          : colors.onSurface.withValues(
                                              alpha: 0.38,
                                            ),
                                    ),
                                  ),
                                ],
                              ),
                            ),
                          ),
                        ),
                        Tooltip(
                          message: 'Export document',
                          child: TextButton(
                            key: const Key('viewer-export-button'),
                            style: TextButton.styleFrom(
                              minimumSize: const Size(48, 48),
                              padding: const EdgeInsets.symmetric(
                                horizontal: 6,
                              ),
                            ),
                            onPressed: viewState.document != null &&
                                    !viewState.isSavingAnnotation
                                ? () => _promptAndExport(viewState)
                                : null,
                            child: const Row(
                              mainAxisSize: MainAxisSize.min,
                              children: <Widget>[
                                Icon(Icons.file_download_outlined, size: 18),
                                SizedBox(width: 4),
                                Text('Export'),
                              ],
                            ),
                          ),
                        ),
                        PopupMenuButton<String>(
                          key: const Key('viewer-more-actions-menu-button'),
                          tooltip: 'More panels & page tools',
                          onSelected: handleMoreAction,
                          itemBuilder: (BuildContext context) =>
                              <PopupMenuEntry<String>>[
                            PopupMenuItem<String>(
                              key: const Key('viewer-more-find-menuitem'),
                              value: 'find',
                              enabled: viewState.filePath != null,
                              child: const ListTile(
                                dense: true,
                                contentPadding: EdgeInsets.zero,
                                leading: Icon(Icons.search_outlined),
                                title: Text('Find in Document (Ctrl/Cmd+F)'),
                              ),
                            ),
                            const PopupMenuItem<String>(
                              key: Key('viewer-more-thumbnails-menuitem'),
                              value: 'thumbnails',
                              child: ListTile(
                                dense: true,
                                contentPadding: EdgeInsets.zero,
                                leading: Icon(Icons.view_sidebar_outlined),
                                title: Text('Toggle Thumbnails'),
                              ),
                            ),
                            const PopupMenuItem<String>(
                              key: Key('viewer-more-annotations-menuitem'),
                              value: 'annotations',
                              child: ListTile(
                                dense: true,
                                contentPadding: EdgeInsets.zero,
                                leading: Icon(Icons.edit_note_outlined),
                                title: Text('Annotations'),
                              ),
                            ),
                            const PopupMenuItem<String>(
                              key: Key('viewer-more-outline-menuitem'),
                              value: 'outline',
                              child: ListTile(
                                dense: true,
                                contentPadding: EdgeInsets.zero,
                                leading: Icon(Icons.account_tree_outlined),
                                title: Text('Outline & Metadata'),
                              ),
                            ),
                            PopupMenuItem<String>(
                              key: const Key('viewer-more-inspector-menuitem'),
                              value: 'inspector',
                              enabled: viewState.document != null,
                              child: const ListTile(
                                dense: true,
                                contentPadding: EdgeInsets.zero,
                                leading: Icon(Icons.troubleshoot_outlined),
                                title: Text('Processing Inspector'),
                              ),
                            ),
                            PopupMenuItem<String>(
                              key: const Key(
                                'viewer-more-reconstruct-menuitem',
                              ),
                              value: 'reconstruct',
                              enabled: viewState.document != null &&
                                  !viewState.isImageDocument,
                              child: const ListTile(
                                dense: true,
                                contentPadding: EdgeInsets.zero,
                                leading: Icon(Icons.difference_outlined),
                                title: Text('Reconstruct & Diff'),
                              ),
                            ),
                            PopupMenuItem<String>(
                              key: const Key('viewer-more-local-ai-menuitem'),
                              value: 'local_ai',
                              enabled: enabledDocOrImg,
                              child: const ListTile(
                                dense: true,
                                contentPadding: EdgeInsets.zero,
                                leading: Icon(Icons.auto_awesome_outlined),
                                title: Text('Local AI Summary & Translate'),
                              ),
                            ),
                            if (viewState.document != null &&
                                !viewState.isSavingAnnotation) ...<
                                PopupMenuEntry<String>>[
                              const PopupMenuDivider(),
                              const PopupMenuItem<String>(
                                value: 'rot_l',
                                child: ListTile(
                                  dense: true,
                                  contentPadding: EdgeInsets.zero,
                                  leading: Icon(Icons.rotate_left),
                                  title: Text('Rotate 90° CCW'),
                                ),
                              ),
                              const PopupMenuItem<String>(
                                value: 'rot_r',
                                child: ListTile(
                                  dense: true,
                                  contentPadding: EdgeInsets.zero,
                                  leading: Icon(Icons.rotate_right),
                                  title: Text('Rotate 90° CW'),
                                ),
                              ),
                              PopupMenuItem<String>(
                                value: 'move_up',
                                enabled: viewState.currentPageIndex > 0,
                                child: const ListTile(
                                  dense: true,
                                  contentPadding: EdgeInsets.zero,
                                  leading: Icon(Icons.arrow_upward),
                                  title: Text('Move Page Earlier'),
                                ),
                              ),
                              PopupMenuItem<String>(
                                value: 'move_down',
                                enabled: viewState.currentPageIndex + 1 <
                                    viewState.pageCount,
                                child: const ListTile(
                                  dense: true,
                                  contentPadding: EdgeInsets.zero,
                                  leading: Icon(Icons.arrow_downward),
                                  title: Text('Move Page Later'),
                                ),
                              ),
                              const PopupMenuItem<String>(
                                value: 'extract',
                                child: ListTile(
                                  dense: true,
                                  contentPadding: EdgeInsets.zero,
                                  leading: Icon(Icons.content_cut_outlined),
                                  title: Text('Extract Page Range...'),
                                ),
                              ),
                              const PopupMenuItem<String>(
                                value: 'meta',
                                child: ListTile(
                                  dense: true,
                                  contentPadding: EdgeInsets.zero,
                                  leading: Icon(Icons.info_outline),
                                  title: Text('Edit PDF Metadata...'),
                                ),
                              ),
                              PopupMenuItem<String>(
                                value: 'delete',
                                enabled: viewState.pageCount > 1,
                                child: const ListTile(
                                  dense: true,
                                  contentPadding: EdgeInsets.zero,
                                  leading: Icon(Icons.delete_sweep_outlined),
                                  title: Text('Delete Current Page'),
                                ),
                              ),
                            ],
                            const PopupMenuDivider(),
                            PopupMenuItem<String>(
                              key: const Key('viewer-more-sepia-menuitem'),
                              value: 'sepia',
                              child: ListTile(
                                dense: true,
                                contentPadding: EdgeInsets.zero,
                                leading: Icon(
                                  readerColors.readerSepiaActive
                                      ? Icons.menu_book
                                      : Icons.menu_book_outlined,
                                ),
                                title: Text(
                                  readerColors.readerSepiaActive
                                      ? 'Disable Warm Paper Sepia'
                                      : 'Enable Warm Paper Sepia',
                                ),
                              ),
                            ),
                            if (viewState.filePath != null)
                              PopupMenuItem<String>(
                                key: const Key('viewer-more-studio-menuitem'),
                                value: 'studio',
                                child: ListTile(
                                  dense: true,
                                  contentPadding: EdgeInsets.zero,
                                  leading:
                                      const Icon(Icons.auto_fix_high_outlined),
                                  title: Text(
                                    viewState.isImageDocument
                                        ? 'Open Image in Restoration Studio'
                                        : 'Open Page in Restoration Studio',
                                  ),
                                ),
                              ),
                          ],
                          child: ConstrainedBox(
                            constraints: const BoxConstraints(
                              minWidth: 48,
                              minHeight: 48,
                            ),
                            child: Padding(
                              padding: const EdgeInsets.symmetric(
                                horizontal: 6,
                              ),
                              child: Row(
                                mainAxisSize: MainAxisSize.min,
                                children: <Widget>[
                                  Text(
                                    'More',
                                    style: text.labelLarge,
                                  ),
                                  const Icon(Icons.arrow_drop_down, size: 18),
                                ],
                              ),
                            ),
                          ),
                        ),
                        const SizedBox(
                          height: 24,
                          child: VerticalDivider(width: 6),
                        ),
                        IconButton(
                          key: const Key('viewer-toggle-find-button'),
                          tooltip: 'Find in document (Ctrl/Cmd+F)',
                          isSelected: viewState.showSearchBar,
                          onPressed: viewState.filePath != null
                              ? () {
                                  if (viewState.showSearchBar) {
                                    controller.closeDocSearchBar();
                                  } else {
                                    _openDocSearch();
                                  }
                                }
                              : null,
                          icon: const Icon(Icons.search_outlined),
                        ),
                        IconButton(
                          key: const Key('viewer-toggle-annotations-button'),
                          tooltip: 'Annotations',
                          isSelected: viewState.showAnnotationsPanel,
                          onPressed: controller.toggleAnnotationsPanel,
                          icon: const Icon(Icons.edit_note_outlined),
                        ),
                        IconButton(
                          key: const Key('viewer-toggle-outline-button'),
                          tooltip: 'Toggle outline & metadata',
                          isSelected: viewState.showOutline,
                          onPressed: controller.toggleOutline,
                          icon: const Icon(Icons.account_tree_outlined),
                        ),
                        IconButton(
                          key: const Key('viewer-toggle-inspector-button'),
                          tooltip: 'Processing inspector & confidence overlays',
                          isSelected: viewState.showInspector,
                          onPressed: viewState.document != null
                              ? controller.toggleInspector
                              : null,
                          icon: const Icon(Icons.troubleshoot_outlined),
                        ),
                        IconButton(
                          key: const Key('viewer-toggle-reconstruct-button'),
                          tooltip: 'Reconstruct & diff (.docx, PDF, Markdown)',
                          isSelected: viewState.showReconstructPanel,
                          onPressed: viewState.document != null &&
                                  !viewState.isImageDocument
                              ? () => _toggleReconstructPanel(viewState)
                              : null,
                          icon: const Icon(Icons.difference_outlined),
                        ),
                        IconButton(
                          key: const Key('viewer-toggle-local-ai-button'),
                          tooltip: 'Local AI summary, KV, translation & split',
                          isSelected: viewState.showLocalAiPanel,
                          onPressed: enabledDocOrImg
                              ? () => _toggleLocalAiPanel(viewState)
                              : null,
                          icon: const Icon(Icons.auto_awesome_outlined),
                        ),
                        PopupMenuButton<String>(
                          key: const Key('viewer-page-tools-menu-button'),
                          tooltip: 'Page operations & metadata',
                          enabled: viewState.document != null &&
                              !viewState.isSavingAnnotation,
                          icon: const Icon(Icons.tune_outlined),
                          onSelected: handleMoreAction,
                          itemBuilder: (BuildContext context) =>
                              <PopupMenuEntry<String>>[
                            const PopupMenuItem<String>(
                              key: Key('viewer-rotate-left-button'),
                              value: 'rot_l',
                              child: ListTile(
                                dense: true,
                                contentPadding: EdgeInsets.zero,
                                leading: Icon(Icons.rotate_left),
                                title: Text('Rotate 90° CCW'),
                              ),
                            ),
                            const PopupMenuItem<String>(
                              key: Key('viewer-rotate-right-button'),
                              value: 'rot_r',
                              child: ListTile(
                                dense: true,
                                contentPadding: EdgeInsets.zero,
                                leading: Icon(Icons.rotate_right),
                                title: Text('Rotate 90° CW'),
                              ),
                            ),
                            PopupMenuItem<String>(
                              key: const Key('viewer-move-page-up-button'),
                              value: 'move_up',
                              enabled: viewState.currentPageIndex > 0,
                              child: const ListTile(
                                dense: true,
                                contentPadding: EdgeInsets.zero,
                                leading: Icon(Icons.arrow_upward),
                                title: Text('Move Page Earlier'),
                              ),
                            ),
                            PopupMenuItem<String>(
                              key: const Key('viewer-move-page-down-button'),
                              value: 'move_down',
                              enabled: viewState.currentPageIndex + 1 <
                                  viewState.pageCount,
                              child: const ListTile(
                                dense: true,
                                contentPadding: EdgeInsets.zero,
                                leading: Icon(Icons.arrow_downward),
                                title: Text('Move Page Later'),
                              ),
                            ),
                            const PopupMenuDivider(),
                            const PopupMenuItem<String>(
                              key: Key('viewer-extract-pages-button'),
                              value: 'extract',
                              child: ListTile(
                                dense: true,
                                contentPadding: EdgeInsets.zero,
                                leading: Icon(Icons.content_cut_outlined),
                                title: Text('Extract Page Range...'),
                              ),
                            ),
                            const PopupMenuItem<String>(
                              key: Key('viewer-edit-metadata-button'),
                              value: 'meta',
                              child: ListTile(
                                dense: true,
                                contentPadding: EdgeInsets.zero,
                                leading: Icon(Icons.info_outline),
                                title: Text('Edit PDF Metadata...'),
                              ),
                            ),
                            PopupMenuItem<String>(
                              key: const Key('viewer-delete-page-button'),
                              value: 'delete',
                              enabled: viewState.pageCount > 1,
                              child: const ListTile(
                                dense: true,
                                contentPadding: EdgeInsets.zero,
                                leading: Icon(Icons.delete_sweep_outlined),
                                title: Text('Delete Current Page'),
                              ),
                            ),
                          ],
                        ),
                        IconButton(
                          key: const Key('viewer-reader-sepia-toggle'),
                          tooltip: readerColors.readerSepiaActive
                              ? 'Disable Warm Paper Sepia reader mode'
                              : 'Enable Warm Paper Sepia reader mode',
                          isSelected: readerColors.readerSepiaActive,
                          style: readerColors.readerSepiaActive
                              ? IconButton.styleFrom(
                                  backgroundColor: colors.primaryContainer,
                                  foregroundColor: colors.onPrimaryContainer,
                                )
                              : null,
                          onPressed: () {
                            ref
                                .read(appSettingsProvider.notifier)
                                .toggleReaderSepia();
                          },
                          icon: Icon(
                            readerColors.readerSepiaActive
                                ? Icons.menu_book
                                : Icons.menu_book_outlined,
                          ),
                        ),
                        if (viewState.filePath != null)
                          IconButton(
                            key: const Key('viewer-queue-image-batch-button'),
                            tooltip: viewState.isImageDocument
                                ? 'Open Image in Scan Restoration Studio'
                                : 'Open PDF Page in Scan Restoration Studio',
                            onPressed: () => handleMoreAction('studio'),
                            icon: const Icon(Icons.auto_fix_high_outlined),
                          ),
                      ],
                    );

                    final List<Widget> toolbarClusters = <Widget>[
                      navigationCluster,
                      const SizedBox(width: 4),
                      zoomCluster,
                      const SizedBox(width: 4),
                      actionsCluster,
                    ];

                    if (isCompact) {
                      return Column(
                        crossAxisAlignment: CrossAxisAlignment.stretch,
                        children: <Widget>[
                          backAndTitle,
                          const SizedBox(height: AppTokens.spaceXs),
                          Wrap(
                            spacing: AppTokens.spaceXs,
                            runSpacing: AppTokens.spaceXs,
                            crossAxisAlignment: WrapCrossAlignment.center,
                            children: <Widget>[
                              navigationCluster,
                              zoomCluster,
                              actionsCluster,
                            ],
                          ),
                        ],
                      );
                    }

                    return Row(
                      crossAxisAlignment: CrossAxisAlignment.center,
                      children: <Widget>[
                        ConstrainedBox(
                          constraints: const BoxConstraints(maxWidth: 120),
                          child: backAndTitle,
                        ),
                        const SizedBox(width: 4),
                        Expanded(
                          child: Align(
                            alignment: Alignment.centerRight,
                            child: SingleChildScrollView(
                              key: const Key('viewer-toolbar-single-row'),
                              scrollDirection: Axis.horizontal,
                              child: Row(
                                mainAxisSize: MainAxisSize.min,
                                crossAxisAlignment: CrossAxisAlignment.center,
                                children: toolbarClusters,
                              ),
                            ),
                          ),
                        ),
                      ],
                    );
                  },
                ),
              ),
            ),
            if (viewState.showSearchBar)
              Material(
                key: const Key('viewer-find-bar'),
                color: colors.surfaceContainer,
                child: Padding(
                  padding: const EdgeInsets.symmetric(
                    horizontal: AppTokens.spaceMd,
                    vertical: AppTokens.spaceXs,
                  ),
                  child: Row(
                    children: <Widget>[
                      Expanded(
                        child: ConstrainedBox(
                          constraints: const BoxConstraints(maxWidth: 340),
                          child: TextField(
                            key: const Key('viewer-find-input'),
                            controller: _findCtrl,
                            focusNode: _findFocusNode,
                            decoration: const InputDecoration(
                              isDense: true,
                              hintText: 'Find text in open document...',
                              prefixIcon: Icon(Icons.search, size: 18),
                              border: OutlineInputBorder(),
                            ),
                            onSubmitted: controller.searchInDocument,
                          ),
                        ),
                      ),
                      const SizedBox(width: AppTokens.spaceXs),
                      FilledButton.tonal(
                        key: const Key('viewer-find-submit-button'),
                        onPressed: viewState.isSearchingDoc
                            ? null
                            : () => controller.searchInDocument(_findCtrl.text),
                        child: const Text('Find'),
                      ),
                      const SizedBox(width: AppTokens.spaceSm),
                      Flexible(
                        child: Text(
                          viewState.docSearchHits.isNotEmpty
                              ? '${viewState.activeSearchHitIndex + 1} / ${viewState.docSearchHits.length} page(s)'
                              : (viewState.docSearchStatusMessage ?? ''),
                          key: const Key('viewer-find-count'),
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          style: text.labelMedium,
                        ),
                      ),
                      IconButton(
                        key: const Key('viewer-find-prev-button'),
                        tooltip: 'Previous matching page',
                        onPressed: viewState.docSearchHits.isNotEmpty
                            ? controller.previousSearchHit
                            : null,
                        icon: const Icon(Icons.keyboard_arrow_up),
                      ),
                      IconButton(
                        key: const Key('viewer-find-next-button'),
                        tooltip: 'Next matching page',
                        onPressed: viewState.docSearchHits.isNotEmpty
                            ? controller.nextSearchHit
                            : null,
                        icon: const Icon(Icons.keyboard_arrow_down),
                      ),
                      IconButton(
                        key: const Key('viewer-find-close-button'),
                        tooltip: 'Close Find bar (Esc)',
                        onPressed: () {
                          controller.closeDocSearchBar();
                          _viewerFocusNode.requestFocus();
                        },
                        icon: const Icon(Icons.close),
                      ),
                    ],
                  ),
                ),
              ),
            const Divider(height: 1),
            if (viewState.hasActiveProgressBanner)
              _ViewerProgressBanner(
                viewState: viewState,
                onCancel: () => unawaited(controller.cancelActiveJob()),
              )
            else if (viewState.isLoading ||
                viewState.isRenderingPage ||
                viewState.isSavingAnnotation ||
                viewState.isInspectingPage ||
                viewState.isRunningOcr ||
                viewState.isReconstructing ||
                viewState.isAnalyzingLocalAi ||
                viewState.isSearchingDoc)
              const LinearProgressIndicator(minHeight: 2),
            Expanded(
              child: viewState.errorMessage != null
                  ? Center(
                      child: Padding(
                        padding: const EdgeInsets.all(AppTokens.spaceLg),
                        child: Text(
                          viewState.errorMessage!,
                          style: text.bodyMedium?.copyWith(color: colors.error),
                        ),
                      ),
                    )
                  : Row(
                      children: <Widget>[
                        if (!isCompact &&
                            viewState.showThumbnails &&
                            viewState.pageCount > 0) ...<Widget>[
                          SizedBox(
                            width: 136,
                            child: _ThumbnailStrip(
                              viewState: viewState,
                              vertical: true,
                              onSelectPage: controller.goToPage,
                              onNeedThumbnail: controller.ensureThumbnail,
                            ),
                          ),
                          const VerticalDivider(width: 1),
                        ],
                        Expanded(
                          child: Container(
                            key: const Key('viewer-canvas-backdrop'),
                            color: (readerColors.readerSepiaActive ||
                                    appSettings.accentPalette ==
                                        AppAccentPalette.warmSepia)
                                ? readerColors.canvasBackdrop
                                : colors.surfaceContainerLowest,
                            child: viewState.showSplitDiffCanvas &&
                                    viewState.previewImage != null &&
                                    viewState.splitDiffAfterImage != null
                                ? _SplitDiffComparisonPane(
                                    viewState: viewState,
                                    mode: _diffComparisonMode,
                                    splitPosition: _diffSplitPosition,
                                    syncZoom: _diffSyncZoom,
                                    onModeChanged: (ComparisonViewMode m) =>
                                        setState(() => _diffComparisonMode = m),
                                    onSplitChanged: (double pos) =>
                                        setState(() => _diffSplitPosition = pos),
                                    onSyncZoomChanged: (bool sync) =>
                                        setState(() => _diffSyncZoom = sync),
                                    onHoverDiffHighlight:
                                        controller.setHoveredDiffHighlight,
                                    onSelectDiffHighlight:
                                        controller.selectDiffHighlight,
                                    onClose: () => controller
                                        .toggleSplitDiffCanvas(enabled: false),
                                  )
                                : Column(
                                    crossAxisAlignment:
                                        CrossAxisAlignment.stretch,
                                    children: <Widget>[
                                      if ((viewState.document != null ||
                                              viewState.isImageDocument) &&
                                          (viewState.previewImage != null ||
                                              viewState
                                                  .hasActiveCleanDigitalPage ||
                                              viewState
                                                  .hasActiveEnhancedScanPage))
                                        Container(
                                          key: const Key(
                                            'viewer-clean-digital-banner',
                                          ),
                                          padding: const EdgeInsets.symmetric(
                                            horizontal: AppTokens.spaceSm,
                                            vertical: 6,
                                          ),
                                          decoration: BoxDecoration(
                                            color:
                                                colors.surfaceContainerHigh,
                                            border: Border(
                                              bottom: BorderSide(
                                                color: colors.outlineVariant,
                                              ),
                                            ),
                                          ),
                                          child: Wrap(
                                            spacing: AppTokens.spaceXs,
                                            runSpacing: 6,
                                            alignment:
                                                WrapAlignment.spaceBetween,
                                            crossAxisAlignment:
                                                WrapCrossAlignment.center,
                                            children: <Widget>[
                                              ConstrainedBox(
                                                constraints:
                                                    const BoxConstraints(
                                                  maxWidth: 280,
                                                ),
                                                child: Row(
                                                  mainAxisSize: MainAxisSize.min,
                                                  children: <Widget>[
                                                    Icon(
                                                      switch (viewState
                                                          .canvasMode) {
                                                        ViewerCanvasMode
                                                              .cleanDigital =>
                                                          Icons
                                                              .auto_fix_high_outlined,
                                                        ViewerCanvasMode
                                                              .enhancedScan =>
                                                          Icons.tune_outlined,
                                                        ViewerCanvasMode
                                                              .originalScan =>
                                                          Icons.image_outlined,
                                                      },
                                                      size: 16,
                                                      color: colors.primary,
                                                    ),
                                                    const SizedBox(width: 6),
                                                    Flexible(
                                                      child: Text(
                                                        switch (viewState
                                                            .canvasMode) {
                                                          ViewerCanvasMode
                                                                .cleanDigital =>
                                                            'Clean #FFFFFF Digital View · Formatted & Aligned',
                                                          ViewerCanvasMode
                                                                .enhancedScan =>
                                                            'Enhanced #FFFFFF Scan · Deskewed Stream A (3 Tr)',
                                                          ViewerCanvasMode
                                                                .originalScan =>
                                                            'Original Raw Scan View',
                                                        },
                                                        maxLines: 1,
                                                        overflow: TextOverflow
                                                            .ellipsis,
                                                        style: text.labelMedium
                                                            ?.copyWith(
                                                          fontWeight:
                                                              FontWeight.w600,
                                                        ),
                                                      ),
                                                    ),
                                                  ],
                                                ),
                                              ),
                                              Wrap(
                                                spacing: 6,
                                                runSpacing: 4,
                                                children: <Widget>[
                                                  ChoiceChip(
                                                    key: const Key(
                                                      'viewer-canvas-mode-original',
                                                    ),
                                                    label: const Text(
                                                      'Original Scan',
                                                    ),
                                                    selected: viewState
                                                            .canvasMode ==
                                                        ViewerCanvasMode
                                                            .originalScan,
                                                    onSelected: (_) =>
                                                        _selectViewerCanvasMode(
                                                      ViewerCanvasMode
                                                          .originalScan,
                                                    ),
                                                  ),
                                                  ChoiceChip(
                                                    key: const Key(
                                                      'viewer-canvas-mode-enhanced',
                                                    ),
                                                    label: const Text(
                                                      'Enhanced Scan',
                                                    ),
                                                    selected: viewState
                                                            .canvasMode ==
                                                        ViewerCanvasMode
                                                            .enhancedScan,
                                                    onSelected: (_) =>
                                                        _selectViewerCanvasMode(
                                                      ViewerCanvasMode
                                                          .enhancedScan,
                                                    ),
                                                  ),
                                                  ChoiceChip(
                                                    key: const Key(
                                                      'viewer-canvas-mode-clean',
                                                    ),
                                                    label: const Text(
                                                      'Clean Digital',
                                                    ),
                                                    selected: viewState
                                                            .canvasMode ==
                                                        ViewerCanvasMode
                                                            .cleanDigital,
                                                    onSelected: (_) =>
                                                        _selectViewerCanvasMode(
                                                      ViewerCanvasMode
                                                          .cleanDigital,
                                                    ),
                                                  ),
                                                ],
                                              ),
                                            ],
                                          ),
                                        ),
                                      Expanded(
                                        child: Stack(
                                          fit: StackFit.expand,
                                          children: <Widget>[
                                            _PageViewportCanvas(
                                              viewState: viewState,
                                              readerColors: readerColors,
                                              transformController:
                                                  _transformController,
                                              onInteractionZoom: (double z) =>
                                                  controller.setZoom(z),
                                              onCommitRect: (
                                                FfiPdfAnnotationKind kind,
                                                double x0,
                                                double y0,
                                                double x1,
                                                double y1,
                                              ) =>
                                                  controller.addRectAnnotation(
                                                kind: kind,
                                                x0: x0,
                                                y0: y0,
                                                x1: x1,
                                                y1: y1,
                                              ),
                                              onCommitInk: (
                                                List<FfiNormalizedPoint> pts,
                                              ) =>
                                                  controller.addInkAnnotation(
                                                points: pts,
                                              ),
                                              onCommitRedaction: (
                                                double x0,
                                                double y0,
                                                double x1,
                                                double y1,
                                              ) =>
                                                  controller.stageRedactionBox(
                                                x0: x0,
                                                y0: y0,
                                                x1: x1,
                                                y1: y1,
                                              ),
                                              onTapNote: _promptAndAddNote,
                                              onSelectInspectorBlock: controller
                                                  .selectInspectorBlock,
                                              onSelectDiffHighlight:
                                                  controller.selectDiffHighlight,
                                              onHoverDiffHighlight: controller
                                                  .setHoveredDiffHighlight,
                                              onViewportMetrics: (
                                                double ratio,
                                                Size vpSize,
                                              ) {
                                                _fitWidthScaleRatio = ratio;
                                                _viewportSize = vpSize;
                                              },
                                            ),
                                            if (viewState.showDiagTransformHud)
                                              Positioned(
                                                left: AppTokens.spaceSm,
                                                top: AppTokens.spaceSm,
                                                child: _TransformDiagnosticsHud(
                                                  viewState: viewState,
                                                ),
                                              ),
                                          ],
                                        ),
                                      ),
                                    ],
                                  ),
                          ),
                        ),
                        if (viewState.activeRightTab != null) ...<Widget>[
                          const VerticalDivider(width: 1),
                          SizedBox(
                            width: isCompact
                                ? 188
                                : (viewState.showReconstructPanel ||
                                        viewState.showLocalAiPanel
                                    ? 316
                                    : 276),
                            child: Column(
                              children: <Widget>[
                                if (isCompact) ...<Widget>[
                                  _CompactDrawerTabStrip(
                                    activeTab: viewState.activeRightTab,
                                    isImageDocument: viewState.isImageDocument,
                                    onSelectTab: (ViewerInspectorTab tab) =>
                                        _selectRightDrawerTab(tab, viewState),
                                  ),
                                  const Divider(height: 1),
                                ],
                                Expanded(
                                  child: switch (viewState.activeRightTab!) {
                                    ViewerInspectorTab.annotations =>
                                      _AnnotationsPanel(
                                        viewState: viewState,
                                        onSelectTool: controller.setAnnotationTool,
                                        onSelectColor:
                                            controller.setAnnotationColor,
                                        onSelectPage: controller.goToPage,
                                        onDeleteAnnotation:
                                            controller.deleteAnnotation,
                                        onRemoveStagedRedaction:
                                            controller.removeStagedRedactionAt,
                                        onClearStagedRedactions:
                                            controller.clearStagedRedactions,
                                        onApplyRedactions: () =>
                                            _promptAndApplyRedactions(viewState),
                                      ),
                                    ViewerInspectorTab.outline =>
                                      _OutlineAndMetadataPanel(
                                        viewState: viewState,
                                        onSelectBookmark: (int pageIdx) =>
                                            controller.goToPage(pageIdx),
                                        onEditMetadata: () =>
                                            _promptAndEditMetadata(viewState),
                                        onStripMetadata:
                                            controller.stripMetadata,
                                      ),
                                    ViewerInspectorTab.inspector =>
                                      _ProcessingInspectorPanel(
                                        viewState: viewState,
                                        onRefresh:
                                            controller.refreshPageInspection,
                                        onToggleReadingOrder: controller
                                            .setShowReadingOrderOverlay,
                                        onToggleUncertainOnly:
                                            controller.setShowUncertaintyOnly,
                                        onSelectBlock:
                                            controller.selectInspectorBlock,
                                        onRunOcrPage: _runOcrCurrentPage,
                                        onRunOcrAll: _runOcrFullDocument,
                                        onRunOcrSelected: () =>
                                            _promptAndOcrSelectedPages(viewState),
                                        onViewExtractedText: () =>
                                            _showExtractedTextDialog(viewState),
                                        onCancelOcr: controller.cancelOcrJob,
                                        onExportSearchablePdf: () =>
                                            _promptAndExportSearchablePdf(
                                          viewState,
                                        ),
                                        onExportPreserveScanPdf: () =>
                                            _promptAndExportSearchablePdf(
                                          viewState,
                                          preserveOriginalScan: true,
                                        ),
                                        onToggleDiagnostic: _toggleDiagOverlay,
                                        onExportEnhancedPdf: () =>
                                            _promptAndExportEnhancedPdf(
                                          viewState,
                                        ),
                                      ),
                                    ViewerInspectorTab.reconstruct =>
                                      _ReconstructAndDiffPanel(
                                        viewState: viewState,
                                        onRefresh: _refreshReconstructionPreview,
                                        onToggleComments: controller
                                            .setReconstructIncludeComments,
                                        onToggleOflFonts: controller
                                            .setReconstructEmbedOflFonts,
                                        onJumpToPage: controller.goToPage,
                                        onSelectDiffHighlight:
                                            controller.selectDiffHighlight,
                                        onHoverDiffHighlight:
                                            controller.setHoveredDiffHighlight,
                                        onToggleSplitDiffCanvas: () =>
                                            controller.toggleSplitDiffCanvas(),
                                        onExportFormat:
                                            (FfiReconstructFormat format) =>
                                                _promptAndExportReconstructed(
                                          viewState,
                                          format,
                                        ),
                                      ),
                                    ViewerInspectorTab.localAi =>
                                      _LocalAiAndSplitPanel(
                                        viewState: viewState,
                                        onRunAnalysis: _refreshLocalAiAnalysis,
                                        onSelectSummaryCount: controller
                                            .setLocalAiSummarySentences,
                                        onSelectTranslationPair: controller
                                            .setLocalAiTranslationPair,
                                        onJumpToPage: controller.goToPage,
                                        onSplitPdf: (int pagesPerChunk) =>
                                            _promptAndSplitCurrentPdf(
                                          viewState,
                                          pagesPerChunk,
                                        ),
                                        onExportTables:
                                            (FfiReconstructFormat format) =>
                                                _promptAndExportReconstructed(
                                          viewState,
                                          format,
                                        ),
                                      ),
                                  },
                                ),
                              ],
                            ),
                          ),
                        ],
                        if (!isCompact && viewState.pageCount > 0) ...<Widget>[
                          const VerticalDivider(width: 1),
                          _ViewerRightIconRail(
                            activeTab: viewState.activeRightTab,
                            isImageDocument: viewState.isImageDocument,
                            onSelectTab: (ViewerInspectorTab tab) =>
                                _selectRightDrawerTab(tab, viewState),
                          ),
                        ],
                      ],
                    ),
            ),
            if (isCompact &&
                viewState.showThumbnails &&
                viewState.pageCount > 0) ...<Widget>[
              const Divider(height: 1),
              SizedBox(
                height: 92,
                child: _ThumbnailStrip(
                  viewState: viewState,
                  vertical: false,
                  onSelectPage: controller.goToPage,
                  onNeedThumbnail: controller.ensureThumbnail,
                ),
              ),
            ],
          ],
        ),
      ),
    );
  }
}

class _PageViewportCanvas extends StatefulWidget {
  const _PageViewportCanvas({
    required this.viewState,
    required this.readerColors,
    required this.transformController,
    required this.onInteractionZoom,
    required this.onCommitRect,
    required this.onCommitInk,
    required this.onCommitRedaction,
    required this.onTapNote,
    required this.onSelectInspectorBlock,
    required this.onSelectDiffHighlight,
    required this.onHoverDiffHighlight,
    this.onViewportMetrics,
  });

  final DocumentViewerState viewState;
  final DocIntelReaderColors readerColors;
  final TransformationController transformController;
  final ValueChanged<double> onInteractionZoom;
  final Future<void> Function(
    FfiPdfAnnotationKind kind,
    double x0,
    double y0,
    double x1,
    double y1,
  ) onCommitRect;
  final Future<void> Function(List<FfiNormalizedPoint> points) onCommitInk;
  final void Function(double x0, double y0, double x1, double y1)
      onCommitRedaction;
  final Future<void> Function(double normX, double normY) onTapNote;
  final ValueChanged<int?> onSelectInspectorBlock;
  final ValueChanged<int?> onSelectDiffHighlight;
  final ValueChanged<int?> onHoverDiffHighlight;
  final void Function(double fitWidthRatio, Size viewportSize)?
      onViewportMetrics;

  @override
  State<_PageViewportCanvas> createState() => _PageViewportCanvasState();
}

class _PageViewportCanvasState extends State<_PageViewportCanvas> {
  Offset? _dragStartNorm;
  Offset? _dragCurrentNorm;
  List<Offset> _draftInkNorm = <Offset>[];

  Offset _toNormalized(Offset local, double pageW, double pageH) {
    final double nx = (local.dx / pageW).clamp(0.0, 1.0);
    final double ny = (local.dy / pageH).clamp(0.0, 1.0);
    return Offset(nx, ny);
  }

  @override
  Widget build(BuildContext context) {
    final DocumentViewerState viewState = widget.viewState;
    final FfiPdfPageSizePt sizePt = viewState.currentPageSizePt;
    final double aspect =
        sizePt.heightPt > 0 ? sizePt.widthPt / sizePt.heightPt : 595.0 / 842.0;
    final bool drawingActive =
        viewState.activeTool != ViewerAnnotationTool.pan &&
            viewState.document != null;

    return LayoutBuilder(
      builder: (BuildContext context, BoxConstraints constraints) {
        final double maxW =
            (constraints.maxWidth - 32).clamp(80.0, double.infinity);
        final double maxH =
            (constraints.maxHeight - 32).clamp(120.0, double.infinity);
        double pageW = maxW;
        double pageH = pageW / aspect;
        if (pageH > maxH) {
          pageH = maxH;
          pageW = pageH * aspect;
        }
        if (pageW > 0) {
          widget.onViewportMetrics?.call(maxW / pageW, constraints.biggest);
        }

        final FfiPdfGridInfo? grid = viewState.activeGrid;
        final List<DecodedPdfTile> tiles = viewState.renderedTiles;
        final FfiPageProcessingInspection? activeInspection =
            viewState.showInspector &&
                    viewState.pageInspection?.pageIndex ==
                        viewState.currentPageIndex
                ? viewState.pageInspection
                : null;
        final bool pageHasFreshOcr =
            viewState.lastOcrPageResult?.pageIndex ==
                    viewState.currentPageIndex &&
                viewState.lastOcrPageResult!.fullText.trim().isNotEmpty;
        final List<FfiInspectorOverlayBlock> visibleBlocks =
            activeInspection == null ||
                    viewState.hasActiveCleanDigitalPage ||
                    (pageHasFreshOcr &&
                        activeInspection.blocks.every(
                          (FfiInspectorOverlayBlock b) =>
                              b.kind == FfiInspectorBlockKind.figure &&
                              b.textPreview.startsWith('Scanned page'),
                        ))
                ? const <FfiInspectorOverlayBlock>[]
                : activeInspection.blocks
                    .where(
                      (FfiInspectorOverlayBlock b) =>
                          !viewState.showUncertaintyOnly ||
                          b.uncertain ||
                          b.isHandwritten,
                    )
                    .toList(growable: false);

        final List<ViewerDiagnosticOverlay> activeDiagnostics =
            (viewState.hasAnyDiagOverlayEnabled &&
                    viewState.pipelineDiagnostics?.pageIndex ==
                        viewState.currentPageIndex)
                ? viewState.pipelineDiagnostics!.overlays
                    .where((ViewerDiagnosticOverlay ov) {
                    if (viewState.showDiagOcrLines && ov.isOcrLineRole) {
                      return true;
                    }
                    if (viewState.showDiagLayoutRegions &&
                        ov.isLayoutRegionRole) {
                      return true;
                    }
                    if (viewState.showDiagFigures && ov.isFigureRole) {
                      return true;
                    }
                    if (viewState.showDiagTables && ov.isTableRole) {
                      return true;
                    }
                    return false;
                  }).toList(growable: false)
                : const <ViewerDiagnosticOverlay>[];

        final Widget pageRasterLayers = Stack(
          fit: StackFit.expand,
          children: viewState.hasActiveCleanDigitalPage
              ? <Widget>[
                  const ColoredBox(color: Colors.white),
                  RawImage(
                    key: const Key('viewer-clean-digital-page-image'),
                    image: viewState.cleanDigitalPageImage,
                    fit: BoxFit.fill,
                    filterQuality: FilterQuality.high,
                  ),
                ]
              : (viewState.hasActiveEnhancedScanPage
                  ? <Widget>[
                      const ColoredBox(color: Colors.white),
                      RawImage(
                        key: const Key('viewer-enhanced-scan-page-image'),
                        image: viewState.enhancedScanPageImage,
                        fit: BoxFit.fill,
                        filterQuality: FilterQuality.high,
                      ),
                      if (viewState.enhancedScanMeta != null &&
                          viewState.enhancedScanMeta!.selectableWords.isNotEmpty)
                        Positioned.fill(
                          child: IgnorePointer(
                            ignoring: drawingActive,
                            child: SelectionArea(
                              key: const Key('viewer-enhanced-3tr-text-layer'),
                              child: Stack(
                                fit: StackFit.expand,
                                children: <Widget>[
                                  for (final FfiEnhancedWordOverlay w
                                      in viewState
                                          .enhancedScanMeta!.selectableWords)
                                    Positioned(
                                      left: w.x0.clamp(0.0, 1.0) * pageW,
                                      top: w.y0.clamp(0.0, 1.0) * pageH,
                                      width: ((w.x1 - w.x0).clamp(0.005, 1.0)) *
                                          pageW,
                                      height: ((w.y1 - w.y0).clamp(0.005, 1.0)) *
                                          pageH,
                                      child: FittedBox(
                                        fit: BoxFit.scaleDown,
                                        alignment: Alignment.centerLeft,
                                        child: Text(
                                          w.text,
                                          style: const TextStyle(
                                            color: Colors.transparent,
                                            fontSize: 14,
                                            height: 1.0,
                                          ),
                                        ),
                                      ),
                                    ),
                                ],
                              ),
                            ),
                          ),
                        ),
                    ]
                  : <Widget>[
                      if (viewState.previewImage != null)
                        RawImage(
                          image: viewState.previewImage,
                          fit: BoxFit.fill,
                          filterQuality: FilterQuality.medium,
                        ),
                      if (grid != null &&
                          grid.fullWidthPx > 0 &&
                          grid.fullHeightPx > 0)
                        for (final DecodedPdfTile tile in tiles)
                          Positioned(
                            left: tile.x / grid.fullWidthPx * pageW,
                            top: tile.y / grid.fullHeightPx * pageH,
                            width: tile.width / grid.fullWidthPx * pageW,
                            height: tile.height / grid.fullHeightPx * pageH,
                            child: RawImage(
                              image: tile.image,
                              fit: BoxFit.fill,
                              filterQuality: FilterQuality.high,
                            ),
                          ),
                    ]),
        );

        final Widget pagePaper = Container(
          key: const Key('viewer-page-paper'),
          width: pageW,
          height: pageH,
          decoration: BoxDecoration(
            color: widget.readerColors.paperBackground,
            boxShadow: <BoxShadow>[
              BoxShadow(
                color: Colors.black.withValues(alpha: 0.14),
                blurRadius: 12,
                offset: const Offset(0, 4),
              ),
            ],
          ),
          child: Stack(
            fit: StackFit.expand,
            children: <Widget>[
              if (widget.readerColors.readerSepiaActive)
                ColorFiltered(
                  key: const Key('viewer-page-paper-sepia-filter'),
                  colorFilter: const ColorFilter.matrix(
                    DocIntelReaderColors.sepiaPaperMatrix,
                  ),
                  child: pageRasterLayers,
                )
              else
                pageRasterLayers,
              for (final FfiInspectorOverlayBlock blk in visibleBlocks)
                _buildInspectorOverlayBox(
                  blk: blk,
                  pageW: pageW,
                  pageH: pageH,
                  isSelected:
                      viewState.highlightedBlockOrder == blk.readingOrder,
                  showReadingOrder: viewState.showReadingOrderOverlay,
                  ignorePointer: drawingActive,
                ),
              for (int diagIdx = 0;
                  diagIdx < activeDiagnostics.length;
                  diagIdx++)
                _buildDiagnosticOverlayBox(
                  index: diagIdx,
                  overlay: activeDiagnostics[diagIdx],
                  diagnostics: viewState.pipelineDiagnostics!,
                  mode: viewState.canvasMode,
                  pageW: pageW,
                  pageH: pageH,
                ),
              if (viewState.showReconstructPanel &&
                  viewState.reconstructReport != null)
                for (final FfiReconstructHighlightSpan span
                    in viewState.reconstructReport!.highlightedSpans)
                  if (span.pageIndex == viewState.currentPageIndex)
                    _buildDiffHighlightOverlayBox(
                      span: span,
                      pageW: pageW,
                      pageH: pageH,
                      isSelected:
                          viewState.highlightedDiffOrder == span.readingOrder ||
                              viewState.hoveredDiffOrder == span.readingOrder,
                      ignorePointer: drawingActive,
                    ),
              for (int i = 0; i < viewState.stagedRedactions.length; i++)
                if (viewState.stagedRedactions[i].pageIndex ==
                    viewState.currentPageIndex)
                  Positioned(
                    key: Key('viewer-staged-redaction-box-$i'),
                    left: viewState.stagedRedactions[i].x0 * pageW,
                    top: viewState.stagedRedactions[i].y0 * pageH,
                    width: (viewState.stagedRedactions[i].x1 -
                            viewState.stagedRedactions[i].x0) *
                        pageW,
                    height: (viewState.stagedRedactions[i].y1 -
                            viewState.stagedRedactions[i].y0) *
                        pageH,
                    child: IgnorePointer(
                      child: Container(
                        decoration: BoxDecoration(
                          color: Colors.black.withValues(alpha: 0.85),
                          border: Border.all(
                            color: const Color(0xFFDC2626),
                            width: 2.0,
                          ),
                        ),
                      ),
                    ),
                  ),
              CustomPaint(
                painter: _DraftAnnotationPainter(
                  tool: viewState.activeTool,
                  color: viewState.annotationColor,
                  dragStartNorm: _dragStartNorm,
                  dragCurrentNorm: _dragCurrentNorm,
                  draftInkNorm: _draftInkNorm,
                ),
              ),
            ],
          ),
        );

        final Widget interactivePage = drawingActive
            ? GestureDetector(
                key: const Key('viewer-annotation-gesture-layer'),
                behavior: HitTestBehavior.opaque,
                onTapUp: viewState.activeTool == ViewerAnnotationTool.note
                    ? (TapUpDetails details) {
                        final Offset norm =
                            _toNormalized(details.localPosition, pageW, pageH);
                        widget.onTapNote(norm.dx, norm.dy);
                      }
                    : null,
                onPanStart: viewState.activeTool != ViewerAnnotationTool.note
                    ? (DragStartDetails details) {
                        final Offset norm =
                            _toNormalized(details.localPosition, pageW, pageH);
                        setState(() {
                          if (viewState.activeTool == ViewerAnnotationTool.ink) {
                            _draftInkNorm = <Offset>[norm];
                          } else {
                            _dragStartNorm = norm;
                            _dragCurrentNorm = norm;
                          }
                        });
                      }
                    : null,
                onPanUpdate: viewState.activeTool != ViewerAnnotationTool.note
                    ? (DragUpdateDetails details) {
                        final Offset norm =
                            _toNormalized(details.localPosition, pageW, pageH);
                        setState(() {
                          if (viewState.activeTool == ViewerAnnotationTool.ink) {
                            _draftInkNorm = <Offset>[..._draftInkNorm, norm];
                          } else {
                            _dragCurrentNorm = norm;
                          }
                        });
                      }
                    : null,
                onPanEnd: viewState.activeTool != ViewerAnnotationTool.note
                    ? (_) async {
                        if (viewState.activeTool == ViewerAnnotationTool.ink) {
                          final List<Offset> captured =
                              List<Offset>.from(_draftInkNorm);
                          setState(() => _draftInkNorm = <Offset>[]);
                          if (captured.isNotEmpty) {
                            await widget.onCommitInk(
                              captured
                                  .map(
                                    (Offset o) =>
                                        FfiNormalizedPoint(x: o.dx, y: o.dy),
                                  )
                                  .toList(growable: false),
                            );
                          }
                        } else if (_dragStartNorm != null &&
                            _dragCurrentNorm != null) {
                          final Offset a = _dragStartNorm!;
                          final Offset b = _dragCurrentNorm!;
                          setState(() {
                            _dragStartNorm = null;
                            _dragCurrentNorm = null;
                          });
                          final double dx = (a.dx - b.dx).abs();
                          final double dy = (a.dy - b.dy).abs();
                          if (dx >= 0.015 && dy >= 0.015) {
                            if (viewState.activeTool ==
                                ViewerAnnotationTool.redact) {
                              widget.onCommitRedaction(a.dx, a.dy, b.dx, b.dy);
                            } else {
                              final FfiPdfAnnotationKind kind =
                                  viewState.activeTool ==
                                          ViewerAnnotationTool.highlight
                                      ? FfiPdfAnnotationKind.highlight
                                      : FfiPdfAnnotationKind.squareBox;
                              await widget.onCommitRect(
                                kind,
                                a.dx,
                                a.dy,
                                b.dx,
                                b.dy,
                              );
                            }
                          }
                        }
                      }
                    : null,
                child: pagePaper,
              )
            : pagePaper;

        return InteractiveViewer(
          key: const Key('viewer-interactive-canvas'),
          transformationController: widget.transformController,
          minScale: DocumentViewerController.minZoom,
          maxScale: DocumentViewerController.maxZoom,
          panEnabled: !drawingActive,
          scaleEnabled: !drawingActive,
          onInteractionEnd: (_) {
            widget.onInteractionZoom(
              widget.transformController.value.getMaxScaleOnAxis(),
            );
          },
          child: Center(
            child: Padding(
              padding: const EdgeInsets.all(AppTokens.spaceMd),
              child: interactivePage,
            ),
          ),
        );
      },
    );
  }

  Widget _buildInspectorOverlayBox({
    required FfiInspectorOverlayBlock blk,
    required double pageW,
    required double pageH,
    required bool isSelected,
    required bool showReadingOrder,
    required bool ignorePointer,
  }) {
    final double nx0 = blk.x0.clamp(0.0, 1.0);
    final double ny0 = blk.y0.clamp(0.0, 1.0);
    final double nx1 = blk.x1.clamp(nx0, 1.0);
    final double ny1 = blk.y1.clamp(ny0, 1.0);
    final Color stroke = _inspectorOverlayColor(blk);

    return Positioned(
      left: nx0 * pageW,
      top: ny0 * pageH,
      width: (nx1 - nx0) * pageW,
      height: (ny1 - ny0) * pageH,
      child: IgnorePointer(
        ignoring: ignorePointer,
        child: Semantics(
          label:
              'Block ${blk.readingOrder + 1}, ${(blk.confidence * 100).round()} percent confidence',
          child: GestureDetector(
            onTap: () => widget.onSelectInspectorBlock(blk.readingOrder),
            child: Container(
              key: Key('viewer-overlay-block-${blk.readingOrder}'),
              decoration: BoxDecoration(
                color: stroke.withValues(alpha: isSelected ? 0.24 : 0.11),
                border: Border.all(
                  color: stroke,
                  width: isSelected ? 2.5 : 1.5,
                ),
              ),
              child: showReadingOrder
                  ? Stack(
                      clipBehavior: Clip.none,
                      children: <Widget>[
                        Positioned(
                          left: 0,
                          top: 0,
                          child: Container(
                            key: Key(
                              'viewer-overlay-order-${blk.readingOrder}',
                            ),
                            padding: const EdgeInsets.symmetric(
                              horizontal: 4,
                              vertical: 1,
                            ),
                            color: stroke,
                            child: Text(
                              '#${blk.readingOrder + 1}',
                              style: const TextStyle(
                                color: Colors.white,
                                fontSize: 10,
                                fontWeight: FontWeight.w700,
                                height: 1.1,
                              ),
                            ),
                          ),
                        ),
                      ],
                    )
                  : null,
            ),
          ),
        ),
      ),
    );
  }

  Widget _buildDiffHighlightOverlayBox({
    required FfiReconstructHighlightSpan span,
    required double pageW,
    required double pageH,
    required bool isSelected,
    required bool ignorePointer,
  }) {
    final double nx0 = span.bbox.x0.clamp(0.0, 1.0);
    final double ny0 = span.bbox.y0.clamp(0.0, 1.0);
    final double nx1 = span.bbox.x1.clamp(nx0, 1.0);
    final double ny1 = span.bbox.y1.clamp(ny0, 1.0);
    const Color stroke = Color(0xFFD97706);

    return Positioned(
      left: nx0 * pageW,
      top: ny0 * pageH,
      width: (nx1 - nx0) * pageW,
      height: (ny1 - ny0) * pageH,
      child: IgnorePointer(
        ignoring: ignorePointer,
        child: MouseRegion(
          onEnter: (_) => widget.onHoverDiffHighlight(span.readingOrder),
          onExit: (_) => widget.onHoverDiffHighlight(null),
          child: Semantics(
            label:
                'Reconstructed diff span ${span.readingOrder + 1}, ${(span.confidence * 100).round()} percent confidence',
            child: GestureDetector(
              onTap: () => widget.onSelectDiffHighlight(span.readingOrder),
              child: Container(
                key: Key('viewer-diff-overlay-${span.readingOrder}'),
                decoration: BoxDecoration(
                  color: stroke.withValues(alpha: isSelected ? 0.30 : 0.14),
                  border: Border.all(
                    color: stroke,
                    width: isSelected ? 2.5 : 1.5,
                  ),
                ),
              ),
            ),
          ),
        ),
      ),
    );
  }

  Widget _buildDiagnosticOverlayBox({
    required int index,
    required ViewerDiagnosticOverlay overlay,
    required ViewerOcrDiagnostics diagnostics,
    required ViewerCanvasMode mode,
    required double pageW,
    required double pageH,
  }) {
    final Rect box = diagnostics.projectBoxForMode(overlay, mode);
    final Color stroke = switch (overlay.role) {
      'ocr_line' || 'dbnet_polygon' => const Color(0xFF0284C7),
      'layout_block' => const Color(0xFF7C3AED),
      'figure' => const Color(0xFF059669),
      'table' => const Color(0xFFD97706),
      _ => const Color(0xFF2563EB),
    };
    final double w = math.max(2.0, box.width * pageW);
    final double h = math.max(2.0, box.height * pageH);
    return Positioned(
      left: box.left * pageW,
      top: box.top * pageH,
      width: w,
      height: h,
      child: IgnorePointer(
        child: Container(
          key: Key('viewer-diag-overlay-${overlay.role}-$index'),
          decoration: BoxDecoration(
            color: stroke.withValues(alpha: 0.10),
            border: Border.all(color: stroke, width: 1.4),
          ),
          child: (w >= 44 && h >= 14)
              ? Align(
                  alignment: Alignment.topLeft,
                  child: DecoratedBox(
                    decoration: BoxDecoration(color: stroke),
                    child: Padding(
                      padding: const EdgeInsets.symmetric(
                        horizontal: 3,
                        vertical: 1,
                      ),
                      child: Text(
                        overlay.tag.isNotEmpty
                            ? overlay.tag
                            : overlay.role.toUpperCase(),
                        maxLines: 1,
                        overflow: TextOverflow.clip,
                        style: const TextStyle(
                          color: Colors.white,
                          fontSize: 9,
                          fontWeight: FontWeight.w700,
                        ),
                      ),
                    ),
                  ),
                )
              : null,
        ),
      ),
    );
  }
}

class _TransformDiagnosticsHud extends StatelessWidget {
  const _TransformDiagnosticsHud({required this.viewState});

  final DocumentViewerState viewState;

  @override
  Widget build(BuildContext context) {
    final ViewerOcrDiagnostics? diag =
        viewState.pipelineDiagnostics?.pageIndex == viewState.currentPageIndex
            ? viewState.pipelineDiagnostics
            : null;
    final FfiEnhancedScanPageResult? meta =
        viewState.enhancedScanMeta?.pageIndex == viewState.currentPageIndex
            ? viewState.enhancedScanMeta
            : null;
    final int coarseDeg =
        diag?.coarseRotationDeg ?? meta?.coarseRotationDeg ?? 0;
    final double deskewDeg =
        diag?.deskewAngleDeg ?? meta?.deskewAngleDeg ?? 0.0;
    final double roundTripErr =
        diag?.roundTripMaxErrorPx ?? meta?.roundTripMaxErrorPx ?? 0.0;
    final List<String> stages =
        diag?.stagesExecuted ?? meta?.stagesExecuted ?? const <String>[];
    final FfiNormalizedBox? crop = diag?.cropBounds ?? meta?.cropBounds;

    return IgnorePointer(
      child: Container(
        key: const Key('viewer-diag-transform-hud'),
        constraints: const BoxConstraints(maxWidth: 320),
        padding: const EdgeInsets.all(8),
        decoration: BoxDecoration(
          color: Colors.black.withValues(alpha: 0.80),
          borderRadius: BorderRadius.circular(AppTokens.radiusSm),
          border: Border.all(color: const Color(0xFF38BDF8), width: 1),
        ),
        child: DefaultTextStyle(
          style: const TextStyle(
            color: Colors.white,
            fontSize: 11,
            height: 1.3,
          ),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            mainAxisSize: MainAxisSize.min,
            children: <Widget>[
              Text(
                'Coord Diagnostics · ${diag?.coordinateSpace ?? 'post_deskew_pre_crop_norm'}',
                style: const TextStyle(
                  fontWeight: FontWeight.w700,
                  color: Color(0xFF7DD3FC),
                ),
              ),
              Text(
                'Rot $coarseDeg° · Deskew ${deskewDeg.toStringAsFixed(2)}° · RT err ${roundTripErr.toStringAsFixed(2)}px',
              ),
              if (crop != null)
                Text(
                  'Crop [${crop.x0.toStringAsFixed(3)}, ${crop.y0.toStringAsFixed(3)}] → [${crop.x1.toStringAsFixed(3)}, ${crop.y1.toStringAsFixed(3)}]',
                ),
              if (stages.isNotEmpty)
                Text(
                  'Stages: ${stages.join(' → ')}',
                  maxLines: 2,
                  overflow: TextOverflow.ellipsis,
                ),
              if (viewState.isLoadingDiagnostics)
                const Text('Refreshing page diagnostics…'),
            ],
          ),
        ),
      ),
    );
  }
}

Color _inspectorOverlayColor(FfiInspectorOverlayBlock blk) {
  if (blk.uncertain || blk.isHandwritten) {
    return const Color(0xFFB45309);
  }
  return switch (blk.provenance) {
    FfiInspectorProvenance.recoveredDirect => const Color(0xFF1D4ED8),
    FfiInspectorProvenance.recoveredOcr => const Color(0xFF0F766E),
    FfiInspectorProvenance.inferredLayout ||
    FfiInspectorProvenance.inferredTypography =>
      const Color(0xFF4338CA),
  };
}

class _DraftAnnotationPainter extends CustomPainter {
  const _DraftAnnotationPainter({
    required this.tool,
    required this.color,
    required this.dragStartNorm,
    required this.dragCurrentNorm,
    required this.draftInkNorm,
  });

  final ViewerAnnotationTool tool;
  final FfiPdfAnnotationColor color;
  final Offset? dragStartNorm;
  final Offset? dragCurrentNorm;
  final List<Offset> draftInkNorm;

  @override
  void paint(Canvas canvas, Size size) {
    final Color base = Color.fromARGB(color.a, color.r, color.g, color.b);
    if (tool == ViewerAnnotationTool.ink && draftInkNorm.isNotEmpty) {
      final Paint paint = Paint()
        ..color = base.withAlpha(255)
        ..style = PaintingStyle.stroke
        ..strokeWidth = 2.5
        ..strokeCap = StrokeCap.round
        ..strokeJoin = StrokeJoin.round;
      final Path path = Path()
        ..moveTo(
          draftInkNorm.first.dx * size.width,
          draftInkNorm.first.dy * size.height,
        );
      for (final Offset pt in draftInkNorm.skip(1)) {
        path.lineTo(pt.dx * size.width, pt.dy * size.height);
      }
      canvas.drawPath(path, paint);
      return;
    }

    if (dragStartNorm != null && dragCurrentNorm != null) {
      final Rect rect = Rect.fromPoints(
        Offset(
          dragStartNorm!.dx * size.width,
          dragStartNorm!.dy * size.height,
        ),
        Offset(
          dragCurrentNorm!.dx * size.width,
          dragCurrentNorm!.dy * size.height,
        ),
      );
      if (tool == ViewerAnnotationTool.highlight) {
        canvas.drawRect(
          rect,
          Paint()
            ..color = base.withAlpha(110)
            ..style = PaintingStyle.fill,
        );
      } else if (tool == ViewerAnnotationTool.box) {
        canvas.drawRect(
          rect,
          Paint()
            ..color = base.withAlpha(36)
            ..style = PaintingStyle.fill,
        );
        canvas.drawRect(
          rect,
          Paint()
            ..color = base.withAlpha(255)
            ..style = PaintingStyle.stroke
            ..strokeWidth = 2.0,
        );
      } else if (tool == ViewerAnnotationTool.redact) {
        canvas.drawRect(
          rect,
          Paint()
            ..color = Colors.black.withAlpha(220)
            ..style = PaintingStyle.fill,
        );
        canvas.drawRect(
          rect,
          Paint()
            ..color = const Color(0xFFDC2626)
            ..style = PaintingStyle.stroke
            ..strokeWidth = 2.5,
        );
      }
    }
  }

  @override
  bool shouldRepaint(covariant _DraftAnnotationPainter oldDelegate) {
    return tool != oldDelegate.tool ||
        color != oldDelegate.color ||
        dragStartNorm != oldDelegate.dragStartNorm ||
        dragCurrentNorm != oldDelegate.dragCurrentNorm ||
        draftInkNorm != oldDelegate.draftInkNorm;
  }
}

class _ThumbnailStrip extends StatelessWidget {
  const _ThumbnailStrip({
    required this.viewState,
    required this.vertical,
    required this.onSelectPage,
    required this.onNeedThumbnail,
  });

  final DocumentViewerState viewState;
  final bool vertical;
  final ValueChanged<int> onSelectPage;
  final ValueChanged<int> onNeedThumbnail;

  @override
  Widget build(BuildContext context) {
    final ColorScheme colors = Theme.of(context).colorScheme;
    final TextTheme text = Theme.of(context).textTheme;

    return ListView.separated(
      key: const Key('viewer-thumbnail-list'),
      scrollDirection: vertical ? Axis.vertical : Axis.horizontal,
      padding: const EdgeInsets.all(AppTokens.spaceSm),
      itemCount: viewState.pageCount,
      separatorBuilder: (BuildContext _, int _) => SizedBox(
        width: vertical ? 0 : AppTokens.spaceSm,
        height: vertical ? AppTokens.spaceSm : 0,
      ),
      itemBuilder: (BuildContext context, int index) {
        final ui.Image? thumb = viewState.thumbnails[index];
        if (thumb == null) {
          WidgetsBinding.instance.addPostFrameCallback((_) {
            onNeedThumbnail(index);
          });
        }
        final bool selected = index == viewState.currentPageIndex;

        return InkWell(
          key: Key('viewer-thumb-$index'),
          onTap: () => onSelectPage(index),
          borderRadius: BorderRadius.circular(AppTokens.radiusMd),
          child: Container(
            width: vertical ? double.infinity : 76,
            padding: const EdgeInsets.all(AppTokens.spaceXs),
            decoration: BoxDecoration(
              color: selected
                  ? colors.primaryContainer
                  : colors.surfaceContainerLow,
              borderRadius: BorderRadius.circular(AppTokens.radiusMd),
              border: Border.all(
                color: selected ? colors.primary : colors.outlineVariant,
                width: selected ? 2 : 1,
              ),
            ),
            child: Column(
              mainAxisAlignment: MainAxisAlignment.center,
              children: <Widget>[
                Expanded(
                  flex: vertical ? 0 : 1,
                  child: Container(
                    height: vertical ? 84 : null,
                    width: double.infinity,
                    color: Colors.white,
                    child: thumb != null
                        ? RawImage(image: thumb, fit: BoxFit.contain)
                        : Center(
                            child: Text(
                              '${index + 1}',
                              style: text.labelLarge?.copyWith(
                                color: Colors.black54,
                              ),
                            ),
                          ),
                  ),
                ),
                const SizedBox(height: 4),
                Text(
                  'P. ${index + 1}',
                  style: text.labelSmall?.copyWith(
                    fontWeight: selected ? FontWeight.bold : FontWeight.normal,
                  ),
                ),
              ],
            ),
          ),
        );
      },
    );
  }
}

class _OutlineAndMetadataPanel extends StatelessWidget {
  const _OutlineAndMetadataPanel({
    required this.viewState,
    required this.onSelectBookmark,
    required this.onEditMetadata,
    required this.onStripMetadata,
  });

  final DocumentViewerState viewState;
  final ValueChanged<int> onSelectBookmark;
  final VoidCallback onEditMetadata;
  final VoidCallback onStripMetadata;

  @override
  Widget build(BuildContext context) {
    final FfiOpenedPdfDocument? doc = viewState.document;
    final List<FfiPdfBookmark> bookmarks =
        doc?.bookmarks ?? const <FfiPdfBookmark>[];
    final ColorScheme colors = Theme.of(context).colorScheme;
    final TextTheme text = Theme.of(context).textTheme;

    return Material(
      key: const Key('viewer-outline-panel'),
      color: colors.surfaceContainerLow,
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: <Widget>[
          Padding(
            padding: const EdgeInsets.all(AppTokens.spaceMd),
            child: Text('Outline & Info', style: text.titleSmall),
          ),
          const Divider(height: 1),
          if (doc?.metadata != null) ...<Widget>[
            Padding(
              padding: const EdgeInsets.all(AppTokens.spaceMd),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: <Widget>[
                  if (doc!.metadata.title != null &&
                      doc.metadata.title!.isNotEmpty)
                    Text(
                      'Title: ${doc.metadata.title}',
                      style: text.labelSmall,
                      overflow: TextOverflow.ellipsis,
                    ),
                  if (doc.metadata.author != null &&
                      doc.metadata.author!.isNotEmpty)
                    Text(
                      'Author: ${doc.metadata.author}',
                      style: text.labelSmall,
                      overflow: TextOverflow.ellipsis,
                    ),
                  if (doc.metadata.subject != null &&
                      doc.metadata.subject!.isNotEmpty)
                    Text(
                      'Subject: ${doc.metadata.subject}',
                      style: text.labelSmall,
                      overflow: TextOverflow.ellipsis,
                    ),
                  if (doc.metadata.keywords != null &&
                      doc.metadata.keywords!.isNotEmpty)
                    Text(
                      'Keywords: ${doc.metadata.keywords}',
                      style: text.labelSmall,
                      overflow: TextOverflow.ellipsis,
                    ),
                  Text(
                    'Pages: ${doc.pageCount}',
                    style: text.labelSmall,
                  ),
                  const SizedBox(height: AppTokens.spaceXs),
                  Wrap(
                    spacing: AppTokens.spaceXs,
                    runSpacing: AppTokens.spaceXs,
                    children: <Widget>[
                      OutlinedButton.icon(
                        key: const Key('viewer-panel-edit-metadata-button'),
                        onPressed:
                            viewState.isSavingAnnotation ? null : onEditMetadata,
                        icon: const Icon(Icons.edit_outlined, size: 16),
                        label: const Text('Edit'),
                      ),
                      TextButton.icon(
                        key: const Key('viewer-strip-metadata-button'),
                        onPressed:
                            viewState.isSavingAnnotation ? null : onStripMetadata,
                        icon: const Icon(
                          Icons.cleaning_services_outlined,
                          size: 16,
                        ),
                        label: const Text('Strip'),
                      ),
                    ],
                  ),
                ],
              ),
            ),
            const Divider(height: 1),
          ],
          Expanded(
            child: bookmarks.isEmpty
                ? Center(
                    child: Padding(
                      padding: const EdgeInsets.all(AppTokens.spaceMd),
                      child: Text(
                        'No outlines embedded in this PDF.',
                        style: text.bodySmall?.copyWith(
                          color: colors.onSurfaceVariant,
                        ),
                      ),
                    ),
                  )
                : ListView.builder(
                    itemCount: bookmarks.length,
                    itemBuilder: (BuildContext context, int index) {
                      final FfiPdfBookmark item = bookmarks[index];
                      final double indent = (item.depth * 14.0).clamp(0.0, 56.0);
                      return ListTile(
                        key: Key('viewer-bookmark-$index'),
                        dense: true,
                        contentPadding: EdgeInsets.only(
                          left: AppTokens.spaceMd + indent,
                          right: AppTokens.spaceSm,
                        ),
                        title: Text(
                          item.title,
                          maxLines: 2,
                          overflow: TextOverflow.ellipsis,
                        ),
                        trailing: item.pageIndex != null
                            ? Text(
                                'p.${item.pageIndex! + 1}',
                                style: text.labelSmall,
                              )
                            : null,
                        onTap: item.pageIndex != null
                            ? () => onSelectBookmark(item.pageIndex!)
                            : null,
                      );
                    },
                  ),
          ),
        ],
      ),
    );
  }
}

class _AnnotationsPanel extends StatelessWidget {
  const _AnnotationsPanel({
    required this.viewState,
    required this.onSelectTool,
    required this.onSelectColor,
    required this.onSelectPage,
    required this.onDeleteAnnotation,
    required this.onRemoveStagedRedaction,
    required this.onClearStagedRedactions,
    required this.onApplyRedactions,
  });

  final DocumentViewerState viewState;
  final ValueChanged<ViewerAnnotationTool> onSelectTool;
  final ValueChanged<FfiPdfAnnotationColor> onSelectColor;
  final ValueChanged<int> onSelectPage;
  final Future<void> Function(FfiPdfAnnotation annotation) onDeleteAnnotation;
  final ValueChanged<int> onRemoveStagedRedaction;
  final VoidCallback onClearStagedRedactions;
  final VoidCallback onApplyRedactions;

  static const List<({String label, FfiPdfAnnotationColor color})> _swatches =
      <({String label, FfiPdfAnnotationColor color})>[
    (
      label: 'Yellow',
      color: FfiPdfAnnotationColor(r: 255, g: 229, b: 72, a: 110),
    ),
    (
      label: 'Amber',
      color: FfiPdfAnnotationColor(r: 245, g: 158, b: 11, a: 240),
    ),
    (
      label: 'Blue',
      color: FfiPdfAnnotationColor(r: 37, g: 99, b: 235, a: 255),
    ),
    (
      label: 'Red',
      color: FfiPdfAnnotationColor(r: 220, g: 38, b: 38, a: 255),
    ),
  ];

  static String _kindLabel(FfiPdfAnnotationKind kind) => switch (kind) {
        FfiPdfAnnotationKind.highlight => 'Highlight',
        FfiPdfAnnotationKind.note => 'Note',
        FfiPdfAnnotationKind.ink => 'Ink',
        FfiPdfAnnotationKind.squareBox => 'Box',
      };

  static IconData _kindIcon(FfiPdfAnnotationKind kind) => switch (kind) {
        FfiPdfAnnotationKind.highlight => Icons.highlight_outlined,
        FfiPdfAnnotationKind.note => Icons.sticky_note_2_outlined,
        FfiPdfAnnotationKind.ink => Icons.gesture_outlined,
        FfiPdfAnnotationKind.squareBox => Icons.crop_square_outlined,
      };

  @override
  Widget build(BuildContext context) {
    final ColorScheme colors = Theme.of(context).colorScheme;
    final TextTheme text = Theme.of(context).textTheme;
    final List<FfiPdfAnnotation> items = viewState.annotations;

    return Material(
      key: const Key('viewer-annotations-panel'),
      color: colors.surfaceContainerLow,
      child: SingleChildScrollView(
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          mainAxisSize: MainAxisSize.min,
          children: <Widget>[
          Padding(
            padding: const EdgeInsets.all(AppTokens.spaceMd),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: <Widget>[
                Text('Annotations (${items.length})', style: text.titleSmall),
                const SizedBox(height: AppTokens.spaceSm),
                Wrap(
                  spacing: AppTokens.spaceXs,
                  runSpacing: AppTokens.spaceXs,
                  children: <Widget>[
                    ChoiceChip(
                      key: const Key('viewer-tool-pan'),
                      label: const Text('Pan'),
                      selected: viewState.activeTool == ViewerAnnotationTool.pan,
                      onSelected: (_) =>
                          onSelectTool(ViewerAnnotationTool.pan),
                    ),
                    ChoiceChip(
                      key: const Key('viewer-tool-highlight'),
                      label: const Text('Highlight'),
                      selected: viewState.activeTool ==
                          ViewerAnnotationTool.highlight,
                      onSelected: (_) =>
                          onSelectTool(ViewerAnnotationTool.highlight),
                    ),
                    ChoiceChip(
                      key: const Key('viewer-tool-note'),
                      label: const Text('Note'),
                      selected:
                          viewState.activeTool == ViewerAnnotationTool.note,
                      onSelected: (_) =>
                          onSelectTool(ViewerAnnotationTool.note),
                    ),
                    ChoiceChip(
                      key: const Key('viewer-tool-ink'),
                      label: const Text('Ink'),
                      selected:
                          viewState.activeTool == ViewerAnnotationTool.ink,
                      onSelected: (_) =>
                          onSelectTool(ViewerAnnotationTool.ink),
                    ),
                    ChoiceChip(
                      key: const Key('viewer-tool-box'),
                      label: const Text('Box'),
                      selected:
                          viewState.activeTool == ViewerAnnotationTool.box,
                      onSelected: (_) =>
                          onSelectTool(ViewerAnnotationTool.box),
                    ),
                    Tooltip(
                      message:
                          'Stage permanent opaque black-box PII redactions',
                      child: ChoiceChip(
                        key: const Key('viewer-tool-redact'),
                        avatar: const Icon(Icons.visibility_off_outlined, size: 16),
                        label: const Text('Redact'),
                        selected:
                            viewState.activeTool == ViewerAnnotationTool.redact,
                        onSelected: viewState.document == null
                            ? null
                            : (_) =>
                                onSelectTool(ViewerAnnotationTool.redact),
                      ),
                    ),
                  ],
                ),
                const SizedBox(height: AppTokens.spaceSm),
                if (viewState.activeTool == ViewerAnnotationTool.redact ||
                    viewState.stagedRedactions.isNotEmpty) ...<Widget>[
                  Container(
                    padding: const EdgeInsets.all(AppTokens.spaceSm),
                    decoration: BoxDecoration(
                      color: colors.errorContainer.withValues(alpha: 0.45),
                      borderRadius: BorderRadius.circular(AppTokens.radiusSm),
                      border: Border.all(
                        color: colors.error.withValues(alpha: 0.5),
                      ),
                    ),
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.stretch,
                      children: <Widget>[
                        Text(
                          'Permanent Redaction (${viewState.stagedRedactions.length} staged)',
                          style: text.labelMedium?.copyWith(
                            fontWeight: FontWeight.w600,
                            color: colors.onErrorContainer,
                          ),
                        ),
                        const SizedBox(height: 4),
                        Text(
                          'Strips PDF text operators & annotations and burns #000000 pixels.',
                          style: text.bodySmall?.copyWith(
                            color: colors.onErrorContainer,
                          ),
                        ),
                        if (viewState.stagedRedactions.isNotEmpty) ...<Widget>[
                          const SizedBox(height: AppTokens.spaceXs),
                          for (int i = 0;
                              i < viewState.stagedRedactions.length;
                              i++)
                            Row(
                              children: <Widget>[
                                Expanded(
                                  child: InkWell(
                                    onTap: () => onSelectPage(
                                      viewState.stagedRedactions[i].pageIndex,
                                    ),
                                    child: Text(
                                      'Region #${i + 1} · p.${viewState.stagedRedactions[i].pageIndex + 1}',
                                      style: text.labelSmall?.copyWith(
                                        color: colors.onErrorContainer,
                                      ),
                                    ),
                                  ),
                                ),
                                IconButton(
                                  key: Key('viewer-remove-redaction-$i'),
                                  tooltip: 'Remove staged redaction',
                                  icon: const Icon(Icons.close, size: 16),
                                  constraints: const BoxConstraints(
                                    minWidth: 32,
                                    minHeight: 32,
                                  ),
                                  padding: EdgeInsets.zero,
                                  onPressed: viewState.isSavingAnnotation
                                      ? null
                                      : () => onRemoveStagedRedaction(i),
                                ),
                              ],
                            ),
                          const SizedBox(height: AppTokens.spaceXs),
                          Wrap(
                            spacing: AppTokens.spaceXs,
                            runSpacing: AppTokens.spaceXs,
                            children: <Widget>[
                              FilledButton.icon(
                                key: const Key('viewer-apply-redactions-button'),
                                onPressed: viewState.isSavingAnnotation
                                    ? null
                                    : onApplyRedactions,
                                style: FilledButton.styleFrom(
                                  backgroundColor: colors.error,
                                  foregroundColor: colors.onError,
                                ),
                                icon: const Icon(Icons.gpp_good_outlined, size: 16),
                                label: Text(
                                  'Apply (${viewState.stagedRedactions.length})...',
                                ),
                              ),
                              TextButton(
                                key: const Key('viewer-clear-redactions-button'),
                                onPressed: viewState.isSavingAnnotation
                                    ? null
                                    : onClearStagedRedactions,
                                child: const Text('Clear'),
                              ),
                            ],
                          ),
                        ],
                      ],
                    ),
                  ),
                  const SizedBox(height: AppTokens.spaceSm),
                ],
                if (viewState.redactionStatusMessage != null) ...<Widget>[
                  Text(
                    viewState.redactionStatusMessage!,
                    key: const Key('viewer-redaction-status'),
                    style: text.labelSmall?.copyWith(
                      color: colors.primary,
                      fontWeight: FontWeight.w600,
                    ),
                  ),
                  const SizedBox(height: AppTokens.spaceSm),
                ],
                Wrap(
                  spacing: AppTokens.spaceXs,
                  runSpacing: AppTokens.spaceXs,
                  children: <Widget>[
                    for (final ({String label, FfiPdfAnnotationColor color}) s
                        in _swatches)
                      Semantics(
                        label: 'Select ${s.label} annotation color',
                        button: true,
                        child: Tooltip(
                          message: s.label,
                          child: InkWell(
                            key: Key('viewer-color-${s.label.toLowerCase()}'),
                            customBorder: const CircleBorder(),
                            onTap: () => onSelectColor(s.color),
                            child: SizedBox(
                              width: AppTokens.minTouchTarget,
                              height: AppTokens.minTouchTarget,
                              child: Center(
                                child: Container(
                                  width: 24,
                                  height: 24,
                                  decoration: BoxDecoration(
                                    shape: BoxShape.circle,
                                    color: Color.fromARGB(
                                      255,
                                      s.color.r,
                                      s.color.g,
                                      s.color.b,
                                    ),
                                    border: Border.all(
                                      width: viewState.annotationColor == s.color
                                          ? 3
                                          : 1,
                                      color: viewState.annotationColor == s.color
                                          ? colors.onSurface
                                          : colors.outlineVariant,
                                    ),
                                  ),
                                ),
                              ),
                            ),
                          ),
                        ),
                      ),
                  ],
                ),
              ],
            ),
          ),
          const Divider(height: 1),
          if (items.isEmpty)
            Padding(
              padding: const EdgeInsets.all(AppTokens.spaceMd),
              child: Text(
                'Select a tool above and draw or tap on the page to save PDF annotations.',
                style: text.bodySmall?.copyWith(
                  color: colors.onSurfaceVariant,
                ),
              ),
            )
          else
            ListView.builder(
              shrinkWrap: true,
              physics: const NeverScrollableScrollPhysics(),
              itemCount: items.length,
              itemBuilder: (BuildContext context, int index) {
                      final FfiPdfAnnotation item = items[index];
                      final Color tint = Color.fromARGB(
                        255,
                        item.color.r,
                        item.color.g,
                        item.color.b,
                      );
                      final String subtitleText = (item.contents != null &&
                              item.contents!.isNotEmpty)
                          ? item.contents!
                          : item.kind == FfiPdfAnnotationKind.ink
                              ? '${item.inkStrokes.length} stroke(s)'
                              : 'Page ${item.pageIndex + 1}';
                      return ListTile(
                        key: Key('viewer-annot-item-${item.id}'),
                        dense: true,
                        leading: Icon(_kindIcon(item.kind), color: tint),
                        title: Text(
                          '${_kindLabel(item.kind)} · p.${item.pageIndex + 1}',
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                        ),
                        subtitle: Text(
                          subtitleText,
                          maxLines: 2,
                          overflow: TextOverflow.ellipsis,
                        ),
                        trailing: IconButton(
                          key: Key('viewer-delete-annot-${item.id}'),
                          tooltip: 'Delete annotation',
                          icon: const Icon(Icons.delete_outline, size: 18),
                          onPressed: viewState.isSavingAnnotation
                              ? null
                              : () => onDeleteAnnotation(item),
                        ),
                        onTap: () => onSelectPage(item.pageIndex),
                      );
                    },
                  ),
        ],
      ),
      ),
    );
  }
}

class _NoteEntryDialog extends StatefulWidget {
  const _NoteEntryDialog();

  @override
  State<_NoteEntryDialog> createState() => _NoteEntryDialogState();
}

class _NoteEntryDialogState extends State<_NoteEntryDialog> {
  final TextEditingController _textCtrl = TextEditingController();

  @override
  void dispose() {
    _textCtrl.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    return AlertDialog(
      title: const Text('Add Sticky Note'),
      content: TextField(
        key: const Key('viewer-note-text-field'),
        controller: _textCtrl,
        autofocus: true,
        minLines: 2,
        maxLines: 4,
        decoration: const InputDecoration(
          hintText: 'Enter note comment...',
          border: OutlineInputBorder(),
        ),
      ),
      actions: <Widget>[
        TextButton(
          onPressed: () => Navigator.of(context).pop(),
          child: const Text('Cancel'),
        ),
        FilledButton(
          key: const Key('viewer-note-save-button'),
          onPressed: () => Navigator.of(context).pop(_textCtrl.text.trim()),
          child: const Text('Save'),
        ),
      ],
    );
  }
}

enum _RedactionCommitMode {
  inPlace,
  saveCopy,
}

class _ConfirmRedactionDialog extends StatelessWidget {
  const _ConfirmRedactionDialog({required this.regionCount});

  final int regionCount;

  @override
  Widget build(BuildContext context) {
    final ColorScheme colors = Theme.of(context).colorScheme;
    return AlertDialog(
      title: const Text('Apply Permanent Redaction?'),
      content: Text(
        'DocIntel will permanently burn opaque #000000 black boxes over '
        '$regionCount selected region(s), strip intersecting PDF text operators '
        'and annotations, and re-rasterize affected pages. This cannot be undone.',
      ),
      actions: <Widget>[
        TextButton(
          key: const Key('viewer-confirm-redact-cancel-button'),
          onPressed: () => Navigator.of(context).pop(),
          child: const Text('Cancel'),
        ),
        OutlinedButton(
          key: const Key('viewer-confirm-redact-copy-button'),
          onPressed: () =>
              Navigator.of(context).pop(_RedactionCommitMode.saveCopy),
          child: const Text('Save Redacted Copy...'),
        ),
        FilledButton(
          key: const Key('viewer-confirm-redact-inplace-button'),
          style: FilledButton.styleFrom(
            backgroundColor: colors.error,
            foregroundColor: colors.onError,
          ),
          onPressed: () =>
              Navigator.of(context).pop(_RedactionCommitMode.inPlace),
          child: const Text('Burn Permanently'),
        ),
      ],
    );
  }
}

class _ExportDocumentDialog extends StatefulWidget {
  const _ExportDocumentDialog({
    required this.initialStem,
    this.initialFormat = FfiPdfExportFormat.pdfArchival,
  });

  final String initialStem;
  final FfiPdfExportFormat initialFormat;

  @override
  State<_ExportDocumentDialog> createState() => _ExportDocumentDialogState();
}

class _ExportDocumentDialogState extends State<_ExportDocumentDialog> {
  late final TextEditingController _stemCtrl;
  late FfiPdfExportFormat _selectedFormat;
  bool _includeAnnots = true;

  @override
  void initState() {
    super.initState();
    _stemCtrl = TextEditingController(text: widget.initialStem);
    _selectedFormat = widget.initialFormat;
  }

  @override
  void dispose() {
    _stemCtrl.dispose();
    super.dispose();
  }

  static const List<({FfiPdfExportFormat fmt, String label})> _formats =
      <({FfiPdfExportFormat fmt, String label})>[
    (fmt: FfiPdfExportFormat.pdfArchival, label: 'PDF/A'),
    (fmt: FfiPdfExportFormat.png, label: 'PNG'),
    (fmt: FfiPdfExportFormat.jpeg, label: 'JPEG'),
    (fmt: FfiPdfExportFormat.tiff, label: 'TIFF'),
    (fmt: FfiPdfExportFormat.text, label: 'TXT'),
    (fmt: FfiPdfExportFormat.markdown, label: 'Markdown'),
    (fmt: FfiPdfExportFormat.json, label: 'JSON'),
  ];

  @override
  Widget build(BuildContext context) {
    return AlertDialog(
      title: const Text('Export Document'),
      content: Column(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: CrossAxisAlignment.start,
        children: <Widget>[
          Wrap(
            spacing: AppTokens.spaceXs,
            runSpacing: AppTokens.spaceXs,
            children: <Widget>[
              for (final ({FfiPdfExportFormat fmt, String label}) item
                  in _formats)
                ChoiceChip(
                  key: Key('viewer-export-format-${item.fmt.name}'),
                  label: Text(item.label),
                  selected: _selectedFormat == item.fmt,
                  onSelected: (_) => setState(() => _selectedFormat = item.fmt),
                ),
            ],
          ),
          const SizedBox(height: AppTokens.spaceMd),
          TextField(
            key: const Key('viewer-export-stem-field'),
            controller: _stemCtrl,
            decoration: const InputDecoration(
              labelText: 'Output File Stem',
              border: OutlineInputBorder(),
            ),
          ),
          const SizedBox(height: AppTokens.spaceSm),
          SwitchListTile(
            contentPadding: EdgeInsets.zero,
            title: const Text('Include annotations'),
            value: _includeAnnots,
            onChanged: (bool val) => setState(() => _includeAnnots = val),
          ),
        ],
      ),
      actions: <Widget>[
        TextButton(
          onPressed: () => Navigator.of(context).pop(),
          child: const Text('Cancel'),
        ),
        FilledButton(
          key: const Key('viewer-export-confirm-button'),
          onPressed: () {
            final String stem = _stemCtrl.text.trim();
            if (stem.isEmpty) {
              return;
            }
            Navigator.of(context).pop((
              format: _selectedFormat,
              stem: stem,
              includeAnnots: _includeAnnots,
            ));
          },
          child: const Text('Export'),
        ),
      ],
    );
  }
}

class _EditMetadataDialog extends StatefulWidget {
  const _EditMetadataDialog({required this.current});

  final FfiPdfMetadata current;

  @override
  State<_EditMetadataDialog> createState() => _EditMetadataDialogState();
}

class _EditMetadataDialogState extends State<_EditMetadataDialog> {
  late final TextEditingController _titleCtrl;
  late final TextEditingController _authorCtrl;
  late final TextEditingController _subjectCtrl;
  late final TextEditingController _keywordsCtrl;

  @override
  void initState() {
    super.initState();
    _titleCtrl = TextEditingController(text: widget.current.title ?? '');
    _authorCtrl = TextEditingController(text: widget.current.author ?? '');
    _subjectCtrl = TextEditingController(text: widget.current.subject ?? '');
    _keywordsCtrl = TextEditingController(text: widget.current.keywords ?? '');
  }

  @override
  void dispose() {
    _titleCtrl.dispose();
    _authorCtrl.dispose();
    _subjectCtrl.dispose();
    _keywordsCtrl.dispose();
    super.dispose();
  }

  FfiMetadataFieldPatch _toPatch(TextEditingController ctrl) {
    final String v = ctrl.text.trim();
    return v.isEmpty
        ? const FfiMetadataFieldPatch.clear()
        : FfiMetadataFieldPatch.set_(v);
  }

  @override
  Widget build(BuildContext context) {
    return AlertDialog(
      title: const Text('Edit PDF Metadata'),
      content: SingleChildScrollView(
        child: Column(
          mainAxisSize: MainAxisSize.min,
          children: <Widget>[
            TextField(
              key: const Key('viewer-meta-title-field'),
              controller: _titleCtrl,
              decoration: const InputDecoration(
                labelText: 'Title',
                border: OutlineInputBorder(),
              ),
            ),
            const SizedBox(height: AppTokens.spaceSm),
            TextField(
              key: const Key('viewer-meta-author-field'),
              controller: _authorCtrl,
              decoration: const InputDecoration(
                labelText: 'Author',
                border: OutlineInputBorder(),
              ),
            ),
            const SizedBox(height: AppTokens.spaceSm),
            TextField(
              key: const Key('viewer-meta-subject-field'),
              controller: _subjectCtrl,
              decoration: const InputDecoration(
                labelText: 'Subject',
                border: OutlineInputBorder(),
              ),
            ),
            const SizedBox(height: AppTokens.spaceSm),
            TextField(
              key: const Key('viewer-meta-keywords-field'),
              controller: _keywordsCtrl,
              decoration: const InputDecoration(
                labelText: 'Keywords',
                border: OutlineInputBorder(),
              ),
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
          key: const Key('viewer-meta-save-button'),
          onPressed: () {
            Navigator.of(context).pop(
              FfiPdfMetadataPatch(
                title: _toPatch(_titleCtrl),
                author: _toPatch(_authorCtrl),
                subject: _toPatch(_subjectCtrl),
                keywords: _toPatch(_keywordsCtrl),
                creator: const FfiMetadataFieldPatch.preserve(),
                producer: const FfiMetadataFieldPatch.preserve(),
                creationDate: const FfiMetadataFieldPatch.preserve(),
                modificationDate: const FfiMetadataFieldPatch.preserve(),
                stripXmpMetadata: false,
              ),
            );
          },
          child: const Text('Save Metadata'),
        ),
      ],
    );
  }
}

class _ExtractPagesDialog extends StatefulWidget {
  const _ExtractPagesDialog({
    required this.pageCount,
    required this.initialPage,
  });

  final int pageCount;
  final int initialPage;

  @override
  State<_ExtractPagesDialog> createState() => _ExtractPagesDialogState();
}

class _ExtractPagesDialogState extends State<_ExtractPagesDialog> {
  late final TextEditingController _startCtrl;
  late final TextEditingController _endCtrl;
  late final TextEditingController _stemCtrl;

  @override
  void initState() {
    super.initState();
    final String oneBased = '${widget.initialPage + 1}';
    _startCtrl = TextEditingController(text: oneBased);
    _endCtrl = TextEditingController(text: oneBased);
    _stemCtrl = TextEditingController(text: 'extracted');
  }

  @override
  void dispose() {
    _startCtrl.dispose();
    _endCtrl.dispose();
    _stemCtrl.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    return AlertDialog(
      title: Text('Extract Pages (1–${widget.pageCount})'),
      content: Column(
        mainAxisSize: MainAxisSize.min,
        children: <Widget>[
          Row(
            children: <Widget>[
              Expanded(
                child: TextField(
                  key: const Key('viewer-extract-start-field'),
                  controller: _startCtrl,
                  keyboardType: TextInputType.number,
                  decoration: const InputDecoration(
                    labelText: 'From Page (1-based)',
                    border: OutlineInputBorder(),
                  ),
                ),
              ),
              const SizedBox(width: AppTokens.spaceSm),
              Expanded(
                child: TextField(
                  key: const Key('viewer-extract-end-field'),
                  controller: _endCtrl,
                  keyboardType: TextInputType.number,
                  decoration: const InputDecoration(
                    labelText: 'To Page (1-based)',
                    border: OutlineInputBorder(),
                  ),
                ),
              ),
            ],
          ),
          const SizedBox(height: AppTokens.spaceSm),
          TextField(
            key: const Key('viewer-extract-stem-field'),
            controller: _stemCtrl,
            decoration: const InputDecoration(
              labelText: 'Output File Stem',
              border: OutlineInputBorder(),
            ),
          ),
        ],
      ),
      actions: <Widget>[
        TextButton(
          onPressed: () => Navigator.of(context).pop(),
          child: const Text('Cancel'),
        ),
        FilledButton(
          key: const Key('viewer-extract-confirm-button'),
          onPressed: () {
            final int? s1 = int.tryParse(_startCtrl.text.trim());
            final int? e1 = int.tryParse(_endCtrl.text.trim());
            final String stem = _stemCtrl.text.trim();
            if (s1 == null ||
                e1 == null ||
                stem.isEmpty ||
                s1 < 1 ||
                e1 < s1 ||
                e1 > widget.pageCount) {
              return;
            }
            Navigator.of(context).pop((
              startPage: s1 - 1,
              endPage: e1 - 1,
              stem: stem,
            ));
          },
          child: const Text('Extract'),
        ),
      ],
    );
  }
}

class _ProcessingInspectorPanel extends StatefulWidget {
  const _ProcessingInspectorPanel({
    required this.viewState,
    required this.onRefresh,
    required this.onToggleReadingOrder,
    required this.onToggleUncertainOnly,
    required this.onSelectBlock,
    required this.onRunOcrPage,
    required this.onRunOcrAll,
    this.onRunOcrSelected,
    this.onViewExtractedText,
    required this.onCancelOcr,
    required this.onExportSearchablePdf,
    this.onExportPreserveScanPdf,
    this.onExportEnhancedPdf,
    required this.onToggleDiagnostic,
  });

  final DocumentViewerState viewState;
  final VoidCallback onRefresh;
  final ValueChanged<bool> onToggleReadingOrder;
  final ValueChanged<bool> onToggleUncertainOnly;
  final ValueChanged<int?> onSelectBlock;
  final VoidCallback onRunOcrPage;
  final VoidCallback onRunOcrAll;
  final VoidCallback? onRunOcrSelected;
  final VoidCallback? onViewExtractedText;
  final VoidCallback onCancelOcr;
  final VoidCallback onExportSearchablePdf;
  final VoidCallback? onExportPreserveScanPdf;
  final VoidCallback? onExportEnhancedPdf;
  final Future<void> Function({
    bool? ocrLines,
    bool? layoutRegions,
    bool? figures,
    bool? tables,
    bool? transformHud,
  }) onToggleDiagnostic;

  @override
  State<_ProcessingInspectorPanel> createState() =>
      _ProcessingInspectorPanelState();
}

class _ProcessingInspectorPanelState extends State<_ProcessingInspectorPanel> {
  int _selectedTabIndex = 0;

  String _kindLabel(FfiInspectorBlockKind kind) => switch (kind) {
        FfiInspectorBlockKind.heading => 'Heading',
        FfiInspectorBlockKind.paragraph => 'Paragraph',
        FfiInspectorBlockKind.listItem => 'List item',
        FfiInspectorBlockKind.table => 'Table',
        FfiInspectorBlockKind.formula => 'Formula',
        FfiInspectorBlockKind.headerFooter => 'Header/Footer',
        FfiInspectorBlockKind.figure => 'Figure',
      };

  String _provenanceLabel(FfiInspectorProvenance provenance) =>
      switch (provenance) {
        FfiInspectorProvenance.recoveredDirect => 'Recovered (PDF)',
        FfiInspectorProvenance.recoveredOcr => 'Recovered (OCR)',
        FfiInspectorProvenance.inferredLayout => 'Inferred (Layout)',
        FfiInspectorProvenance.inferredTypography => 'Inferred (Style)',
      };

  @override
  Widget build(BuildContext context) {
    final ColorScheme colors = Theme.of(context).colorScheme;
    final TextTheme text = Theme.of(context).textTheme;
    final DocumentViewerState viewState = widget.viewState;
    final FfiPageProcessingInspection? inspection =
        viewState.pageInspection?.pageIndex == viewState.currentPageIndex
            ? viewState.pageInspection
            : null;
    final List<FfiInspectorOverlayBlock> visibleBlocks = inspection == null
        ? const <FfiInspectorOverlayBlock>[]
        : inspection.blocks
            .where(
              (FfiInspectorOverlayBlock b) =>
                  !viewState.showUncertaintyOnly ||
                  b.uncertain ||
                  b.isHandwritten,
            )
            .toList(growable: false);
    final bool ocrCompletedForPage =
        viewState.lastOcrPageResult?.pageIndex == viewState.currentPageIndex &&
            viewState.lastOcrPageResult!.fullText.trim().isNotEmpty;
    final bool isPendingScannedPage = inspection != null &&
        !ocrCompletedForPage &&
        inspection.blocks.isNotEmpty &&
        inspection.blocks.every(
          (FfiInspectorOverlayBlock b) =>
              b.kind == FfiInspectorBlockKind.figure &&
              b.textPreview.startsWith('Scanned page'),
        );

    return ColoredBox(
      key: const Key('viewer-inspector-panel'),
      color: colors.surfaceContainerLow,
      child: DefaultTabController(
        length: 2,
        initialIndex: _selectedTabIndex,
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: <Widget>[
            Padding(
              padding: const EdgeInsets.fromLTRB(
                AppTokens.spaceSm,
                AppTokens.spaceSm,
                AppTokens.spaceXs,
                AppTokens.spaceXs,
              ),
              child: Row(
                children: <Widget>[
                  Expanded(
                    child: Text(
                      'Processing Inspector',
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: text.titleSmall,
                    ),
                  ),
                  IconButton(
                    key: const Key('inspector-refresh-button'),
                    tooltip: 'Re-inspect current page',
                    onPressed:
                        viewState.isInspectingPage ? null : widget.onRefresh,
                    icon: const Icon(Icons.refresh, size: 18),
                  ),
                ],
              ),
            ),
            if (ocrCompletedForPage || inspection != null)
              Padding(
                padding: const EdgeInsets.fromLTRB(
                  AppTokens.spaceSm,
                  0,
                  AppTokens.spaceSm,
                  AppTokens.spaceXs,
                ),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: <Widget>[
                    if (ocrCompletedForPage) ...<Widget>[
                      Container(
                        key: const Key('inspector-clean-digital-ready-banner'),
                        padding: const EdgeInsets.all(AppTokens.spaceSm),
                        decoration: BoxDecoration(
                          color: colors.primaryContainer,
                          borderRadius:
                              BorderRadius.circular(AppTokens.radiusSm),
                        ),
                        child: Row(
                          children: <Widget>[
                            Icon(
                              Icons.auto_fix_high_outlined,
                              size: 18,
                              color: colors.onPrimaryContainer,
                            ),
                            const SizedBox(width: AppTokens.spaceXs),
                            Expanded(
                              child: Text(
                                switch (viewState.canvasMode) {
                                  ViewerCanvasMode.cleanDigital =>
                                    'Clean #FFFFFF Digital View active',
                                  ViewerCanvasMode.enhancedScan =>
                                    'Enhanced #FFFFFF (MRC) active',
                                  ViewerCanvasMode.originalScan =>
                                    'Local OCR complete (${viewState.lastOcrPageResult!.engineId})',
                                },
                                style: text.labelMedium?.copyWith(
                                  color: colors.onPrimaryContainer,
                                  fontWeight: FontWeight.w600,
                                ),
                              ),
                            ),
                          ],
                        ),
                      ),
                      const SizedBox(height: AppTokens.spaceXs),
                    ],
                    if (inspection != null) ...<Widget>[
                      if (isPendingScannedPage)
                        Container(
                          key: const Key(
                            'inspector-scanned-pending-ocr-banner',
                          ),
                          padding: const EdgeInsets.all(AppTokens.spaceSm),
                          decoration: BoxDecoration(
                            color: colors.secondaryContainer,
                            borderRadius:
                                BorderRadius.circular(AppTokens.radiusSm),
                          ),
                          child: Row(
                            crossAxisAlignment: CrossAxisAlignment.start,
                            children: <Widget>[
                              Icon(
                                Icons.document_scanner_outlined,
                                size: 18,
                                color: colors.onSecondaryContainer,
                              ),
                              const SizedBox(width: AppTokens.spaceXs),
                              Expanded(
                                child: Column(
                                  crossAxisAlignment: CrossAxisAlignment.start,
                                  children: <Widget>[
                                    Text(
                                      'Scanned page — OCR pending',
                                      style: text.labelMedium?.copyWith(
                                        color: colors.onSecondaryContainer,
                                        fontWeight: FontWeight.w600,
                                      ),
                                    ),
                                    const SizedBox(height: 2),
                                    Text(
                                      'No embedded text layer found. Local OCR is needed to extract text, layout, and tables.',
                                      style: text.bodySmall?.copyWith(
                                        color: colors.onSecondaryContainer,
                                      ),
                                    ),
                                  ],
                                ),
                              ),
                            ],
                          ),
                        )
                      else
                        Align(
                          alignment: Alignment.centerLeft,
                          child: FittedBox(
                            fit: BoxFit.scaleDown,
                            alignment: Alignment.centerLeft,
                            child: OcrUncertaintyBadge(
                              report: inspection.uncertaintyReport,
                              meanConfidence: inspection.meanConfidence,
                              uncertainRegionCount: inspection.uncertainCount,
                            ),
                          ),
                        ),
                      const SizedBox(height: AppTokens.spaceXs),
                      Wrap(
                        spacing: AppTokens.spaceXs,
                        runSpacing: AppTokens.spaceXs,
                        children: <Widget>[
                          Chip(
                            visualDensity: VisualDensity.compact,
                            label: Text(
                              'Mean ${(inspection.meanConfidence * 100).round()}%',
                            ),
                          ),
                          Chip(
                            visualDensity: VisualDensity.compact,
                            label: Text(
                              'Direct ${inspection.recoveredDirectCount}',
                            ),
                          ),
                          if (inspection.recoveredOcrCount > 0)
                            Chip(
                              visualDensity: VisualDensity.compact,
                              label: Text('OCR ${inspection.recoveredOcrCount}'),
                            ),
                          Chip(
                            visualDensity: VisualDensity.compact,
                            label: Text('Inferred ${inspection.inferredCount}'),
                          ),
                          Chip(
                            visualDensity: VisualDensity.compact,
                            label: Text(
                              'Uncertain ${inspection.uncertainCount}',
                            ),
                          ),
                        ],
                      ),
                    ],
                  ],
                ),
              ),
            const Divider(height: 1),
            TabBar(
              key: const Key('viewer-inspector-tabs'),
              labelPadding: const EdgeInsets.symmetric(horizontal: 6),
              onTap: (int idx) {
                setState(() => _selectedTabIndex = idx);
              },
              tabs: const <Widget>[
                Tab(
                  key: Key('inspector-tab-actions'),
                  child: Text(
                    'Actions & Profile',
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                  ),
                ),
                Tab(
                  key: Key('inspector-tab-blocks'),
                  child: Text(
                    'Blocks & Diagnostics',
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                  ),
                ),
              ],
            ),
            Expanded(
              child: SingleChildScrollView(
                key: const Key('viewer-inspector-scroll'),
                padding: const EdgeInsets.all(AppTokens.spaceSm),
                child: _selectedTabIndex == 0
                    ? Column(
                        key: const Key('inspector-actions-tab-view'),
                        crossAxisAlignment: CrossAxisAlignment.stretch,
                        children: <Widget>[
                          Wrap(
                            spacing: AppTokens.spaceXs,
                            runSpacing: AppTokens.spaceXs,
                            children: <Widget>[
                              FilledButton.tonalIcon(
                                key: const Key('inspector-ocr-page-button'),
                                onPressed: viewState.isRunningOcr
                                    ? null
                                    : widget.onRunOcrPage,
                                icon: const Icon(
                                  Icons.document_scanner_outlined,
                                  size: 16,
                                ),
                                label: const Text('OCR Page'),
                              ),
                              if (!viewState.isImageDocument &&
                                  viewState.workspaceDocId != null)
                                OutlinedButton.icon(
                                  key: const Key('inspector-ocr-all-button'),
                                  onPressed: viewState.isRunningOcr
                                      ? null
                                      : widget.onRunOcrAll,
                                  icon: const Icon(
                                    Icons.auto_stories_outlined,
                                    size: 16,
                                  ),
                                  label: const Text('OCR All'),
                                ),
                              if (!viewState.isImageDocument &&
                                  viewState.document != null &&
                                  widget.onRunOcrSelected != null)
                                OutlinedButton.icon(
                                  key: const Key(
                                    'inspector-ocr-selected-button',
                                  ),
                                  onPressed: viewState.isRunningOcr
                                      ? null
                                      : widget.onRunOcrSelected,
                                  icon: const Icon(
                                    Icons.filter_none_outlined,
                                    size: 16,
                                  ),
                                  label: const Text('OCR Selected'),
                                ),
                              if (viewState.document != null ||
                                  viewState.isImageDocument)
                                OutlinedButton.icon(
                                  key: const Key(
                                    'inspector-export-searchable-button',
                                  ),
                                  onPressed: viewState.isRunningOcr
                                      ? null
                                      : widget.onExportSearchablePdf,
                                  icon: const Icon(
                                    Icons.picture_as_pdf_outlined,
                                    size: 16,
                                  ),
                                  label: const Text('Clean Digital PDF'),
                                ),
                              if ((viewState.document != null ||
                                      viewState.isImageDocument) &&
                                  widget.onExportPreserveScanPdf != null)
                                OutlinedButton.icon(
                                  key: const Key(
                                    'inspector-export-preserve-scan-button',
                                  ),
                                  onPressed: viewState.isRunningOcr
                                      ? null
                                      : widget.onExportPreserveScanPdf,
                                  icon: const Icon(
                                    Icons.layers_outlined,
                                    size: 16,
                                  ),
                                  label: const Text('Preserve Scan'),
                                ),
                              if ((viewState.document != null ||
                                      viewState.isImageDocument) &&
                                  widget.onExportEnhancedPdf != null)
                                OutlinedButton.icon(
                                  key: const Key(
                                    'inspector-export-enhanced-button',
                                  ),
                                  onPressed: viewState.isRunningOcr
                                      ? null
                                      : widget.onExportEnhancedPdf,
                                  icon: const Icon(
                                    Icons.tune_outlined,
                                    size: 16,
                                  ),
                                  label: const Text('Enhanced 3 Tr PDF'),
                                ),
                              if (widget.onViewExtractedText != null)
                                OutlinedButton.icon(
                                  key: const Key('inspector-view-text-button'),
                                  onPressed: widget.onViewExtractedText,
                                  icon: const Icon(
                                    Icons.text_snippet_outlined,
                                    size: 16,
                                  ),
                                  label: const Text('View Text'),
                                ),
                            ],
                          ),
                          const SizedBox(height: AppTokens.spaceXs),
                          const ProcessingProfileSelectorBar(compact: true),
                          if (viewState.isRunningOcr) ...<Widget>[
                            const SizedBox(height: AppTokens.spaceXs),
                            Container(
                              key: const Key('inspector-ocr-progress-banner'),
                              padding: const EdgeInsets.all(AppTokens.spaceXs),
                              decoration: BoxDecoration(
                                color: colors.surfaceContainerHighest,
                                borderRadius:
                                    BorderRadius.circular(AppTokens.radiusSm),
                              ),
                              child: Column(
                                crossAxisAlignment: CrossAxisAlignment.stretch,
                                children: <Widget>[
                                  Row(
                                    children: <Widget>[
                                      Expanded(
                                        child: Text(
                                          viewState.ocrTotalPages > 0
                                              ? 'OCR ${viewState.ocrCompletedPages}/${viewState.ocrTotalPages} pages...'
                                              : 'Running offline OCR...',
                                          style: text.labelSmall,
                                        ),
                                      ),
                                      if (viewState.activeOcrJobId != null)
                                        TextButton(
                                          key: const Key(
                                            'inspector-ocr-cancel-button',
                                          ),
                                          onPressed: widget.onCancelOcr,
                                          child: const Text('Cancel'),
                                        ),
                                    ],
                                  ),
                                  LinearProgressIndicator(
                                    value: viewState.ocrTotalPages > 0
                                        ? (viewState.ocrCompletedPages /
                                                viewState.ocrTotalPages)
                                            .clamp(0.0, 1.0)
                                        : null,
                                  ),
                                ],
                              ),
                            ),
                          ],
                          if (viewState.ocrStatusMessage != null) ...<Widget>[
                            const SizedBox(height: AppTokens.spaceXs),
                            Container(
                              key: const Key('inspector-ocr-status-banner'),
                              padding: const EdgeInsets.all(AppTokens.spaceXs),
                              decoration: BoxDecoration(
                                color: colors.surfaceContainerHighest,
                                borderRadius:
                                    BorderRadius.circular(AppTokens.radiusSm),
                              ),
                              child: Text(
                                viewState.ocrStatusMessage!,
                                style: text.bodySmall,
                              ),
                            ),
                          ],
                          if (viewState.lastOcrPageResult != null &&
                              viewState.lastOcrPageResult!.pageIndex ==
                                  viewState.currentPageIndex) ...<Widget>[
                            const SizedBox(height: AppTokens.spaceXs),
                            Container(
                              key: const Key('inspector-ocr-result-card'),
                              constraints: const BoxConstraints(maxHeight: 160),
                              padding: const EdgeInsets.all(AppTokens.spaceXs),
                              decoration: BoxDecoration(
                                color: colors.surface,
                                border: Border.all(
                                  color: colors.outlineVariant,
                                ),
                                borderRadius:
                                    BorderRadius.circular(AppTokens.radiusSm),
                              ),
                              child: SingleChildScrollView(
                                child: Column(
                                  crossAxisAlignment: CrossAxisAlignment.start,
                                  children: <Widget>[
                                    Text(
                                      'OCR Text (${viewState.lastOcrPageResult!.engineId} · ${(viewState.lastOcrPageResult!.meanConfidence * 100).round()}%${viewState.lastOcrPageResult!.indexedInFts ? ' · FTS5' : ''})',
                                      style: text.labelSmall?.copyWith(
                                        fontWeight: FontWeight.w600,
                                      ),
                                    ),
                                    const SizedBox(height: 4),
                                    SelectableText(
                                      viewState.lastOcrPageResult!.fullText
                                              .trim()
                                              .isEmpty
                                          ? '(No text blocks recovered on this page)'
                                          : viewState
                                              .lastOcrPageResult!.fullText,
                                      style: text.bodySmall,
                                    ),
                                  ],
                                ),
                              ),
                            ),
                          ],
                        ],
                      )
                    : Column(
                        key: const Key('inspector-blocks-tab-view'),
                        crossAxisAlignment: CrossAxisAlignment.stretch,
                        children: <Widget>[
                          Row(
                            children: <Widget>[
                              Expanded(
                                child: Text(
                                  'Reading order',
                                  style: text.bodySmall,
                                  overflow: TextOverflow.ellipsis,
                                ),
                              ),
                              Switch(
                                key: const Key(
                                  'inspector-reading-order-toggle',
                                ),
                                value: viewState.showReadingOrderOverlay,
                                onChanged: widget.onToggleReadingOrder,
                              ),
                            ],
                          ),
                          Row(
                            children: <Widget>[
                              Expanded(
                                child: Text(
                                  'Uncertain only',
                                  style: text.bodySmall,
                                  overflow: TextOverflow.ellipsis,
                                ),
                              ),
                              Switch(
                                key: const Key(
                                  'inspector-uncertain-only-toggle',
                                ),
                                value: viewState.showUncertaintyOnly,
                                onChanged: widget.onToggleUncertainOnly,
                              ),
                            ],
                          ),
                          const Divider(height: 12),
                          if (viewState.isInspectingPage && inspection == null)
                            const Padding(
                              padding: EdgeInsets.symmetric(
                                vertical: AppTokens.spaceLg,
                              ),
                              child: Center(child: CircularProgressIndicator()),
                            )
                          else if (inspection == null)
                            Padding(
                              padding: const EdgeInsets.symmetric(
                                vertical: AppTokens.spaceMd,
                              ),
                              child: Center(
                                child: Text(
                                  'Tap refresh to inspect OCR, layout blocks, and confidence overlays.',
                                  style: text.bodySmall?.copyWith(
                                    color: colors.onSurfaceVariant,
                                  ),
                                ),
                              ),
                            )
                          else if (visibleBlocks.isEmpty)
                            Padding(
                              padding: const EdgeInsets.symmetric(
                                vertical: AppTokens.spaceMd,
                              ),
                              child: Center(
                                child: Text(
                                  viewState.showUncertaintyOnly
                                      ? 'No uncertain or handwritten regions detected on this page.'
                                      : 'No layout blocks detected on this page.',
                                  style: text.bodySmall?.copyWith(
                                    color: colors.onSurfaceVariant,
                                  ),
                                ),
                              ),
                            )
                          else
                            for (int index = 0;
                                index < visibleBlocks.length;
                                index++) ...<Widget>[
                              if (index > 0)
                                const SizedBox(height: AppTokens.spaceXs),
                              Builder(
                                builder: (BuildContext context) {
                                  final FfiInspectorOverlayBlock blk =
                                      visibleBlocks[index];
                                  final bool selected =
                                      viewState.highlightedBlockOrder ==
                                          blk.readingOrder;
                                  final Color accent =
                                      _inspectorOverlayColor(blk);
                                  return Material(
                                    key: Key(
                                      'inspector-block-item-${blk.readingOrder}',
                                    ),
                                    color: selected
                                        ? accent.withValues(alpha: 0.14)
                                        : colors.surface,
                                    shape: RoundedRectangleBorder(
                                      borderRadius: BorderRadius.circular(
                                        AppTokens.radiusSm,
                                      ),
                                      side: BorderSide(
                                        color: selected
                                            ? accent
                                            : colors.outlineVariant,
                                        width: selected ? 1.5 : 1,
                                      ),
                                    ),
                                    child: InkWell(
                                      borderRadius: BorderRadius.circular(
                                        AppTokens.radiusSm,
                                      ),
                                      onTap: () => widget
                                          .onSelectBlock(blk.readingOrder),
                                      child: Padding(
                                        padding: const EdgeInsets.all(
                                          AppTokens.spaceXs,
                                        ),
                                        child: Column(
                                          crossAxisAlignment:
                                              CrossAxisAlignment.start,
                                          children: <Widget>[
                                            Wrap(
                                              spacing: AppTokens.spaceXs,
                                              crossAxisAlignment:
                                                  WrapCrossAlignment.center,
                                              children: <Widget>[
                                                Container(
                                                  padding: const EdgeInsets
                                                      .symmetric(
                                                    horizontal: 5,
                                                    vertical: 1,
                                                  ),
                                                  decoration: BoxDecoration(
                                                    color: accent,
                                                    borderRadius:
                                                        BorderRadius.circular(
                                                      4,
                                                    ),
                                                  ),
                                                  child: Text(
                                                    '#${blk.readingOrder + 1}',
                                                    style: const TextStyle(
                                                      color: Colors.white,
                                                      fontSize: 11,
                                                      fontWeight:
                                                          FontWeight.w700,
                                                    ),
                                                  ),
                                                ),
                                                Text(
                                                  _kindLabel(blk.kind),
                                                  style: text.labelMedium
                                                      ?.copyWith(
                                                    fontWeight: FontWeight.w600,
                                                  ),
                                                ),
                                                Text(
                                                  '${(blk.confidence * 100).round()}%',
                                                  style:
                                                      text.labelSmall?.copyWith(
                                                    color: accent,
                                                    fontWeight: FontWeight.w700,
                                                  ),
                                                ),
                                              ],
                                            ),
                                            const SizedBox(height: 3),
                                            Text(
                                              _provenanceLabel(blk.provenance),
                                              style: text.labelSmall?.copyWith(
                                                color: colors.onSurfaceVariant,
                                              ),
                                            ),
                                            if (blk.textPreview
                                                .isNotEmpty) ...<Widget>[
                                              const SizedBox(height: 3),
                                              Text(
                                                blk.textPreview,
                                                maxLines: 2,
                                                overflow: TextOverflow.ellipsis,
                                                style: text.bodySmall,
                                              ),
                                            ],
                                          ],
                                        ),
                                      ),
                                    ),
                                  );
                                },
                              ),
                            ],
                          const Divider(height: 16),
                          Text(
                            'Diagnostic Overlays',
                            key: const Key(
                              'viewer-inspector-diagnostics-section',
                            ),
                            style: text.labelMedium
                                ?.copyWith(fontWeight: FontWeight.w600),
                          ),
                          if (inspection != null &&
                              !isPendingScannedPage) ...<Widget>[
                            const SizedBox(height: 4),
                            Builder(
                              builder: (BuildContext context) {
                                final ViewerPageStructureCounts counts =
                                    viewState.structureCounts;
                                Widget buildCountPill(Key key, String label) {
                                  return Container(
                                    key: key,
                                    padding: const EdgeInsets.symmetric(
                                      horizontal: 8,
                                      vertical: 3,
                                    ),
                                    decoration: BoxDecoration(
                                      color: colors.surfaceContainerHighest,
                                      borderRadius: BorderRadius.circular(
                                        AppTokens.radiusSm,
                                      ),
                                    ),
                                    child: Text(
                                      label,
                                      style: text.labelSmall,
                                    ),
                                  );
                                }

                                return Wrap(
                                  spacing: AppTokens.spaceXs,
                                  runSpacing: 4,
                                  children: <Widget>[
                                    buildCountPill(
                                      const Key('inspector-figure-count-chip'),
                                      'Figures ${counts.figureCount}',
                                    ),
                                    buildCountPill(
                                      const Key(
                                        'inspector-paragraph-count-chip',
                                      ),
                                      'Paragraphs ${counts.paragraphCount}',
                                    ),
                                    buildCountPill(
                                      const Key('inspector-line-count-chip'),
                                      'Lines ${counts.lineCount}',
                                    ),
                                  ],
                                );
                              },
                            ),
                          ],
                          Row(
                            children: <Widget>[
                              Expanded(
                                child: Text(
                                  'OCR lines (DBNet)',
                                  style: text.bodySmall,
                                  overflow: TextOverflow.ellipsis,
                                ),
                              ),
                              Switch(
                                key: const Key(
                                  'inspector-diag-ocr-lines-toggle',
                                ),
                                value: viewState.showDiagOcrLines,
                                onChanged: (bool v) =>
                                    widget.onToggleDiagnostic(ocrLines: v),
                              ),
                            ],
                          ),
                          Row(
                            children: <Widget>[
                              Expanded(
                                child: Text(
                                  'Layout regions',
                                  style: text.bodySmall,
                                  overflow: TextOverflow.ellipsis,
                                ),
                              ),
                              Switch(
                                key: const Key('inspector-diag-layout-toggle'),
                                value: viewState.showDiagLayoutRegions,
                                onChanged: (bool v) =>
                                    widget.onToggleDiagnostic(layoutRegions: v),
                              ),
                            ],
                          ),
                          Row(
                            children: <Widget>[
                              Expanded(
                                child: Text(
                                  'Figure regions',
                                  style: text.bodySmall,
                                  overflow: TextOverflow.ellipsis,
                                ),
                              ),
                              Switch(
                                key: const Key('inspector-diag-figures-toggle'),
                                value: viewState.showDiagFigures,
                                onChanged: (bool v) =>
                                    widget.onToggleDiagnostic(figures: v),
                              ),
                            ],
                          ),
                          Row(
                            children: <Widget>[
                              Expanded(
                                child: Text(
                                  'Table regions',
                                  style: text.bodySmall,
                                  overflow: TextOverflow.ellipsis,
                                ),
                              ),
                              Switch(
                                key: const Key('inspector-diag-tables-toggle'),
                                value: viewState.showDiagTables,
                                onChanged: (bool v) =>
                                    widget.onToggleDiagnostic(tables: v),
                              ),
                            ],
                          ),
                          Row(
                            children: <Widget>[
                              Expanded(
                                child: Text(
                                  'Coord transform HUD',
                                  style: text.bodySmall,
                                  overflow: TextOverflow.ellipsis,
                                ),
                              ),
                              Switch(
                                key: const Key(
                                  'inspector-diag-transform-toggle',
                                ),
                                value: viewState.showDiagTransformHud,
                                onChanged: (bool v) =>
                                    widget.onToggleDiagnostic(transformHud: v),
                              ),
                            ],
                          ),
                        ],
                      ),
              ),
            ),
          ],
        ),
      ),
    );
  }
}

enum _ReconstructSubView { diffs, markdown, json }

class _ReconstructAndDiffPanel extends StatefulWidget {
  const _ReconstructAndDiffPanel({
    required this.viewState,
    required this.onRefresh,
    required this.onToggleComments,
    required this.onToggleOflFonts,
    required this.onJumpToPage,
    required this.onSelectDiffHighlight,
    required this.onHoverDiffHighlight,
    required this.onToggleSplitDiffCanvas,
    required this.onExportFormat,
  });

  final DocumentViewerState viewState;
  final VoidCallback onRefresh;
  final ValueChanged<bool> onToggleComments;
  final ValueChanged<bool> onToggleOflFonts;
  final Future<void> Function(int pageIndex) onJumpToPage;
  final ValueChanged<int?> onSelectDiffHighlight;
  final ValueChanged<int?> onHoverDiffHighlight;
  final VoidCallback onToggleSplitDiffCanvas;
  final ValueChanged<FfiReconstructFormat> onExportFormat;

  @override
  State<_ReconstructAndDiffPanel> createState() =>
      _ReconstructAndDiffPanelState();
}

class _ReconstructAndDiffPanelState extends State<_ReconstructAndDiffPanel> {
  _ReconstructSubView _subView = _ReconstructSubView.diffs;

  Widget _buildMetricPill(
    BuildContext context, {
    required String label,
    Color? accent,
  }) {
    final ColorScheme colors = Theme.of(context).colorScheme;
    final TextTheme text = Theme.of(context).textTheme;
    return Container(
      padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 3),
      decoration: BoxDecoration(
        color: accent != null
            ? accent.withValues(alpha: 0.12)
            : colors.surfaceContainerHighest,
        borderRadius: BorderRadius.circular(AppTokens.radiusSm),
        border: Border.all(
          color: accent?.withValues(alpha: 0.45) ?? colors.outlineVariant,
        ),
      ),
      child: Text(
        label,
        style: text.labelSmall?.copyWith(
          color: accent ?? colors.onSurface,
          fontWeight: FontWeight.w600,
        ),
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    final DocumentViewerState viewState = widget.viewState;
    final FfiReconstructionReport? report = viewState.reconstructReport;
    final ColorScheme colors = Theme.of(context).colorScheme;
    final TextTheme text = Theme.of(context).textTheme;
    final bool canRun =
        viewState.document != null && !viewState.isImageDocument;

    return Container(
      key: const Key('viewer-reconstruct-panel'),
      color: colors.surfaceContainerLow,
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: <Widget>[
          Padding(
            padding: const EdgeInsets.fromLTRB(
              AppTokens.spaceSm,
              AppTokens.spaceSm,
              AppTokens.spaceXs,
              AppTokens.spaceXs,
            ),
            child: Row(
              children: <Widget>[
                Expanded(
                  child: Text(
                    'Reconstruct & Diff',
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: text.titleSmall,
                  ),
                ),
                IconButton(
                  key: const Key('reconstruct-refresh-button'),
                  tooltip: 'Re-run semantic reconstruction & diff',
                  onPressed:
                      canRun && !viewState.isReconstructing ? widget.onRefresh : null,
                  icon: const Icon(Icons.refresh, size: 18),
                ),
              ],
            ),
          ),
          const Divider(height: 1),
          Expanded(
            child: SingleChildScrollView(
              key: const Key('reconstruct-panel-scroll'),
              padding: const EdgeInsets.all(AppTokens.spaceSm),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: <Widget>[
                        if (viewState.reconstructStatusMessage != null) ...<Widget>[
                          Container(
                            key: const Key('reconstruct-status-banner'),
                            padding: const EdgeInsets.all(AppTokens.spaceXs),
                            decoration: BoxDecoration(
                              color: colors.secondaryContainer,
                              borderRadius:
                                  BorderRadius.circular(AppTokens.radiusSm),
                            ),
                            child: Text(
                              viewState.reconstructStatusMessage!,
                              style: text.bodySmall?.copyWith(
                                color: colors.onSecondaryContainer,
                              ),
                            ),
                          ),
                          const SizedBox(height: AppTokens.spaceXs),
                        ],
                        Wrap(
                          spacing: AppTokens.spaceXs,
                          runSpacing: AppTokens.spaceXs,
                          children: <Widget>[
                            FilterChip(
                              key: const Key('reconstruct-toggle-comments'),
                              label: const Text('Comments'),
                              selected: viewState.reconstructIncludeComments,
                              onSelected: viewState.isReconstructing
                                  ? null
                                  : widget.onToggleComments,
                            ),
                            FilterChip(
                              key: const Key('reconstruct-toggle-ofl'),
                              label: const Text('OFL Fonts'),
                              selected: viewState.reconstructEmbedOflFonts,
                              onSelected: viewState.isReconstructing
                                  ? null
                                  : widget.onToggleOflFonts,
                            ),
                          ],
                        ),
                        const SizedBox(height: AppTokens.spaceXs),
                        Text(
                          'Offline Export Artifacts',
                          style: text.labelMedium?.copyWith(
                            color: colors.onSurfaceVariant,
                            fontWeight: FontWeight.w600,
                          ),
                        ),
                        const SizedBox(height: 4),
                        Wrap(
                          spacing: AppTokens.spaceXs,
                          runSpacing: AppTokens.spaceXs,
                          children: <Widget>[
                            FilledButton.tonalIcon(
                              key: const Key('reconstruct-export-docx-btn'),
                              onPressed: canRun && !viewState.isReconstructing
                                  ? () => widget.onExportFormat(
                                        FfiReconstructFormat.docx,
                                      )
                                  : null,
                              icon: const Icon(Icons.description_outlined, size: 16),
                              label: const Text('Export DOCX'),
                            ),
                            OutlinedButton.icon(
                              key: const Key('reconstruct-export-pdf-btn'),
                              onPressed: canRun && !viewState.isReconstructing
                                  ? () => widget.onExportFormat(
                                        FfiReconstructFormat.reconstructedPdf,
                                      )
                                  : null,
                              icon: const Icon(Icons.picture_as_pdf_outlined, size: 16),
                              label: const Text('Editable PDF'),
                            ),
                            OutlinedButton.icon(
                              key: const Key('reconstruct-export-md-btn'),
                              onPressed: canRun && !viewState.isReconstructing
                                  ? () => widget.onExportFormat(
                                        FfiReconstructFormat.markdown,
                                      )
                                  : null,
                              icon: const Icon(Icons.code_outlined, size: 16),
                              label: const Text('Markdown'),
                            ),
                            OutlinedButton.icon(
                              key: const Key('reconstruct-export-html-btn'),
                              onPressed: canRun && !viewState.isReconstructing
                                  ? () => widget.onExportFormat(
                                        FfiReconstructFormat.html,
                                      )
                                  : null,
                              icon: const Icon(Icons.html_outlined, size: 16),
                              label: const Text('HTML5'),
                            ),
                            OutlinedButton.icon(
                              key: const Key('reconstruct-export-json-btn'),
                              onPressed: canRun && !viewState.isReconstructing
                                  ? () => widget.onExportFormat(
                                        FfiReconstructFormat.diffJson,
                                      )
                                  : null,
                              icon: const Icon(Icons.data_object_outlined, size: 16),
                              label: const Text('Diff JSON'),
                            ),
                            OutlinedButton.icon(
                              key: const Key('reconstruct-export-csv-btn'),
                              onPressed: canRun && !viewState.isReconstructing
                                  ? () => widget.onExportFormat(
                                        FfiReconstructFormat.csvTables,
                                      )
                                  : null,
                              icon: const Icon(Icons.table_chart_outlined, size: 16),
                              label: const Text('CSV'),
                            ),
                            OutlinedButton.icon(
                              key: const Key('reconstruct-export-tsv-btn'),
                              onPressed: canRun && !viewState.isReconstructing
                                  ? () => widget.onExportFormat(
                                        FfiReconstructFormat.tsvTables,
                                      )
                                  : null,
                              icon: const Icon(Icons.view_column_outlined, size: 16),
                              label: const Text('TSV'),
                            ),
                            OutlinedButton.icon(
                              key: const Key('reconstruct-export-xlsx-btn'),
                              onPressed: canRun && !viewState.isReconstructing
                                  ? () => widget.onExportFormat(
                                        FfiReconstructFormat.xlsxTables,
                                      )
                                  : null,
                              icon: const Icon(Icons.grid_on_outlined, size: 16),
                              label: const Text('XLSX'),
                            ),
                          ],
                        ),
                        const SizedBox(height: AppTokens.spaceSm),
                        if (report == null)
                          Card(
                            key: const Key('reconstruct-empty-card'),
                            margin: EdgeInsets.zero,
                            child: Padding(
                              padding: const EdgeInsets.all(AppTokens.spaceSm),
                              child: Column(
                                crossAxisAlignment: CrossAxisAlignment.stretch,
                                children: <Widget>[
                                  Text(
                                    'Semantic Reconstruction Preview',
                                    style: text.labelLarge,
                                  ),
                                  const SizedBox(height: 4),
                                  Text(
                                    'Rebuilds paragraphs, tables, figures, provenance tags, and SSIM/text similarity diffs offline.',
                                    style: text.bodySmall,
                                  ),
                                  const SizedBox(height: AppTokens.spaceXs),
                                  FilledButton.icon(
                                    key: const Key('reconstruct-run-preview-btn'),
                                    onPressed: canRun &&
                                            !viewState.isReconstructing
                                        ? widget.onRefresh
                                        : null,
                                    icon: const Icon(Icons.play_arrow, size: 18),
                                    label: const Text('Run Preview Diff'),
                                  ),
                                ],
                              ),
                            ),
                          )
                        else ...<Widget>[
                          Wrap(
                            key: const Key('reconstruct-metrics-summary'),
                            spacing: 6,
                            runSpacing: 6,
                            children: <Widget>[
                              _buildMetricPill(
                                context,
                                label: report.passed
                                    ? 'Gate Passed'
                                    : '${report.failureReasons.length} Warning(s)',
                                accent: report.passed
                                    ? const Color(0xFF15803D)
                                    : const Color(0xFFB45309),
                              ),
                              if (report.meanPdfTextSimilarity != null)
                                _buildMetricPill(
                                  context,
                                  label:
                                      'PDF ${(report.meanPdfTextSimilarity! * 100).toStringAsFixed(1)}%',
                                ),
                              if (report.docxTextSimilarity != null)
                                _buildMetricPill(
                                  context,
                                  label:
                                      'DOCX ${(report.docxTextSimilarity! * 100).toStringAsFixed(1)}%',
                                ),
                              if (report.meanVisualSsim != null)
                                _buildMetricPill(
                                  context,
                                  label:
                                      'SSIM ${report.meanVisualSsim!.toStringAsFixed(3)}',
                                ),
                              if (report.meanVisualPsnrDb != null)
                                _buildMetricPill(
                                  context,
                                  label:
                                      'PSNR ${report.meanVisualPsnrDb!.toStringAsFixed(1)} dB',
                                ),
                              _buildMetricPill(
                                context,
                                label: 'Direct ${report.directBlocksCount}',
                              ),
                              _buildMetricPill(
                                context,
                                label: 'OCR ${report.ocrBlocksCount}',
                              ),
                              _buildMetricPill(
                                context,
                                label: 'Inferred ${report.inferredBlocksCount}',
                              ),
                              _buildMetricPill(
                                context,
                                label: 'Tables ${report.tableCount}',
                              ),
                              _buildMetricPill(
                                context,
                                label: 'Uncertain ${report.uncertainSpansCount}',
                                accent: report.uncertainSpansCount > 0
                                    ? const Color(0xFFD97706)
                                    : null,
                              ),
                            ],
                          ),
                          const SizedBox(height: AppTokens.spaceXs),
                          Wrap(
                            spacing: AppTokens.spaceXs,
                            runSpacing: AppTokens.spaceXs,
                            children: <Widget>[
                              ChoiceChip(
                                key: const Key('reconstruct-subview-diffs'),
                                label: const Text('Diffs'),
                                selected: _subView == _ReconstructSubView.diffs,
                                onSelected: (_) => setState(
                                  () => _subView = _ReconstructSubView.diffs,
                                ),
                              ),
                              ChoiceChip(
                                key: const Key('reconstruct-subview-markdown'),
                                label: const Text('Markdown'),
                                selected:
                                    _subView == _ReconstructSubView.markdown,
                                onSelected: (_) => setState(
                                  () => _subView = _ReconstructSubView.markdown,
                                ),
                              ),
                              ChoiceChip(
                                key: const Key('reconstruct-subview-json'),
                                label: const Text('JSON'),
                                selected: _subView == _ReconstructSubView.json,
                                onSelected: (_) => setState(
                                  () => _subView = _ReconstructSubView.json,
                                ),
                              ),
                              FilterChip(
                                key: const Key('reconstruct-split-diff-toggle'),
                                avatar: const Icon(Icons.compare_outlined, size: 16),
                                label: const Text('Split Diff Canvas'),
                                selected: viewState.showSplitDiffCanvas,
                                onSelected: (_) =>
                                    widget.onToggleSplitDiffCanvas(),
                              ),
                            ],
                          ),
                          const SizedBox(height: AppTokens.spaceXs),
                          if (_subView == _ReconstructSubView.diffs) ...<Widget>[
                            if (report.failureReasons.isNotEmpty) ...<Widget>[
                              Container(
                                key: const Key('reconstruct-warnings-box'),
                                padding: const EdgeInsets.all(AppTokens.spaceXs),
                                decoration: BoxDecoration(
                                  color: colors.errorContainer,
                                  borderRadius:
                                      BorderRadius.circular(AppTokens.radiusSm),
                                ),
                                child: Text(
                                  report.failureReasons.join('\n'),
                                  style: text.bodySmall?.copyWith(
                                    color: colors.onErrorContainer,
                                  ),
                                ),
                              ),
                              const SizedBox(height: AppTokens.spaceXs),
                            ],
                            for (final FfiReconstructPageDiff p in report.pages)
                              Padding(
                                padding: const EdgeInsets.only(bottom: 6),
                                child: Material(
                                  key: Key('reconstruct-page-diff-${p.pageIndex}'),
                                  color: colors.surface,
                                  shape: RoundedRectangleBorder(
                                    borderRadius: BorderRadius.circular(
                                      AppTokens.radiusSm,
                                    ),
                                    side: BorderSide(color: colors.outlineVariant),
                                  ),
                                  child: InkWell(
                                    borderRadius: BorderRadius.circular(
                                      AppTokens.radiusSm,
                                    ),
                                    onTap: () => widget.onJumpToPage(p.pageIndex),
                                    child: Padding(
                                      padding:
                                          const EdgeInsets.all(AppTokens.spaceXs),
                                      child: Column(
                                        crossAxisAlignment:
                                            CrossAxisAlignment.start,
                                        children: <Widget>[
                                          Text(
                                            'Page ${p.pageIndex + 1}',
                                            style: text.labelMedium?.copyWith(
                                              fontWeight: FontWeight.w700,
                                            ),
                                          ),
                                          const SizedBox(height: 2),
                                          Text(
                                            <String>[
                                              if (p.pdfTextSimilarity != null)
                                                'Text ${(p.pdfTextSimilarity! * 100).toStringAsFixed(1)}%',
                                              if (p.visualSsim != null)
                                                'SSIM ${p.visualSsim!.toStringAsFixed(3)}',
                                              if (p.visualPsnrDb != null)
                                                'PSNR ${p.visualPsnrDb!.toStringAsFixed(1)}dB',
                                              'Missing ${p.missingTokensCount}',
                                            ].join(' · '),
                                            style: text.bodySmall,
                                          ),
                                        ],
                                      ),
                                    ),
                                  ),
                                ),
                              ),
                            if (report.highlightedSpans.isEmpty)
                              Text(
                                'No uncertain or flagged diff spans.',
                                style: text.bodySmall?.copyWith(
                                  color: colors.onSurfaceVariant,
                                ),
                              )
                            else ...<Widget>[
                              const SizedBox(height: 4),
                              Text(
                                'Flagged Provenance & Uncertain Spans (${report.highlightedSpans.length})',
                                style: text.labelMedium?.copyWith(
                                  color: colors.onSurfaceVariant,
                                  fontWeight: FontWeight.w600,
                                ),
                              ),
                              const SizedBox(height: 4),
                              for (final FfiReconstructHighlightSpan span
                                  in report.highlightedSpans)
                                Padding(
                                  padding: const EdgeInsets.only(bottom: 6),
                                  child: MouseRegion(
                                    onEnter: (_) => widget.onHoverDiffHighlight(
                                      span.readingOrder,
                                    ),
                                    onExit: (_) =>
                                        widget.onHoverDiffHighlight(null),
                                    child: Material(
                                      key: Key(
                                        'reconstruct-span-item-${span.readingOrder}',
                                      ),
                                      color: (viewState.highlightedDiffOrder ==
                                                  span.readingOrder ||
                                              viewState.hoveredDiffOrder ==
                                                  span.readingOrder)
                                          ? const Color(0xFFD97706)
                                              .withValues(alpha: 0.16)
                                          : colors.surface,
                                      shape: RoundedRectangleBorder(
                                        borderRadius: BorderRadius.circular(
                                          AppTokens.radiusSm,
                                        ),
                                        side: BorderSide(
                                          color:
                                              (viewState.highlightedDiffOrder ==
                                                          span.readingOrder ||
                                                      viewState.hoveredDiffOrder ==
                                                          span.readingOrder)
                                                  ? const Color(0xFFD97706)
                                                  : colors.outlineVariant,
                                        ),
                                      ),
                                      child: InkWell(
                                        borderRadius: BorderRadius.circular(
                                          AppTokens.radiusSm,
                                        ),
                                        onTap: () async {
                                          if (viewState.currentPageIndex !=
                                              span.pageIndex) {
                                            await widget.onJumpToPage(
                                              span.pageIndex,
                                            );
                                          }
                                          widget.onSelectDiffHighlight(
                                            span.readingOrder,
                                          );
                                        },
                                        child: Padding(
                                          padding: const EdgeInsets.all(
                                            AppTokens.spaceXs,
                                          ),
                                          child: Column(
                                            crossAxisAlignment:
                                                CrossAxisAlignment.start,
                                            children: <Widget>[
                                              Text(
                                                '#${span.readingOrder + 1} · P.${span.pageIndex + 1} · ${(span.confidence * 100).round()}% · ${span.provenance}',
                                                style: text.labelSmall?.copyWith(
                                                  color: const Color(0xFFB45309),
                                                  fontWeight: FontWeight.w700,
                                                ),
                                              ),
                                            if (span.textExcerpt
                                                .isNotEmpty) ...<Widget>[
                                              const SizedBox(height: 2),
                                              Text(
                                                span.textExcerpt,
                                                maxLines: 2,
                                                overflow: TextOverflow.ellipsis,
                                                style: text.bodySmall,
                                              ),
                                            ],
                                            if (span
                                                .reasons.isNotEmpty) ...<Widget>[
                                              const SizedBox(height: 2),
                                              Text(
                                                span.reasons.join(', '),
                                                style: text.labelSmall?.copyWith(
                                                  color: colors.onSurfaceVariant,
                                                ),
                                              ),
                                            ],
                                          ],
                                        ),
                                      ),
                                    ),
                                  ),
                                ),
                              ),
                            ],
                          ] else if (_subView ==
                              _ReconstructSubView.markdown) ...<Widget>[
                            Container(
                              key: const Key('reconstruct-markdown-view'),
                              padding: const EdgeInsets.all(AppTokens.spaceXs),
                              decoration: BoxDecoration(
                                color: colors.surface,
                                borderRadius:
                                    BorderRadius.circular(AppTokens.radiusSm),
                                border: Border.all(color: colors.outlineVariant),
                              ),
                              child: Column(
                                crossAxisAlignment: CrossAxisAlignment.stretch,
                                children: <Widget>[
                                  SelectableText(
                                    report.markdownPreview.isEmpty
                                        ? '(Empty Markdown preview)'
                                        : report.markdownPreview,
                                    style: text.bodySmall,
                                  ),
                                  if (report.highlightedSpans.isNotEmpty) ...<Widget>[
                                    const Divider(height: AppTokens.spaceSm),
                                    Text(
                                      'Synchronized Provenance Spans (hover/tap to highlight canvas)',
                                      style: text.labelSmall?.copyWith(
                                        color: colors.onSurfaceVariant,
                                        fontWeight: FontWeight.w600,
                                      ),
                                    ),
                                    const SizedBox(height: 4),
                                    Wrap(
                                      spacing: 4,
                                      runSpacing: 4,
                                      children: <Widget>[
                                        for (final FfiReconstructHighlightSpan span
                                            in report.highlightedSpans)
                                          MouseRegion(
                                            onEnter: (_) =>
                                                widget.onHoverDiffHighlight(
                                              span.readingOrder,
                                            ),
                                            onExit: (_) =>
                                                widget.onHoverDiffHighlight(
                                              null,
                                            ),
                                            child: ActionChip(
                                              key: Key(
                                                'reconstruct-md-sync-span-${span.readingOrder}',
                                              ),
                                              backgroundColor:
                                                  (viewState.highlightedDiffOrder ==
                                                              span.readingOrder ||
                                                          viewState.hoveredDiffOrder ==
                                                              span.readingOrder)
                                                      ? colors.primaryContainer
                                                      : null,
                                              label: Text(
                                                '#${span.readingOrder + 1} P.${span.pageIndex + 1}',
                                              ),
                                              visualDensity:
                                                  VisualDensity.compact,
                                              onPressed: () async {
                                                if (viewState.currentPageIndex !=
                                                    span.pageIndex) {
                                                  await widget.onJumpToPage(
                                                    span.pageIndex,
                                                  );
                                                }
                                                widget.onSelectDiffHighlight(
                                                  span.readingOrder,
                                                );
                                              },
                                            ),
                                          ),
                                      ],
                                    ),
                                  ],
                                ],
                              ),
                            ),
                          ] else ...<Widget>[
                            Container(
                              key: const Key('reconstruct-json-view'),
                              padding: const EdgeInsets.all(AppTokens.spaceXs),
                              decoration: BoxDecoration(
                                color: colors.surface,
                                borderRadius:
                                    BorderRadius.circular(AppTokens.radiusSm),
                                border: Border.all(color: colors.outlineVariant),
                              ),
                              child: SelectableText(
                                report.jsonDiffReport.isEmpty
                                    ? '{}'
                                    : report.jsonDiffReport,
                                style: text.bodySmall,
                              ),
                            ),
                          ],
                        ],
                      ],
                    ),
            ),
          ),
        ],
      ),
    );
  }
}

class _LocalAiAndSplitPanel extends StatefulWidget {
  const _LocalAiAndSplitPanel({
    required this.viewState,
    required this.onRunAnalysis,
    required this.onSelectSummaryCount,
    required this.onSelectTranslationPair,
    required this.onJumpToPage,
    required this.onSplitPdf,
    required this.onExportTables,
  });

  final DocumentViewerState viewState;
  final VoidCallback onRunAnalysis;
  final ValueChanged<int> onSelectSummaryCount;
  final void Function(String? sourceLang, String? targetLang)
      onSelectTranslationPair;
  final Future<void> Function(int pageIndex) onJumpToPage;
  final Future<void> Function(int pagesPerChunk) onSplitPdf;
  final ValueChanged<FfiReconstructFormat> onExportTables;

  @override
  State<_LocalAiAndSplitPanel> createState() => _LocalAiAndSplitPanelState();
}

class _LocalAiAndSplitPanelState extends State<_LocalAiAndSplitPanel> {
  int _splitPagesPerChunk = 2;

  @override
  Widget build(BuildContext context) {
    final DocumentViewerState viewState = widget.viewState;
    final FfiLocalAiReport? report = viewState.localAiReport;
    final ColorScheme colors = Theme.of(context).colorScheme;
    final TextTheme text = Theme.of(context).textTheme;
    final bool canAnalyze =
        viewState.document != null || viewState.isImageDocument;
    final String activePairKey = (viewState.localAiTranslateSource == null ||
            viewState.localAiTranslateTarget == null)
        ? 'none'
        : '${viewState.localAiTranslateSource}->${viewState.localAiTranslateTarget}';

    return Container(
      key: const Key('viewer-local-ai-panel'),
      color: colors.surfaceContainerLow,
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: <Widget>[
          Padding(
            padding: const EdgeInsets.fromLTRB(
              AppTokens.spaceSm,
              AppTokens.spaceSm,
              AppTokens.spaceXs,
              AppTokens.spaceXs,
            ),
            child: Row(
              children: <Widget>[
                Expanded(
                  child: Text(
                    'Local AI & Split',
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: text.titleSmall,
                  ),
                ),
                IconButton(
                  key: const Key('local-ai-run-button'),
                  tooltip: 'Run offline summarization, classification, KV & translation',
                  onPressed: canAnalyze && !viewState.isAnalyzingLocalAi
                      ? widget.onRunAnalysis
                      : null,
                  icon: const Icon(Icons.refresh, size: 18),
                ),
              ],
            ),
          ),
          const Divider(height: 1),
          Expanded(
            child: SingleChildScrollView(
              key: const Key('local-ai-panel-scroll'),
              padding: const EdgeInsets.all(AppTokens.spaceSm),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: <Widget>[
                  if (viewState.localAiStatusMessage != null) ...<Widget>[
                    Container(
                      key: const Key('local-ai-status-banner'),
                      padding: const EdgeInsets.all(AppTokens.spaceXs),
                      decoration: BoxDecoration(
                        color: colors.secondaryContainer,
                        borderRadius: BorderRadius.circular(AppTokens.radiusSm),
                      ),
                      child: Text(
                        viewState.localAiStatusMessage!,
                        style: text.bodySmall?.copyWith(
                          color: colors.onSecondaryContainer,
                        ),
                      ),
                    ),
                    const SizedBox(height: AppTokens.spaceXs),
                  ],
                  Text(
                    'Summary Depth',
                    style: text.labelMedium?.copyWith(
                      color: colors.onSurfaceVariant,
                      fontWeight: FontWeight.w600,
                    ),
                  ),
                  const SizedBox(height: 4),
                  Wrap(
                    spacing: 6,
                    runSpacing: 6,
                    children: <Widget>[
                      for (final int n in <int>[3, 5])
                        ChoiceChip(
                          key: Key('local-ai-sentences-$n'),
                          label: Text('$n sentences'),
                          selected: viewState.localAiSummarySentences == n,
                          onSelected: viewState.isAnalyzingLocalAi
                              ? null
                              : (_) => widget.onSelectSummaryCount(n),
                        ),
                    ],
                  ),
                  const SizedBox(height: AppTokens.spaceXs),
                  Text(
                    'Offline Glossary Translation',
                    style: text.labelMedium?.copyWith(
                      color: colors.onSurfaceVariant,
                      fontWeight: FontWeight.w600,
                    ),
                  ),
                  const SizedBox(height: 4),
                  Wrap(
                    spacing: 6,
                    runSpacing: 6,
                    children: <Widget>[
                      for (final (String key, String label, String? s, String? t)
                          in <(String, String, String?, String?)>[
                        ('none', 'Off', null, null),
                        ('es->en', 'ES→EN', 'es', 'en'),
                        ('fr->en', 'FR→EN', 'fr', 'en'),
                        ('de->en', 'DE→EN', 'de', 'en'),
                      ])
                        ChoiceChip(
                          key: Key('local-ai-translate-$key'),
                          label: Text(label),
                          selected: activePairKey == key,
                          onSelected: viewState.isAnalyzingLocalAi
                              ? null
                              : (_) => widget.onSelectTranslationPair(s, t),
                        ),
                    ],
                  ),
                  const SizedBox(height: AppTokens.spaceXs),
                  FilledButton.tonalIcon(
                    key: const Key('local-ai-analyze-action'),
                    onPressed: canAnalyze && !viewState.isAnalyzingLocalAi
                        ? widget.onRunAnalysis
                        : null,
                    icon: const Icon(Icons.auto_awesome, size: 16),
                    label: const Text('Analyze Offline'),
                  ),
                  const SizedBox(height: AppTokens.spaceSm),
                  if (report != null) ...<Widget>[
                    Card(
                      key: const Key('local-ai-category-card'),
                      margin: EdgeInsets.zero,
                      child: Padding(
                        padding: const EdgeInsets.all(AppTokens.spaceSm),
                        child: Column(
                          crossAxisAlignment: CrossAxisAlignment.start,
                          children: <Widget>[
                            Wrap(
                              spacing: 6,
                              runSpacing: 4,
                              crossAxisAlignment: WrapCrossAlignment.center,
                              children: <Widget>[
                                Chip(
                                  label: Text(
                                    '${report.primaryCategoryLabel} (${(report.categoryConfidence * 100).round()}%)',
                                  ),
                                ),
                                if (report.categoryUncertain)
                                  const Chip(
                                    label: Text('Uncertain'),
                                    visualDensity: VisualDensity.compact,
                                  ),
                              ],
                            ),
                            if (report.matchedCues.isNotEmpty) ...<Widget>[
                              const SizedBox(height: 4),
                              Wrap(
                                spacing: 4,
                                runSpacing: 4,
                                children: <Widget>[
                                  for (final String cue in report.matchedCues)
                                    Container(
                                      padding: const EdgeInsets.symmetric(
                                        horizontal: 6,
                                        vertical: 2,
                                      ),
                                      decoration: BoxDecoration(
                                        color: colors.surfaceContainerHighest,
                                        borderRadius: BorderRadius.circular(4),
                                      ),
                                      child: Text(cue, style: text.labelSmall),
                                    ),
                                ],
                              ),
                            ],
                          ],
                        ),
                      ),
                    ),
                    const SizedBox(height: AppTokens.spaceXs),
                    Card(
                      key: const Key('local-ai-summary-card'),
                      margin: EdgeInsets.zero,
                      child: Padding(
                        padding: const EdgeInsets.all(AppTokens.spaceSm),
                        child: Column(
                          crossAxisAlignment: CrossAxisAlignment.start,
                          children: <Widget>[
                            Text('Extractive Summary', style: text.labelLarge),
                            const SizedBox(height: 4),
                            Text(report.summaryText, style: text.bodySmall),
                            if (report.summarySentences.isNotEmpty) ...<Widget>[
                              const SizedBox(height: 6),
                              for (final FfiSummarySentence sent
                                  in report.summarySentences)
                                Padding(
                                  padding: const EdgeInsets.only(bottom: 4),
                                  child: InkWell(
                                    key: Key(
                                      'local-ai-summary-page-${sent.pageIndex}',
                                    ),
                                    onTap: () =>
                                        widget.onJumpToPage(sent.pageIndex),
                                    child: Text(
                                      'P.${sent.pageIndex + 1} (${(sent.salienceScore * 100).round()}%): ${sent.text}',
                                      maxLines: 2,
                                      overflow: TextOverflow.ellipsis,
                                      style: text.labelSmall?.copyWith(
                                        color: colors.primary,
                                      ),
                                    ),
                                  ),
                                ),
                            ],
                            if (report.keyPhrases.isNotEmpty) ...<Widget>[
                              const SizedBox(height: 6),
                              Wrap(
                                spacing: 4,
                                runSpacing: 4,
                                children: <Widget>[
                                  for (final String kp
                                      in report.keyPhrases.take(8))
                                    Chip(
                                      label: Text(kp),
                                      visualDensity: VisualDensity.compact,
                                    ),
                                ],
                              ),
                            ],
                          ],
                        ),
                      ),
                    ),
                    const SizedBox(height: AppTokens.spaceXs),
                    Card(
                      key: const Key('local-ai-kv-card'),
                      margin: EdgeInsets.zero,
                      child: Padding(
                        padding: const EdgeInsets.all(AppTokens.spaceSm),
                        child: Column(
                          crossAxisAlignment: CrossAxisAlignment.start,
                          children: <Widget>[
                            Text(
                              'Structured Fields (${report.keyValues.length})',
                              style: text.labelLarge,
                            ),
                            const SizedBox(height: 4),
                            if (report.keyValues.isEmpty)
                              Text(
                                'No structured key-value fields detected.',
                                style: text.bodySmall?.copyWith(
                                  color: colors.onSurfaceVariant,
                                ),
                              )
                            else
                              for (final FfiExtractedKeyValue kv
                                  in report.keyValues)
                                Padding(
                                  padding: const EdgeInsets.only(bottom: 6),
                                  child: InkWell(
                                    onTap: () =>
                                        widget.onJumpToPage(kv.pageIndex),
                                    child: Container(
                                      padding: const EdgeInsets.all(6),
                                      decoration: BoxDecoration(
                                        color: colors.surface,
                                        borderRadius: BorderRadius.circular(6),
                                        border: Border.all(
                                          color: kv.uncertain
                                              ? const Color(0xFFD97706)
                                              : colors.outlineVariant,
                                        ),
                                      ),
                                      child: Column(
                                        crossAxisAlignment:
                                            CrossAxisAlignment.start,
                                        children: <Widget>[
                                          Text(
                                            '${kv.rawLabel} (${kv.key}) · P.${kv.pageIndex + 1} · ${(kv.confidence * 100).round()}%',
                                            style: text.labelSmall?.copyWith(
                                              fontWeight: FontWeight.w700,
                                            ),
                                          ),
                                          const SizedBox(height: 2),
                                          Text(
                                            kv.normalizedValue ?? kv.value,
                                            style: text.bodySmall,
                                          ),
                                        ],
                                      ),
                                    ),
                                  ),
                                ),
                          ],
                        ),
                      ),
                    ),
                    if (report.translation != null) ...<Widget>[
                      const SizedBox(height: AppTokens.spaceXs),
                      Card(
                        key: const Key('local-ai-translation-card'),
                        margin: EdgeInsets.zero,
                        child: Padding(
                          padding: const EdgeInsets.all(AppTokens.spaceSm),
                          child: Column(
                            crossAxisAlignment: CrossAxisAlignment.start,
                            children: <Widget>[
                              Text(
                                'Translation (${report.translation!.sourceLang.toUpperCase()}→${report.translation!.targetLang.toUpperCase()} · ${(report.translation!.overallConfidence * 100).round()}%)',
                                style: text.labelLarge,
                              ),
                              const SizedBox(height: 4),
                              for (final FfiTranslatedSegment seg
                                  in report.translation!.segments.take(12))
                                Padding(
                                  padding: const EdgeInsets.only(bottom: 6),
                                  child: Column(
                                    crossAxisAlignment:
                                        CrossAxisAlignment.start,
                                    children: <Widget>[
                                      Text(
                                        seg.sourceText,
                                        style: text.labelSmall?.copyWith(
                                          color: colors.onSurfaceVariant,
                                        ),
                                      ),
                                      Text(
                                        seg.translatedText,
                                        style: text.bodySmall,
                                      ),
                                    ],
                                  ),
                                ),
                            ],
                          ),
                        ),
                      ),
                    ],
                  ],
                  if (!viewState.isImageDocument &&
                      viewState.document != null) ...<Widget>[
                    const SizedBox(height: AppTokens.spaceSm),
                    Card(
                      key: const Key('local-ai-table-export-card'),
                      margin: EdgeInsets.zero,
                      child: Padding(
                        padding: const EdgeInsets.all(AppTokens.spaceSm),
                        child: Column(
                          crossAxisAlignment: CrossAxisAlignment.stretch,
                          children: <Widget>[
                            Text('Structured Table Export', style: text.labelLarge),
                            const SizedBox(height: 4),
                            Text(
                              'Extract detected ledger/invoice tables offline with merged headers.',
                              style: text.bodySmall?.copyWith(
                                color: colors.onSurfaceVariant,
                              ),
                            ),
                            const SizedBox(height: AppTokens.spaceXs),
                            Wrap(
                              spacing: 6,
                              runSpacing: 6,
                              children: <Widget>[
                                OutlinedButton.icon(
                                  key: const Key('local-ai-export-csv-btn'),
                                  onPressed: viewState.isAnalyzingLocalAi ||
                                          viewState.isReconstructing
                                      ? null
                                      : () => widget.onExportTables(
                                            FfiReconstructFormat.csvTables,
                                          ),
                                  icon: const Icon(Icons.table_chart_outlined, size: 16),
                                  label: const Text('Export CSV'),
                                ),
                                OutlinedButton.icon(
                                  key: const Key('local-ai-export-xlsx-btn'),
                                  onPressed: viewState.isAnalyzingLocalAi ||
                                          viewState.isReconstructing
                                      ? null
                                      : () => widget.onExportTables(
                                            FfiReconstructFormat.xlsxTables,
                                          ),
                                  icon: const Icon(Icons.grid_on_outlined, size: 16),
                                  label: const Text('Export XLSX'),
                                ),
                              ],
                            ),
                          ],
                        ),
                      ),
                    ),
                    const SizedBox(height: AppTokens.spaceSm),
                    Card(
                      key: const Key('local-ai-split-pdf-card'),
                      margin: EdgeInsets.zero,
                      child: Padding(
                        padding: const EdgeInsets.all(AppTokens.spaceSm),
                        child: Column(
                          crossAxisAlignment: CrossAxisAlignment.stretch,
                          children: <Widget>[
                            Text('Split PDF into Chunks', style: text.labelLarge),
                            const SizedBox(height: 4),
                            Wrap(
                              spacing: 6,
                              runSpacing: 6,
                              children: <Widget>[
                                for (final int c in <int>[1, 2, 5])
                                  ChoiceChip(
                                    key: Key('viewer-split-chunk-$c'),
                                    label: Text('$c p'),
                                    selected: _splitPagesPerChunk == c,
                                    onSelected: viewState.isAnalyzingLocalAi
                                        ? null
                                        : (_) => setState(
                                              () => _splitPagesPerChunk = c,
                                            ),
                                  ),
                              ],
                            ),
                            const SizedBox(height: AppTokens.spaceXs),
                            OutlinedButton.icon(
                              key: const Key('viewer-split-pdf-button'),
                              onPressed: viewState.isAnalyzingLocalAi
                                  ? null
                                  : () => widget.onSplitPdf(
                                        _splitPagesPerChunk,
                                      ),
                              icon: const Icon(Icons.call_split_outlined, size: 16),
                              label: Text('Split PDF ($_splitPagesPerChunk p/part)'),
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
        ],
      ),
    );
  }
}

const List<(ViewerInspectorTab, String, IconData, String)> _kDrawerTabSpecs =
    <(ViewerInspectorTab, String, IconData, String)>[
  (
    ViewerInspectorTab.inspector,
    'Inspector & OCR',
    Icons.analytics_outlined,
    'inspector',
  ),
  (
    ViewerInspectorTab.reconstruct,
    'Reconstruct & Diff',
    Icons.compare_outlined,
    'reconstruct',
  ),
  (
    ViewerInspectorTab.localAi,
    'Local AI & Split',
    Icons.auto_awesome_outlined,
    'local-ai',
  ),
  (
    ViewerInspectorTab.annotations,
    'Annotate & Redact',
    Icons.edit_note_outlined,
    'annotations',
  ),
  (
    ViewerInspectorTab.outline,
    'Outline & Metadata',
    Icons.toc_outlined,
    'outline',
  ),
];

class _ViewerRightIconRail extends StatelessWidget {
  const _ViewerRightIconRail({
    required this.activeTab,
    required this.isImageDocument,
    required this.onSelectTab,
  });

  final ViewerInspectorTab? activeTab;
  final bool isImageDocument;
  final ValueChanged<ViewerInspectorTab> onSelectTab;

  @override
  Widget build(BuildContext context) {
    final ColorScheme colors = Theme.of(context).colorScheme;
    return Container(
      key: const Key('viewer-right-icon-rail'),
      width: 52,
      color: colors.surfaceContainer,
      padding: const EdgeInsets.symmetric(vertical: AppTokens.spaceXs),
      child: Column(
        children: <Widget>[
          for (final (ViewerInspectorTab tab, String tooltip, IconData icon, String slug)
              in _kDrawerTabSpecs)
            if (!isImageDocument ||
                tab == ViewerInspectorTab.inspector ||
                tab == ViewerInspectorTab.localAi)
              Padding(
                padding: const EdgeInsets.symmetric(vertical: 2),
                child: IconButton(
                  key: Key('viewer-rail-tab-$slug'),
                  tooltip: tooltip,
                  isSelected: activeTab == tab,
                  style: IconButton.styleFrom(
                    backgroundColor:
                        activeTab == tab ? colors.primaryContainer : null,
                    foregroundColor: activeTab == tab
                        ? colors.onPrimaryContainer
                        : colors.onSurfaceVariant,
                  ),
                  onPressed: () => onSelectTab(tab),
                  icon: Icon(icon),
                ),
              ),
        ],
      ),
    );
  }
}

class _CompactDrawerTabStrip extends StatelessWidget {
  const _CompactDrawerTabStrip({
    required this.activeTab,
    required this.isImageDocument,
    required this.onSelectTab,
  });

  final ViewerInspectorTab? activeTab;
  final bool isImageDocument;
  final ValueChanged<ViewerInspectorTab> onSelectTab;

  @override
  Widget build(BuildContext context) {
    final ColorScheme colors = Theme.of(context).colorScheme;
    return Container(
      key: const Key('viewer-compact-drawer-strip'),
      color: colors.surfaceContainer,
      padding: const EdgeInsets.symmetric(horizontal: 4, vertical: 2),
      child: SingleChildScrollView(
        scrollDirection: Axis.horizontal,
        child: Row(
          children: <Widget>[
            for (final (ViewerInspectorTab tab, String tooltip, IconData icon, String slug)
                in _kDrawerTabSpecs)
              if (!isImageDocument ||
                  tab == ViewerInspectorTab.inspector ||
                  tab == ViewerInspectorTab.localAi)
                IconButton(
                  key: Key('viewer-compact-tab-$slug'),
                  tooltip: tooltip,
                  isSelected: activeTab == tab,
                  style: IconButton.styleFrom(
                    backgroundColor:
                        activeTab == tab ? colors.primaryContainer : null,
                    foregroundColor: activeTab == tab
                        ? colors.onPrimaryContainer
                        : colors.onSurfaceVariant,
                  ),
                  onPressed: () => onSelectTab(tab),
                  icon: Icon(icon, size: 18),
                ),
          ],
        ),
      ),
    );
  }
}

class _SplitDiffComparisonPane extends StatelessWidget {
  const _SplitDiffComparisonPane({
    required this.viewState,
    required this.mode,
    required this.splitPosition,
    required this.syncZoom,
    required this.onModeChanged,
    required this.onSplitChanged,
    required this.onSyncZoomChanged,
    required this.onHoverDiffHighlight,
    required this.onSelectDiffHighlight,
    required this.onClose,
  });

  final DocumentViewerState viewState;
  final ComparisonViewMode mode;
  final double splitPosition;
  final bool syncZoom;
  final ValueChanged<ComparisonViewMode> onModeChanged;
  final ValueChanged<double> onSplitChanged;
  final ValueChanged<bool> onSyncZoomChanged;
  final ValueChanged<int?> onHoverDiffHighlight;
  final ValueChanged<int?> onSelectDiffHighlight;
  final VoidCallback onClose;

  @override
  Widget build(BuildContext context) {
    final ColorScheme colors = Theme.of(context).colorScheme;
    final TextTheme text = Theme.of(context).textTheme;
    final FfiReconstructionReport? report = viewState.reconstructReport;
    final List<FfiReconstructHighlightSpan> pageSpans = report == null
        ? const <FfiReconstructHighlightSpan>[]
        : report.highlightedSpans
            .where((FfiReconstructHighlightSpan s) =>
                s.pageIndex == viewState.currentPageIndex)
            .toList(growable: false);

    return SingleChildScrollView(
      key: const Key('viewer-split-diff-canvas'),
      padding: const EdgeInsets.all(AppTokens.spaceSm),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: <Widget>[
          Wrap(
            spacing: AppTokens.spaceXs,
            runSpacing: AppTokens.spaceXs,
            alignment: WrapAlignment.spaceBetween,
            crossAxisAlignment: WrapCrossAlignment.center,
            children: <Widget>[
              Text(
                'Split-Screen Reconstruct Diff (Page ${viewState.currentPageIndex + 1})',
                style: text.titleSmall,
              ),
              Wrap(
                spacing: 6,
                runSpacing: 6,
                crossAxisAlignment: WrapCrossAlignment.center,
                children: <Widget>[
                  ChoiceChip(
                    key: const Key('split-diff-mode-side-by-side'),
                    label: const Text('Side-by-Side'),
                    selected: mode == ComparisonViewMode.sideBySide,
                    onSelected: (_) =>
                        onModeChanged(ComparisonViewMode.sideBySide),
                  ),
                  ChoiceChip(
                    key: const Key('split-diff-mode-split'),
                    label: const Text('Split Slider'),
                    selected: mode == ComparisonViewMode.split,
                    onSelected: (_) => onModeChanged(ComparisonViewMode.split),
                  ),
                  ChoiceChip(
                    key: const Key('split-diff-mode-overlay'),
                    label: const Text('Overlay'),
                    selected: mode == ComparisonViewMode.overlay,
                    onSelected: (_) => onModeChanged(ComparisonViewMode.overlay),
                  ),
                  OutlinedButton.icon(
                    key: const Key('viewer-close-split-diff-btn'),
                    onPressed: onClose,
                    icon: const Icon(Icons.close, size: 16),
                    label: const Text('Close Split'),
                  ),
                ],
              ),
            ],
          ),
          if (pageSpans.isNotEmpty) ...<Widget>[
            const SizedBox(height: AppTokens.spaceXs),
            Wrap(
              key: const Key('viewer-split-diff-hover-chips'),
              spacing: 6,
              runSpacing: 6,
              children: <Widget>[
                for (final FfiReconstructHighlightSpan span in pageSpans)
                  MouseRegion(
                    onEnter: (_) => onHoverDiffHighlight(span.readingOrder),
                    onExit: (_) => onHoverDiffHighlight(null),
                    child: ActionChip(
                      key: Key('split-diff-span-chip-${span.readingOrder}'),
                      backgroundColor:
                          (viewState.highlightedDiffOrder == span.readingOrder ||
                                  viewState.hoveredDiffOrder ==
                                      span.readingOrder)
                              ? colors.primaryContainer
                              : null,
                      label: Text(
                        '#${span.readingOrder + 1} · ${(span.confidence * 100).round()}% · ${span.provenance}',
                      ),
                      onPressed: () =>
                          onSelectDiffHighlight(span.readingOrder),
                    ),
                  ),
              ],
            ),
          ],
          const SizedBox(height: AppTokens.spaceSm),
          SynchronizedComparisonView(
            beforeImage: viewState.previewImage!,
            afterImage: viewState.splitDiffAfterImage!,
            mode: mode,
            splitPosition: splitPosition,
            onSplitChanged: onSplitChanged,
            beforeLabel: 'Original PDF (P.${viewState.currentPageIndex + 1})',
            afterLabel: report?.meanVisualSsim != null
                ? 'Reconstructed (SSIM ${report!.meanVisualSsim!.toStringAsFixed(3)})'
                : 'Reconstructed Preview',
            syncZoomEnabled: syncZoom,
            onSyncZoomChanged: onSyncZoomChanged,
          ),
        ],
      ),
    );
  }
}

class _ToolbarCluster extends StatelessWidget {
  const _ToolbarCluster({
    super.key,
    required this.tooltip,
    required this.compact,
    required this.children,
  });

  final String tooltip;
  final bool compact;
  final List<Widget> children;

  @override
  Widget build(BuildContext context) {
    final ColorScheme colors = Theme.of(context).colorScheme;
    return Semantics(
      container: true,
      label: tooltip,
      child: Tooltip(
        message: tooltip,
        waitDuration: const Duration(milliseconds: 700),
        child: DecoratedBox(
          decoration: BoxDecoration(
            color: colors.surfaceContainer,
            borderRadius: BorderRadius.circular(AppTokens.radiusMd),
            border: Border.all(
              color: colors.outlineVariant.withValues(alpha: 0.7),
            ),
          ),
          child: Padding(
            padding: const EdgeInsets.symmetric(horizontal: 4, vertical: 2),
            child: compact
                ? Wrap(
                    crossAxisAlignment: WrapCrossAlignment.center,
                    children: children,
                  )
                : Row(
                    mainAxisSize: MainAxisSize.min,
                    crossAxisAlignment: CrossAxisAlignment.center,
                    children: children,
                  ),
          ),
        ),
      ),
    );
  }
}

class _ViewerProgressBanner extends StatelessWidget {
  const _ViewerProgressBanner({
    required this.viewState,
    required this.onCancel,
  });

  final DocumentViewerState viewState;
  final VoidCallback onCancel;

  @override
  Widget build(BuildContext context) {
    final ColorScheme colors = Theme.of(context).colorScheme;
    final TextTheme text = Theme.of(context).textTheme;
    final String stage =
        viewState.jobStageLabel ?? viewState.ocrStatusMessage ?? 'Processing...';

    return Material(
      color: colors.surfaceContainerHigh,
      child: Container(
        key: const Key('viewer-progress-banner'),
        decoration: BoxDecoration(
          border: Border(
            bottom: BorderSide(color: colors.outlineVariant),
          ),
        ),
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: <Widget>[
            Padding(
              padding: const EdgeInsets.symmetric(
                horizontal: AppTokens.spaceMd,
                vertical: AppTokens.spaceXs,
              ),
              child: Row(
                children: <Widget>[
                  SizedBox(
                    width: 14,
                    height: 14,
                    child: CircularProgressIndicator(
                      strokeWidth: 2,
                      color: colors.primary,
                    ),
                  ),
                  const SizedBox(width: AppTokens.spaceSm),
                  Text(
                    viewState.jobProgressPageLabel,
                    key: const Key('viewer-progress-text'),
                    style: text.labelLarge?.copyWith(
                      fontWeight: FontWeight.w600,
                    ),
                  ),
                  const SizedBox(width: AppTokens.spaceSm),
                  Expanded(
                    child: Text(
                      stage,
                      key: const Key('viewer-progress-stage'),
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: text.bodySmall?.copyWith(
                        color: colors.onSurfaceVariant,
                      ),
                    ),
                  ),
                  const SizedBox(width: AppTokens.spaceSm),
                  Text(
                    viewState.jobEtaLabel,
                    key: const Key('viewer-progress-eta'),
                    style: text.labelSmall?.copyWith(
                      color: colors.onSurfaceVariant,
                    ),
                  ),
                  const SizedBox(width: AppTokens.spaceSm),
                  TextButton.icon(
                    key: const Key('viewer-progress-cancel-button'),
                    style: TextButton.styleFrom(
                      visualDensity: VisualDensity.compact,
                      foregroundColor: colors.error,
                    ),
                    onPressed: viewState.isCancellingJob ? null : onCancel,
                    icon: const Icon(Icons.close, size: 16),
                    label: Text(
                      viewState.isCancellingJob ? 'Cancelling...' : 'Cancel',
                    ),
                  ),
                ],
              ),
            ),
            LinearProgressIndicator(
              key: const Key('viewer-progress-bar'),
              minHeight: 4,
              value: viewState.jobProgressRatio,
            ),
          ],
        ),
      ),
    );
  }
}
