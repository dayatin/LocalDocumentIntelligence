import 'dart:ui' as ui;

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';

import '../../core/ffi/docintel_ffi_service.dart';
import '../../core/layout/breakpoints.dart';
import '../../core/theme/app_tokens.dart';
import 'document_viewer_controller.dart';

/// Adaptive interactive PDF viewer screen with progressive tile rendering, zoom/pan,
/// lazy page thumbnails, outline/bookmark drawer, and desktop keyboard navigation.
class DocumentViewerScreen extends ConsumerStatefulWidget {
  const DocumentViewerScreen({
    required this.filePath,
    required this.displayName,
    super.key,
  });

  final String filePath;
  final String displayName;

  @override
  ConsumerState<DocumentViewerScreen> createState() =>
      _DocumentViewerScreenState();
}

class _DocumentViewerScreenState extends ConsumerState<DocumentViewerScreen> {
  final TransformationController _transformController =
      TransformationController();
  final FocusNode _viewerFocusNode = FocusNode(debugLabel: 'DocumentViewer');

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
          );
    });
  }

  @override
  void didUpdateWidget(covariant DocumentViewerScreen oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.filePath != widget.filePath) {
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (!mounted) {
          return;
        }
        ref.read(documentViewerProvider.notifier).openDocument(
              path: widget.filePath,
              displayName: widget.displayName,
            );
      });
    }
  }

  @override
  void dispose() {
    _transformController.dispose();
    _viewerFocusNode.dispose();
    super.dispose();
  }

  void _applyZoom(double zoom) {
    final double clamped = zoom.clamp(
      DocumentViewerController.minZoom,
      DocumentViewerController.maxZoom,
    );
    _transformController.value = Matrix4.diagonal3Values(clamped, clamped, 1.0);
    ref.read(documentViewerProvider.notifier).setZoom(clamped);
  }

  void _stepZoom(double delta) {
    _applyZoom(ref.read(documentViewerProvider).zoom + delta);
  }

  @override
  Widget build(BuildContext context) {
    final DocumentViewerState viewState = ref.watch(documentViewerProvider);
    final DocumentViewerController controller =
        ref.read(documentViewerProvider.notifier);
    final WindowSizeClass sizeClass = AdaptiveLayout.of(context);
    final ColorScheme colors = Theme.of(context).colorScheme;
    final TextTheme text = Theme.of(context).textTheme;
    final bool isCompact = sizeClass == WindowSizeClass.compact;

    final Map<ShortcutActivator, VoidCallback> shortcuts =
        <ShortcutActivator, VoidCallback>{
      const SingleActivator(LogicalKeyboardKey.arrowLeft): controller.previousPage,
      const SingleActivator(LogicalKeyboardKey.pageUp): controller.previousPage,
      const SingleActivator(LogicalKeyboardKey.arrowRight): controller.nextPage,
      const SingleActivator(LogicalKeyboardKey.pageDown): controller.nextPage,
      const SingleActivator(LogicalKeyboardKey.equal, control: true): () =>
          _stepZoom(0.25),
      const SingleActivator(LogicalKeyboardKey.minus, control: true): () =>
          _stepZoom(-0.25),
      const SingleActivator(LogicalKeyboardKey.digit0, control: true): () =>
          _applyZoom(1.0),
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
                  horizontal: AppTokens.spaceMd,
                  vertical: AppTokens.spaceSm,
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

                    final Widget controlsScroller = SingleChildScrollView(
                      scrollDirection: Axis.horizontal,
                      child: Row(
                        mainAxisSize: MainAxisSize.min,
                        children: <Widget>[
                          IconButton(
                            key: const Key('viewer-prev-page-button'),
                            tooltip: 'Previous page',
                            onPressed: viewState.currentPageIndex > 0
                                ? controller.previousPage
                                : null,
                            icon: const Icon(Icons.chevron_left),
                          ),
                          Text(
                            viewState.pageCount > 0
                                ? 'Page ${viewState.currentPageIndex + 1} / ${viewState.pageCount}'
                                : 'Page —',
                            key: const Key('viewer-page-indicator'),
                            style: text.labelLarge,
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
                          const SizedBox(width: AppTokens.spaceSm),
                          IconButton(
                            key: const Key('viewer-zoom-out-button'),
                            tooltip: 'Zoom out',
                            onPressed:
                                viewState.zoom > DocumentViewerController.minZoom
                                    ? () => _stepZoom(-0.25)
                                    : null,
                            icon: const Icon(Icons.zoom_out),
                          ),
                          ActionChip(
                            key: const Key('viewer-zoom-reset-button'),
                            label: Text('${(viewState.zoom * 100).round()}%'),
                            onPressed: () => _applyZoom(1.0),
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
                          const SizedBox(width: AppTokens.spaceXs),
                          IconButton(
                            key: const Key('viewer-toggle-thumbnails-button'),
                            tooltip: 'Toggle thumbnails',
                            isSelected: viewState.showThumbnails,
                            onPressed: controller.toggleThumbnails,
                            icon: const Icon(Icons.view_sidebar_outlined),
                          ),
                          IconButton(
                            key: const Key('viewer-toggle-outline-button'),
                            tooltip: 'Toggle outline & metadata',
                            isSelected: viewState.showOutline,
                            onPressed: controller.toggleOutline,
                            icon: const Icon(Icons.account_tree_outlined),
                          ),
                        ],
                      ),
                    );

                    if (isCompact) {
                      return Column(
                        crossAxisAlignment: CrossAxisAlignment.stretch,
                        children: <Widget>[
                          backAndTitle,
                          Align(
                            alignment: Alignment.centerLeft,
                            child: controlsScroller,
                          ),
                        ],
                      );
                    }

                    return Row(
                      children: <Widget>[
                        Expanded(flex: 2, child: backAndTitle),
                        const SizedBox(width: AppTokens.spaceSm),
                        Flexible(
                          flex: 3,
                          child: Align(
                            alignment: Alignment.centerRight,
                            child: controlsScroller,
                          ),
                        ),
                      ],
                    );
                  },
                ),
              ),
            ),
            const Divider(height: 1),
            if (viewState.isLoading || viewState.isRenderingPage)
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
                            color: colors.surfaceContainerLowest,
                            child: _PageViewportCanvas(
                              viewState: viewState,
                              transformController: _transformController,
                              onInteractionZoom: (double z) =>
                                  controller.setZoom(z),
                            ),
                          ),
                        ),
                        if (viewState.showOutline) ...<Widget>[
                          const VerticalDivider(width: 1),
                          SizedBox(
                            width: isCompact ? 180 : 260,
                            child: _OutlineAndMetadataPanel(
                              viewState: viewState,
                              onSelectBookmark: (int pageIdx) =>
                                  controller.goToPage(pageIdx),
                            ),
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

class _PageViewportCanvas extends StatelessWidget {
  const _PageViewportCanvas({
    required this.viewState,
    required this.transformController,
    required this.onInteractionZoom,
  });

  final DocumentViewerState viewState;
  final TransformationController transformController;
  final ValueChanged<double> onInteractionZoom;

  @override
  Widget build(BuildContext context) {
    final FfiPdfPageSizePt sizePt = viewState.currentPageSizePt;
    final double aspect =
        sizePt.heightPt > 0 ? sizePt.widthPt / sizePt.heightPt : 595.0 / 842.0;

    return LayoutBuilder(
      builder: (BuildContext context, BoxConstraints constraints) {
        final double maxW =
            (constraints.maxWidth - 32).clamp(180.0, double.infinity);
        final double maxH =
            (constraints.maxHeight - 32).clamp(240.0, double.infinity);
        double pageW = maxW;
        double pageH = pageW / aspect;
        if (pageH > maxH) {
          pageH = maxH;
          pageW = pageH * aspect;
        }

        final FfiPdfGridInfo? grid = viewState.activeGrid;
        final List<DecodedPdfTile> tiles = viewState.renderedTiles;

        return InteractiveViewer(
          key: const Key('viewer-interactive-canvas'),
          transformationController: transformController,
          minScale: DocumentViewerController.minZoom,
          maxScale: DocumentViewerController.maxZoom,
          onInteractionEnd: (_) {
            onInteractionZoom(transformController.value.getMaxScaleOnAxis());
          },
          child: Center(
            child: Padding(
              padding: const EdgeInsets.all(AppTokens.spaceMd),
              child: Container(
                width: pageW,
                height: pageH,
                decoration: BoxDecoration(
                  color: Colors.white,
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
                  ],
                ),
              ),
            ),
          ),
        );
      },
    );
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
  });

  final DocumentViewerState viewState;
  final ValueChanged<int> onSelectBookmark;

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
          if (doc?.metadata != null) ...<Widget>[
            const Divider(height: 1),
            Padding(
              padding: const EdgeInsets.all(AppTokens.spaceMd),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: <Widget>[
                  if (doc!.metadata.author != null &&
                      doc.metadata.author!.isNotEmpty)
                    Text(
                      'Author: ${doc.metadata.author}',
                      style: text.labelSmall,
                      overflow: TextOverflow.ellipsis,
                    ),
                  Text(
                    'Pages: ${doc.pageCount}',
                    style: text.labelSmall,
                  ),
                ],
              ),
            ),
          ],
        ],
      ),
    );
  }
}
