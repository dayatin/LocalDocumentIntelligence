import 'package:flutter/material.dart';

import 'app_tokens.dart';

/// Material 3 light, dark, accent-palette, and high-contrast theme factory for DocIntel (`v1.1-3.3.1`).
class AppTheme {
  const AppTheme._();

  static ThemeData light({
    AppAccentPalette palette = AppAccentPalette.slateIndigo,
    bool readerSepia = false,
  }) =>
      _build(
        Brightness.light,
        palette: palette,
        highContrast: false,
        readerSepia: readerSepia,
      );

  static ThemeData dark({
    AppAccentPalette palette = AppAccentPalette.slateIndigo,
    bool readerSepia = false,
  }) =>
      _build(
        Brightness.dark,
        palette: palette,
        highContrast: false,
        readerSepia: readerSepia,
      );

  static ThemeData highContrastLight({
    AppAccentPalette palette = AppAccentPalette.slateIndigo,
    bool readerSepia = false,
  }) =>
      _build(
        Brightness.light,
        palette: palette,
        highContrast: true,
        readerSepia: readerSepia,
      );

  static ThemeData highContrastDark({
    AppAccentPalette palette = AppAccentPalette.slateIndigo,
    bool readerSepia = false,
  }) =>
      _build(
        Brightness.dark,
        palette: palette,
        highContrast: true,
        readerSepia: readerSepia,
      );

  static ThemeData themeFor({
    required Brightness brightness,
    AppAccentPalette palette = AppAccentPalette.slateIndigo,
    bool highContrast = false,
    bool readerSepia = false,
  }) =>
      _build(
        brightness,
        palette: palette,
        highContrast: highContrast,
        readerSepia: readerSepia,
      );

  static ThemeData _build(
    Brightness brightness, {
    required AppAccentPalette palette,
    required bool highContrast,
    required bool readerSepia,
  }) {
    final bool isDark = brightness == Brightness.dark;
    ColorScheme baseScheme = ColorScheme.fromSeed(
      seedColor: palette.seedColor,
      secondary: palette.accentColor,
      brightness: brightness,
    );

    if (!highContrast && palette == AppAccentPalette.warmSepia) {
      baseScheme = isDark
          ? baseScheme.copyWith(
              surface: const Color(0xFF1A1510),
              onSurface: const Color(0xFFF5ECE0),
              onSurfaceVariant: const Color(0xFFD6C7B2),
              surfaceContainerLowest: const Color(0xFF130F0B),
              surfaceContainerLow: const Color(0xFF221C15),
              surfaceContainer: const Color(0xFF29221A),
              surfaceContainerHigh: const Color(0xFF332B21),
              surfaceContainerHighest: const Color(0xFF3D3428),
              outlineVariant: const Color(0xFF56493A),
            )
          : baseScheme.copyWith(
              surface: const Color(0xFFFAF3E6),
              onSurface: const Color(0xFF231C14),
              onSurfaceVariant: const Color(0xFF4D4032),
              surfaceContainerLowest: const Color(0xFFFFFBF2),
              surfaceContainerLow: const Color(0xFFF4EBDA),
              surfaceContainer: const Color(0xFFEEE2CE),
              surfaceContainerHigh: const Color(0xFFE6D8C0),
              surfaceContainerHighest: const Color(0xFFDECDB2),
              outlineVariant: const Color(0xFFCBBBA0),
            );
    }

    final ColorScheme colorScheme = !highContrast
        ? baseScheme
        : baseScheme.copyWith(
            primary: isDark
                ? switch (palette) {
                    AppAccentPalette.slateIndigo => const Color(0xFF93C5FD),
                    AppAccentPalette.emeraldPrivacy => const Color(0xFF6EE7B7),
                    AppAccentPalette.warmSepia => const Color(0xFFFCD34D),
                  }
                : switch (palette) {
                    AppAccentPalette.slateIndigo => const Color(0xFF0B3560),
                    AppAccentPalette.emeraldPrivacy => const Color(0xFF064E3B),
                    AppAccentPalette.warmSepia => const Color(0xFF5C3409),
                  },
            onPrimary: isDark ? Colors.black : Colors.white,
            surface: isDark ? Colors.black : Colors.white,
            onSurface: isDark ? Colors.white : Colors.black,
            outline: isDark ? Colors.white : Colors.black,
            outlineVariant:
                isDark ? const Color(0xFFD1D5DB) : const Color(0xFF1F2937),
          );

    final DocIntelSemanticColors semanticColors =
        isDark ? DocIntelSemanticColors.dark : DocIntelSemanticColors.light;
    final DocIntelReaderColors readerColors = DocIntelReaderColors.resolve(
      brightness: brightness,
      palette: palette,
      readerSepia: readerSepia,
      highContrast: highContrast,
    );

    return ThemeData(
      useMaterial3: true,
      brightness: brightness,
      colorScheme: colorScheme,
      visualDensity: VisualDensity.adaptivePlatformDensity,
      materialTapTargetSize: MaterialTapTargetSize.padded,
      appBarTheme: AppBarTheme(
        centerTitle: false,
        elevation: 0,
        scrolledUnderElevation: 1,
        backgroundColor: colorScheme.surface,
        foregroundColor: colorScheme.onSurface,
      ),
      cardTheme: CardThemeData(
        elevation: 0,
        shape: RoundedRectangleBorder(
          borderRadius: BorderRadius.circular(AppTokens.radiusMd),
          side: BorderSide(color: colorScheme.outlineVariant),
        ),
        margin: EdgeInsets.zero,
      ),
      chipTheme: ChipThemeData(
        shape: RoundedRectangleBorder(
          borderRadius: BorderRadius.circular(AppTokens.radiusSm),
        ),
      ),
      inputDecorationTheme: InputDecorationTheme(
        border: OutlineInputBorder(
          borderRadius: BorderRadius.circular(AppTokens.radiusSm),
        ),
        filled: true,
        fillColor: colorScheme.surfaceContainerLow,
      ),
      navigationRailTheme: NavigationRailThemeData(
        backgroundColor: colorScheme.surfaceContainerLow,
        indicatorColor: colorScheme.secondaryContainer,
      ),
      navigationBarTheme: NavigationBarThemeData(
        backgroundColor: colorScheme.surfaceContainerLow,
        indicatorColor: colorScheme.secondaryContainer,
      ),
      extensions: <ThemeExtension<dynamic>>[
        semanticColors,
        readerColors,
      ],
    );
  }
}
