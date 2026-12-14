import 'package:flutter/material.dart';

/// Named theme accent palettes persisted locally in SQLite (`v1.1-3.3.1`).
enum AppAccentPalette {
  slateIndigo,
  emeraldPrivacy,
  warmSepia,
}

extension AppAccentPaletteX on AppAccentPalette {
  String get storageKey => switch (this) {
        AppAccentPalette.slateIndigo => 'slate_indigo',
        AppAccentPalette.emeraldPrivacy => 'emerald_privacy',
        AppAccentPalette.warmSepia => 'warm_sepia',
      };

  String get label => switch (this) {
        AppAccentPalette.slateIndigo => 'Slate Indigo',
        AppAccentPalette.emeraldPrivacy => 'Emerald Privacy',
        AppAccentPalette.warmSepia => 'Warm Paper Sepia',
      };

  String get subtitle => switch (this) {
        AppAccentPalette.slateIndigo => 'Precision slate & indigo workspace',
        AppAccentPalette.emeraldPrivacy => 'Zero-egress emerald & sage',
        AppAccentPalette.warmSepia => 'Parchment surfaces & amber ink',
      };

  Color get seedColor => switch (this) {
        AppAccentPalette.slateIndigo => AppTokens.brandSeed,
        AppAccentPalette.emeraldPrivacy => const Color(0xFF146C43),
        AppAccentPalette.warmSepia => const Color(0xFF7C4D1E),
      };

  Color get accentColor => switch (this) {
        AppAccentPalette.slateIndigo => AppTokens.brandAccent,
        AppAccentPalette.emeraldPrivacy => const Color(0xFF0D7A5F),
        AppAccentPalette.warmSepia => const Color(0xFF8A5A2B),
      };

  static AppAccentPalette fromStorageKey(String raw) {
    return switch (raw.trim().toLowerCase()) {
      'emerald_privacy' || 'emerald-privacy' => AppAccentPalette.emeraldPrivacy,
      'warm_sepia' || 'warm-sepia' => AppAccentPalette.warmSepia,
      _ => AppAccentPalette.slateIndigo,
    };
  }
}

/// Core spacing, radius, and sizing tokens for the DocIntel design system.
class AppTokens {
  const AppTokens._();

  static const Color brandSeed = Color(0xFF1A4B7C);
  static const Color brandAccent = Color(0xFF0E7C7B);

  static const double spaceXs = 4.0;
  static const double spaceSm = 8.0;
  static const double spaceMd = 16.0;
  static const double spaceLg = 24.0;
  static const double spaceXl = 32.0;

  static const double radiusSm = 8.0;
  static const double radiusMd = 12.0;
  static const double radiusLg = 16.0;

  static const double minTouchTarget = 48.0;
}

/// Semantic colors for privacy status and OCR/reconstruction confidence overlays.
@immutable
class DocIntelSemanticColors extends ThemeExtension<DocIntelSemanticColors> {
  const DocIntelSemanticColors({
    required this.offlineVerified,
    required this.confidenceHigh,
    required this.confidenceMedium,
    required this.confidenceLow,
    required this.inferredHighlight,
  });

  final Color offlineVerified;
  final Color confidenceHigh;
  final Color confidenceMedium;
  final Color confidenceLow;
  final Color inferredHighlight;

  static const DocIntelSemanticColors light = DocIntelSemanticColors(
    offlineVerified: Color(0xFF1B7A43),
    confidenceHigh: Color(0xFF1E7E34),
    confidenceMedium: Color(0xFFB7791F),
    confidenceLow: Color(0xFFC53030),
    inferredHighlight: Color(0xFF6B46C1),
  );

  static const DocIntelSemanticColors dark = DocIntelSemanticColors(
    offlineVerified: Color(0xFF4ADE80),
    confidenceHigh: Color(0xFF68D391),
    confidenceMedium: Color(0xFFF6AD55),
    confidenceLow: Color(0xFFFC8181),
    inferredHighlight: Color(0xFFB794F4),
  );

  @override
  DocIntelSemanticColors copyWith({
    Color? offlineVerified,
    Color? confidenceHigh,
    Color? confidenceMedium,
    Color? confidenceLow,
    Color? inferredHighlight,
  }) {
    return DocIntelSemanticColors(
      offlineVerified: offlineVerified ?? this.offlineVerified,
      confidenceHigh: confidenceHigh ?? this.confidenceHigh,
      confidenceMedium: confidenceMedium ?? this.confidenceMedium,
      confidenceLow: confidenceLow ?? this.confidenceLow,
      inferredHighlight: inferredHighlight ?? this.inferredHighlight,
    );
  }

  @override
  DocIntelSemanticColors lerp(
    covariant ThemeExtension<DocIntelSemanticColors>? other,
    double t,
  ) {
    if (other is! DocIntelSemanticColors) {
      return this;
    }
    return DocIntelSemanticColors(
      offlineVerified:
          Color.lerp(offlineVerified, other.offlineVerified, t) ??
              offlineVerified,
      confidenceHigh:
          Color.lerp(confidenceHigh, other.confidenceHigh, t) ?? confidenceHigh,
      confidenceMedium:
          Color.lerp(confidenceMedium, other.confidenceMedium, t) ??
              confidenceMedium,
      confidenceLow:
          Color.lerp(confidenceLow, other.confidenceLow, t) ?? confidenceLow,
      inferredHighlight:
          Color.lerp(inferredHighlight, other.inferredHighlight, t) ??
              inferredHighlight,
    );
  }
}

/// Reader canvas surface and optical sepia tint extension (`v1.1-3.3.1`).
@immutable
class DocIntelReaderColors extends ThemeExtension<DocIntelReaderColors> {
  const DocIntelReaderColors({
    required this.paperBackground,
    required this.canvasBackdrop,
    required this.paperInk,
    required this.readerSepiaActive,
  });

  final Color paperBackground;
  final Color canvasBackdrop;
  final Color paperInk;
  final bool readerSepiaActive;

  /// Warm cream multiplier matrix softening harsh white PDF scans without washing dark text.
  static const List<double> sepiaPaperMatrix = <double>[
    0.99, 0.0, 0.0, 0.0, 0.0,
    0.0, 0.955, 0.0, 0.0, 0.0,
    0.0, 0.0, 0.86, 0.0, 0.0,
    0.0, 0.0, 0.0, 1.0, 0.0,
  ];

  static DocIntelReaderColors resolve({
    required Brightness brightness,
    required AppAccentPalette palette,
    required bool readerSepia,
    required bool highContrast,
  }) {
    final bool isDark = brightness == Brightness.dark;
    if (highContrast) {
      return DocIntelReaderColors(
        paperBackground: readerSepia ? const Color(0xFFFAF3E4) : Colors.white,
        canvasBackdrop: isDark
            ? Colors.black
            : (readerSepia ? const Color(0xFFE7DFCF) : const Color(0xFFF3F4F6)),
        paperInk: const Color(0xFF111827),
        readerSepiaActive: readerSepia,
      );
    }
    if (readerSepia) {
      return DocIntelReaderColors(
        paperBackground: const Color(0xFFFAF3E4),
        canvasBackdrop:
            isDark ? const Color(0xFF1E1913) : const Color(0xFFEADFC9),
        paperInk: const Color(0xFF2B2218),
        readerSepiaActive: true,
      );
    }
    if (palette == AppAccentPalette.warmSepia) {
      return DocIntelReaderColors(
        paperBackground: Colors.white,
        canvasBackdrop:
            isDark ? const Color(0xFF1D1814) : const Color(0xFFEFE6D6),
        paperInk: const Color(0xFF231C14),
        readerSepiaActive: false,
      );
    }
    return DocIntelReaderColors(
      paperBackground: Colors.white,
      canvasBackdrop:
          isDark ? const Color(0xFF12161C) : const Color(0xFFE7ECF2),
      paperInk: const Color(0xFF182028),
      readerSepiaActive: false,
    );
  }

  @override
  DocIntelReaderColors copyWith({
    Color? paperBackground,
    Color? canvasBackdrop,
    Color? paperInk,
    bool? readerSepiaActive,
  }) {
    return DocIntelReaderColors(
      paperBackground: paperBackground ?? this.paperBackground,
      canvasBackdrop: canvasBackdrop ?? this.canvasBackdrop,
      paperInk: paperInk ?? this.paperInk,
      readerSepiaActive: readerSepiaActive ?? this.readerSepiaActive,
    );
  }

  @override
  DocIntelReaderColors lerp(
    covariant ThemeExtension<DocIntelReaderColors>? other,
    double t,
  ) {
    if (other is! DocIntelReaderColors) {
      return this;
    }
    return DocIntelReaderColors(
      paperBackground:
          Color.lerp(paperBackground, other.paperBackground, t) ??
              paperBackground,
      canvasBackdrop:
          Color.lerp(canvasBackdrop, other.canvasBackdrop, t) ?? canvasBackdrop,
      paperInk: Color.lerp(paperInk, other.paperInk, t) ?? paperInk,
      readerSepiaActive: t < 0.5 ? readerSepiaActive : other.readerSepiaActive,
    );
  }

  @override
  bool operator ==(Object other) {
    return other is DocIntelReaderColors &&
        other.paperBackground == paperBackground &&
        other.canvasBackdrop == canvasBackdrop &&
        other.paperInk == paperInk &&
        other.readerSepiaActive == readerSepiaActive;
  }

  @override
  int get hashCode => Object.hash(
        paperBackground,
        canvasBackdrop,
        paperInk,
        readerSepiaActive,
      );
}
