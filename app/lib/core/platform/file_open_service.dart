import 'dart:io';

import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

/// Raw CLI file arguments supplied by desktop OS runners on startup (`v1.1-1.2.1`).
final Provider<List<String>> initialFileOpenArgsProvider =
    Provider<List<String>>((Ref ref) => const <String>[]);

/// Normalizes a local filesystem path or `file://` URI into an OS path,
/// rejecting remote URLs, UNC shares (`\\server\share`), and non-local URIs.
String? normalizeLocalFilePath(String raw) {
  final String trimmed = raw.trim();
  if (trimmed.isEmpty) {
    return null;
  }
  String candidate = trimmed;
  if (trimmed.toLowerCase().startsWith('file://')) {
    final Uri? uri = Uri.tryParse(trimmed);
    if (uri == null ||
        uri.scheme.toLowerCase() != 'file' ||
        uri.host.isNotEmpty) {
      return null;
    }
    try {
      candidate = uri.toFilePath();
    } on UnsupportedError {
      return null;
    }
  } else {
    // Reject URL schemes other than Windows drive prefixes (`C:\...`).
    final int colon = trimmed.indexOf(':');
    if (colon > 1 && trimmed.contains('://')) {
      return null;
    }
  }

  final String normalized = Platform.isWindows
      ? candidate.trim().replaceAll('/', '\\')
      : candidate.trim();
  if (normalized.isEmpty ||
      normalized.startsWith(r'\\') ||
      normalized.startsWith('//')) {
    return null;
  }
  return normalized;
}

/// Bridges native OS "Open With DocIntel" file activation events (`dev.docintel/file_open`)
/// and CLI file arguments to `DocIntelApp` deep-link routing (`v1.1-1.2.1`).
class FileOpenBridge {
  FileOpenBridge._();

  static const MethodChannel channel = MethodChannel('dev.docintel/file_open');

  static const Set<String> supportedExtensions = <String>{
    'pdf',
    'png',
    'jpg',
    'jpeg',
    'tif',
    'tiff',
    'webp',
    'bmp',
  };

  static Future<void> Function(List<String> paths)? _handler;
  static bool _installed = false;

  static void _ensureInstalled() {
    if (_installed) {
      return;
    }
    _installed = true;
    channel.setMethodCallHandler((MethodCall call) async {
      if (call.method == 'openFiles') {
        final dynamic args = call.arguments;
        final List<String> raw = args is List
            ? args.whereType<String>().toList(growable: false)
            : const <String>[];
        final List<String> valid = normalizeDocumentPaths(raw);
        if (valid.isNotEmpty && _handler != null) {
          await _handler!(valid);
          return valid.length;
        }
        return 0;
      }
      return 0;
    });
  }

  /// Registers the active app callback for runtime `openFiles` events.
  static void setOpenHandler(
    Future<void> Function(List<String> paths)? handler,
  ) {
    _ensureInstalled();
    _handler = handler;
  }

  /// Pulls any file URLs queued before Dart initialization (e.g., macOS Finder launch).
  static Future<List<String>> consumePendingNativeFiles() async {
    try {
      final List<String>? pending =
          await channel.invokeListMethod<String>('consumePendingFiles');
      if (pending == null || pending.isEmpty) {
        return const <String>[];
      }
      return normalizeDocumentPaths(pending);
    } on MissingPluginException {
      return const <String>[];
    } on PlatformException {
      return const <String>[];
    }
  }

  /// Filters CLI/OS inputs to unique, existing, supported local document files.
  static List<String> normalizeDocumentPaths(List<String> rawInputs) {
    if (rawInputs.isEmpty) {
      return const <String>[];
    }
    final List<String> out = <String>[];
    final Set<String> seen = <String>{};
    for (final String raw in rawInputs) {
      final String trimmed = raw.trim();
      if (trimmed.isEmpty || trimmed.startsWith('-')) {
        continue;
      }
      final String? canonical = normalizeLocalFilePath(trimmed);
      if (canonical == null) {
        continue;
      }
      final String dedupKey =
          Platform.isWindows ? canonical.toLowerCase() : canonical;
      if (!seen.add(dedupKey)) {
        continue;
      }
      final File file = File(canonical);
      if (!file.existsSync() || Directory(canonical).existsSync()) {
        continue;
      }
      final String name = canonical.split(RegExp(r'[/\\]')).last;
      final int dot = name.lastIndexOf('.');
      final String ext = dot > 0 ? name.substring(dot + 1).toLowerCase() : '';
      if (!supportedExtensions.contains(ext)) {
        continue;
      }
      out.add(canonical);
    }
    return out;
  }
}
