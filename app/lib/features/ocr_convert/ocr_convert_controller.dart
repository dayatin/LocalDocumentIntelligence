import 'dart:io';

import 'package:flutter/foundation.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../core/ffi/docintel_ffi_service.dart';
import '../../core/ffi/generated/api.dart' as ffi_api;
import '../../core/platform/app_paths.dart';
import '../../core/platform/file_picker_service.dart';

/// Supported primary OCR & Convert operation modes (`v1.2-3.1.1`).
enum OcrConvertMode {
  ocrPdf(label: 'OCR PDF', shortLabel: 'Full PDF'),
  ocrSinglePage(label: 'OCR Single Page', shortLabel: 'Single Page'),
  ocrSelectedPages(label: 'OCR Selected Pages', shortLabel: 'Selected Pages'),
  ocrSingleImage(label: 'OCR Single Image', shortLabel: 'Single Image'),
  ocrMultipleImages(label: 'OCR Multiple Images', shortLabel: 'Multi-Image');

  const OcrConvertMode({
    required this.label,
    required this.shortLabel,
  });

  final String label;
  final String shortLabel;

  bool get isPdfMode =>
      this == OcrConvertMode.ocrPdf ||
      this == OcrConvertMode.ocrSinglePage ||
      this == OcrConvertMode.ocrSelectedPages;
}

/// Parses 1-based user page expressions like `"1, 3-5, 8"` into sorted 0-based page indices.
List<int> parseOneBasedPageSelection(String raw) {
  final Set<int> out = <int>{};
  for (final String part in raw.split(',')) {
    final String token = part.trim();
    if (token.isEmpty) {
      continue;
    }
    if (token.contains('-')) {
      final List<String> bounds = token.split('-');
      if (bounds.length == 2) {
        final int? start = int.tryParse(bounds[0].trim());
        final int? end = int.tryParse(bounds[1].trim());
        if (start != null && end != null && start >= 1 && end >= start) {
          for (int p = start; p <= end; p++) {
            out.add(p - 1);
          }
        }
      }
    } else {
      final int? single = int.tryParse(token);
      if (single != null && single >= 1) {
        out.add(single - 1);
      }
    }
  }
  final List<int> sorted = out.toList()..sort();
  return sorted;
}

/// Immutable state for [OcrConvertScreen] (`v1.2-3.1.1`).
@immutable
class OcrConvertState {
  const OcrConvertState({
    this.mode = OcrConvertMode.ocrPdf,
    this.inputPaths = const <String>[],
    this.outputDirPath = '',
    this.singlePageNumber = 1,
    this.selectedPagesExpr = '1',
    this.combineImagesIntoSinglePdf = true,
    this.selectedLanguages = const <String>['en'],
    this.additionalExports = const <String>{'txt'},
    this.enablePreprocess = true,
    this.forceOcrAllPages = false,
    this.preserveOriginalScan = false,
    this.renderDpi = 200,
    this.isRunning = false,
    this.ocrEngineReady = false,
    this.activeBackend = 'checking',
    this.engineDiagnostic,
    this.outputPdfPaths = const <String>[],
    this.companionOutputPaths = const <String>[],
    this.extractedTextPreview = '',
    this.pagesProcessed = 0,
    this.digitalPagesSkipped = 0,
    this.cacheHits = 0,
    this.validationPassed = false,
    this.elapsedMs = 0.0,
    this.statusMessage,
    this.errorMessage,
  });

  final OcrConvertMode mode;
  final List<String> inputPaths;
  final String outputDirPath;
  final int singlePageNumber;
  final String selectedPagesExpr;
  final bool combineImagesIntoSinglePdf;
  final List<String> selectedLanguages;
  final Set<String> additionalExports;
  final bool enablePreprocess;
  final bool forceOcrAllPages;
  final bool preserveOriginalScan;
  final int renderDpi;
  final bool isRunning;
  final bool ocrEngineReady;
  final String activeBackend;
  final String? engineDiagnostic;
  final List<String> outputPdfPaths;
  final List<String> companionOutputPaths;
  final String extractedTextPreview;
  final int pagesProcessed;
  final int digitalPagesSkipped;
  final int cacheHits;
  final bool validationPassed;
  final double elapsedMs;
  final String? statusMessage;
  final String? errorMessage;

  OcrConvertState copyWith({
    OcrConvertMode? mode,
    List<String>? inputPaths,
    String? outputDirPath,
    int? singlePageNumber,
    String? selectedPagesExpr,
    bool? combineImagesIntoSinglePdf,
    List<String>? selectedLanguages,
    Set<String>? additionalExports,
    bool? enablePreprocess,
    bool? forceOcrAllPages,
    bool? preserveOriginalScan,
    int? renderDpi,
    bool? isRunning,
    bool? ocrEngineReady,
    String? activeBackend,
    String? engineDiagnostic,
    bool clearEngineDiagnostic = false,
    List<String>? outputPdfPaths,
    List<String>? companionOutputPaths,
    String? extractedTextPreview,
    int? pagesProcessed,
    int? digitalPagesSkipped,
    int? cacheHits,
    bool? validationPassed,
    double? elapsedMs,
    String? statusMessage,
    bool clearStatus = false,
    String? errorMessage,
    bool clearError = false,
  }) {
    return OcrConvertState(
      mode: mode ?? this.mode,
      inputPaths: inputPaths ?? this.inputPaths,
      outputDirPath: outputDirPath ?? this.outputDirPath,
      singlePageNumber: singlePageNumber ?? this.singlePageNumber,
      selectedPagesExpr: selectedPagesExpr ?? this.selectedPagesExpr,
      combineImagesIntoSinglePdf:
          combineImagesIntoSinglePdf ?? this.combineImagesIntoSinglePdf,
      selectedLanguages: selectedLanguages ?? this.selectedLanguages,
      additionalExports: additionalExports ?? this.additionalExports,
      enablePreprocess: enablePreprocess ?? this.enablePreprocess,
      forceOcrAllPages: forceOcrAllPages ?? this.forceOcrAllPages,
      preserveOriginalScan: preserveOriginalScan ?? this.preserveOriginalScan,
      renderDpi: renderDpi ?? this.renderDpi,
      isRunning: isRunning ?? this.isRunning,
      ocrEngineReady: ocrEngineReady ?? this.ocrEngineReady,
      activeBackend: activeBackend ?? this.activeBackend,
      engineDiagnostic: clearEngineDiagnostic
          ? null
          : (engineDiagnostic ?? this.engineDiagnostic),
      outputPdfPaths: outputPdfPaths ?? this.outputPdfPaths,
      companionOutputPaths: companionOutputPaths ?? this.companionOutputPaths,
      extractedTextPreview: extractedTextPreview ?? this.extractedTextPreview,
      pagesProcessed: pagesProcessed ?? this.pagesProcessed,
      digitalPagesSkipped: digitalPagesSkipped ?? this.digitalPagesSkipped,
      cacheHits: cacheHits ?? this.cacheHits,
      validationPassed: validationPassed ?? this.validationPassed,
      elapsedMs: elapsedMs ?? this.elapsedMs,
      statusMessage: clearStatus ? null : (statusMessage ?? this.statusMessage),
      errorMessage: clearError ? null : (errorMessage ?? this.errorMessage),
    );
  }
}

/// Optional workspace directory override for deterministic widget tests.
final Provider<String?> ocrWorkspaceDirOverrideProvider =
    Provider<String?>((Ref ref) => null);

/// Controller powering the `OCR & Convert` primary workspace (`v1.2-3.1.1`).
class OcrConvertController extends Notifier<OcrConvertState> {
  @override
  OcrConvertState build() => const OcrConvertState();

  Future<({String workspaceDir, String modelsDir, String defaultOutDir})>
      _resolveDirs({bool create = true}) async {
    final String? wsOverride = ref.read(ocrWorkspaceDirOverrideProvider);
    final AppPaths paths =
        await ref.read(appPathResolverProvider).resolve(create: create);
    final String workspaceDir =
        (wsOverride != null && wsOverride.isNotEmpty) ? wsOverride : paths.dataDir.path;
    final String modelsDir = paths.modelsDir.path;
    final String defaultOutDir =
        '$workspaceDir${Platform.pathSeparator}ocr_outputs';
    return (
      workspaceDir: workspaceDir,
      modelsDir: modelsDir,
      defaultOutDir: defaultOutDir,
    );
  }

  /// Refreshes local OCR engine availability using the resolved `modelsDir`.
  Future<void> refreshEngineStatus() async {
    try {
      final dirs = await _resolveDirs(create: false);
      final ffi_api.FfiOcrEngineStatus status = await ref
          .read(docIntelFfiProvider)
          .getOcrEngineStatus(modelsDir: dirs.modelsDir);
      state = state.copyWith(
        outputDirPath:
            state.outputDirPath.isEmpty ? dirs.defaultOutDir : state.outputDirPath,
        ocrEngineReady: status.ready,
        activeBackend: status.activeBackend,
        engineDiagnostic: status.diagnosticMessage,
        clearEngineDiagnostic: status.diagnosticMessage == null,
      );
    } catch (err) {
      state = state.copyWith(
        ocrEngineReady: false,
        activeBackend: 'unavailable',
        engineDiagnostic: err.toString(),
      );
    }
  }

  void setMode(OcrConvertMode mode) {
    state = state.copyWith(mode: mode, clearError: true);
  }

  void setSinglePageNumber(int pageNumber) {
    state = state.copyWith(singlePageNumber: pageNumber.clamp(1, 99999));
  }

  void setSelectedPagesExpr(String expr) {
    state = state.copyWith(selectedPagesExpr: expr);
  }

  void setCombineImagesIntoSinglePdf(bool combine) {
    state = state.copyWith(combineImagesIntoSinglePdf: combine);
  }

  void setEnablePreprocess(bool enabled) {
    state = state.copyWith(enablePreprocess: enabled);
  }

  void setForceOcrAllPages(bool force) {
    state = state.copyWith(forceOcrAllPages: force);
  }

  void setPreserveOriginalScan(bool preserve) {
    state = state.copyWith(preserveOriginalScan: preserve);
  }

  void setRenderDpi(int dpi) {
    state = state.copyWith(renderDpi: dpi.clamp(72, 600));
  }

  void toggleAdditionalExport(String formatKey) {
    final Set<String> next = Set<String>.from(state.additionalExports);
    if (next.contains(formatKey)) {
      next.remove(formatKey);
    } else {
      next.add(formatKey);
    }
    state = state.copyWith(additionalExports: next);
  }

  void toggleLanguage(String langCode) {
    final List<String> next = List<String>.from(state.selectedLanguages);
    if (next.contains(langCode)) {
      if (next.length > 1) {
        next.remove(langCode);
      }
    } else {
      next.add(langCode);
    }
    state = state.copyWith(selectedLanguages: next);
  }

  /// Adds local file paths (from file picker or desktop drag-and-drop) and auto-adjusts mode.
  void addInputPaths(List<String> paths) {
    final List<String> next = List<String>.from(state.inputPaths);
    for (final String raw in paths) {
      final String trimmed = raw.trim();
      if (trimmed.isNotEmpty && !next.contains(trimmed)) {
        next.add(trimmed);
      }
    }
    OcrConvertMode nextMode = state.mode;
    bool mixedTypes = false;
    if (next.isNotEmpty) {
      final bool hasPdf =
          next.any((String p) => p.toLowerCase().endsWith('.pdf'));
      final bool hasImages =
          next.any((String p) => !p.toLowerCase().endsWith('.pdf'));
      mixedTypes = hasPdf && hasImages;
      if (!hasPdf && hasImages) {
        nextMode = next.length > 1
            ? OcrConvertMode.ocrMultipleImages
            : OcrConvertMode.ocrSingleImage;
      } else if (hasPdf && !state.mode.isPdfMode) {
        nextMode = OcrConvertMode.ocrPdf;
      }
    }
    state = state.copyWith(
      inputPaths: next,
      mode: nextMode,
      clearError: true,
      statusMessage: mixedTypes
          ? 'Queued ${next.length} mixed PDF/image file(s). Use "Send to Batch Centre" to process all types together.'
          : 'Queued ${next.length} local file(s) for offline OCR.',
    );
  }

  void removeInputAt(int index) {
    if (index < 0 || index >= state.inputPaths.length) {
      return;
    }
    final List<String> next = List<String>.from(state.inputPaths)
      ..removeAt(index);
    state = state.copyWith(inputPaths: next);
  }

  void clearInputs() {
    state = state.copyWith(
      inputPaths: const <String>[],
      clearStatus: true,
      clearError: true,
    );
  }

  Future<void> pickInputFiles() async {
    final List<SelectedDocumentFile> picked =
        await ref.read(filePickerServiceProvider).pickDocuments();
    if (picked.isEmpty) {
      return;
    }
    addInputPaths(picked.map((SelectedDocumentFile f) => f.path).toList());
  }

  Future<void> pickInputFolder() async {
    final String? dir = await ref.read(filePickerServiceProvider).pickDirectory();
    if (dir == null || dir.trim().isEmpty) {
      return;
    }
    try {
      final List<ffi_api.FfiDiscoveredOcrInput> found = await ref
          .read(docIntelFfiProvider)
          .discoverOcrBatchInputs(paths: <String>[dir], recursive: true);
      if (found.isEmpty) {
        state = state.copyWith(
          errorMessage: 'No supported PDF or image files found in the selected folder.',
        );
        return;
      }
      addInputPaths(found.map((ffi_api.FfiDiscoveredOcrInput i) => i.path).toList());
    } catch (err) {
      state = state.copyWith(errorMessage: err.toString());
    }
  }

  Future<void> pickOutputDirectory() async {
    final String? dir = await ref.read(filePickerServiceProvider).pickDirectory();
    if (dir != null && dir.trim().isNotEmpty) {
      state = state.copyWith(outputDirPath: dir.trim());
    }
  }

  /// Sends the currently selected files to the persistent SQLite Batch Processing Centre.
  Future<int> sendInputsToBatchQueue({String batchId = 'default'}) async {
    if (state.inputPaths.isEmpty) {
      state = state.copyWith(errorMessage: 'Select at least one file or folder first.');
      return 0;
    }
    try {
      final dirs = await _resolveDirs(create: false);
      final List<ffi_api.FfiBatchOcrTask> tasks = await ref
          .read(docIntelFfiProvider)
          .enqueueOcrBatchTasks(
            workspaceDir: dirs.workspaceDir,
            batchId: batchId,
            paths: state.inputPaths,
            recursive: true,
          );
      state = state.copyWith(
        clearError: true,
        statusMessage: 'Enqueued ${tasks.length} task(s) into Batch Processing Centre.',
      );
      return tasks.length;
    } catch (err) {
      state = state.copyWith(errorMessage: err.toString());
      return 0;
    }
  }

  /// Executes local OCR according to [OcrConvertState.mode] and generates a new searchable PDF.
  Future<void> runOcrConversion() async {
    if (state.inputPaths.isEmpty) {
      state = state.copyWith(
        errorMessage: 'Please select at least one local PDF or image first.',
      );
      return;
    }
    state = state.copyWith(
      isRunning: true,
      clearError: true,
      statusMessage: 'Running 100% local OCR and building searchable PDF...',
    );

    try {
      final dirs = await _resolveDirs(create: false);
      final String outDir =
          state.outputDirPath.isNotEmpty ? state.outputDirPath : dirs.defaultOutDir;
      final DocIntelFfiService ffi = ref.read(docIntelFfiProvider);
      final List<String> exports = state.additionalExports.toList()..sort();

      if (state.mode.isPdfMode) {
        final String? pdfPath = state.inputPaths
            .where((String p) => p.toLowerCase().endsWith('.pdf'))
            .cast<String?>()
            .firstWhere((_) => true, orElse: () => null);
        if (pdfPath == null) {
          state = state.copyWith(
            isRunning: false,
            errorMessage:
                'Add a local .pdf file for PDF OCR modes, or switch to Single/Multi-Image OCR.',
          );
          return;
        }
        String modeTag = 'full';
        List<int> selectedPages = const <int>[];
        if (state.mode == OcrConvertMode.ocrSinglePage) {
          modeTag = 'single';
          selectedPages = <int>[(state.singlePageNumber - 1).clamp(0, 99999)];
        } else if (state.mode == OcrConvertMode.ocrSelectedPages) {
          modeTag = 'selected';
          selectedPages = parseOneBasedPageSelection(state.selectedPagesExpr);
          if (selectedPages.isEmpty) {
            state = state.copyWith(
              isRunning: false,
              errorMessage: 'Enter valid 1-based page numbers (for example: 1, 3-5).',
            );
            return;
          }
        }

        final ffi_api.FfiPdfOcrResult res = await ffi.ocrPdfToSearchablePdf(
          workspaceDir: dirs.workspaceDir,
          modelsDir: dirs.modelsDir,
          inputPdfPath: pdfPath,
          outputDir: outDir,
          mode: modeTag,
          selectedPages: selectedPages,
          languages: state.selectedLanguages,
          additionalExports: exports,
          enablePreprocess: state.enablePreprocess,
          forceOcrAllPages: state.forceOcrAllPages,
          preserveOriginalScan: state.preserveOriginalScan,
          renderDpi: state.renderDpi,
        );

        final List<String> companions = <String>[
          if (res.txtPath != null) res.txtPath!,
          if (res.docxPath != null) res.docxPath!,
          if (res.jsonPath != null) res.jsonPath!,
          if (res.markdownPath != null) res.markdownPath!,
          ...res.csvPaths,
        ];

        state = state.copyWith(
          isRunning: false,
          outputDirPath: outDir,
          outputPdfPaths: <String>[res.searchablePdfPath],
          companionOutputPaths: companions,
          extractedTextPreview: res.combinedText,
          pagesProcessed: res.outputPageCount,
          digitalPagesSkipped: res.digitalPagesSkipped,
          cacheHits: res.cacheHits,
          validationPassed: res.validationPassed,
          elapsedMs: res.elapsedMs,
          statusMessage:
              'Generated ${state.preserveOriginalScan ? 'searchable overlay PDF (original scan)' : 'clean digital PDF'} '
              '(${res.outputPageCount} page(s), '
              '${res.digitalPagesSkipped} digital preserved, ${res.scannedPagesOcred} OCRed).',
        );
      } else {
        final List<String> onlyImages = state.inputPaths
            .where((String p) => !p.toLowerCase().endsWith('.pdf'))
            .toList();
        if (onlyImages.isEmpty) {
          state = state.copyWith(
            isRunning: false,
            errorMessage:
                'Add PNG, JPG, TIFF, BMP, or WebP images for Image OCR modes, or switch to a PDF OCR mode.',
          );
          return;
        }
        final List<String> imageInputs = state.mode == OcrConvertMode.ocrSingleImage
            ? <String>[onlyImages.first]
            : onlyImages;
        final ffi_api.FfiImageOcrResult res = await ffi.ocrImagesToSearchablePdf(
          workspaceDir: dirs.workspaceDir,
          modelsDir: dirs.modelsDir,
          inputPaths: imageInputs,
          outputDir: outDir,
          combineIntoSinglePdf: state.mode == OcrConvertMode.ocrSingleImage ||
              state.combineImagesIntoSinglePdf,
          languages: state.selectedLanguages,
          additionalExports: exports,
          enablePreprocess: state.enablePreprocess,
          preserveOriginalScan: state.preserveOriginalScan,
          dpi: state.renderDpi.toDouble(),
        );

        final List<String> companions = <String>[
          if (res.txtPath != null) res.txtPath!,
          if (res.docxPath != null) res.docxPath!,
          if (res.jsonPath != null) res.jsonPath!,
          if (res.markdownPath != null) res.markdownPath!,
          ...res.csvPaths,
          ...res.extractedFigurePaths,
        ];

        state = state.copyWith(
          isRunning: false,
          outputDirPath: outDir,
          outputPdfPaths: res.searchablePdfPaths,
          companionOutputPaths: companions,
          extractedTextPreview: res.combinedText,
          pagesProcessed: res.totalPagesProcessed,
          digitalPagesSkipped: 0,
          cacheHits: res.cacheHits,
          validationPassed: res.validationPassed,
          elapsedMs: res.elapsedMs,
          statusMessage:
              'Created ${res.searchablePdfPaths.length} '
              '${state.preserveOriginalScan ? 'searchable overlay PDF(s) (original scan)' : 'clean digital PDF(s)'} '
              'from ${res.totalPagesProcessed} image page(s).',
        );
      }
    } catch (err) {
      state = state.copyWith(
        isRunning: false,
        errorMessage: err.toString(),
      );
    }
  }
}

final NotifierProvider<OcrConvertController, OcrConvertState>
    ocrConvertProvider =
    NotifierProvider<OcrConvertController, OcrConvertState>(
  OcrConvertController.new,
);
