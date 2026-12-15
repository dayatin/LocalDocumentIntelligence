import 'dart:async';
import 'dart:io';
import 'dart:ui' as ui;

import 'package:flutter/foundation.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../core/ffi/docintel_ffi_service.dart';
import '../../core/platform/app_paths.dart';
import '../../core/platform/file_picker_service.dart';
import '../../core/settings/app_settings_controller.dart';
import '../viewer/rgba_image_decoder.dart';

/// Status of an individual document inside a multi-document Batch OCR Queue (`v1.1-2.2.1`).
enum BatchOcrItemStatus {
  queued,
  running,
  completed,
  failed,
  cancelled,
}

/// Immutable progress snapshot for one document in `LibraryState.batchOcrQueue`.
@immutable
class BatchOcrQueueItem {
  const BatchOcrQueueItem({
    required this.docId,
    required this.docTitle,
    required this.pageCount,
    this.status = BatchOcrItemStatus.queued,
    this.processedPages = 0,
    this.skippedPages = 0,
    this.failedPages = 0,
    this.errorMessage,
  });

  final String docId;
  final String docTitle;
  final int pageCount;
  final BatchOcrItemStatus status;
  final int processedPages;
  final int skippedPages;
  final int failedPages;
  final String? errorMessage;

  BatchOcrQueueItem copyWith({
    BatchOcrItemStatus? status,
    int? processedPages,
    int? skippedPages,
    int? failedPages,
    String? errorMessage,
  }) {
    return BatchOcrQueueItem(
      docId: docId,
      docTitle: docTitle,
      pageCount: pageCount,
      status: status ?? this.status,
      processedPages: processedPages ?? this.processedPages,
      skippedPages: skippedPages ?? this.skippedPages,
      failedPages: failedPages ?? this.failedPages,
      errorMessage: errorMessage ?? this.errorMessage,
    );
  }
}

/// Immutable UI state for local SQLite/FTS5 library management (`REQ-UX-001`, Stage 7.1).
@immutable
class LibraryState {
  const LibraryState({
    this.workspaceDirPath = '',
    this.modelsDirPath = '',
    this.documents = const <FfiLibraryDocument>[],
    this.availableTags = const <String>[],
    this.searchHits = const <FfiLibrarySearchHit>[],
    this.indexedPageCount = 0,
    this.selectedTagFilter,
    this.searchQuery = '',
    this.isLoading = false,
    this.isBusy = false,
    this.ocrEngineStatus,
    this.activeOcrJobId,
    this.activeOcrDocId,
    this.activeOcrDocTitle,
    this.activeOcrCompleted = 0,
    this.activeOcrTotal = 0,
    this.activeOcrEngineId,
    this.batchOcrJobId,
    this.batchOcrQueue = const <BatchOcrQueueItem>[],
    this.batchOcrCompletedDocs = 0,
    this.batchOcrEngineId,
    this.isBatchOcrRunning = false,
    this.statusMessage,
    this.errorMessage,
    this.coverThumbnails = const <String, ui.Image>{},
    this.selectedDocumentIds = const <String>{},
  });

  final String workspaceDirPath;
  final String modelsDirPath;
  final List<FfiLibraryDocument> documents;
  final List<String> availableTags;
  final List<FfiLibrarySearchHit> searchHits;
  final int indexedPageCount;
  final String? selectedTagFilter;
  final String searchQuery;
  final bool isLoading;
  final bool isBusy;
  final FfiOcrEngineStatus? ocrEngineStatus;
  final String? activeOcrJobId;
  final String? activeOcrDocId;
  final String? activeOcrDocTitle;
  final int activeOcrCompleted;
  final int activeOcrTotal;
  final String? activeOcrEngineId;
  final String? batchOcrJobId;
  final List<BatchOcrQueueItem> batchOcrQueue;
  final int batchOcrCompletedDocs;
  final String? batchOcrEngineId;
  final bool isBatchOcrRunning;
  final String? statusMessage;
  final String? errorMessage;
  final Map<String, ui.Image> coverThumbnails;
  final Set<String> selectedDocumentIds;

  List<FfiLibraryDocument> get selectedDocuments => documents
      .where((FfiLibraryDocument d) => selectedDocumentIds.contains(d.id))
      .toList(growable: false);

  int get totalDocumentPages => documents.fold<int>(
        0,
        (int sum, FfiLibraryDocument d) => sum + d.pageCount,
      );

  int get pendingOcrPages =>
      (totalDocumentPages - indexedPageCount).clamp(0, totalDocumentPages);

  LibraryState copyWith({
    String? workspaceDirPath,
    String? modelsDirPath,
    List<FfiLibraryDocument>? documents,
    List<String>? availableTags,
    List<FfiLibrarySearchHit>? searchHits,
    int? indexedPageCount,
    String? selectedTagFilter,
    bool clearTagFilter = false,
    String? searchQuery,
    bool? isLoading,
    bool? isBusy,
    FfiOcrEngineStatus? ocrEngineStatus,
    String? activeOcrJobId,
    String? activeOcrDocId,
    String? activeOcrDocTitle,
    int? activeOcrCompleted,
    int? activeOcrTotal,
    String? activeOcrEngineId,
    bool clearActiveOcrJob = false,
    String? batchOcrJobId,
    List<BatchOcrQueueItem>? batchOcrQueue,
    int? batchOcrCompletedDocs,
    String? batchOcrEngineId,
    bool? isBatchOcrRunning,
    bool clearBatchOcr = false,
    String? statusMessage,
    String? errorMessage,
    bool clearMessages = false,
    Map<String, ui.Image>? coverThumbnails,
    Set<String>? selectedDocumentIds,
    bool clearSelectedDocuments = false,
  }) {
    return LibraryState(
      workspaceDirPath: workspaceDirPath ?? this.workspaceDirPath,
      modelsDirPath: modelsDirPath ?? this.modelsDirPath,
      documents: documents ?? this.documents,
      availableTags: availableTags ?? this.availableTags,
      searchHits: searchHits ?? this.searchHits,
      indexedPageCount: indexedPageCount ?? this.indexedPageCount,
      selectedTagFilter: clearTagFilter
          ? null
          : (selectedTagFilter ?? this.selectedTagFilter),
      searchQuery: searchQuery ?? this.searchQuery,
      isLoading: isLoading ?? this.isLoading,
      isBusy: isBusy ?? this.isBusy,
      ocrEngineStatus: ocrEngineStatus ?? this.ocrEngineStatus,
      activeOcrJobId:
          clearActiveOcrJob ? null : (activeOcrJobId ?? this.activeOcrJobId),
      activeOcrDocId:
          clearActiveOcrJob ? null : (activeOcrDocId ?? this.activeOcrDocId),
      activeOcrDocTitle: clearActiveOcrJob
          ? null
          : (activeOcrDocTitle ?? this.activeOcrDocTitle),
      activeOcrCompleted:
          clearActiveOcrJob ? 0 : (activeOcrCompleted ?? this.activeOcrCompleted),
      activeOcrTotal:
          clearActiveOcrJob ? 0 : (activeOcrTotal ?? this.activeOcrTotal),
      activeOcrEngineId: clearActiveOcrJob
          ? null
          : (activeOcrEngineId ?? this.activeOcrEngineId),
      batchOcrJobId:
          clearBatchOcr ? null : (batchOcrJobId ?? this.batchOcrJobId),
      batchOcrQueue: clearBatchOcr
          ? const <BatchOcrQueueItem>[]
          : (batchOcrQueue ?? this.batchOcrQueue),
      batchOcrCompletedDocs: clearBatchOcr
          ? 0
          : (batchOcrCompletedDocs ?? this.batchOcrCompletedDocs),
      batchOcrEngineId: clearBatchOcr
          ? null
          : (batchOcrEngineId ?? this.batchOcrEngineId),
      isBatchOcrRunning:
          clearBatchOcr ? false : (isBatchOcrRunning ?? this.isBatchOcrRunning),
      statusMessage:
          clearMessages ? statusMessage : (statusMessage ?? this.statusMessage),
      errorMessage:
          clearMessages ? errorMessage : (errorMessage ?? this.errorMessage),
      coverThumbnails: coverThumbnails ?? this.coverThumbnails,
      selectedDocumentIds: clearSelectedDocuments
          ? const <String>{}
          : (selectedDocumentIds ?? this.selectedDocumentIds),
    );
  }
}

/// Optional test override pointing the library controller to a custom directory without `path_provider`.
final Provider<String?> libraryWorkspaceDirOverrideProvider =
    Provider<String?>((Ref ref) => null);

/// Optional override pointing OCR controllers to a custom models directory without `path_provider`.
final Provider<String?> modelsDirOverrideProvider =
    Provider<String?>((Ref ref) => null);

/// Coordinates local document workspace import, tagging, FTS5 search, OCR indexing, and deletion via `docintel-ffi`.
class LibraryController extends Notifier<LibraryState> {
  StreamSubscription<FfiOcrStreamEvent>? _ocrSub;
  StreamSubscription<FfiBatchOcrStreamEvent>? _batchOcrSub;
  bool _disposed = false;
  final Set<String> _loadingCoverThumbs = <String>{};
  final Set<String> _failedCoverThumbs = <String>{};
  final Map<String, ui.Image> _ownedThumbnails = <String, ui.Image>{};
  final Map<String, int> _renderedThumbMaxEdge = <String, int>{};

  @override
  LibraryState build() {
    _disposed = false;
    ref.onDispose(() {
      _disposed = true;
      unawaited(_ocrSub?.cancel());
      _ocrSub = null;
      unawaited(_batchOcrSub?.cancel());
      _batchOcrSub = null;
      for (final ui.Image img in _ownedThumbnails.values) {
        img.dispose();
      }
      _ownedThumbnails.clear();
    });
    return const LibraryState();
  }

  /// Lazily renders & caches page-0 cover thumbnail for [doc] scaled by [devicePixelRatio] (`v2-5.2.1`, `v1.1-3.1.1`).
  Future<void> ensureCoverThumbnail(
    FfiLibraryDocument doc, {
    double devicePixelRatio = 1.0,
  }) async {
    final int targetEdgePx = (240 * devicePixelRatio).round().clamp(144, 640);
    final int existingEdge = _renderedThumbMaxEdge[doc.id] ?? 0;
    if (_disposed ||
        (state.coverThumbnails.containsKey(doc.id) &&
            targetEdgePx <= existingEdge) ||
        _loadingCoverThumbs.contains(doc.id) ||
        _failedCoverThumbs.contains(doc.id) ||
        doc.absoluteBlobPath.trim().isEmpty) {
      return;
    }
    _loadingCoverThumbs.add(doc.id);
    try {
      final DocIntelFfiService ffi = ref.read(docIntelFfiProvider);
      final RgbaImageDecoder decode = ref.read(rgbaImageDecoderProvider);
      final FfiRenderedPdfBitmap bmp = await ffi.renderDocumentCoverThumbnail(
        srcPath: doc.absoluteBlobPath,
        maxEdgePx: targetEdgePx,
      );
      if (_disposed || bmp.width <= 0 || bmp.height <= 0) {
        return;
      }
      final ui.Image image = await decode(
        bmp.rgbaBytes,
        bmp.width,
        bmp.height,
      );
      if (_disposed) {
        image.dispose();
        return;
      }
      final Map<String, ui.Image> nextThumbs =
          Map<String, ui.Image>.from(state.coverThumbnails);
      final ui.Image? prev = _ownedThumbnails.remove(doc.id);
      prev?.dispose();
      _ownedThumbnails[doc.id] = image;
      _renderedThumbMaxEdge[doc.id] = targetEdgePx;
      nextThumbs[doc.id] = image;
      state = state.copyWith(coverThumbnails: nextThumbs);
    } catch (_) {
      // Missing blob or headless mock without native DLL safely retains placeholder icon.
      _failedCoverThumbs.add(doc.id);
    } finally {
      _loadingCoverThumbs.remove(doc.id);
    }
  }

  Future<String> _ensureWorkspaceDir() async {
    if (state.workspaceDirPath.isNotEmpty) {
      return state.workspaceDirPath;
    }
    final String? override = ref.read(libraryWorkspaceDirOverrideProvider);
    if (override != null && override.trim().isNotEmpty) {
      return override.trim();
    }
    final AppPaths paths = await ref.read(appPathsProvider.future);
    return '${paths.dataDir.path}${Platform.pathSeparator}library_workspace';
  }

  Future<String> _ensureModelsDir() async {
    if (state.modelsDirPath.isNotEmpty) {
      return state.modelsDirPath;
    }
    final String? override = ref.read(modelsDirOverrideProvider);
    if (override != null && override.trim().isNotEmpty) {
      return override.trim();
    }
    final String? wsOverride = ref.read(libraryWorkspaceDirOverrideProvider);
    if (wsOverride != null && wsOverride.trim().isNotEmpty) {
      return '${wsOverride.trim()}${Platform.pathSeparator}models';
    }
    final AppPaths paths = await ref.read(appPathsProvider.future);
    return paths.modelsDir.path;
  }

  /// Resolves the active local models catalog directory for OCR workflows.
  Future<String> resolveModelsDir() => _ensureModelsDir();

  /// Resolves the active local workspace directory for SQLite FTS5 indexing.
  Future<String> resolveWorkspaceDir() => _ensureWorkspaceDir();

  /// Loads or refreshes persisted documents, tags, OCR readiness, and FTS5 metrics from SQLite.
  Future<void> refresh({bool quiet = false}) async {
    if (!quiet) {
      state = state.copyWith(isLoading: true, clearMessages: true);
    }
    try {
      final String wsDir = await _ensureWorkspaceDir();
      if (_disposed) {
        return;
      }
      final DocIntelFfiService ffi = ref.read(docIntelFfiProvider);
      final FfiLibraryWorkspaceOverview overview = await ffi.getLibraryWorkspace(
        workspaceDir: wsDir,
        tagFilter: state.selectedTagFilter,
      );
      if (_disposed) {
        return;
      }
      String modelsDir = state.modelsDirPath;
      FfiOcrEngineStatus? ocrStatus = state.ocrEngineStatus;
      try {
        modelsDir = await _ensureModelsDir();
        if (!_disposed) {
          ocrStatus = await ffi.getOcrEngineStatus(modelsDir: modelsDir);
        }
      } catch (_) {
        // Ignore bridge initialization failures when FFI native library is mocked or unavailable in pure widget tests.
      }
      if (_disposed) {
        return;
      }
      List<FfiLibrarySearchHit> hits = state.searchHits;
      if (state.searchQuery.trim().isNotEmpty) {
        hits = await ffi.searchLibraryFts(
          workspaceDir: wsDir,
          query: state.searchQuery,
          tagFilter: state.selectedTagFilter,
        );
      }
      if (_disposed) {
        return;
      }
      state = state.copyWith(
        workspaceDirPath: wsDir,
        modelsDirPath: modelsDir,
        documents: overview.documents,
        availableTags: overview.availableTags,
        indexedPageCount: overview.indexedPageCount,
        ocrEngineStatus: ocrStatus,
        searchHits: hits,
        isLoading: false,
      );
    } catch (err) {
      if (!_disposed) {
        state = state.copyWith(
          isLoading: false,
          errorMessage: quiet ? null : 'Workspace load error: $err',
        );
      }
    }
  }

  /// Applies an externally refreshed [FfiOcrEngineStatus] (e.g., from [ModelsController]) immediately (`1.1.2`).
  void applyExternalOcrStatus(FfiOcrEngineStatus status) {
    if (_disposed) {
      return;
    }
    state = state.copyWith(
      ocrEngineStatus: status,
      clearMessages: status.ready && state.errorMessage != null,
      statusMessage: status.ready
          ? 'OCR backend ready (${status.activeBackend}).'
          : state.statusMessage,
    );
  }

  /// Re-probes `getOcrEngineStatus` immediately without reloading the whole document table (`1.1.2`).
  Future<FfiOcrEngineStatus?> refreshOcrStatus({bool quiet = false}) async {
    try {
      final String modelsDir = await _ensureModelsDir();
      if (_disposed) {
        return null;
      }
      final FfiOcrEngineStatus status =
          await ref.read(docIntelFfiProvider).getOcrEngineStatus(
                modelsDir: modelsDir,
              );
      if (_disposed) {
        return null;
      }
      state = state.copyWith(
        modelsDirPath: modelsDir,
        ocrEngineStatus: status,
        clearMessages: !quiet,
        statusMessage: !quiet
            ? (status.ready
                ? 'OCR backend ready (${status.activeBackend}, ${status.supportedLanguages.length} lang(s)).'
                : (status.diagnosticMessage ?? 'OCR setup still incomplete.'))
            : null,
      );
      return status;
    } catch (err) {
      if (!_disposed && !quiet) {
        state = state.copyWith(errorMessage: 'OCR readiness check failed: $err');
      }
      return null;
    }
  }

  /// Imports user-picked local files into the content-addressed BlobStore & SQLite/FTS5 index.
  Future<void> importPickedFiles(
    List<SelectedDocumentFile> files, {
    List<String> tags = const <String>[],
    bool quietOnUnavailableBridge = true,
  }) async {
    if (files.isEmpty) {
      return;
    }
    state = state.copyWith(isBusy: true, clearMessages: true);
    try {
      final String wsDir = await _ensureWorkspaceDir();
      final DocIntelFfiService ffi = ref.read(docIntelFfiProvider);
      int count = 0;
      for (final SelectedDocumentFile file in files) {
        await ffi.importLibraryDocument(
          workspaceDir: wsDir,
          srcPath: file.path,
          title: file.name,
          tags: tags,
        );
        count++;
      }
      final FfiLibraryWorkspaceOverview overview = await ffi.getLibraryWorkspace(
        workspaceDir: wsDir,
        tagFilter: state.selectedTagFilter,
      );
      state = state.copyWith(
        workspaceDirPath: wsDir,
        documents: overview.documents,
        availableTags: overview.availableTags,
        indexedPageCount: overview.indexedPageCount,
        isBusy: false,
        statusMessage: 'Imported $count document${count == 1 ? '' : 's'} into local workspace.',
      );
    } catch (err) {
      final String msg = '$err';
      final bool isNativeLibMissing = msg.contains('docintel_ffi') ||
          msg.contains('Failed to load dynamic library');
      state = state.copyWith(
        isBusy: false,
        errorMessage: (quietOnUnavailableBridge && isNativeLibMissing)
            ? null
            : 'Document import failed: $err',
      );
    }
  }

  /// Imports a single document from `srcPath` with optional title and tags,
  /// returning the persisted [FfiLibraryDocument] on success.
  Future<FfiLibraryDocument?> importFilePath(
    String srcPath, {
    String? title,
    List<String> tags = const <String>[],
  }) async {
    state = state.copyWith(isBusy: true, clearMessages: true);
    try {
      final String wsDir = await _ensureWorkspaceDir();
      final DocIntelFfiService ffi = ref.read(docIntelFfiProvider);
      final FfiLibraryDocument imported = await ffi.importLibraryDocument(
        workspaceDir: wsDir,
        srcPath: srcPath,
        title: title,
        tags: tags,
      );
      final FfiLibraryWorkspaceOverview overview = await ffi.getLibraryWorkspace(
        workspaceDir: wsDir,
        tagFilter: state.selectedTagFilter,
      );
      state = state.copyWith(
        workspaceDirPath: wsDir,
        documents: overview.documents,
        availableTags: overview.availableTags,
        indexedPageCount: overview.indexedPageCount,
        isBusy: false,
        statusMessage: 'Indexed "${imported.title}" (${imported.pageCount} pages).',
      );
      return imported;
    } catch (err) {
      state = state.copyWith(
        isBusy: false,
        errorMessage: 'Import failed: $err',
      );
      return null;
    }
  }

  /// Replaces tags on a persisted document and refreshes active tag filters/search hits.
  Future<void> updateTags(String docId, List<String> tags) async {
    state = state.copyWith(isBusy: true, clearMessages: true);
    try {
      final String wsDir = await _ensureWorkspaceDir();
      final DocIntelFfiService ffi = ref.read(docIntelFfiProvider);
      final FfiLibraryDocument updated = await ffi.updateLibraryDocumentTags(
        workspaceDir: wsDir,
        docId: docId,
        tags: tags,
      );
      final FfiLibraryWorkspaceOverview overview = await ffi.getLibraryWorkspace(
        workspaceDir: wsDir,
        tagFilter: state.selectedTagFilter,
      );
      List<FfiLibrarySearchHit> hits = state.searchHits;
      if (state.searchQuery.trim().isNotEmpty) {
        hits = await ffi.searchLibraryFts(
          workspaceDir: wsDir,
          query: state.searchQuery,
          tagFilter: state.selectedTagFilter,
        );
      }
      state = state.copyWith(
        workspaceDirPath: wsDir,
        documents: overview.documents,
        availableTags: overview.availableTags,
        indexedPageCount: overview.indexedPageCount,
        searchHits: hits,
        isBusy: false,
        statusMessage: 'Updated tags for "${updated.title}".',
      );
    } catch (err) {
      state = state.copyWith(
        isBusy: false,
        errorMessage: 'Tag update failed: $err',
      );
    }
  }

  /// Queries local SQLite FTS5 (`ocr_fts`) and document metadata without network calls.
  Future<void> searchFts(String query) async {
    final String trimmed = query.trim();
    if (trimmed.isEmpty) {
      state = state.copyWith(
        searchQuery: '',
        searchHits: const <FfiLibrarySearchHit>[],
        clearMessages: true,
      );
      return;
    }
    state = state.copyWith(
      searchQuery: query,
      isLoading: true,
      clearMessages: true,
    );
    try {
      final String wsDir = await _ensureWorkspaceDir();
      final DocIntelFfiService ffi = ref.read(docIntelFfiProvider);
      final List<FfiLibrarySearchHit> hits = await ffi.searchLibraryFts(
        workspaceDir: wsDir,
        query: trimmed,
        tagFilter: state.selectedTagFilter,
      );
      state = state.copyWith(
        workspaceDirPath: wsDir,
        searchHits: hits,
        isLoading: false,
        statusMessage:
            'FTS5 found ${hits.length} match${hits.length == 1 ? '' : 'es'} for "$trimmed".',
      );
    } catch (err) {
      state = state.copyWith(
        isLoading: false,
        errorMessage: 'FTS5 search failed: $err',
      );
    }
  }

  /// Applies or clears a tag filter chip across the library workspace and FTS5 hits.
  Future<void> setTagFilter(String? tag) async {
    final String? normalized =
        (tag == null || tag.trim().isEmpty) ? null : tag.trim();
    state = state.copyWith(
      selectedTagFilter: normalized,
      clearTagFilter: normalized == null,
      clearMessages: true,
    );
    await refresh();
  }

  /// Atomically removes a document, its cascaded page records, FTS5 entries, and unreferenced blob.
  Future<void> deleteDocument(String docId) async {
    state = state.copyWith(isBusy: true, clearMessages: true);
    try {
      final String wsDir = await _ensureWorkspaceDir();
      final DocIntelFfiService ffi = ref.read(docIntelFfiProvider);
      final bool removed = await ffi.deleteLibraryDocument(
        workspaceDir: wsDir,
        docId: docId,
      );
      final Map<String, ui.Image> nextThumbs =
          Map<String, ui.Image>.from(state.coverThumbnails);
      nextThumbs.remove(docId);
      final ui.Image? staleThumb = _ownedThumbnails.remove(docId);
      staleThumb?.dispose();
      _renderedThumbMaxEdge.remove(docId);
      _failedCoverThumbs.remove(docId);
      final Set<String> nextSelected =
          Set<String>.from(state.selectedDocumentIds)..remove(docId);
      final FfiLibraryWorkspaceOverview overview = await ffi.getLibraryWorkspace(
        workspaceDir: wsDir,
        tagFilter: state.selectedTagFilter,
      );
      List<FfiLibrarySearchHit> hits = state.searchHits;
      if (state.searchQuery.trim().isNotEmpty) {
        hits = await ffi.searchLibraryFts(
          workspaceDir: wsDir,
          query: state.searchQuery,
          tagFilter: state.selectedTagFilter,
        );
      }
      state = state.copyWith(
        workspaceDirPath: wsDir,
        documents: overview.documents,
        availableTags: overview.availableTags,
        indexedPageCount: overview.indexedPageCount,
        searchHits: hits,
        coverThumbnails: nextThumbs,
        selectedDocumentIds: nextSelected,
        isBusy: false,
        statusMessage: removed ? 'Deleted document from local workspace.' : null,
      );
    } catch (err) {
      state = state.copyWith(
        isBusy: false,
        errorMessage: 'Delete failed: $err',
      );
    }
  }

  /// Toggles membership of [docId] in the Library multi-select batch bar (`v1.1-3.1.1`).
  void toggleDocumentSelection(String docId) {
    final Set<String> next = Set<String>.from(state.selectedDocumentIds);
    if (!next.add(docId)) {
      next.remove(docId);
    }
    state = state.copyWith(selectedDocumentIds: next);
  }

  /// Selects all currently visible documents in `LibraryState.documents` (`v1.1-3.1.1`).
  void selectAllDocuments() {
    state = state.copyWith(
      selectedDocumentIds:
          state.documents.map((FfiLibraryDocument d) => d.id).toSet(),
    );
  }

  /// Clears all selected documents (`v1.1-3.1.1`).
  void clearDocumentSelection() {
    if (state.selectedDocumentIds.isEmpty) {
      return;
    }
    state = state.copyWith(clearSelectedDocuments: true);
  }

  /// Atomically deletes all selected documents from SQLite/FTS5 and BlobStore (`v1.1-3.1.1`).
  Future<void> deleteSelectedDocuments() async {
    final List<String> targets = state.selectedDocuments
        .map((FfiLibraryDocument d) => d.id)
        .toList(growable: false);
    if (targets.isEmpty) {
      return;
    }
    state = state.copyWith(isBusy: true, clearMessages: true);
    try {
      final String wsDir = await _ensureWorkspaceDir();
      final DocIntelFfiService ffi = ref.read(docIntelFfiProvider);
      final Map<String, ui.Image> nextThumbs =
          Map<String, ui.Image>.from(state.coverThumbnails);
      int removedCount = 0;
      for (final String docId in targets) {
        final bool removed = await ffi.deleteLibraryDocument(
          workspaceDir: wsDir,
          docId: docId,
        );
        if (removed) {
          removedCount += 1;
        }
        nextThumbs.remove(docId);
        final ui.Image? staleThumb = _ownedThumbnails.remove(docId);
        staleThumb?.dispose();
        _renderedThumbMaxEdge.remove(docId);
        _failedCoverThumbs.remove(docId);
      }
      final FfiLibraryWorkspaceOverview overview = await ffi.getLibraryWorkspace(
        workspaceDir: wsDir,
        tagFilter: state.selectedTagFilter,
      );
      List<FfiLibrarySearchHit> hits = state.searchHits;
      if (state.searchQuery.trim().isNotEmpty) {
        hits = await ffi.searchLibraryFts(
          workspaceDir: wsDir,
          query: state.searchQuery,
          tagFilter: state.selectedTagFilter,
        );
      }
      state = state.copyWith(
        workspaceDirPath: wsDir,
        documents: overview.documents,
        availableTags: overview.availableTags,
        indexedPageCount: overview.indexedPageCount,
        searchHits: hits,
        coverThumbnails: nextThumbs,
        clearSelectedDocuments: true,
        isBusy: false,
        statusMessage:
            'Deleted $removedCount document${removedCount == 1 ? '' : 's'} from local workspace.',
      );
    } catch (err) {
      if (!_disposed) {
        state = state.copyWith(
          isBusy: false,
          errorMessage: 'Batch delete failed: $err',
        );
      }
    }
  }

  /// Batch-exports selected PDF documents into [dstDir] as reconstructed Markdown (`v1.1-3.1.1`).
  Future<int> exportSelectedDocumentsMarkdown(String dstDir) async {
    final List<FfiLibraryDocument> pdfDocs = state.selectedDocuments
        .where((FfiLibraryDocument d) => d.mimeType == 'application/pdf')
        .toList(growable: false);
    if (pdfDocs.isEmpty) {
      state = state.copyWith(
        errorMessage: 'Select at least one PDF document for batch Markdown export.',
      );
      return 0;
    }
    state = state.copyWith(isBusy: true, clearMessages: true);
    try {
      final String modelsDir = await _ensureModelsDir();
      final AppSettingsState appSettings = ref.read(appSettingsProvider);
      final DocIntelFfiService ffi = ref.read(docIntelFfiProvider);
      int exportedCount = 0;
      for (final FfiLibraryDocument doc in pdfDocs) {
        final String rawStem = doc.title
            .replaceAll(RegExp(r'\.pdf$', caseSensitive: false), '')
            .trim()
            .replaceAll(RegExp(r'[^A-Za-z0-9._-]'), '_');
        final String stem = rawStem.isEmpty ? doc.id : rawStem;
        final String dstPath =
            '$dstDir${Platform.pathSeparator}${stem}_exported.md';
        await ffi.exportReconstructedDocument(
          srcPath: doc.absoluteBlobPath,
          dstPath: dstPath,
          format: FfiReconstructFormat.markdown,
          modelsDir: modelsDir,
          languages: appSettings.defaultOcrLanguages,
          options: FfiReconstructOptions(
            includeProvenanceComments: true,
            embedFigures: false,
            embedOflFonts: false,
            drawTableRules: true,
            emitOutlines: true,
            uncertaintyThreshold: 0.75,
            renderDpi: appSettings.defaultOcrDpi,
          ),
        );
        exportedCount += 1;
      }
      if (!_disposed) {
        state = state.copyWith(
          isBusy: false,
          statusMessage:
              'Exported $exportedCount selected PDF document${exportedCount == 1 ? '' : 's'} as Markdown.',
        );
      }
      return exportedCount;
    } catch (err) {
      if (!_disposed) {
        state = state.copyWith(
          isBusy: false,
          errorMessage: 'Batch export failed: $err',
        );
      }
      return 0;
    }
  }

  /// Streams offline local OCR across all pages of [doc], updating SQLite FTS5 incrementally
  /// and supporting cooperative cancellation via [cancelActiveOcr].
  Future<void> runOcrForDocument(
    FfiLibraryDocument doc, {
    int? dpi,
    List<String>? languages,
    bool skipPagesWithEmbeddedText = true,
  }) async {
    if (state.activeOcrJobId != null || state.isBatchOcrRunning) {
      return;
    }
    final AppSettingsState appSettings = ref.read(appSettingsProvider);
    final int resolvedDpi = dpi ?? appSettings.defaultOcrDpi;
    final List<String> resolvedLangs =
        (languages != null && languages.isNotEmpty)
            ? languages
            : appSettings.defaultOcrLanguages;
    final String jobId = 'ocr-${doc.id}-${DateTime.now().microsecondsSinceEpoch}';
    state = state.copyWith(
      isBusy: true,
      activeOcrJobId: jobId,
      activeOcrDocId: doc.id,
      activeOcrDocTitle: doc.title,
      activeOcrCompleted: 0,
      activeOcrTotal: doc.pageCount,
      clearMessages: true,
    );

    try {
      final String wsDir = await _ensureWorkspaceDir();
      final String modelsDir = await _ensureModelsDir();
      final DocIntelFfiService ffi = ref.read(docIntelFfiProvider);

      final FfiOcrEngineStatus status =
          await ffi.getOcrEngineStatus(modelsDir: modelsDir);
      state = state.copyWith(
        workspaceDirPath: wsDir,
        modelsDirPath: modelsDir,
        ocrEngineStatus: status,
      );
      if (!status.ready) {
        state = state.copyWith(
          isBusy: false,
          clearActiveOcrJob: true,
          errorMessage: status.diagnosticMessage ??
              'No verified OCR model bundle installed. Import an OCR bundle in Models or install Tesseract.',
        );
        return;
      }

      final Completer<void> done = Completer<void>();
      FfiOcrDocumentSummary? terminalSummary;
      Object? streamErr;

      await _ocrSub?.cancel();
      _ocrSub = ffi
          .streamOcrLibraryDocument(
            jobId: jobId,
            workspaceDir: wsDir,
            modelsDir: modelsDir,
            docId: doc.id,
            languages: resolvedLangs,
            dpi: resolvedDpi,
            skipPagesWithEmbeddedText: skipPagesWithEmbeddedText,
          )
          .listen(
            (FfiOcrStreamEvent event) {
              if (_disposed) {
                return;
              }
              switch (event) {
                case FfiOcrStreamEvent_Started(:final int totalPages, :final String engineId):
                  state = state.copyWith(
                    activeOcrTotal: totalPages,
                    activeOcrEngineId: engineId,
                  );
                case FfiOcrStreamEvent_PageCompleted(:final int completed, :final int totalPages):
                  state = state.copyWith(
                    activeOcrCompleted: completed,
                    activeOcrTotal: totalPages,
                  );
                case FfiOcrStreamEvent_Paused():
                  state = state.copyWith(
                    statusMessage: 'OCR paused (${state.activeOcrCompleted}/${state.activeOcrTotal})...',
                  );
                case FfiOcrStreamEvent_Resumed():
                  state = state.copyWith(
                    statusMessage: 'Resumed OCR for "${doc.title}"...',
                  );
                case FfiOcrStreamEvent_Finished(:final FfiOcrDocumentSummary summary):
                  terminalSummary = summary;
              }
            },
            onError: (Object err) {
              _ocrSub = null;
              streamErr = err;
              if (!done.isCompleted) {
                done.complete();
              }
            },
            onDone: () {
              _ocrSub = null;
              if (!done.isCompleted) {
                done.complete();
              }
            },
          );

      await done.future;
      if (_disposed) {
        return;
      }
      if (streamErr != null) {
        state = state.copyWith(
          isBusy: false,
          clearActiveOcrJob: true,
          errorMessage: 'OCR failed: $streamErr',
        );
        return;
      }

      final FfiLibraryWorkspaceOverview overview = await ffi.getLibraryWorkspace(
        workspaceDir: wsDir,
        tagFilter: state.selectedTagFilter,
      );
      final FfiOcrDocumentSummary? s = terminalSummary;
      final String msg = s == null
          ? 'Finished OCR pass for "${doc.title}".'
          : (s.cancelled
              ? 'OCR cancelled cleanly after ${s.processedPages} OCR page(s); ${s.indexedPageCount} total indexed pages stored.'
              : 'OCR completed for "${doc.title}": ${s.processedPages} OCR’d, ${s.skippedPages} preserved, ${s.totalChars} chars indexed (${s.indexedPageCount} total indexed pages).');
      state = state.copyWith(
        workspaceDirPath: wsDir,
        modelsDirPath: modelsDir,
        documents: overview.documents,
        availableTags: overview.availableTags,
        indexedPageCount: overview.indexedPageCount,
        isBusy: false,
        clearActiveOcrJob: true,
        statusMessage: msg,
      );
    } catch (err) {
      if (!_disposed) {
        state = state.copyWith(
          isBusy: false,
          clearActiveOcrJob: true,
          errorMessage: 'OCR failed: $err',
        );
      }
    }
  }

  /// Requests cooperative cancellation of the currently running streaming OCR job.
  Future<void> cancelActiveOcr() async {
    final String? jobId = state.activeOcrJobId;
    if (jobId == null || jobId.isEmpty) {
      return;
    }
    try {
      await ref.read(docIntelFfiProvider).cancelJob(jobId);
    } catch (_) {
      // Cooperative cancel best-effort if job just terminated.
    }
  }

  /// Queues and runs multi-document offline Batch OCR via `BoundedJobScheduler` (`v1.1-2.2.1`).
  Future<void> enqueueBatchOcr(
    List<FfiLibraryDocument> docs, {
    int? dpi,
    List<String>? languages,
    bool skipPagesWithEmbeddedText = true,
  }) async {
    if (state.activeOcrJobId != null || state.isBatchOcrRunning) {
      return;
    }
    final Map<String, FfiLibraryDocument> uniqueById =
        <String, FfiLibraryDocument>{};
    for (final FfiLibraryDocument doc in docs) {
      uniqueById.putIfAbsent(doc.id, () => doc);
    }
    final List<FfiLibraryDocument> targetDocs = uniqueById.values.toList();
    if (targetDocs.isEmpty) {
      return;
    }

    final AppSettingsState appSettings = ref.read(appSettingsProvider);
    final int resolvedDpi = dpi ?? appSettings.defaultOcrDpi;
    final List<String> resolvedLangs =
        languages ?? appSettings.defaultOcrLanguages;
    final String jobId =
        'batch_ocr_${DateTime.now().microsecondsSinceEpoch}';

    final List<BatchOcrQueueItem> initialQueue = targetDocs
        .map(
          (FfiLibraryDocument d) => BatchOcrQueueItem(
            docId: d.id,
            docTitle: d.title,
            pageCount: d.pageCount,
            status: BatchOcrItemStatus.queued,
          ),
        )
        .toList();

    state = state.copyWith(
      isBusy: true,
      isBatchOcrRunning: true,
      batchOcrJobId: jobId,
      batchOcrQueue: initialQueue,
      batchOcrCompletedDocs: 0,
      batchOcrEngineId: null,
      clearMessages: true,
    );

    try {
      final String wsDir = await _ensureWorkspaceDir();
      final String modelsDir = await _ensureModelsDir();
      final DocIntelFfiService ffi = ref.read(docIntelFfiProvider);

      final FfiOcrEngineStatus status =
          await ffi.getOcrEngineStatus(modelsDir: modelsDir);
      state = state.copyWith(
        workspaceDirPath: wsDir,
        modelsDirPath: modelsDir,
        ocrEngineStatus: status,
      );
      if (!status.ready) {
        state = state.copyWith(
          isBusy: false,
          clearBatchOcr: true,
          errorMessage: status.diagnosticMessage ??
              'No verified OCR model bundle installed. Import an OCR bundle in Models or install Tesseract.',
        );
        return;
      }

      final Completer<void> done = Completer<void>();
      FfiBatchOcrSummary? terminalSummary;
      Object? streamErr;

      await _batchOcrSub?.cancel();
      _batchOcrSub = ffi
          .streamBatchOcrLibraryDocuments(
            jobId: jobId,
            workspaceDir: wsDir,
            modelsDir: modelsDir,
            docIds: targetDocs.map((FfiLibraryDocument d) => d.id).toList(),
            languages: resolvedLangs,
            dpi: resolvedDpi,
            skipPagesWithEmbeddedText: skipPagesWithEmbeddedText,
          )
          .listen(
            (FfiBatchOcrStreamEvent event) {
              if (_disposed) {
                return;
              }
              switch (event) {
                case FfiBatchOcrStreamEvent_Started(
                    :final String engineId,
                  ):
                  state = state.copyWith(
                    batchOcrEngineId: engineId,
                    batchOcrQueue: state.batchOcrQueue
                        .map(
                          (BatchOcrQueueItem item) =>
                              item.status == BatchOcrItemStatus.queued
                                  ? item.copyWith(
                                      status: BatchOcrItemStatus.running,
                                    )
                                  : item,
                        )
                        .toList(),
                  );
                case FfiBatchOcrStreamEvent_DocCompleted(
                    :final int completed,
                    :final String docId,
                    :final bool succeeded,
                    :final int processedPages,
                    :final int skippedPages,
                    :final int failedPages,
                    :final int indexedPageCount,
                    :final String? errorMessage,
                  ):
                  final List<BatchOcrQueueItem> updated = state.batchOcrQueue
                      .map((BatchOcrQueueItem item) {
                    if (item.docId != docId) {
                      return item;
                    }
                    return item.copyWith(
                      status: succeeded
                          ? BatchOcrItemStatus.completed
                          : BatchOcrItemStatus.failed,
                      processedPages: processedPages,
                      skippedPages: skippedPages,
                      failedPages: failedPages,
                      errorMessage: errorMessage,
                    );
                  }).toList();
                  state = state.copyWith(
                    batchOcrCompletedDocs: completed,
                    batchOcrQueue: updated,
                    indexedPageCount: indexedPageCount,
                  );
                case FfiBatchOcrStreamEvent_Finished(:final summary):
                  terminalSummary = summary;
                  if (summary.cancelled) {
                    state = state.copyWith(
                      batchOcrQueue: state.batchOcrQueue
                          .map((BatchOcrQueueItem item) {
                        if (item.status == BatchOcrItemStatus.queued ||
                            item.status == BatchOcrItemStatus.running) {
                          return item.copyWith(
                            status: BatchOcrItemStatus.cancelled,
                          );
                        }
                        return item;
                      }).toList(),
                    );
                  }
              }
            },
            onError: (Object err) {
              _batchOcrSub = null;
              streamErr = err;
              if (!done.isCompleted) {
                done.complete();
              }
            },
            onDone: () {
              _batchOcrSub = null;
              if (!done.isCompleted) {
                done.complete();
              }
            },
          );

      await done.future;
      if (_disposed) {
        return;
      }
      if (streamErr != null) {
        state = state.copyWith(
          isBusy: false,
          isBatchOcrRunning: false,
          errorMessage: 'Batch OCR failed: $streamErr',
        );
        return;
      }

      final FfiLibraryWorkspaceOverview overview = await ffi.getLibraryWorkspace(
        workspaceDir: wsDir,
        tagFilter: state.selectedTagFilter,
      );
      List<FfiLibrarySearchHit> hits = state.searchHits;
      if (state.searchQuery.trim().isNotEmpty) {
        hits = await ffi.searchLibraryFts(
          workspaceDir: wsDir,
          query: state.searchQuery,
          tagFilter: state.selectedTagFilter,
        );
      }

      final FfiBatchOcrSummary? s = terminalSummary;
      final String msg = s == null
          ? 'Finished batch OCR across ${targetDocs.length} document(s).'
          : (s.cancelled
              ? 'Batch OCR cancelled after ${s.completedDocs}/${s.totalDocs} document(s); ${s.indexedPageCount} indexed pages stored.'
              : 'Batch OCR finished: ${s.succeededDocs}/${s.totalDocs} succeeded${s.failedDocs > 0 ? ', ${s.failedDocs} failed' : ''} (${s.indexedPageCount} indexed pages).');

      state = state.copyWith(
        workspaceDirPath: wsDir,
        modelsDirPath: modelsDir,
        documents: overview.documents,
        availableTags: overview.availableTags,
        indexedPageCount: overview.indexedPageCount,
        searchHits: hits,
        isBusy: false,
        isBatchOcrRunning: false,
        statusMessage: msg,
      );
    } catch (err) {
      if (!_disposed) {
        state = state.copyWith(
          isBusy: false,
          isBatchOcrRunning: false,
          errorMessage: 'Batch OCR failed: $err',
        );
      }
    }
  }

  /// Requests cooperative cancellation of the running Batch OCR Queue.
  Future<void> cancelBatchOcr() async {
    final String? jobId = state.batchOcrJobId;
    if (jobId == null || jobId.isEmpty || !state.isBatchOcrRunning) {
      return;
    }
    try {
      await ref.read(docIntelFfiProvider).cancelJob(jobId);
    } catch (_) {
      // Cooperative cancel best-effort if job just terminated.
    }
  }

  /// Dismisses the finished/cancelled Batch OCR Queue summary card.
  void clearBatchOcrQueue() {
    if (state.isBatchOcrRunning) {
      return;
    }
    state = state.copyWith(clearBatchOcr: true);
  }

  /// Exports [doc] as a searchable PDF with aligned hidden `3 Tr` OCR text layers atomically.
  Future<FfiSearchablePdfExportResult?> exportDocumentAsSearchablePdf(
    FfiLibraryDocument doc, {
    required String dstPath,
    int? dpi,
    List<String>? languages,
  }) async {
    state = state.copyWith(isBusy: true, clearMessages: true);
    try {
      final AppSettingsState appSettings = ref.read(appSettingsProvider);
      final int resolvedDpi = dpi ?? appSettings.defaultOcrDpi;
      final List<String> resolvedLangs =
          (languages != null && languages.isNotEmpty)
              ? languages
              : appSettings.defaultOcrLanguages;
      final String modelsDir = await _ensureModelsDir();
      final DocIntelFfiService ffi = ref.read(docIntelFfiProvider);
      final FfiSearchablePdfExportResult res = await ffi.exportSearchablePdf(
        srcPath: doc.absoluteBlobPath,
        dstPath: dstPath,
        modelsDir: modelsDir,
        languages: resolvedLangs,
        dpi: resolvedDpi,
      );
      if (!_disposed) {
        state = state.copyWith(
          modelsDirPath: modelsDir,
          isBusy: false,
          statusMessage:
              'Exported Searchable PDF (${res.ocrPagesApplied}/${res.pageCount} OCR pages, ${(res.outputBytes.toInt() / 1024).ceil()} KB).',
        );
      }
      return res;
    } catch (err) {
      if (!_disposed) {
        state = state.copyWith(
          isBusy: false,
          errorMessage: 'Searchable PDF export failed: $err',
        );
      }
      return null;
    }
  }

  /// Merges two or more local PDF documents sequentially into [dstPath] atomically (`v2-4.2.1`).
  Future<FfiPdfMergeResult?> mergePdfDocuments({
    required List<FfiLibraryDocument> docs,
    required String dstPath,
    bool importMerged = true,
  }) async {
    if (docs.length < 2) {
      return null;
    }
    state = state.copyWith(isBusy: true, clearMessages: true);
    try {
      final DocIntelFfiService ffi = ref.read(docIntelFfiProvider);
      final List<String> srcPaths =
          docs.map((FfiLibraryDocument d) => d.absoluteBlobPath).toList();
      final FfiPdfMergeResult merged = await ffi.mergePdfDocumentsFfi(
        srcPaths: srcPaths,
        dstPath: dstPath,
      );
      if (importMerged && !_disposed) {
        final String wsDir = await _ensureWorkspaceDir();
        final File mergedFile = File(dstPath);
        final String title =
            mergedFile.uri.pathSegments.isNotEmpty
                ? mergedFile.uri.pathSegments.last
                : 'merged_documents.pdf';
        await ffi.importLibraryDocument(
          workspaceDir: wsDir,
          srcPath: dstPath,
          title: title,
        );
        await refresh(quiet: true);
      }
      if (!_disposed) {
        state = state.copyWith(
          isBusy: false,
          statusMessage:
              'Merged ${merged.inputCount} PDFs (${merged.pageCount} pages, ${(merged.outputBytes.toInt() / 1024).ceil()} KB).',
        );
      }
      return merged;
    } catch (err) {
      if (!_disposed) {
        state = state.copyWith(
          isBusy: false,
          errorMessage: 'PDF merge failed: $err',
        );
      }
      return null;
    }
  }

  /// Splits [doc] into consecutive [pagesPerChunk]-page PDFs in [dstDir] (`v2-4.2.1`).
  Future<FfiPdfSplitResult?> splitPdfDocument({
    required FfiLibraryDocument doc,
    required String dstDir,
    required String fileStem,
    required int pagesPerChunk,
  }) async {
    state = state.copyWith(isBusy: true, clearMessages: true);
    try {
      final DocIntelFfiService ffi = ref.read(docIntelFfiProvider);
      final FfiPdfSplitResult split = await ffi.splitPdfDocumentFfi(
        srcPath: doc.absoluteBlobPath,
        dstDir: dstDir,
        fileStem: fileStem,
        pagesPerChunk: pagesPerChunk,
      );
      if (!_disposed) {
        state = state.copyWith(
          isBusy: false,
          statusMessage:
              'Split ${doc.title} into ${split.totalParts} PDF file(s).',
        );
      }
      return split;
    } catch (err) {
      if (!_disposed) {
        state = state.copyWith(
          isBusy: false,
          errorMessage: 'PDF split failed: $err',
        );
      }
      return null;
    }
  }
}

final NotifierProvider<LibraryController, LibraryState>
    libraryControllerProvider =
    NotifierProvider<LibraryController, LibraryState>(LibraryController.new);
