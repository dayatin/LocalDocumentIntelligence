---
trigger: glob
glob: "app/lib/**/*.dart"
description: Flutter UI responsiveness, zero inert controls, Riverpod/go_router conventions, Material 3 adaptive layouts, and accessibility.
---

# Flutter UI Quality & Responsiveness Rule

1. **Zero Inert Controls:** Every visible button, toggle, shortcut, menu item, and preset selector must execute real FFI or Riverpod controller logic. Never leave placeholder `onPressed: () {}` or "Coming Soon" stubs.
2. **Protect the UI Isolate:** Never perform PDF rendering, image restoration, OCR, or large file I/O synchronously on the Dart UI thread. Use async/streaming `docintel-ffi` APIs via `DocIntelFfiService` / `PdfViewerBackend`.
3. **Resource Lifecycle Hygiene:** Explicitly track and `dispose()` all native/GPU textures (`ui.Image`), `StreamSubscription`s, and `TextEditingController`s when pages change or providers dispose.
4. **Adaptive & Accessible M3 UX:** Support compact mobile, tablet, and desktop layouts using `app/lib/core/layout/breakpoints.dart`, semantic labels, keyboard shortcuts, and verified light/dark/high-contrast palettes.
5. **Static Cleanliness:** Keep `flutter analyze` at `0` errors and `0` warnings and pass `flutter test --timeout 30s`.
