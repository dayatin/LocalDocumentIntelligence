import 'dart:io';

import 'package:docintel_app/core/ffi/docintel_ffi_service.dart';
import 'package:docintel_app/core/ffi/generated/api.dart' as ffi_api;
import 'package:docintel_app/core/platform/app_paths.dart';
import 'package:docintel_app/core/platform/file_picker_service.dart';
import 'package:docintel_app/core/settings/processing_profile_controller.dart';
import 'package:docintel_app/core/theme/app_theme.dart';
import 'package:docintel_app/features/ocr_convert/ocr_convert_controller.dart';
import 'package:docintel_app/features/ocr_convert/ocr_convert_screen.dart';
import 'package:file_selector/file_selector.dart';
import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart';
import 'package:flutter_test/flutter_test.dart';

class _FakeOcrConvertFfi extends DocIntelFfiService {
  int pdfCalls = 0;
  int imageCalls = 0;
  int batchEnqueueCalls = 0;
  String? lastPdfMode;
  List<int> lastSelectedPages = const <int>[];
  List<String> lastAdditionalExports = const <String>[];
  bool lastCombineIntoSinglePdf = true;
  bool? lastPreserveOriginalScan;
  List<String> lastImageInputs = const <String>[];
  ffi_api.FfiProcessingProfile? lastProfile;

  @override
  Future<void> ensureInitialized({ExternalLibrary? externalLibrary}) async {}

  @override
  Future<ffi_api.FfiOcrEngineStatus> getOcrEngineStatus({
    required String modelsDir,
  }) async {
    return const ffi_api.FfiOcrEngineStatus(
      ready: true,
      ortAvailable: true,
      ortLibraryPath: '/native/onnxruntime.dll',
      tesseractAvailable: false,
      tesseractBinaryPath: null,
      readyPackIds: <String>['ppocr-v4-en'],
      supportedLanguages: <String>['en', 'fr'],
      activeBackend: 'paddle_ort_v1',
      diagnosticMessage: null,
    );
  }

  @override
  Future<ffi_api.FfiPdfOcrResult> ocrPdfToSearchablePdf({
    required String workspaceDir,
    required String modelsDir,
    required String inputPdfPath,
    required String outputDir,
    String? outputStem,
    String mode = 'full',
    List<int> selectedPages = const <int>[],
    List<String> languages = const <String>['en'],
    List<String> additionalExports = const <String>[],
    bool enablePreprocess = true,
    bool forceOcrAllPages = false,
    bool preserveOriginalScan = false,
    int renderDpi = 200,
  }) async {
    pdfCalls++;
    lastPdfMode = mode;
    lastSelectedPages = selectedPages;
    lastAdditionalExports = additionalExports;
    lastPreserveOriginalScan = preserveOriginalScan;
    return ffi_api.FfiPdfOcrResult(
      searchablePdfPath: '$outputDir/scan_searchable.pdf',
      txtPath: '$outputDir/scan_searchable.txt',
      docxPath: additionalExports.contains('docx')
          ? '$outputDir/scan_searchable.docx'
          : null,
      jsonPath: null,
      csvPaths: const <String>[],
      tsvPaths: additionalExports.contains('tsv')
          ? <String>['$outputDir/scan_searchable_tables.tsv']
          : const <String>[],
      xlsxPath: additionalExports.contains('xlsx')
          ? '$outputDir/scan_searchable_tables.xlsx'
          : null,
      markdownPath: null,
      htmlPath: additionalExports.contains('html')
          ? '$outputDir/scan_searchable.html'
          : null,
      combinedText: 'Recovered Offline Invoice Total 420.00',
      totalSourcePages: 5,
      outputPageCount: selectedPages.isEmpty ? 5 : selectedPages.length,
      digitalPagesSkipped: 1,
      scannedPagesOcred: 2,
      cacheHits: 1,
      validationPassed: true,
      elapsedMs: 125.0,
    );
  }

  @override
  Future<ffi_api.FfiPdfOcrResult> ocrPdfWithProfile({
    required String workspaceDir,
    required String modelsDir,
    required String inputPdfPath,
    required String outputDir,
    String? outputStem,
    String mode = 'full',
    List<int> selectedPages = const <int>[],
    required ffi_api.FfiProcessingProfile profile,
  }) {
    lastProfile = profile;
    return ocrPdfToSearchablePdf(
      workspaceDir: workspaceDir,
      modelsDir: modelsDir,
      inputPdfPath: inputPdfPath,
      outputDir: outputDir,
      outputStem: outputStem,
      mode: mode,
      selectedPages: selectedPages,
      languages: profile.languages,
      additionalExports: profile.companionExportKeys.toList()..sort(),
      enablePreprocess: profile.hasAnyRestorationEnabled,
      forceOcrAllPages: profile.forceOcrAllPages,
      preserveOriginalScan:
          profile.outputMode == ffi_api.FfiProfileOutputMode.preserveOriginalScan,
      renderDpi: profile.renderDpi,
    );
  }

  @override
  Future<ffi_api.FfiImageOcrResult> ocrImagesToSearchablePdf({
    required String workspaceDir,
    required String modelsDir,
    required List<String> inputPaths,
    required String outputDir,
    String? outputStem,
    bool combineIntoSinglePdf = true,
    List<String> languages = const <String>['en'],
    List<String> additionalExports = const <String>[],
    bool enablePreprocess = true,
    bool preserveOriginalScan = false,
    double dpi = 150.0,
  }) async {
    imageCalls++;
    lastCombineIntoSinglePdf = combineIntoSinglePdf;
    lastImageInputs = List<String>.from(inputPaths);
    lastAdditionalExports = List<String>.from(additionalExports);
    lastPreserveOriginalScan = preserveOriginalScan;
    final List<String> outPdfs = combineIntoSinglePdf
        ? <String>['$outputDir/images_searchable.pdf']
        : <String>[
            for (int i = 0; i < inputPaths.length; i++)
              '$outputDir/image_${i}_searchable.pdf',
          ];
    return ffi_api.FfiImageOcrResult(
      searchablePdfPaths: outPdfs,
      txtPath: '$outputDir/images_searchable.txt',
      docxPath: null,
      jsonPath: null,
      csvPaths: const <String>[],
      tsvPaths: const <String>[],
      xlsxPath: null,
      markdownPath: null,
      extractedFigurePaths: const <String>[],
      combinedText: 'Multi-image OCR extracted line',
      totalPagesProcessed: inputPaths.length,
      cacheHits: 0,
      validationPassed: true,
      elapsedMs: 88.0,
    );
  }

  @override
  Future<ffi_api.FfiImageOcrResult> ocrImagesWithProfile({
    required String workspaceDir,
    required String modelsDir,
    required List<String> inputPaths,
    required String outputDir,
    String? outputStem,
    required ffi_api.FfiProcessingProfile profile,
  }) {
    lastProfile = profile;
    return ocrImagesToSearchablePdf(
      workspaceDir: workspaceDir,
      modelsDir: modelsDir,
      inputPaths: inputPaths,
      outputDir: outputDir,
      outputStem: outputStem,
      combineIntoSinglePdf: profile.combineImagesIntoPdf,
      languages: profile.languages,
      additionalExports: profile.companionExportKeys.toList()..sort(),
      enablePreprocess: profile.hasAnyRestorationEnabled,
      preserveOriginalScan:
          profile.outputMode == ffi_api.FfiProfileOutputMode.preserveOriginalScan,
      dpi: profile.renderDpi.toDouble(),
    );
  }

  @override
  Future<List<ffi_api.FfiBatchOcrTask>> enqueueOcrBatchTasks({
    required String workspaceDir,
    required String batchId,
    required List<String> paths,
    bool recursive = true,
  }) async {
    batchEnqueueCalls++;
    return <ffi_api.FfiBatchOcrTask>[
      for (int i = 0; i < paths.length; i++)
        ffi_api.FfiBatchOcrTask(
          taskId: 't$i',
          batchId: batchId,
          inputPath: paths[i],
          inputKind: 'pdf',
          pageCount: 2,
          modeLabel: 'full_pdf',
          status: 'queued',
          completedPages: 0,
          failedPages: 0,
          outputPdfPath: null,
          companionOutputs: const <String>[],
          errorMessage: null,
          pagesPerSec: 0.0,
        ),
    ];
  }
}

class _FakeFileBackend implements FileSelectorBackend {
  _FakeFileBackend(this.files);
  final List<XFile> files;

  @override
  Future<List<XFile>> openFiles({
    required List<XTypeGroup> acceptedTypeGroups,
  }) async =>
      files;

  @override
  Future<FileSaveLocation?> getSaveLocation({
    required List<XTypeGroup> acceptedTypeGroups,
    required String suggestedName,
  }) async =>
      null;
}

void main() {
  test('parseOneBasedPageSelection parses single pages and ranges cleanly', () {
    expect(parseOneBasedPageSelection('1, 3-5, 3, 8'), <int>[0, 2, 3, 4, 7]);
    expect(parseOneBasedPageSelection('invalid, 0, -2'), isEmpty);
  });

  testWidgets(
    'OcrConvertScreen runs Selected Pages PDF OCR and Multi-Image OCR locally (v1.2-3.1.1)',
    (WidgetTester tester) async {
      final Directory tmp = Directory.systemTemp.createTempSync('docintel_ocr_ui_');
      addTearDown(() {
        if (tmp.existsSync()) {
          tmp.deleteSync(recursive: true);
        }
      });

      final File pdfFile = File('${tmp.path}/contract_scan.pdf')
        ..writeAsBytesSync(<int>[0x25, 0x50, 0x44, 0x46, 0x2d, 0x31, 0x2e, 0x37]);
      final _FakeOcrConvertFfi fakeFfi = _FakeOcrConvertFfi();
      final _FakeFileBackend fakeFiles = _FakeFileBackend(
        <XFile>[XFile(pdfFile.path)],
      );

      await tester.binding.setSurfaceSize(const Size(1280, 900));
      addTearDown(() => tester.binding.setSurfaceSize(null));

      await tester.pumpWidget(
        ProviderScope(
          overrides: [
            docIntelFfiProvider.overrideWithValue(fakeFfi),
            appPathResolverProvider.overrideWithValue(
              AppPathResolver.rootedAt(tmp),
            ),
            filePickerServiceProvider
                .overrideWithValue(FilePickerService(fakeFiles)),
          ],
          child: MaterialApp(
            theme: AppTheme.light(),
            home: const Scaffold(body: OcrConvertScreen()),
          ),
        ),
      );
      await tester.pump();
      await tester.runAsync(
        () => Future<void>.delayed(const Duration(milliseconds: 50)),
      );
      await tester.pumpAndSettle();

      // Engine readiness chip & all mode choices visible.
      expect(find.textContaining('Local OCR Ready (paddle_ort_v1)'), findsOneWidget);
      expect(find.byKey(const Key('ocr-mode-ocrPdf')), findsOneWidget);
      expect(find.byKey(const Key('ocr-mode-ocrSinglePage')), findsOneWidget);
      expect(find.byKey(const Key('ocr-mode-ocrSelectedPages')), findsOneWidget);
      expect(find.byKey(const Key('ocr-mode-ocrSingleImage')), findsOneWidget);
      expect(find.byKey(const Key('ocr-mode-ocrMultipleImages')), findsOneWidget);
      expect(find.byKey(const Key('ocr-mode-batch-shortcut')), findsOneWidget);

      // Pick PDF, switch to Selected Pages, enable DOCX, and run Create Searchable PDF.
      await tester.tap(find.byKey(const Key('ocr-convert-add-files')));
      await tester.pumpAndSettle();

      await tester.tap(find.byKey(const Key('ocr-mode-ocrSelectedPages')));
      await tester.pumpAndSettle();

      await tester.enterText(
        find.byKey(const Key('ocr-selected-pages-field')),
        '1, 3-4',
      );
      await tester.tap(find.byKey(const Key('ocr-export-docx')));
      await tester.pumpAndSettle();

      await tester.ensureVisible(find.byKey(const Key('ocr-convert-run-button')));
      await tester.tap(find.byKey(const Key('ocr-convert-run-button')));
      await tester.pump();
      await tester.runAsync(
        () => Future<void>.delayed(const Duration(milliseconds: 50)),
      );
      await tester.pumpAndSettle();

      expect(fakeFfi.pdfCalls, 1);
      expect(fakeFfi.lastPdfMode, 'selected');
      expect(fakeFfi.lastSelectedPages, <int>[0, 2, 3]);
      expect(fakeFfi.lastAdditionalExports, contains('docx'));
      expect(fakeFfi.lastPreserveOriginalScan, isFalse);
      expect(find.byKey(const Key('ocr-convert-results-card')), findsOneWidget);
      expect(find.byKey(const Key('ocr-open-output-pdf-0')), findsOneWidget);
      expect(
        find.textContaining('Recovered Offline Invoice Total 420.00'),
        findsOneWidget,
      );
    },
  );

  testWidgets(
    'OcrConvertScreen handles multi-modal TIFF/BMP images, individual PDF output toggle, and PDF-vs-image validation guard (1.2.1)',
    (WidgetTester tester) async {
      final Directory tmp =
          Directory.systemTemp.createTempSync('docintel_ocr_img_ui_');
      addTearDown(() {
        if (tmp.existsSync()) {
          tmp.deleteSync(recursive: true);
        }
      });

      final File tiffFile = File('${tmp.path}/scan_multi.tiff')
        ..writeAsBytesSync(<int>[0x49, 0x49, 0x2a, 0x00]);
      final File bmpFile = File('${tmp.path}/scan_two.bmp')
        ..writeAsBytesSync(<int>[0x42, 0x4d]);
      final _FakeOcrConvertFfi fakeFfi = _FakeOcrConvertFfi();
      final _FakeFileBackend fakeFiles = _FakeFileBackend(
        <XFile>[XFile(tiffFile.path), XFile(bmpFile.path)],
      );

      await tester.binding.setSurfaceSize(const Size(1280, 900));
      addTearDown(() => tester.binding.setSurfaceSize(null));

      await tester.pumpWidget(
        ProviderScope(
          overrides: [
            docIntelFfiProvider.overrideWithValue(fakeFfi),
            appPathResolverProvider.overrideWithValue(
              AppPathResolver.rootedAt(tmp),
            ),
            filePickerServiceProvider
                .overrideWithValue(FilePickerService(fakeFiles)),
          ],
          child: MaterialApp(
            theme: AppTheme.light(),
            home: const Scaffold(body: OcrConvertScreen()),
          ),
        ),
      );
      await tester.pumpAndSettle();

      await tester.tap(find.byKey(const Key('ocr-convert-add-files')));
      await tester.pumpAndSettle();

      // Switch to PDF mode while only images are queued -> must guard clearly without calling FFI.
      await tester.tap(find.byKey(const Key('ocr-mode-ocrPdf')));
      await tester.pumpAndSettle();
      await tester.ensureVisible(find.byKey(const Key('ocr-convert-run-button')));
      await tester.tap(find.byKey(const Key('ocr-convert-run-button')));
      await tester.pumpAndSettle();
      expect(fakeFfi.pdfCalls, 0);
      expect(find.byKey(const Key('ocr-convert-error-text')), findsOneWidget);

      // Switch back to Multi-Image mode, disable Combine PDFs, opt into Preserve Original Scan, and run OCR -> 2 individual PDFs.
      await tester.ensureVisible(find.byKey(const Key('ocr-mode-ocrMultipleImages')));
      await tester.tap(find.byKey(const Key('ocr-mode-ocrMultipleImages')));
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const Key('ocr-combine-images-switch')));
      await tester.ensureVisible(
        find.byKey(const Key('ocr-preserve-original-scan-switch')),
      );
      await tester.tap(
        find.byKey(const Key('ocr-preserve-original-scan-switch')),
      );
      await tester.pumpAndSettle();
      await tester.ensureVisible(find.byKey(const Key('ocr-convert-run-button')));
      await tester.tap(find.byKey(const Key('ocr-convert-run-button')));
      await tester.pump();
      await tester.runAsync(
        () => Future<void>.delayed(const Duration(milliseconds: 50)),
      );
      await tester.pumpAndSettle();

      expect(fakeFfi.imageCalls, 1);
      expect(fakeFfi.lastCombineIntoSinglePdf, isFalse);
      expect(fakeFfi.lastPreserveOriginalScan, isTrue);
      expect(fakeFfi.lastImageInputs, <String>[tiffFile.path, bmpFile.path]);
      expect(find.byKey(const Key('ocr-open-output-pdf-0')), findsOneWidget);
      expect(find.byKey(const Key('ocr-open-output-pdf-1')), findsOneWidget);
    },
  );

  testWidgets(
    'OcrConvertScreen selects Archival High-Accuracy preset, customizes restoration, and runs ocrPdfWithProfile (4.1.2)',
    (WidgetTester tester) async {
      final Directory tmp =
          Directory.systemTemp.createTempSync('docintel_ocr_profile_ui_');
      addTearDown(() {
        if (tmp.existsSync()) {
          tmp.deleteSync(recursive: true);
        }
      });

      final File pdfFile = File('${tmp.path}/contract.pdf')
        ..writeAsBytesSync(<int>[0x25, 0x50, 0x44, 0x46]);
      final _FakeOcrConvertFfi fakeFfi = _FakeOcrConvertFfi();
      final _FakeFileBackend fakeFiles = _FakeFileBackend(
        <XFile>[XFile(pdfFile.path)],
      );

      await tester.binding.setSurfaceSize(const Size(1280, 900));
      addTearDown(() => tester.binding.setSurfaceSize(null));

      await tester.pumpWidget(
        ProviderScope(
          overrides: [
            docIntelFfiProvider.overrideWithValue(fakeFfi),
            appPathResolverProvider.overrideWithValue(
              AppPathResolver.rootedAt(tmp),
            ),
            filePickerServiceProvider
                .overrideWithValue(FilePickerService(fakeFiles)),
          ],
          child: MaterialApp(
            theme: AppTheme.light(),
            home: const Scaffold(body: OcrConvertScreen()),
          ),
        ),
      );
      await tester.pumpAndSettle();

      await tester.tap(find.byKey(const Key('ocr-convert-add-files')));
      await tester.pumpAndSettle();

      final Finder archivalChip = find.byKey(
        const Key('profile-chip-$kPresetIdArchivalHighAccuracy'),
      );
      await tester.ensureVisible(archivalChip);
      await tester.tap(archivalChip);
      await tester.pumpAndSettle();

      expect(find.textContaining('Accurate · 300 DPI'), findsOneWidget);

      await tester.ensureVisible(find.byKey(const Key('ocr-export-html')));
      await tester.tap(find.byKey(const Key('ocr-export-html')));
      await tester.pumpAndSettle();

      await tester.ensureVisible(find.byKey(const Key('ocr-export-xlsx')));
      await tester.tap(find.byKey(const Key('ocr-export-xlsx')));
      await tester.pumpAndSettle();

      await tester.ensureVisible(find.byKey(const Key('ocr-export-tsv')));
      await tester.tap(find.byKey(const Key('ocr-export-tsv')));
      await tester.pumpAndSettle();

      await tester.ensureVisible(find.byKey(const Key('ocr-force-all-switch')));
      await tester.tap(find.byKey(const Key('ocr-force-all-switch')));
      await tester.pumpAndSettle();

      await tester.ensureVisible(find.byKey(const Key('ocr-convert-run-button')));
      await tester.tap(find.byKey(const Key('ocr-convert-run-button')));
      await tester.pump();
      await tester.runAsync(
        () => Future<void>.delayed(const Duration(milliseconds: 50)),
      );
      await tester.pumpAndSettle();

      expect(fakeFfi.lastProfile, isNotNull);
      expect(
        fakeFfi.lastProfile!.accuracyTier,
        ffi_api.FfiProcessingAccuracyTier.accurate,
      );
      expect(fakeFfi.lastProfile!.renderDpi, 300);
      expect(fakeFfi.lastProfile!.forceOcrAllPages, isTrue);
      expect(
        fakeFfi.lastProfile!.companionFormats,
        contains(ffi_api.FfiProfileCompanionFormat.docx),
      );
      expect(
        fakeFfi.lastProfile!.companionFormats,
        contains(ffi_api.FfiProfileCompanionFormat.html),
      );
      expect(
        fakeFfi.lastProfile!.companionFormats,
        contains(ffi_api.FfiProfileCompanionFormat.xlsx),
      );
      expect(
        fakeFfi.lastProfile!.companionFormats,
        contains(ffi_api.FfiProfileCompanionFormat.tsv),
      );
      expect(fakeFfi.lastAdditionalExports, containsAll(<String>['html', 'xlsx', 'tsv']));
      expect(find.text('scan_searchable.html'), findsOneWidget);
      expect(find.text('scan_searchable_tables.xlsx'), findsOneWidget);
      expect(find.text('scan_searchable_tables.tsv'), findsOneWidget);
    },
  );
}
