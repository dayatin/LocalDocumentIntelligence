import 'dart:io';

import 'package:flutter/foundation.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../core/ffi/docintel_ffi_service.dart';
import '../../core/platform/app_paths.dart';
import '../../core/platform/file_picker_service.dart';

/// Immutable UI state for [`ModelsController`] (`REQ-AI-005`).
@immutable
class ModelsState {
  const ModelsState({
    this.models = const <FfiInstalledModelRecord>[],
    this.modelsDirPath = '',
    this.isLoading = false,
    this.isBusy = false,
    this.statusMessage,
    this.errorMessage,
  });

  final List<FfiInstalledModelRecord> models;
  final String modelsDirPath;
  final bool isLoading;
  final bool isBusy;
  final String? statusMessage;
  final String? errorMessage;

  ModelsState copyWith({
    List<FfiInstalledModelRecord>? models,
    String? modelsDirPath,
    bool? isLoading,
    bool? isBusy,
    String? statusMessage,
    String? errorMessage,
    bool clearMessages = false,
  }) {
    return ModelsState(
      models: models ?? this.models,
      modelsDirPath: modelsDirPath ?? this.modelsDirPath,
      isLoading: isLoading ?? this.isLoading,
      isBusy: isBusy ?? this.isBusy,
      statusMessage:
          clearMessages ? statusMessage : (statusMessage ?? this.statusMessage),
      errorMessage:
          clearMessages ? errorMessage : (errorMessage ?? this.errorMessage),
    );
  }
}

/// Coordinates local offline model import, opt-in HTTPS fetch, verification, and removal
/// strictly via `docintel-ffi` -> `docintel-models`.
class ModelsController extends Notifier<ModelsState> {
  @override
  ModelsState build() => const ModelsState();

  Future<String> _ensureModelsDir() async {
    if (state.modelsDirPath.isNotEmpty) {
      return state.modelsDirPath;
    }
    final AppPaths paths = await ref.read(appPathsProvider.future);
    return paths.modelsDir.path;
  }

  /// Loads or refreshes installed local models from the app-private registry.
  Future<void> refresh({bool quiet = false}) async {
    if (!quiet) {
      state = state.copyWith(isLoading: true, clearMessages: true);
    }
    try {
      final String modelsDir = await _ensureModelsDir();
      final DocIntelFfiService ffi = ref.read(docIntelFfiProvider);
      final List<FfiInstalledModelRecord> list =
          await ffi.listInstalledModels(modelsDir: modelsDir);
      state = state.copyWith(
        modelsDirPath: modelsDir,
        models: list,
        isLoading: false,
      );
    } catch (err) {
      state = state.copyWith(
        isLoading: false,
        errorMessage: quiet ? null : 'Failed to load model catalog: $err',
      );
    }
  }

  /// Imports a verified offline bundle (`manifest.json`) from disk with zero network calls.
  Future<void> importOfflineBundleFromManifestPath(String manifestPath) async {
    state = state.copyWith(isBusy: true, clearMessages: true);
    try {
      final String modelsDir = await _ensureModelsDir();
      final String bundleDir = File(manifestPath).parent.path;
      final DocIntelFfiService ffi = ref.read(docIntelFfiProvider);
      final FfiInstalledModelRecord rec = await ffi.importOfflineModelBundle(
        modelsDir: modelsDir,
        bundleDir: bundleDir,
      );
      final List<FfiInstalledModelRecord> updated =
          await ffi.listInstalledModels(modelsDir: modelsDir);
      state = state.copyWith(
        modelsDirPath: modelsDir,
        models: updated,
        isBusy: false,
        statusMessage:
            'Imported offline bundle ${rec.packageId} (${rec.version}) cleanly.',
      );
    } catch (err) {
      state = state.copyWith(
        isBusy: false,
        errorMessage: 'Offline bundle import failed: $err',
      );
    }
  }

  /// Imports a standalone `.onnx` file offline with explicit checksum & license check.
  Future<void> importOfflineSingleFile({
    required String packageId,
    required String version,
    required String license,
    required FfiModelPackageKind kind,
    required FfiModelPackageTier tier,
    required String onnxPath,
    required String expectedSha256,
  }) async {
    state = state.copyWith(isBusy: true, clearMessages: true);
    try {
      final String modelsDir = await _ensureModelsDir();
      final DocIntelFfiService ffi = ref.read(docIntelFfiProvider);
      final FfiInstalledModelRecord rec = await ffi.importOfflineModelFile(
        modelsDir: modelsDir,
        packageId: packageId,
        version: version,
        license: license,
        kind: kind,
        tier: tier,
        onnxPath: onnxPath,
        expectedSha256: expectedSha256,
      );
      final List<FfiInstalledModelRecord> updated =
          await ffi.listInstalledModels(modelsDir: modelsDir);
      state = state.copyWith(
        modelsDirPath: modelsDir,
        models: updated,
        isBusy: false,
        statusMessage:
            'Imported offline file ${rec.packageId} (${rec.version}).',
      );
    } catch (err) {
      state = state.copyWith(
        isBusy: false,
        errorMessage: 'Offline file import failed: $err',
      );
    }
  }

  /// Opens the native scoped picker to select either a `manifest.json` bundle or `.onnx` weight.
  Future<SelectedDocumentFile?> pickPackageFile() {
    return ref.read(filePickerServiceProvider).pickModelPackageFile();
  }

  /// Re-verifies SHA-256 digests of every file belonging to [packageId].
  Future<void> verifyModel(String packageId) async {
    state = state.copyWith(isBusy: true, clearMessages: true);
    try {
      final String modelsDir = await _ensureModelsDir();
      final DocIntelFfiService ffi = ref.read(docIntelFfiProvider);
      final FfiInstalledModelRecord rec = await ffi.verifyInstalledModel(
        modelsDir: modelsDir,
        packageId: packageId,
      );
      state = state.copyWith(
        isBusy: false,
        statusMessage:
            'Verified ${rec.packageId} (${rec.verifiedSha256.substring(0, 12)}...).',
      );
    } catch (err) {
      state = state.copyWith(
        isBusy: false,
        errorMessage: 'Integrity check failed for $packageId: $err',
      );
    }
  }

  /// Removes an installed package from the local registry and deletes its files.
  Future<void> removeModel(String packageId) async {
    state = state.copyWith(isBusy: true, clearMessages: true);
    try {
      final String modelsDir = await _ensureModelsDir();
      final DocIntelFfiService ffi = ref.read(docIntelFfiProvider);
      await ffi.removeInstalledModel(
        modelsDir: modelsDir,
        packageId: packageId,
      );
      final List<FfiInstalledModelRecord> updated =
          await ffi.listInstalledModels(modelsDir: modelsDir);
      state = state.copyWith(
        modelsDirPath: modelsDir,
        models: updated,
        isBusy: false,
        statusMessage: 'Removed model package $packageId.',
      );
    } catch (err) {
      state = state.copyWith(
        isBusy: false,
        errorMessage: 'Failed to remove $packageId: $err',
      );
    }
  }

  /// Atomically rolls back [packageId] to the previous verified healthy version.
  Future<void> rollbackModel(String packageId, {String? targetVersion}) async {
    state = state.copyWith(isBusy: true, clearMessages: true);
    try {
      final String modelsDir = await _ensureModelsDir();
      final DocIntelFfiService ffi = ref.read(docIntelFfiProvider);
      final FfiInstalledModelRecord rolled = await ffi.rollbackModelPackage(
        modelsDir: modelsDir,
        packageId: packageId,
        targetVersion: targetVersion,
      );
      final List<FfiInstalledModelRecord> updated =
          await ffi.listInstalledModels(modelsDir: modelsDir);
      state = state.copyWith(
        modelsDirPath: modelsDir,
        models: updated,
        isBusy: false,
        statusMessage:
            'Rolled back ${rolled.packageId} cleanly to ${rolled.version}.',
      );
    } catch (err) {
      state = state.copyWith(
        isBusy: false,
        errorMessage: 'Rollback unavailable for $packageId: $err',
      );
    }
  }

  /// Performs an opt-in HTTPS manifest + model bundle download when Offline Lock is disabled.
  Future<void> downloadVerifiedBundle({
    required String manifestUrl,
    required bool offlineLockEnabled,
    required bool userOptInConfirmed,
  }) async {
    state = state.copyWith(isBusy: true, clearMessages: true);
    try {
      final String modelsDir = await _ensureModelsDir();
      final DocIntelFfiService ffi = ref.read(docIntelFfiProvider);
      final FfiInstalledModelRecord rec = await ffi.downloadVerifiedModelBundle(
        modelsDir: modelsDir,
        manifestUrl: manifestUrl,
        offlineLockEnabled: offlineLockEnabled,
        userOptInConfirmed: userOptInConfirmed,
      );
      final List<FfiInstalledModelRecord> updated =
          await ffi.listInstalledModels(modelsDir: modelsDir);
      state = state.copyWith(
        modelsDirPath: modelsDir,
        models: updated,
        isBusy: false,
        statusMessage:
            'Downloaded & verified ${rec.packageId} (${rec.version}).',
      );
    } catch (err) {
      state = state.copyWith(
        isBusy: false,
        errorMessage: 'Model download blocked or failed: $err',
      );
    }
  }
}

final NotifierProvider<ModelsController, ModelsState> modelsControllerProvider =
    NotifierProvider<ModelsController, ModelsState>(ModelsController.new);
