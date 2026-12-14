import 'package:flutter/widgets.dart';

import '../theme/app_tokens.dart';

/// Material 3 adaptive window size classes for mobile, tablet, and desktop.
enum WindowSizeClass {
  /// Phones and narrow split-screen windows (`width < 600`).
  compact,

  /// Tablets and medium windows (`600 <= width < 1024`).
  medium,

  /// Laptops and desktop monitors (`width >= 1024`).
  expanded,
}

/// Adaptive layout utilities derived from viewport width.
class AdaptiveLayout {
  const AdaptiveLayout._();

  static const double compactMaxExclusive = 600.0;
  static const double mediumMaxExclusive = 1024.0;

  static WindowSizeClass sizeClassForWidth(double width) {
    if (width < compactMaxExclusive) {
      return WindowSizeClass.compact;
    }
    if (width < mediumMaxExclusive) {
      return WindowSizeClass.medium;
    }
    return WindowSizeClass.expanded;
  }

  static WindowSizeClass of(BuildContext context) {
    return sizeClassForWidth(MediaQuery.sizeOf(context).width);
  }

  static EdgeInsets contentPadding(WindowSizeClass sizeClass) {
    return switch (sizeClass) {
      WindowSizeClass.compact => const EdgeInsets.all(AppTokens.spaceMd),
      WindowSizeClass.medium => const EdgeInsets.all(AppTokens.spaceLg),
      WindowSizeClass.expanded => const EdgeInsets.all(AppTokens.spaceXl),
    };
  }

  static int gridColumns(WindowSizeClass sizeClass) {
    return switch (sizeClass) {
      WindowSizeClass.compact => 1,
      WindowSizeClass.medium => 2,
      WindowSizeClass.expanded => 3,
    };
  }

  /// True for phone and tablet classes prioritizing touch ergonomics (`REQ-UX-006`).
  static bool isTouchFirst(WindowSizeClass sizeClass) =>
      sizeClass != WindowSizeClass.expanded;
}
