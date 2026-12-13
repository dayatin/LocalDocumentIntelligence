---
description: Contextual rule enforcing Flutter UI responsiveness, zero inert controls, Riverpod/go_router conventions, and accessibility.
---

# Flutter UI Quality & Responsiveness Rule

1. **Zero Inert Controls:** Every visible button, menu item, shortcut, and toggle must trigger real working functionality. Do not ship placeholder `onPressed: () {}` or "Coming Soon" stubs in production screens.
2. **UI Isolate Protection:** Never run PDF rendering, image processing, OCR, or large file I/O on the Dart UI isolate. Always invoke async/streaming `docintel-ffi` APIs via `flutter_riverpod` providers.
3. **Adaptive Layouts:** Support mobile, tablet, laptop, and desktop viewports cleanly using shared breakpoint helpers in `app/lib/core/layout/`.
4. **Accessibility & Themes:** Provide `Semantics` labels, logical keyboard focus order, desktop shortcuts, and verified light/dark Material 3 theme support.
5. **Static Analysis:** Keep `flutter analyze` at zero errors and zero warnings.
