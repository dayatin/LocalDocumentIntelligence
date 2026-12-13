import 'package:docintel_app/app.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  group('AdaptiveShellScaffold responsive navigation', () {
    testWidgets('uses bottom NavigationBar on compact mobile viewport',
        (WidgetTester tester) async {
      tester.view.physicalSize = const Size(390, 844);
      tester.view.devicePixelRatio = 1.0;
      addTearDown(tester.view.resetPhysicalSize);
      addTearDown(tester.view.resetDevicePixelRatio);

      await tester.pumpWidget(const ProviderScope(child: DocIntelApp()));
      await tester.pumpAndSettle();

      expect(find.byKey(const Key('adaptive-nav-bar')), findsOneWidget);
      expect(find.byKey(const Key('adaptive-nav-rail')), findsNothing);
    });

    testWidgets('uses collapsed NavigationRail on medium tablet viewport',
        (WidgetTester tester) async {
      tester.view.physicalSize = const Size(820, 1180);
      tester.view.devicePixelRatio = 1.0;
      addTearDown(tester.view.resetPhysicalSize);
      addTearDown(tester.view.resetDevicePixelRatio);

      await tester.pumpWidget(const ProviderScope(child: DocIntelApp()));
      await tester.pumpAndSettle();

      final NavigationRail rail = tester.widget<NavigationRail>(
        find.byKey(const Key('adaptive-nav-rail')),
      );
      expect(rail.extended, isFalse);
      expect(find.byKey(const Key('adaptive-nav-bar')), findsNothing);
    });

    testWidgets('uses extended NavigationRail on expanded desktop viewport',
        (WidgetTester tester) async {
      tester.view.physicalSize = const Size(1440, 900);
      tester.view.devicePixelRatio = 1.0;
      addTearDown(tester.view.resetPhysicalSize);
      addTearDown(tester.view.resetDevicePixelRatio);

      await tester.pumpWidget(const ProviderScope(child: DocIntelApp()));
      await tester.pumpAndSettle();

      final NavigationRail rail = tester.widget<NavigationRail>(
        find.byKey(const Key('adaptive-nav-rail')),
      );
      expect(rail.extended, isTrue);
    });
  });

  group('Interactive navigation, keyboard shortcuts, and Settings controls', () {
    testWidgets('navigates all 4 destinations and syncs Offline Lock state live',
        (WidgetTester tester) async {
      tester.view.physicalSize = const Size(1440, 900);
      tester.view.devicePixelRatio = 1.0;
      addTearDown(tester.view.resetPhysicalSize);
      addTearDown(tester.view.resetDevicePixelRatio);

      await tester.pumpWidget(const ProviderScope(child: DocIntelApp()));
      await tester.pumpAndSettle();

      // Navigate to Batch Queue
      await tester.tap(find.text('Batch Queue'));
      await tester.pumpAndSettle();
      expect(find.text('No active processing jobs'), findsOneWidget);

      // Navigate to Models and verify Offline Lock active by default
      await tester.tap(find.text('Models'));
      await tester.pumpAndSettle();
      expect(find.textContaining('Offline Lock is active'), findsOneWidget);

      // Click real button on Models screen -> navigates to Settings
      await tester.tap(find.byKey(const Key('models-open-settings-button')));
      await tester.pumpAndSettle();
      expect(find.byKey(const Key('settings-offline-lock-switch')), findsOneWidget);

      // Toggle Offline Lock OFF in Settings
      await tester.tap(find.byKey(const Key('settings-offline-lock-switch')));
      await tester.pumpAndSettle();
      expect(find.text('Local Only'), findsOneWidget);

      // Return to Models via Ctrl+3 keyboard shortcut and verify updated status
      await tester.sendKeyDownEvent(LogicalKeyboardKey.controlLeft);
      await tester.sendKeyEvent(LogicalKeyboardKey.digit3);
      await tester.sendKeyUpEvent(LogicalKeyboardKey.controlLeft);
      await tester.pumpAndSettle();
      expect(
        find.textContaining('Optional HTTPS downloads are permitted'),
        findsOneWidget,
      );

      // Cycle theme via Ctrl+Shift+T keyboard shortcut
      await tester.sendKeyDownEvent(LogicalKeyboardKey.controlLeft);
      await tester.sendKeyDownEvent(LogicalKeyboardKey.shiftLeft);
      await tester.sendKeyEvent(LogicalKeyboardKey.keyT);
      await tester.sendKeyUpEvent(LogicalKeyboardKey.shiftLeft);
      await tester.sendKeyUpEvent(LogicalKeyboardKey.controlLeft);
      await tester.pumpAndSettle();

      final MaterialApp app =
          tester.widget<MaterialApp>(find.byType(MaterialApp));
      expect(app.themeMode, ThemeMode.light);
    });
  });
}
