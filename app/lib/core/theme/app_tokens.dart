import 'package:flutter/material.dart';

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
