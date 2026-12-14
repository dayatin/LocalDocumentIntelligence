import 'package:docintel_app/app.dart';
import 'package:docintel_app/core/layout/breakpoints.dart';
import 'package:docintel_app/core/theme/app_theme.dart';
import 'package:docintel_app/core/theme/app_tokens.dart';
import 'package:docintel_app/core/theme/theme_controller.dart';
import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  group('AdaptiveLayout breakpoints', () {
    test('classifies compact, medium, and expanded widths accurately', () {
      expect(AdaptiveLayout.sizeClassForWidth(390), WindowSizeClass.compact);
      expect(AdaptiveLayout.sizeClassForWidth(599.9), WindowSizeClass.compact);
      expect(AdaptiveLayout.sizeClassForWidth(600), WindowSizeClass.medium);
      expect(AdaptiveLayout.sizeClassForWidth(820), WindowSizeClass.medium);
      expect(AdaptiveLayout.sizeClassForWidth(1023.9), WindowSizeClass.medium);
      expect(AdaptiveLayout.sizeClassForWidth(1024), WindowSizeClass.expanded);
      expect(AdaptiveLayout.sizeClassForWidth(1440), WindowSizeClass.expanded);
    });

    test('returns scaled grid columns and padding per size class', () {
      expect(AdaptiveLayout.gridColumns(WindowSizeClass.compact), 1);
      expect(AdaptiveLayout.gridColumns(WindowSizeClass.medium), 2);
      expect(AdaptiveLayout.gridColumns(WindowSizeClass.expanded), 3);

      expect(
        AdaptiveLayout.contentPadding(WindowSizeClass.compact),
        const EdgeInsets.all(AppTokens.spaceMd),
      );
      expect(
        AdaptiveLayout.contentPadding(WindowSizeClass.medium),
        const EdgeInsets.all(AppTokens.spaceLg),
      );
      expect(
        AdaptiveLayout.contentPadding(WindowSizeClass.expanded),
        const EdgeInsets.all(AppTokens.spaceXl),
      );
    });
  });

  group('AppTheme and DocIntelSemanticColors', () {
    test('light and dark themes attach matching semantic color extensions', () {
      final ThemeData light = AppTheme.light();
      final ThemeData dark = AppTheme.dark();

      expect(light.brightness, Brightness.light);
      expect(dark.brightness, Brightness.dark);
      expect(
        light.extension<DocIntelSemanticColors>(),
        DocIntelSemanticColors.light,
      );
      expect(
        dark.extension<DocIntelSemanticColors>(),
        DocIntelSemanticColors.dark,
      );

      final DocIntelSemanticColors mid =
          DocIntelSemanticColors.light.lerp(DocIntelSemanticColors.dark, 0.5);
      expect(mid.offlineVerified, isNot(DocIntelSemanticColors.light.offlineVerified));
      expect(mid.confidenceHigh, isNot(DocIntelSemanticColors.dark.confidenceHigh));
    });

    test('ThemeModeController cycles system -> light -> dark -> system', () {
      final ProviderContainer container = ProviderContainer();
      addTearDown(container.dispose);

      expect(container.read(themeModeProvider), ThemeMode.system);
      container.read(themeModeProvider.notifier).cycleThemeMode();
      expect(container.read(themeModeProvider), ThemeMode.light);
      container.read(themeModeProvider.notifier).cycleThemeMode();
      expect(container.read(themeModeProvider), ThemeMode.dark);
      container.read(themeModeProvider.notifier).cycleThemeMode();
      expect(container.read(themeModeProvider), ThemeMode.system);

      container.read(themeModeProvider.notifier).setThemeMode(ThemeMode.dark);
      expect(container.read(themeModeProvider), ThemeMode.dark);
    });

    test('AppAccentPalette and DocIntelReaderColors resolve & lerp cleanly (v1.1-3.3.1)',
        () {
      expect(
        AppAccentPaletteX.fromStorageKey('emerald_privacy'),
        AppAccentPalette.emeraldPrivacy,
      );
      expect(
        AppAccentPaletteX.fromStorageKey('warm-sepia'),
        AppAccentPalette.warmSepia,
      );
      expect(
        AppAccentPaletteX.fromStorageKey('unknown'),
        AppAccentPalette.slateIndigo,
      );

      final ThemeData sepiaLight = AppTheme.light(
        palette: AppAccentPalette.warmSepia,
        readerSepia: true,
      );
      final ThemeData sepiaDark = AppTheme.dark(
        palette: AppAccentPalette.warmSepia,
        readerSepia: true,
      );
      final DocIntelReaderColors? rcLight =
          sepiaLight.extension<DocIntelReaderColors>();
      final DocIntelReaderColors? rcDark =
          sepiaDark.extension<DocIntelReaderColors>();
      expect(rcLight, isNotNull);
      expect(rcDark, isNotNull);
      expect(rcLight!.readerSepiaActive, isTrue);
      expect(rcLight.paperBackground, const Color(0xFFFAF3E4));
      expect(rcLight.lerp(rcDark, 0.5).canvasBackdrop, isNot(rcLight.canvasBackdrop));
    });
  });

  group('Adaptive viewport and interactive theme switch widget tests', () {
    testWidgets('tapping theme-cycle-button updates active MaterialApp ThemeMode',
        (WidgetTester tester) async {
      await tester.pumpWidget(const ProviderScope(child: DocIntelApp()));
      await tester.pumpAndSettle();

      MaterialApp app = tester.widget<MaterialApp>(find.byType(MaterialApp));
      expect(app.themeMode, ThemeMode.system);

      await tester.tap(find.byKey(const Key('theme-cycle-button')));
      await tester.pumpAndSettle();
      app = tester.widget<MaterialApp>(find.byType(MaterialApp));
      expect(app.themeMode, ThemeMode.light);

      await tester.tap(find.byKey(const Key('theme-cycle-button')));
      await tester.pumpAndSettle();
      app = tester.widget<MaterialApp>(find.byType(MaterialApp));
      expect(app.themeMode, ThemeMode.dark);
    });

    for (final (String name, Size viewport) in <(String, Size)>[
      ('mobile', const Size(390, 844)),
      ('tablet', const Size(820, 1180)),
      ('desktop', const Size(1440, 900)),
    ]) {
      testWidgets('renders without overflow on $name viewport',
          (WidgetTester tester) async {
        tester.view.physicalSize = viewport;
        tester.view.devicePixelRatio = 1.0;
        addTearDown(tester.view.resetPhysicalSize);
        addTearDown(tester.view.resetDevicePixelRatio);

        await tester.pumpWidget(const ProviderScope(child: DocIntelApp()));
        await tester.pumpAndSettle();

        expect(tester.takeException(), isNull);
        expect(find.byKey(const Key('theme-cycle-button')), findsOneWidget);
      });
    }
  });
}
