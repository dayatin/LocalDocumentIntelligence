import 'dart:io';

import 'package:flutter/foundation.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../core/ffi/docintel_ffi_service.dart';
import '../../core/platform/app_paths.dart';
import '../../core/platform/file_picker_service.dart';

/// Immutable UI state for local SQLite/FTS5 library management (`REQ-UX-001`, Stage 7.1).
@immutable
class LibraryState {
  const LibraryState({
    this.workspaceDirPath = '',
    this.documents = const <FfiLibraryDocument>[],
    this.availableTags = const <String>[],
    this.searchHits = const <FfiLibrarySearchHit>[],
    this.indexedPageCount = 0,
    this.selectedTagFilter,
    this.searchQuery = '',
    this.isLoading = false,
    this.isBusy = false,
    this.statusMessage,
    this.errorMessage,
  });

  final String workspaceDirPath;
  final List<FfiLibraryDocument> documents;
  final List<String> availableTags;
  final List<FfiLibrarySearchHit> searchHits;
  final int indexedPageCount;
  final String? selectedTagFilter;
  final String searchQuery;
  final bool isLoading;
  final bool isBusy;
  final String? statusMessage;
  final String? errorMessage;

  LibraryState copyWith({
    String? workspaceDirPath,
    List<FfiLibraryDocument>? documents,
    List<String>? availableTags,
    List<FfiLibrarySearchHit>? searchHits,
    int? indexedPageCount,
    String? selectedTagFilter,
    bool clearTagFilter = false,
    String? searchQuery,
    bool? isLoading,
    bool? isBusy,
    String? statusMessage,
    String? errorMessage,
    bool clearMessages = false,
  }) {
    return LibraryState(
      workspaceDirPath: workspaceDirPath ?? this.workspaceDirPath,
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
      statusMessage:
          clearMessages ? statusMessage : (statusMessage ?? this.statusMessage),
      errorMessage:
          clearMessages ? errorMessage : (errorMessage ?? this.errorMessage),
    );
  }
}

/// Optional test override pointing the library controller to a custom directory without `path_provider`.
final Provider<String?> libraryWorkspaceDirOverrideProvider =
    Provider<String?>((Ref ref) => null);

/// Coordinates local document workspace import, tagging, FTS5 search, and deletion via `docintel-ffi`.
class LibraryController extends Notifier<LibraryState> {
  @override
  LibraryState build() => const LibraryState();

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

  /// Loads or refreshes persisted documents, tags, and FTS5 index metrics from SQLite.
  Future<void> refresh({bool quiet = false}) async {
    if (!quiet) {
      state = state.copyWith(isLoading: true, clearMessages: true);
    }
    try {
      final String wsDir = await _ensureWorkspaceDir();
      final DocIntelFfiService ffi = ref.read(docIntelFfiProvider);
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
        isLoading: false,
      );
    } catch (err) {
      state = state.copyWith(
        isLoading: false,
        errorMessage: quiet ? null : 'Workspace load error: $err',
      );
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

  /// Imports a single document from `srcPath` with optional title and tags.
  Future<void> importFilePath(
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
    } catch (err) {
      state = state.copyWith(
        isBusy: false,
        errorMessage: 'Import failed: $err',
      );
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
        statusMessage: removed ? 'Deleted document from local workspace.' : null,
      );
    } catch (err) {
      state = state.copyWith(
        isBusy: false,
        errorMessage: 'Delete failed: $err',
      );
    }
  }
}

final NotifierProvider<LibraryController, LibraryState>
    libraryControllerProvider =
    NotifierProvider<LibraryController, LibraryState>(LibraryController.new);
