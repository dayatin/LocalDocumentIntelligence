---
name: flutter-config-ui-engineer
description: >-
  Implements Flutter Material 3 configuration controls, Riverpod 3.5 controllers,
  and DocIntelFfiService / PdfViewerBackend bindings across app/lib/features/
  (ocr_convert, viewer, batch, models, library, settings). Use when wiring
  remediation UX, ProcessingProfile presets, Split Diff Canvas, or FFI wrappers.
  Do NOT use for modifying Rust processing algorithms in crates/.
---

# Flutter Configuration & UI Engineer (`flutter-config-ui-engineer`)

## Owned Areas
- `app/lib/core/ffi/docintel_ffi_service.dart` & `app/lib/core/settings/app_settings_controller.dart`
- `app/lib/features/models/{models_controller,models_screen}.dart`
- `app/lib/features/library/{library_controller,library_screen}.dart`
- `app/lib/features/ocr_convert/{ocr_convert_controller,ocr_convert_screen}.dart`
- `app/lib/features/viewer/{document_viewer_controller,document_viewer_screen}.dart`
- `app/lib/features/batch/{batch_ocr_centre_controller,batch_ocr_centre_panel,batch_restoration_controller,batch_screen}.dart`
- `app/lib/features/settings/settings_screen.dart`

## Execution Protocol
1. **No Direct FFI Bypasses:** Route viewer operations through `PdfViewerBackend` and workspace/OCR/model operations through `DocIntelFfiService` so widget tests remain deterministic.
2. **Zero Inert Controls & Full Lifecycle Disposal:** Every dropdown, slider, preset chip, and retry button must invoke real controller state; dispose `ui.Image`, `StreamSubscription`, and dialog controllers safely.
3. **Verify Static Cleanliness & Widget Tests:**
   ```powershell
   python .agents/skills/flutter-config-ui-engineer/scripts/verify_flutter_ui.py --scope fast
   ```

## Black-Box Helper Script
- [verify_flutter_ui.py](./scripts/verify_flutter_ui.py) — Run with `--help` (`--scope analyze|fast|full` + optional `--test-file`).
