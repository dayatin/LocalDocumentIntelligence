import 'dart:ui' as ui;

import 'package:docintel_app/core/theme/app_theme.dart';
import 'package:docintel_app/core/widgets/synchronized_comparison_view.dart';
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';

ui.Image _makeTestImage(Color color, int w, int h) {
  final ui.PictureRecorder rec = ui.PictureRecorder();
  final Canvas canvas = Canvas(rec);
  canvas.drawRect(
    Rect.fromLTWH(0, 0, w.toDouble(), h.toDouble()),
    Paint()..color = color,
  );
  final ui.Picture pic = rec.endRecording();
  final ui.Image img = pic.toImageSync(w, h);
  pic.dispose();
  return img;
}

class _ComparisonHarness extends StatefulWidget {
  const _ComparisonHarness({
    required this.before,
    required this.after,
  });

  final ui.Image before;
  final ui.Image after;

  @override
  State<_ComparisonHarness> createState() => _ComparisonHarnessState();
}

class _ComparisonHarnessState extends State<_ComparisonHarness> {
  ComparisonViewMode _mode = ComparisonViewMode.split;
  double _split = 0.5;
  double _opacity = 0.5;
  bool _syncZoom = true;

  @override
  Widget build(BuildContext context) {
    return Scaffold(
      body: SingleChildScrollView(
        padding: const EdgeInsets.all(16),
        child: Column(
          children: <Widget>[
            SegmentedButton<ComparisonViewMode>(
              segments: const <ButtonSegment<ComparisonViewMode>>[
                ButtonSegment<ComparisonViewMode>(
                  value: ComparisonViewMode.split,
                  label: Text('Split'),
                ),
                ButtonSegment<ComparisonViewMode>(
                  value: ComparisonViewMode.sideBySide,
                  label: Text('Side-by-Side'),
                ),
                ButtonSegment<ComparisonViewMode>(
                  value: ComparisonViewMode.overlay,
                  label: Text('Overlay'),
                ),
              ],
              selected: <ComparisonViewMode>{_mode},
              onSelectionChanged: (Set<ComparisonViewMode> s) {
                setState(() => _mode = s.first);
              },
            ),
            SynchronizedComparisonView(
              beforeImage: widget.before,
              afterImage: widget.after,
              mode: _mode,
              splitPosition: _split,
              overlayOpacity: _opacity,
              syncZoomEnabled: _syncZoom,
              onSplitChanged: (double v) => setState(() => _split = v),
              onOverlayOpacityChanged: (double v) =>
                  setState(() => _opacity = v),
              onSyncZoomChanged: (bool v) => setState(() => _syncZoom = v),
            ),
          ],
        ),
      ),
    );
  }
}

void main() {
  testWidgets(
      'SynchronizedComparisonView supports smooth split drag/slider, synced Side-by-Side zoom lock, and Overlay blend across desktop & mobile',
      (WidgetTester tester) async {
    final ui.Image beforeImg = _makeTestImage(const Color(0xFFD8DEE9), 800, 600);
    final ui.Image afterImg = _makeTestImage(const Color(0xFFFFFFFF), 800, 600);
    addTearDown(() {
      beforeImg.dispose();
      afterImg.dispose();
    });

    tester.view.physicalSize = const Size(1280, 800);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.resetPhysicalSize);

    await tester.pumpWidget(
      MaterialApp(
        theme: AppTheme.light(),
        darkTheme: AppTheme.dark(),
        themeMode: ThemeMode.dark,
        home: _ComparisonHarness(
          before: beforeImg,
          after: afterImg,
        ),
      ),
    );
    await tester.pumpAndSettle();

    // 1. Split mode: verify zoom controls & draggable split handle
    expect(find.text('100%'), findsOneWidget);
    await tester.tap(find.byKey(const Key('comparison-zoom-in-btn')));
    await tester.pumpAndSettle();
    expect(find.text('150%'), findsOneWidget);

    await tester.drag(
      find.byKey(const Key('comparison-split-handle')),
      const Offset(120, 0),
    );
    await tester.pumpAndSettle();
    final Slider splitSlider = tester.widget<Slider>(
      find.byKey(const Key('comparison-split-slider')),
    );
    expect(splitSlider.value, greaterThan(0.5));

    // 2. Switch to Side-by-Side: both InteractiveViewers share synced transform controller
    await tester.tap(find.text('Side-by-Side'));
    await tester.pumpAndSettle();

    InteractiveViewer leftViewer = tester.widget<InteractiveViewer>(
      find.byKey(const Key('comparison-viewer-before')),
    );
    InteractiveViewer rightViewer = tester.widget<InteractiveViewer>(
      find.byKey(const Key('comparison-viewer-after')),
    );
    expect(
      identical(
        leftViewer.transformationController,
        rightViewer.transformationController,
      ),
      isTrue,
    );
    expect(
      leftViewer.transformationController!.value.getMaxScaleOnAxis(),
      closeTo(1.5, 0.01),
    );

    // Disable sync lock -> right pane detaches cleanly to independent controller
    await tester.tap(find.byKey(const Key('comparison-sync-lock-toggle')));
    await tester.pumpAndSettle();
    leftViewer = tester.widget<InteractiveViewer>(
      find.byKey(const Key('comparison-viewer-before')),
    );
    rightViewer = tester.widget<InteractiveViewer>(
      find.byKey(const Key('comparison-viewer-after')),
    );
    expect(
      identical(
        leftViewer.transformationController,
        rightViewer.transformationController,
      ),
      isFalse,
    );

    // Reset zoom resets back to 100%
    await tester.tap(find.byKey(const Key('comparison-zoom-reset-btn')));
    await tester.pumpAndSettle();
    expect(find.text('100%'), findsOneWidget);

    // 3. Switch to Overlay mode and scrub opacity slider on compact mobile viewport
    tester.view.physicalSize = const Size(390, 844);
    await tester.pumpAndSettle();

    await tester.tap(find.text('Overlay'));
    await tester.pumpAndSettle();
    expect(find.byKey(const Key('comparison-overlay-viewer')), findsOneWidget);
    expect(find.byKey(const Key('comparison-overlay-slider')), findsOneWidget);
    expect(tester.takeException(), isNull);
  });
}
