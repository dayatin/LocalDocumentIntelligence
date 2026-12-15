import 'dart:async';
import 'dart:io';

import 'package:flutter/foundation.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../core/ffi/docintel_ffi_service.dart';
import '../../core/platform/app_paths.dart';
import '../../core/platform/file_picker_service.dart';
import '../../core/settings/app_settings_controller.dart';
import '../library/library_controller.dart';

/// Immutable UI state for [`ModelsController`] (`REQ-AI-005`, `v2-3.1.1`).
@immutable
class ModelsState {
  const ModelsState({
    this.models = const <FfiInstalledModelRecord>[],
    this.modelsDirPath = '',
    this.hardwareReport,
    this.ocrEngineStatus,
    this.curatedPacks = const <FfiCuratedStarterPack>[],
    this.activeDownloadJobId,
    this.downloadPackageId,
    this.downloadFileRelPath,
    this.downloadedBytes = 0,
    this.downloadTotalBytes,
    this.isLoading = false,
    this.isBusy = false,
    this.statusMessage,
    this.errorMessage,
  });

  final List<FfiInstalledModelRecord> models;
  final String modelsDirPath;
  final FfiHardwareCapabilityReport? hardwareReport;
  final FfiOcrEngineStatus? ocrEngineStatus;
  final List<FfiCuratedStarterPack> curatedPacks;
  final String? activeDownloadJobId;
  final String? downloadPackageId;
  final String? downloadFileRelPath;
  final int downloadedBytes;
  final int? downloadTotalBytes;
  final bool isLoading;
  final bool isBusy;
  final String? statusMessage;
  final String? errorMessage;

  ModelsState copyWith({
    List<FfiInstalledModelRecord>? models,
    String? modelsDirPath,
    FfiHardwareCapabilityReport? hardwareReport,
    FfiOcrEngineStatus? ocrEngineStatus,
    List<FfiCuratedStarterPack>? curatedPacks,
    String? activeDownloadJobId,
    String? downloadPackageId,
    String? downloadFileRelPath,
    int? downloadedBytes,
    int? downloadTotalBytes,
    bool clearDownloadTotal = false,
    bool clearActiveDownload = false,
    bool? isLoading,
    bool? isBusy,
    String? statusMessage,
    String? errorMessage,
    bool clearMessages = false,
  }) {
    return ModelsState(
      models: models ?? this.models,
      modelsDirPath: modelsDirPath ?? this.modelsDirPath,
      hardwareReport: hardwareReport ?? this.hardwareReport,
      ocrEngineStatus: ocrEngineStatus ?? this.ocrEngineStatus,
      curatedPacks: curatedPacks ?? this.curatedPacks,
      activeDownloadJobId:
          clearActiveDownload ? null : (activeDownloadJobId ?? this.activeDownloadJobId),
      downloadPackageId:
          clearActiveDownload ? null : (downloadPackageId ?? this.downloadPackageId),
      downloadFileRelPath:
          clearActiveDownload ? null : (downloadFileRelPath ?? this.downloadFileRelPath),
      downloadedBytes:
          clearActiveDownload ? 0 : (downloadedBytes ?? this.downloadedBytes),
      downloadTotalBytes: clearActiveDownload || clearDownloadTotal
          ? null
          : (downloadTotalBytes ?? this.downloadTotalBytes),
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
  StreamSubscription<FfiModelDownloadEvent>? _downloadSub;
  bool _disposed = false;

  @override
  ModelsState build() {
    _disposed = false;
    ref.onDispose(() {
      _disposed = true;
      unawaited(_downloadSub?.cancel());
      _downloadSub = null;
    });
    return const ModelsState();
  }

  Future<String> _ensureModelsDir() async {
    if (state.modelsDirPath.isNotEmpty) {
      return state.modelsDirPath;
    }
    final String? override = ref.read(modelsDirOverrideProvider);
    if (override != null && override.trim().isNotEmpty) {
      return override.trim();
    }
    final AppPaths paths = await ref.read(appPathsProvider.future);
    return paths.modelsDir.path;
  }

  /// Loads or refreshes installed models, hardware/EP profile, OCR readiness, and starter packs.
  Future<void> refresh({bool quiet = false}) async {
    if (!quiet) {
      state = state.copyWith(isLoading: true, clearMessages: true);
    }
    try {
      final String modelsDir = await _ensureModelsDir();
      if (_disposed) {
        return;
      }
      final DocIntelFfiService ffi = ref.read(docIntelFfiProvider);
      final List<FfiInstalledModelRecord> list =
          await ffi.listInstalledModels(modelsDir: modelsDir);
      if (_disposed) {
        return;
      }
      FfiHardwareCapabilityReport? hw = state.hardwareReport;
      FfiOcrEngineStatus? ocrStatus = state.ocrEngineStatus;
      List<FfiCuratedStarterPack> packs = state.curatedPacks;
      try {
        hw = await ffi.probeHardwareCapabilities();
      } catch (_) {}
      try {
        ocrStatus = await ffi.getOcrEngineStatus(modelsDir: modelsDir);
      } catch (_) {}
      try {
        packs = await ffi.listCuratedStarterPacks();
      } catch (_) {}
      if (_disposed) {
        return;
      }
      state = state.copyWith(
        modelsDirPath: modelsDir,
        models: list,
        hardwareReport: hw,
        ocrEngineStatus: ocrStatus,
        curatedPacks: packs,
        isLoading: false,
      );
      if (ocrStatus != null) {
        ref
            .read(libraryControllerProvider.notifier)
            .applyExternalOcrStatus(ocrStatus);
      }
    } catch (err) {
      if (!_disposed) {
        state = state.copyWith(
          isLoading: false,
          errorMessage: quiet ? null : 'Failed to load model catalog: $err',
        );
      }
    }
  }

  /// Computes local SHA-256 hex digest of [filePath] offline via native Rust FFI.
  Future<String?> computeFileSha256(String filePath) async {
    try {
      return await ref.read(docIntelFfiProvider).computeFileSha256(path: filePath);
    } catch (_) {
      return null;
    }
  }

  /// Re-queries models + OCR backend readiness after any mutation and syncs [LibraryController] (`1.1.2`).
  Future<(List<FfiInstalledModelRecord>, FfiOcrEngineStatus?)>
      _refreshCatalogAndStatus(
    DocIntelFfiService ffi,
    String modelsDir,
  ) async {
    final List<FfiInstalledModelRecord> updated =
        await ffi.listInstalledModels(modelsDir: modelsDir);
    FfiOcrEngineStatus? ocrStatus = state.ocrEngineStatus;
    try {
      ocrStatus = await ffi.getOcrEngineStatus(modelsDir: modelsDir);
    } catch (_) {}
    if (!_disposed && ocrStatus != null) {
      ref
          .read(libraryControllerProvider.notifier)
          .applyExternalOcrStatus(ocrStatus);
    }
    return (updated, ocrStatus);
  }

  /// Instantly re-probes OCR readiness (`getOcrEngineStatus`) across Models and Library (`1.1.2`).
  Future<FfiOcrEngineStatus?> refreshOcrStatus() async {
    try {
      final String modelsDir = await _ensureModelsDir();
      if (_disposed) {
        return null;
      }
      final FfiOcrEngineStatus status =
          await ref.read(docIntelFfiProvider).getOcrEngineStatus(
                modelsDir: modelsDir,
              );
      if (_disposed) {
        return null;
      }
      state = state.copyWith(
        modelsDirPath: modelsDir,
        ocrEngineStatus: status,
        statusMessage: status.ready
            ? 'OCR backend ready (${status.activeBackend}, ${status.supportedLanguages.length} lang(s)).'
            : (status.diagnosticMessage ?? 'OCR setup still incomplete.'),
        clearMessages: true,
      );
      ref
          .read(libraryControllerProvider.notifier)
          .applyExternalOcrStatus(status);
      return status;
    } catch (err) {
      if (!_disposed) {
        state = state.copyWith(
          errorMessage: 'OCR readiness check failed: $err',
        );
      }
      return null;
    }
  }

  /// Verifies and activates detected local Tesseract CLI fallback immediately (`1.1.2`).
  Future<void> activateTesseractFallback() async {
    final FfiOcrEngineStatus? status = await refreshOcrStatus();
    if (_disposed || status == null) {
      return;
    }
    if (status.tesseractAvailable) {
      final String langs = status.supportedLanguages.isEmpty
          ? 'default'
          : status.supportedLanguages.join(', ');
      state = state.copyWith(
        ocrEngineStatus: status,
        statusMessage:
            'Local Tesseract CLI active (${status.tesseractBinaryPath ?? 'detected'} · languages: $langs).',
        clearMessages: true,
      );
    } else {
      state = state.copyWith(
        errorMessage: status.diagnosticMessage ??
            'Local Tesseract binary was not detected on this device.',
      );
    }
  }

  /// Downloads a specific curated starter pack with optional inline Offline Lock unlock.
  Future<void> downloadStarterPack({
    required FfiCuratedStarterPack pack,
    required bool offlineLockEnabled,
    bool unlockOfflineLock = false,
  }) async {
    if (state.activeDownloadJobId != null) {
      return;
    }
    bool effectiveLock = offlineLockEnabled;
    if (effectiveLock && unlockOfflineLock) {
      await ref.read(appSettingsProvider.notifier).setOfflineLock(false);
      effectiveLock = false;
    }
    await downloadVerifiedBundle(
      manifestUrl: pack.manifestUrl,
      offlineLockEnabled: effectiveLock,
      userOptInConfirmed: true,
    );
  }

  /// Downloads the device-recommended curated starter pack with optional inline Offline Lock unlock (`1.1.2`).
  Future<void> downloadRecommendedStarterPack({
    required bool offlineLockEnabled,
    bool unlockOfflineLock = false,
  }) async {
    if (state.activeDownloadJobId != null) {
      return;
    }
    if (state.curatedPacks.isEmpty || state.hardwareReport == null) {
      await refresh(quiet: true);
    }
    if (_disposed) {
      return;
    }
    final List<FfiCuratedStarterPack> packs = state.curatedPacks;
    if (packs.isEmpty) {
      state = state.copyWith(
        errorMessage: 'No curated starter packs available in offline catalog.',
      );
      return;
    }
    final FfiModelPackageTier? recTier = state.hardwareReport?.recommendedModelTier;
    final FfiCuratedStarterPack chosen = packs.firstWhere(
      (FfiCuratedStarterPack p) => recTier != null && p.tier == recTier,
      orElse: () => packs.first,
    );
    await downloadStarterPack(
      pack: chosen,
      offlineLockEnabled: offlineLockEnabled,
      unlockOfflineLock: unlockOfflineLock,
    );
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
      final (List<FfiInstalledModelRecord> updated, FfiOcrEngineStatus? ocr) =
          await _refreshCatalogAndStatus(ffi, modelsDir);
      state = state.copyWith(
        modelsDirPath: modelsDir,
        models: updated,
        ocrEngineStatus: ocr,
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
      final (List<FfiInstalledModelRecord> updated, FfiOcrEngineStatus? ocr) =
          await _refreshCatalogAndStatus(ffi, modelsDir);
      state = state.copyWith(
        modelsDirPath: modelsDir,
        models: updated,
        ocrEngineStatus: ocr,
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
      final (List<FfiInstalledModelRecord> updated, FfiOcrEngineStatus? ocr) =
          await _refreshCatalogAndStatus(ffi, modelsDir);
      state = state.copyWith(
        modelsDirPath: modelsDir,
        models: updated,
        ocrEngineStatus: ocr,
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
      final (List<FfiInstalledModelRecord> updated, FfiOcrEngineStatus? ocr) =
          await _refreshCatalogAndStatus(ffi, modelsDir);
      state = state.copyWith(
        modelsDirPath: modelsDir,
        models: updated,
        ocrEngineStatus: ocr,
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

  /// Performs a streaming opt-in HTTPS manifest + model bundle download when Offline Lock is disabled.
  Future<void> downloadVerifiedBundle({
    required String manifestUrl,
    required bool offlineLockEnabled,
    required bool userOptInConfirmed,
  }) async {
    if (state.activeDownloadJobId != null) {
      return;
    }
    final String jobId = 'model-dl-${DateTime.now().microsecondsSinceEpoch}';
    state = state.copyWith(
      isBusy: true,
      activeDownloadJobId: jobId,
      downloadedBytes: 0,
      clearDownloadTotal: true,
      clearMessages: true,
    );
    try {
      final String modelsDir = await _ensureModelsDir();
      if (_disposed) {
        return;
      }
      final DocIntelFfiService ffi = ref.read(docIntelFfiProvider);
      final Completer<void> done = Completer<void>();
      FfiInstalledModelRecord? finishedRec;
      Object? streamErr;

      _downloadSub = ffi
          .streamDownloadVerifiedModelBundle(
            jobId: jobId,
            modelsDir: modelsDir,
            manifestUrl: manifestUrl,
            offlineLockEnabled: offlineLockEnabled,
            userOptInConfirmed: userOptInConfirmed,
          )
          .listen(
            (FfiModelDownloadEvent ev) {
              if (_disposed) {
                return;
              }
              switch (ev) {
                case FfiModelDownloadEvent_Started():
                  break;
                case FfiModelDownloadEvent_Progress(
                    :final String packageId,
                    :final String fileRelPath,
                    :final BigInt bytesDownloaded,
                    :final BigInt? totalBytes,
                  ):
                  state = state.copyWith(
                    downloadPackageId: packageId,
                    downloadFileRelPath: fileRelPath,
                    downloadedBytes: bytesDownloaded.toInt(),
                    downloadTotalBytes: totalBytes?.toInt(),
                    clearDownloadTotal: totalBytes == null,
                  );
                case FfiModelDownloadEvent_Finished(:final FfiInstalledModelRecord record):
                  finishedRec = record;
              }
            },
            onError: (Object err) {
              _downloadSub = null;
              streamErr = err;
              if (!done.isCompleted) {
                done.complete();
              }
            },
            onDone: () {
              _downloadSub = null;
              if (!done.isCompleted) {
                done.complete();
              }
            },
            cancelOnError: true,
          );

      await done.future;
      if (_disposed) {
        return;
      }
      if (streamErr != null) {
        state = state.copyWith(
          isBusy: false,
          clearActiveDownload: true,
          errorMessage: 'Model download blocked or failed: $streamErr',
        );
        return;
      }

      final (List<FfiInstalledModelRecord> updated, FfiOcrEngineStatus? ocrStatus) =
          await _refreshCatalogAndStatus(ffi, modelsDir);
      if (_disposed) {
        return;
      }
      if (ocrStatus != null) {
        ref
            .read(libraryControllerProvider.notifier)
            .applyExternalOcrStatus(ocrStatus);
      }
      final FfiInstalledModelRecord? rec = finishedRec;
      if (rec == null) {
        state = state.copyWith(
          modelsDirPath: modelsDir,
          models: updated,
          ocrEngineStatus: ocrStatus,
          isBusy: false,
          clearActiveDownload: true,
          errorMessage:
              'Model download did not complete (no verified bundle installed). Check your network connection or import a local bundle.',
        );
        return;
      }
      state = state.copyWith(
        modelsDirPath: modelsDir,
        models: updated,
        ocrEngineStatus: ocrStatus,
        isBusy: false,
        clearActiveDownload: true,
        statusMessage:
            'Downloaded & verified ${rec.packageId} (${rec.version}).',
      );
    } catch (err) {
      if (!_disposed) {
        state = state.copyWith(
          isBusy: false,
          clearActiveDownload: true,
          errorMessage: 'Model download blocked or failed: $err',
        );
      }
    }
  }

  /// Requests cooperative cancellation of an active streaming model download.
  Future<void> cancelActiveDownload() async {
    final String? jobId = state.activeDownloadJobId;
    if (jobId == null || jobId.isEmpty) {
      return;
    }
    try {
      await ref.read(docIntelFfiProvider).cancelJob(jobId);
    } catch (_) {
      // Cooperative cancel best-effort.
    }
  }
}

final NotifierProvider<ModelsController, ModelsState> modelsControllerProvider =
    NotifierProvider<ModelsController, ModelsState>(ModelsController.new);
