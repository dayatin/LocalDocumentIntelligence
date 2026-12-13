---
name: flutter-platform-ui
description: >-
  Use this skill when building, modifying, or testing Flutter UI screens,
  Material 3 themes, adaptive desktop/mobile layouts, navigation, accessibility,
  or Dart-side FFI state integration in app/lib/.
---

# Flutter Development and Platform Adaptation

## Purpose
Ensure consistent, responsive, accessible, and zero-inert-control Flutter UI across Android, iOS/iPadOS, Windows, Linux, and macOS using `flutter_riverpod` and `go_router` (`ADR-001`).

## Invocation Conditions
- Creating or editing widgets, screens, themes, navigation routes, or Riverpod providers under `app/lib/`.
- Adding desktop keyboard shortcuts, drag-and-drop, or mobile touch/responsive breakpoints.
- Writing widget, golden, or accessibility tests.

## Instructions
1. Keep heavy work (PDF rendering, image processing, OCR, file I/O) strictly off the UI isolate; call `docintel-ffi` async/stream APIs via Riverpod providers.
2. Place shared design tokens in `app/lib/core/theme/`, adaptive breakpoints in `app/lib/core/layout/`, and feature screens in `app/lib/features/<feature>/`.
3. Wire every visible button, menu item, and toggle to real working logic or omit it — **zero inert controls**.
4. Support light/dark/system themes and persist preferences via `docintel-storage` settings.
5. Add `Semantics` labels, focus traversal order, and desktop keyboard shortcuts for core actions.
6. Run `flutter analyze` and `flutter test` after changes.

## Tools
- `C:\flutter\bin\flutter.bat` (or `flutter` on `PATH`), `dart analyze`, `flutter test`.
- `read_file`, `edit_file`, `write_file`, `run_command`.

## Constraints
- Never bypass `docintel-ffi` to invoke native processing directly in Dart (except OS-native file pickers/share intents).
- Never block the UI thread (>16.6 ms frame budget).
- No mock or hardcoded success responses in production UI controllers.

## Expected Outputs
- Clean, modular Dart code under `app/lib/`.
- Passing widget/golden/accessibility tests covering mobile, tablet, and desktop viewports.

## Validation Checklist
- [ ] `flutter analyze` exits with 0 warnings/errors.
- [ ] `flutter test` passes all unit/widget/accessibility tests.
- [ ] Zero inert or unimplemented UI controls present.
- [ ] Both light and dark themes verified across mobile and desktop breakpoints.
