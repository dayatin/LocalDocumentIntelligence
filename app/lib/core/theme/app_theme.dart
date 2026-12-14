import 'package:flutter/material.dart';

import 'app_tokens.dart';

/// Material 3 light, dark, and high-contrast theme factory for DocIntel.
class AppTheme {
  const AppTheme._();

  static ThemeData light() => _build(Brightness.light, highContrast: false);

  static ThemeData dark() => _build(Brightness.dark, highContrast: false);

  static ThemeData highContrastLight() =>
      _build(Brightness.light, highContrast: true);

  static ThemeData highContrastDark() =>
      _build(Brightness.dark, highContrast: true);

  static ThemeData _build(Brightness brightness, {required bool highContrast}) {
    final bool isDark = brightness == Brightness.dark;
    final ColorScheme baseScheme = ColorScheme.fromSeed(
      seedColor: AppTokens.brandSeed,
      secondary: AppTokens.brandAccent,
      brightness: brightness,
    );
    final ColorScheme colorScheme = !highContrast
        ? baseScheme
        : baseScheme.copyWith(
            primary: isDark ? const Color(0xFF93C5FD) : const Color(0xFF0B3560),
            onPrimary: isDark ? Colors.black : Colors.white,
            surface: isDark ? Colors.black : Colors.white,
            onSurface: isDark ? Colors.white : Colors.black,
            outline: isDark ? Colors.white : Colors.black,
            outlineVariant:
                isDark ? const Color(0xFFD1D5DB) : const Color(0xFF1F2937),
          );

    final DocIntelSemanticColors semanticColors =
        isDark ? DocIntelSemanticColors.dark : DocIntelSemanticColors.light;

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
      extensions: <ThemeExtension<dynamic>>[semanticColors],
    );
  }
}
