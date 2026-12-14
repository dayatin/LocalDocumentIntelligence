import 'dart:ui' as ui;

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../theme/app_tokens.dart';

/// Supported interactive before/after comparison modes (`REQ-UX-003`).
enum ComparisonViewMode {
  split,
  sideBySide,
  overlay,
}

/// Interactive synchronized pan/zoom comparison viewport supporting draggable Split-Slider,
/// locked Side-by-Side, and Overlay opacity inspection across desktop & mobile (`REQ-UX-003`, `7.3.1`).
class SynchronizedComparisonView extends StatefulWidget {
  const SynchronizedComparisonView({
    required this.beforeImage,
    required this.afterImage,
    required this.mode,
    required this.splitPosition,
    required this.onSplitChanged,
    this.beforeLabel = 'Before',
    this.afterLabel = 'After',
    this.overlayOpacity = 0.55,
    this.onOverlayOpacityChanged,
    this.syncZoomEnabled = true,
    this.onSyncZoomChanged,
    this.minScale = 1.0,
    this.maxScale = 4.0,
    super.key,
  });

  final ui.Image beforeImage;
  final ui.Image afterImage;
  final ComparisonViewMode mode;
  final double splitPosition;
  final ValueChanged<double> onSplitChanged;
  final String beforeLabel;
  final String afterLabel;
  final double overlayOpacity;
  final ValueChanged<double>? onOverlayOpacityChanged;
  final bool syncZoomEnabled;
  final ValueChanged<bool>? onSyncZoomChanged;
  final double minScale;
  final double maxScale;

  @override
  State<SynchronizedComparisonView> createState() =>
      _SynchronizedComparisonViewState();
}

class _SynchronizedComparisonViewState extends State<SynchronizedComparisonView> {
  final TransformationController _primaryCtrl = TransformationController();
  final TransformationController _secondaryCtrl = TransformationController();
  double _currentScale = 1.0;

  @override
  void initState() {
    super.initState();
    _primaryCtrl.addListener(_onPrimaryTransformChanged);
  }

  @override
  void didUpdateWidget(covariant SynchronizedComparisonView oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (!oldWidget.syncZoomEnabled && widget.syncZoomEnabled) {
      _secondaryCtrl.value = _primaryCtrl.value.clone();
    }
  }

  @override
  void dispose() {
    _primaryCtrl.removeListener(_onPrimaryTransformChanged);
    _primaryCtrl.dispose();
    _secondaryCtrl.dispose();
    super.dispose();
  }

  void _onPrimaryTransformChanged() {
    final double scale = _primaryCtrl.value.getMaxScaleOnAxis();
    if (widget.syncZoomEnabled) {
      _secondaryCtrl.value = _primaryCtrl.value.clone();
    }
    if ((scale - _currentScale).abs() > 0.01 && mounted) {
      setState(() => _currentScale = scale);
    }
  }

  void _applyScale(double targetScale) {
    final double clamped = targetScale.clamp(widget.minScale, widget.maxScale);
    if ((clamped - 1.0).abs() < 0.001) {
      _primaryCtrl.value = Matrix4.identity();
    } else {
      final ui.Offset translation = ui.Offset(
        _primaryCtrl.value.storage[12],
        _primaryCtrl.value.storage[13],
      );
      _primaryCtrl.value = Matrix4.identity()
        ..translateByDouble(translation.dx, translation.dy, 0.0, 1.0)
        ..scaleByDouble(clamped, clamped, 1.0, 1.0);
    }
    if (widget.syncZoomEnabled) {
      _secondaryCtrl.value = _primaryCtrl.value.clone();
    }
    setState(() => _currentScale = clamped);
  }

  void _stepZoom(double delta) => _applyScale(_currentScale + delta);

  @override
  Widget build(BuildContext context) {
    final TextTheme text = Theme.of(context).textTheme;
    final ColorScheme colors = Theme.of(context).colorScheme;
    final double aspect =
        widget.beforeImage.width > 0 && widget.beforeImage.height > 0
            ? (widget.beforeImage.width / widget.beforeImage.height).clamp(0.5, 2.2)
            : 1.33;

    final TransformationController rightController =
        widget.syncZoomEnabled ? _primaryCtrl : _secondaryCtrl;

    return CallbackShortcuts(
      bindings: <ShortcutActivator, VoidCallback>{
        const SingleActivator(LogicalKeyboardKey.equal, control: true): () =>
            _stepZoom(0.5),
        const SingleActivator(LogicalKeyboardKey.equal, meta: true): () =>
            _stepZoom(0.5),
        const SingleActivator(LogicalKeyboardKey.minus, control: true): () =>
            _stepZoom(-0.5),
        const SingleActivator(LogicalKeyboardKey.minus, meta: true): () =>
            _stepZoom(-0.5),
        const SingleActivator(LogicalKeyboardKey.digit0, control: true): () =>
            _applyScale(1.0),
        const SingleActivator(LogicalKeyboardKey.digit0, meta: true): () =>
            _applyScale(1.0),
      },
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: <Widget>[
          Wrap(
            spacing: AppTokens.spaceXs,
            runSpacing: AppTokens.spaceXs,
            crossAxisAlignment: WrapCrossAlignment.center,
            alignment: WrapAlignment.spaceBetween,
            children: <Widget>[
              Wrap(
                spacing: AppTokens.spaceXs,
                crossAxisAlignment: WrapCrossAlignment.center,
                children: <Widget>[
                  IconButton(
                    key: const Key('comparison-zoom-out-btn'),
                    tooltip: 'Zoom out',
                    onPressed: _currentScale > widget.minScale + 0.01
                        ? () => _stepZoom(-0.5)
                        : null,
                    icon: const Icon(Icons.zoom_out),
                  ),
                  ActionChip(
                    key: const Key('comparison-zoom-reset-btn'),
                    label: Text('${(_currentScale * 100).round()}%'),
                    onPressed: () => _applyScale(1.0),
                  ),
                  IconButton(
                    key: const Key('comparison-zoom-in-btn'),
                    tooltip: 'Zoom in',
                    onPressed: _currentScale < widget.maxScale - 0.01
                        ? () => _stepZoom(0.5)
                        : null,
                    icon: const Icon(Icons.zoom_in),
                  ),
                ],
              ),
              if (widget.mode == ComparisonViewMode.sideBySide)
                FilterChip(
                  key: const Key('comparison-sync-lock-toggle'),
                  avatar: Icon(
                    widget.syncZoomEnabled ? Icons.link : Icons.link_off,
                    size: 16,
                  ),
                  label: const Text('Sync Zoom'),
                  selected: widget.syncZoomEnabled,
                  onSelected: widget.onSyncZoomChanged,
                ),
            ],
          ),
          const SizedBox(height: AppTokens.spaceXs),
          if (widget.mode == ComparisonViewMode.sideBySide)
            Row(
              children: <Widget>[
                Expanded(
                  child: Column(
                    key: const Key('comparison-pane-before'),
                    children: <Widget>[
                      Text(widget.beforeLabel, style: text.labelMedium),
                      const SizedBox(height: AppTokens.spaceXs),
                      ClipRRect(
                        borderRadius: BorderRadius.circular(AppTokens.radiusSm),
                        child: AspectRatio(
                          aspectRatio: aspect,
                          child: InteractiveViewer(
                            key: const Key('comparison-viewer-before'),
                            transformationController: _primaryCtrl,
                            minScale: widget.minScale,
                            maxScale: widget.maxScale,
                            child: RawImage(
                              image: widget.beforeImage,
                              fit: BoxFit.contain,
                            ),
                          ),
                        ),
                      ),
                    ],
                  ),
                ),
                const SizedBox(width: AppTokens.spaceSm),
                Expanded(
                  child: Column(
                    key: const Key('comparison-pane-after'),
                    children: <Widget>[
                      Text(widget.afterLabel, style: text.labelMedium),
                      const SizedBox(height: AppTokens.spaceXs),
                      ClipRRect(
                        borderRadius: BorderRadius.circular(AppTokens.radiusSm),
                        child: AspectRatio(
                          aspectRatio: aspect,
                          child: InteractiveViewer(
                            key: const Key('comparison-viewer-after'),
                            transformationController: rightController,
                            minScale: widget.minScale,
                            maxScale: widget.maxScale,
                            child: RawImage(
                              image: widget.afterImage,
                              fit: BoxFit.contain,
                            ),
                          ),
                        ),
                      ),
                    ],
                  ),
                ),
              ],
            )
          else if (widget.mode == ComparisonViewMode.overlay) ...<Widget>[
            AspectRatio(
              aspectRatio: aspect,
              child: ClipRRect(
                borderRadius: BorderRadius.circular(AppTokens.radiusMd),
                child: Stack(
                  fit: StackFit.expand,
                  children: <Widget>[
                    InteractiveViewer(
                      key: const Key('comparison-overlay-viewer'),
                      transformationController: _primaryCtrl,
                      minScale: widget.minScale,
                      maxScale: widget.maxScale,
                      child: Stack(
                        fit: StackFit.expand,
                        children: <Widget>[
                          RawImage(image: widget.beforeImage, fit: BoxFit.contain),
                          Opacity(
                            opacity: widget.overlayOpacity.clamp(0.0, 1.0),
                            child: RawImage(
                              image: widget.afterImage,
                              fit: BoxFit.contain,
                            ),
                          ),
                        ],
                      ),
                    ),
                    Positioned(
                      left: 8,
                      top: 8,
                      child: _ComparisonOverlayBadge(
                        label:
                            '${widget.afterLabel.toUpperCase()} ${(widget.overlayOpacity * 100).round()}%',
                      ),
                    ),
                  ],
                ),
              ),
            ),
            Slider(
              key: const Key('comparison-overlay-slider'),
              value: widget.overlayOpacity.clamp(0.0, 1.0),
              onChanged: widget.onOverlayOpacityChanged,
            ),
          ] else ...<Widget>[
            AspectRatio(
              aspectRatio: aspect,
              child: LayoutBuilder(
                builder: (BuildContext context, BoxConstraints constraints) {
                  final double width = constraints.maxWidth;
                  final double dividerX =
                      (width * widget.splitPosition).clamp(0.0, width);
                  return ClipRRect(
                    borderRadius: BorderRadius.circular(AppTokens.radiusMd),
                    child: Stack(
                      fit: StackFit.expand,
                      children: <Widget>[
                        InteractiveViewer(
                          key: const Key('comparison-split-viewer'),
                          transformationController: _primaryCtrl,
                          minScale: widget.minScale,
                          maxScale: widget.maxScale,
                          child: Stack(
                            fit: StackFit.expand,
                            children: <Widget>[
                              RawImage(
                                image: widget.beforeImage,
                                fit: BoxFit.contain,
                              ),
                              ClipRect(
                                clipper: _ComparisonLeftClipper(
                                  fraction: widget.splitPosition,
                                ),
                                child: RawImage(
                                  image: widget.afterImage,
                                  fit: BoxFit.contain,
                                ),
                              ),
                            ],
                          ),
                        ),
                        Positioned(
                          left: (dividerX - 1).clamp(0.0, (width - 2).clamp(0.0, width)),
                          top: 0,
                          bottom: 0,
                          child: IgnorePointer(
                            child: Container(width: 2, color: colors.primary),
                          ),
                        ),
                        Positioned(
                          left: (dividerX - 18).clamp(0.0, (width - 36).clamp(0.0, width)),
                          top: 0,
                          bottom: 0,
                          width: 36,
                          child: Center(
                            child: GestureDetector(
                              key: const Key('comparison-split-handle'),
                              behavior: HitTestBehavior.opaque,
                              onHorizontalDragUpdate: (DragUpdateDetails d) {
                                if (width > 0) {
                                  widget.onSplitChanged(
                                    ((dividerX + d.delta.dx) / width)
                                        .clamp(0.0, 1.0),
                                  );
                                }
                              },
                              child: Material(
                                color: colors.primary,
                                elevation: 2,
                                shape: const CircleBorder(),
                                child: Padding(
                                  padding: const EdgeInsets.all(6),
                                  child: Icon(
                                    Icons.drag_indicator,
                                    size: 16,
                                    color: colors.onPrimary,
                                  ),
                                ),
                              ),
                            ),
                          ),
                        ),
                        Positioned(
                          left: 8,
                          top: 8,
                          child: _ComparisonOverlayBadge(
                            label: widget.afterLabel.toUpperCase(),
                          ),
                        ),
                        Positioned(
                          right: 8,
                          top: 8,
                          child: _ComparisonOverlayBadge(
                            label: widget.beforeLabel.toUpperCase(),
                          ),
                        ),
                      ],
                    ),
                  );
                },
              ),
            ),
            Slider(
              key: const Key('comparison-split-slider'),
              value: widget.splitPosition.clamp(0.0, 1.0),
              onChanged: widget.onSplitChanged,
            ),
          ],
        ],
      ),
    );
  }
}

class _ComparisonOverlayBadge extends StatelessWidget {
  const _ComparisonOverlayBadge({required this.label});

  final String label;

  @override
  Widget build(BuildContext context) {
    return IgnorePointer(
      child: DecoratedBox(
        decoration: BoxDecoration(
          color: Colors.black.withValues(alpha: 0.65),
          borderRadius: BorderRadius.circular(4),
        ),
        child: Padding(
          padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 2),
          child: Text(
            label,
            style: Theme.of(context).textTheme.labelSmall?.copyWith(
                  color: Colors.white,
                  fontWeight: FontWeight.w600,
                ),
          ),
        ),
      ),
    );
  }
}

class _ComparisonLeftClipper extends CustomClipper<Rect> {
  const _ComparisonLeftClipper({required this.fraction});

  final double fraction;

  @override
  Rect getClip(Size size) {
    final double w =
        (size.width * fraction.clamp(0.0, 1.0)).clamp(0.0, size.width);
    return Rect.fromLTWH(0, 0, w, size.height);
  }

  @override
  bool shouldReclip(_ComparisonLeftClipper oldClipper) =>
      oldClipper.fraction != fraction;
}
