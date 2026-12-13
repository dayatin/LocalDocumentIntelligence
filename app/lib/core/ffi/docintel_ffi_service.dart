import 'dart:io';

import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart';

import 'generated/api.dart' as ffi_api;
import 'generated/frb_generated.dart';

export 'generated/api.dart'
    show
        FfiBufferEcho,
        FfiDeviceTier,
        FfiJobEvent,
        FfiJobEvent_Cancelled,
        FfiJobEvent_Completed,
        FfiJobEvent_Progress,
        FfiJobEvent_Started,
        FfiResourceLimits,
        FfiSubsystemInfo;

/// Typed Dart facade wrapping the generated `flutter_rust_bridge` v2 Rust bindings.
class DocIntelFfiService {
  DocIntelFfiService();

  static bool _initialized = false;
  static Future<void>? _initFuture;

  /// Initializes the Rust FFI bridge idempotently.
  Future<void> ensureInitialized({ExternalLibrary? externalLibrary}) async {
    if (_initialized) {
      return;
    }
    _initFuture ??= _initializeInternal(externalLibrary: externalLibrary);
    await _initFuture;
  }

  Future<void> _initializeInternal({ExternalLibrary? externalLibrary}) async {
    try {
      final ExternalLibrary? resolved =
          externalLibrary ?? _resolveDefaultLibrary();
      await RustLib.init(externalLibrary: resolved);
      _initialized = true;
    } catch (err) {
      _initFuture = null;
      rethrow;
    }
  }

  /// Resolves the local dynamic library when running from a packaged desktop bundle
  /// or local Cargo build directory. Returns `null` on iOS/Android where FRB handles loading.
  static ExternalLibrary? _resolveDefaultLibrary() {
    if (Platform.isAndroid || Platform.isIOS) {
      return null;
    }
    final String libFile = switch (Platform.operatingSystem) {
      'windows' => 'docintel_ffi.dll',
      'macos' => 'libdocintel_ffi.dylib',
      'linux' => 'libdocintel_ffi.so',
      _ => '',
    };
    if (libFile.isEmpty) {
      return null;
    }
    final List<String> candidates = <String>[
      libFile,
      'lib/$libFile',
      'target/release/$libFile',
      'target/debug/$libFile',
      '../target/release/$libFile',
      '../target/debug/$libFile',
    ];
    for (final String candidate in candidates) {
      if (File(candidate).existsSync()) {
        return ExternalLibrary.open(candidate);
      }
    }
    return null;
  }

  /// Resets initialization flag in tests when disposing `RustLib`.
  static void resetForTest() {
    _initialized = false;
    _initFuture = null;
    RustLib.dispose();
  }

  Future<List<ffi_api.FfiSubsystemInfo>> getRuntimeTopology() async {
    await ensureInitialized();
    return ffi_api.getRuntimeTopology();
  }

  Future<ffi_api.FfiResourceLimits> getDefaultResourceLimits(
    ffi_api.FfiDeviceTier tier,
  ) async {
    await ensureInitialized();
    return ffi_api.getDefaultResourceLimits(tier: tier);
  }

  Future<void> validateImageDimensions(
    ffi_api.FfiDeviceTier tier, {
    required int width,
    required int height,
  }) async {
    await ensureInitialized();
    return ffi_api.validateImageDimensionsFfi(
      tier: tier,
      width: width,
      height: height,
    );
  }

  Future<void> validateRelativePath(String relPath) async {
    await ensureInitialized();
    return ffi_api.validateRelativePathFfi(relPath: relPath);
  }

  Future<ffi_api.FfiBufferEcho> echoZeroCopyBuffer(Uint8List bytes) async {
    await ensureInitialized();
    return ffi_api.echoZeroCopyBuffer(bytes: bytes);
  }

  Stream<ffi_api.FfiJobEvent> runCancellableProbeStream({
    required String jobId,
    required int totalSteps,
    int stepDelayMs = 10,
  }) async* {
    await ensureInitialized();
    yield* ffi_api.runCancellableProbeStream(
      jobId: jobId,
      totalSteps: totalSteps,
      stepDelayMs: stepDelayMs,
    );
  }

  Future<bool> cancelJob(String jobId) async {
    await ensureInitialized();
    return ffi_api.cancelJob(jobId: jobId);
  }
}

final Provider<DocIntelFfiService> docIntelFfiProvider =
    Provider<DocIntelFfiService>((Ref ref) => DocIntelFfiService());
