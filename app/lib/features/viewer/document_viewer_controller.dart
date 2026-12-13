import 'dart:ui' as ui;

import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../core/ffi/docintel_ffi_service.dart';
import 'rgba_image_decoder.dart';

/// Decoded RGBA tile texture positioned within the active PDF page grid.
class DecodedPdfTile {
  const DecodedPdfTile({
    required this.col,
    required this.row,
    required this.x,
    required this.y,
    required this.width,
    required this.height,
    required this.cacheHit,
    required this.image,
  });

  final int col;
  final int row;
  final int x;
  final int y;
  final int width;
  final int height;
  final bool cacheHit;
  final ui.Image image;
}

/// Abstract backend interface decouples [DocumentViewerController] for FFI and unit testing.
abstract class PdfViewerBackend {
  Future<FfiOpenedPdfDocument> openDocument(String path);
  Future<bool> closeDocument(String docId);
  Future<FfiRenderedPdfBitmap> renderPreview({
    required String docId,
    required int pageIndex,
    required int dpi,
    int? maxWidthPx,
    int? maxHeightPx,
  });
  Future<FfiViewportTileBatch> renderViewportTiles({
    required String docId,
    required int pageIndex,
    required int dpi,
    int tileSizePx = 512,
  });
}

/// Production FFI backend wired to [DocIntelFfiService] + PDFium.
class FfiPdfViewerBackend implements PdfViewerBackend {
  FfiPdfViewerBackend(this._ffi);

  final DocIntelFfiService _ffi;

  @override
  Future<FfiOpenedPdfDocument> openDocument(String path) =>
      _ffi.openPdfDocument(path: path);

  @override
  Future<bool> closeDocument(String docId) => _ffi.closePdfDocument(docId);

  @override
  Future<FfiRenderedPdfBitmap> renderPreview({
    required String docId,
    required int pageIndex,
    required int dpi,
    int? maxWidthPx,
    int? maxHeightPx,
  }) =>
      _ffi.renderPdfPagePreview(
        docId: docId,
        pageIndex: pageIndex,
        dpi: dpi,
        maxWidthPx: maxWidthPx,
        maxHeightPx: maxHeightPx,
      );

  @override
  Future<FfiViewportTileBatch> renderViewportTiles({
    required String docId,
    required int pageIndex,
    required int dpi,
    int tileSizePx = 512,
  }) =>
      _ffi.renderPdfViewportTiles(
        docId: docId,
        pageIndex: pageIndex,
        dpi: dpi,
        tileSizePx: tileSizePx,
      );
}

final Provider<PdfViewerBackend> pdfViewerBackendProvider =
    Provider<PdfViewerBackend>(
  (Ref ref) => FfiPdfViewerBackend(ref.watch(docIntelFfiProvider)),
);

/// Immutable UI state for [DocumentViewerScreen].
class DocumentViewerState {
  const DocumentViewerState({
    this.filePath,
    this.displayName = 'Document Viewer',
    this.isLoading = false,
    this.isRenderingPage = false,
    this.errorMessage,
    this.document,
    this.currentPageIndex = 0,
    this.zoom = 1.0,
    this.showThumbnails = true,
    this.showOutline = false,
    this.previewImage,
    this.renderedTiles = const <DecodedPdfTile>[],
    this.activeGrid,
    this.thumbnails = const <int, ui.Image>{},
  });

  final String? filePath;
  final String displayName;
  final bool isLoading;
  final bool isRenderingPage;
  final String? errorMessage;
  final FfiOpenedPdfDocument? document;
  final int currentPageIndex;
  final double zoom;
  final bool showThumbnails;
  final bool showOutline;
  final ui.Image? previewImage;
  final List<DecodedPdfTile> renderedTiles;
  final FfiPdfGridInfo? activeGrid;
  final Map<int, ui.Image> thumbnails;

  int get pageCount => document?.pageCount ?? 0;

  FfiPdfPageSizePt get currentPageSizePt {
    final List<FfiPdfPageSizePt>? sizes = document?.pageSizesPt;
    if (sizes == null ||
        sizes.isEmpty ||
        currentPageIndex < 0 ||
        currentPageIndex >= sizes.length) {
      return const FfiPdfPageSizePt(widthPt: 595.0, heightPt: 842.0);
    }
    return sizes[currentPageIndex];
  }

  DocumentViewerState copyWith({
    String? filePath,
    String? displayName,
    bool? isLoading,
    bool? isRenderingPage,
    String? errorMessage,
    bool clearError = false,
    FfiOpenedPdfDocument? document,
    bool clearDocument = false,
    int? currentPageIndex,
    double? zoom,
    bool? showThumbnails,
    bool? showOutline,
    ui.Image? previewImage,
    bool clearPreview = false,
    List<DecodedPdfTile>? renderedTiles,
    FfiPdfGridInfo? activeGrid,
    bool clearGrid = false,
    Map<int, ui.Image>? thumbnails,
  }) {
    return DocumentViewerState(
      filePath: filePath ?? this.filePath,
      displayName: displayName ?? this.displayName,
      isLoading: isLoading ?? this.isLoading,
      isRenderingPage: isRenderingPage ?? this.isRenderingPage,
      errorMessage: clearError ? null : (errorMessage ?? this.errorMessage),
      document: clearDocument ? null : (document ?? this.document),
      currentPageIndex: currentPageIndex ?? this.currentPageIndex,
      zoom: zoom ?? this.zoom,
      showThumbnails: showThumbnails ?? this.showThumbnails,
      showOutline: showOutline ?? this.showOutline,
      previewImage: clearPreview ? null : (previewImage ?? this.previewImage),
      renderedTiles: renderedTiles ?? this.renderedTiles,
      activeGrid: clearGrid ? null : (activeGrid ?? this.activeGrid),
      thumbnails: thumbnails ?? this.thumbnails,
    );
  }
}

/// Manages open PDF session, progressive viewport rendering, zoom, thumbnails, and outlines.
class DocumentViewerController extends Notifier<DocumentViewerState> {
  static const double minZoom = 0.5;
  static const double maxZoom = 4.0;

  int _renderEpoch = 0;
  late PdfViewerBackend _backend;
  late RgbaImageDecoder _decodeImage;
  String? _openDocId;
  final Set<ui.Image> _liveImages = <ui.Image>{};

  @override
  DocumentViewerState build() {
    final PdfViewerBackend backend = ref.watch(pdfViewerBackendProvider);
    final RgbaImageDecoder decoder = ref.watch(rgbaImageDecoderProvider);
    _backend = backend;
    _decodeImage = decoder;
    ref.onDispose(() => _disposeAllOwned(backend));
    return const DocumentViewerState();
  }

  T _trackImage<T extends ui.Image>(T image) {
    _liveImages.add(image);
    return image;
  }

  void _releaseImage(ui.Image? image) {
    if (image == null) {
      return;
    }
    _liveImages.remove(image);
    image.dispose();
  }

  void _disposePageImages({
    ui.Image? preview,
    List<DecodedPdfTile>? tiles,
  }) {
    _releaseImage(preview);
    if (tiles != null) {
      for (final DecodedPdfTile tile in tiles) {
        _releaseImage(tile.image);
      }
    }
  }

  void _disposeAllOwned(PdfViewerBackend backend) {
    _renderEpoch += 1;
    for (final ui.Image img in _liveImages) {
      img.dispose();
    }
    _liveImages.clear();
    final String? docId = _openDocId;
    _openDocId = null;
    if (docId != null) {
      backend.closeDocument(docId);
    }
  }

  Future<void> openDocument({
    required String path,
    required String displayName,
  }) async {
    final int epoch = ++_renderEpoch;
    final String? previousDocId = _openDocId;
    _openDocId = null;
    for (final ui.Image img in _liveImages) {
      img.dispose();
    }
    _liveImages.clear();

    state = DocumentViewerState(
      filePath: path,
      displayName: displayName,
      isLoading: true,
      showThumbnails: state.showThumbnails,
      showOutline: state.showOutline,
    );

    if (previousDocId != null) {
      await _backend.closeDocument(previousDocId);
    }

    try {
      final FfiOpenedPdfDocument opened = await _backend.openDocument(path);
      if (epoch != _renderEpoch) {
        await _backend.closeDocument(opened.docId);
        return;
      }
      _openDocId = opened.docId;
      state = state.copyWith(
        isLoading: false,
        document: opened,
        currentPageIndex: 0,
        zoom: 1.0,
        clearError: true,
        showOutline: opened.bookmarks.isNotEmpty,
      );
      await _renderActivePage(epoch);
    } catch (err) {
      if (epoch != _renderEpoch) {
        return;
      }
      state = state.copyWith(
        isLoading: false,
        errorMessage: 'Unable to open PDF safely: $err',
      );
    }
  }

  Future<void> goToPage(int pageIndex) async {
    final FfiOpenedPdfDocument? doc = state.document;
    if (doc == null || pageIndex < 0 || pageIndex >= doc.pageCount) {
      return;
    }
    if (pageIndex == state.currentPageIndex && state.previewImage != null) {
      return;
    }
    final int epoch = ++_renderEpoch;
    state = state.copyWith(
      currentPageIndex: pageIndex,
      isRenderingPage: true,
      clearError: true,
    );
    await _renderActivePage(epoch);
  }

  Future<void> nextPage() => goToPage(state.currentPageIndex + 1);

  Future<void> previousPage() => goToPage(state.currentPageIndex - 1);

  Future<void> setZoom(double nextZoom) async {
    final double clamped = nextZoom.clamp(minZoom, maxZoom);
    final bool crossedHighResThreshold =
        (state.zoom < 1.75 && clamped >= 1.75) ||
            (state.zoom >= 1.75 && clamped < 1.75);
    state = state.copyWith(zoom: clamped);
    if (crossedHighResThreshold && state.document != null) {
      final int epoch = ++_renderEpoch;
      await _renderActivePage(epoch);
    }
  }

  Future<void> zoomIn() => setZoom(state.zoom + 0.25);

  Future<void> zoomOut() => setZoom(state.zoom - 0.25);

  Future<void> resetZoom() => setZoom(1.0);

  void toggleThumbnails() {
    state = state.copyWith(showThumbnails: !state.showThumbnails);
  }

  void toggleOutline() {
    state = state.copyWith(showOutline: !state.showOutline);
  }

  Future<void> ensureThumbnail(int pageIndex) async {
    final FfiOpenedPdfDocument? doc = state.document;
    if (doc == null ||
        pageIndex < 0 ||
        pageIndex >= doc.pageCount ||
        state.thumbnails.containsKey(pageIndex)) {
      return;
    }
    try {
      final FfiRenderedPdfBitmap thumbBmp = await _backend.renderPreview(
        docId: doc.docId,
        pageIndex: pageIndex,
        dpi: 72,
        maxWidthPx: 144,
        maxHeightPx: 200,
      );
      if (state.document?.docId != doc.docId) {
        return;
      }
      final ui.Image image = _trackImage(
        await _decodeImage(
          thumbBmp.rgbaBytes,
          thumbBmp.width,
          thumbBmp.height,
        ),
      );
      if (state.document?.docId != doc.docId ||
          state.thumbnails.containsKey(pageIndex)) {
        _releaseImage(image);
        return;
      }
      state = state.copyWith(
        thumbnails: <int, ui.Image>{
          ...state.thumbnails,
          pageIndex: image,
        },
      );
    } catch (_) {
      // Non-fatal thumbnail decode failure leaves numbered placeholder intact.
    }
  }

  Future<void> _renderActivePage(int epoch) async {
    final FfiOpenedPdfDocument? doc = state.document;
    if (doc == null) {
      return;
    }
    final int pageIndex = state.currentPageIndex;
    state = state.copyWith(isRenderingPage: true);

    try {
      // Stage 1: Fast 72 DPI preview paint
      final FfiRenderedPdfBitmap previewBmp = await _backend.renderPreview(
        docId: doc.docId,
        pageIndex: pageIndex,
        dpi: 72,
        maxWidthPx: 1200,
      );
      if (epoch != _renderEpoch) {
        return;
      }
      final ui.Image previewImg = _trackImage(
        await _decodeImage(
          previewBmp.rgbaBytes,
          previewBmp.width,
          previewBmp.height,
        ),
      );
      if (epoch != _renderEpoch) {
        _releaseImage(previewImg);
        return;
      }
      final ui.Image? oldPreview = state.previewImage;
      final List<DecodedPdfTile> oldTiles = state.renderedTiles;
      state = state.copyWith(
        previewImage: previewImg,
        renderedTiles: const <DecodedPdfTile>[],
        clearGrid: true,
      );
      _disposePageImages(preview: oldPreview, tiles: oldTiles);

      // Stage 2: Sharp tiled layer (150 DPI default, 300 DPI when zoomed in >= 1.75x)
      final int targetDpi = state.zoom >= 1.75 ? 300 : 150;
      final FfiViewportTileBatch batch = await _backend.renderViewportTiles(
        docId: doc.docId,
        pageIndex: pageIndex,
        dpi: targetDpi,
        tileSizePx: 512,
      );
      if (epoch != _renderEpoch) {
        return;
      }
      final List<DecodedPdfTile> decodedTiles = <DecodedPdfTile>[];
      for (final FfiRenderedPdfTile tile in batch.tiles) {
        final ui.Image tileImg = _trackImage(
          await _decodeImage(
            tile.rgbaBytes,
            tile.width,
            tile.height,
          ),
        );
        if (epoch != _renderEpoch) {
          _releaseImage(tileImg);
          for (final DecodedPdfTile built in decodedTiles) {
            _releaseImage(built.image);
          }
          return;
        }
        decodedTiles.add(
          DecodedPdfTile(
            col: tile.col,
            row: tile.row,
            x: tile.x,
            y: tile.y,
            width: tile.width,
            height: tile.height,
            cacheHit: tile.cacheHit,
            image: tileImg,
          ),
        );
      }

      final List<DecodedPdfTile> prevTiles = state.renderedTiles;
      state = state.copyWith(
        isRenderingPage: false,
        activeGrid: batch.grid,
        renderedTiles: decodedTiles,
      );
      _disposePageImages(tiles: prevTiles);
    } catch (err) {
      if (epoch != _renderEpoch) {
        return;
      }
      state = state.copyWith(
        isRenderingPage: false,
        errorMessage: 'Page rendering failed: $err',
      );
    }
  }
}

final NotifierProvider<DocumentViewerController, DocumentViewerState>
    documentViewerProvider =
    NotifierProvider<DocumentViewerController, DocumentViewerState>(
  DocumentViewerController.new,
);
