import 'dart:io';

import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:path_provider/path_provider.dart';

/// App-private directory layout isolating databases, blobs, models, cache, and temp files.
class AppPaths {
  const AppPaths({
    required this.dataDir,
    required this.modelsDir,
    required this.cacheDir,
    required this.tempDir,
  });

  /// Persistent app-private directory for SQLite databases and document blobs.
  final Directory dataDir;

  /// App-private directory storing verified local AI/OCR models and language packs.
  final Directory modelsDir;

  /// Bounded render/thumbnail cache directory.
  final Directory cacheDir;

  /// Scoped temporary workspace root (cleaned up via [withTempWorkspace]).
  final Directory tempDir;

  /// Ensures all required app-private directories exist.
  Future<void> ensureCreated() async {
    await dataDir.create(recursive: true);
    await modelsDir.create(recursive: true);
    await cacheDir.create(recursive: true);
    await tempDir.create(recursive: true);
  }

  /// Creates an isolated job directory inside [tempDir] and guarantees deterministic
  /// recursive cleanup in `finally` even when an exception occurs.
  Future<T> withTempWorkspace<T>(
    String jobKey,
    Future<T> Function(Directory workspace) action,
  ) async {
    final String sanitized = jobKey.replaceAll(RegExp(r'[^A-Za-z0-9_-]'), '_');
    final String suffix = DateTime.now().microsecondsSinceEpoch.toString();
    final Directory workspace = Directory(
      '${tempDir.path}${Platform.pathSeparator}${sanitized}_$suffix',
    );
    await workspace.create(recursive: true);
    try {
      return await action(workspace);
    } finally {
      if (await workspace.exists()) {
        await workspace.delete(recursive: true);
      }
    }
  }

  /// Removes leftover temporary subdirectories from prior interrupted runs.
  Future<int> purgeStaleTempDirs() async {
    if (!await tempDir.exists()) {
      return 0;
    }
    int deleted = 0;
    await for (final FileSystemEntity entity in tempDir.list()) {
      await entity.delete(recursive: true);
      deleted++;
    }
    return deleted;
  }
}

/// Resolves OS app-private directories using `path_provider` or a custom test root.
class AppPathResolver {
  AppPathResolver({
    Future<Directory> Function()? supportDirProvider,
    Future<Directory> Function()? tempDirProvider,
  })  : _supportDirProvider =
            supportDirProvider ?? getApplicationSupportDirectory,
        _tempDirProvider = tempDirProvider ?? getTemporaryDirectory;

  /// Creates a deterministic resolver rooted at [baseDir] (for tests/sandboxes).
  factory AppPathResolver.rootedAt(Directory baseDir) {
    return AppPathResolver(
      supportDirProvider: () async =>
          Directory('${baseDir.path}${Platform.pathSeparator}support'),
      tempDirProvider: () async =>
          Directory('${baseDir.path}${Platform.pathSeparator}tmp'),
    );
  }

  final Future<Directory> Function() _supportDirProvider;
  final Future<Directory> Function() _tempDirProvider;

  Future<AppPaths> resolve({bool create = true}) async {
    final Directory supportRoot = await _supportDirProvider();
    final Directory tempRoot = await _tempDirProvider();
    final String sep = Platform.pathSeparator;

    final AppPaths paths = AppPaths(
      dataDir: Directory('${supportRoot.path}${sep}data'),
      modelsDir: Directory('${supportRoot.path}${sep}models'),
      cacheDir: Directory('${tempRoot.path}${sep}docintel_cache'),
      tempDir: Directory('${tempRoot.path}${sep}docintel_tmp'),
    );
    if (create) {
      await paths.ensureCreated();
    }
    return paths;
  }
}

final Provider<AppPathResolver> appPathResolverProvider =
    Provider<AppPathResolver>((Ref ref) => AppPathResolver());

final FutureProvider<AppPaths> appPathsProvider =
    FutureProvider<AppPaths>((Ref ref) async {
  final AppPathResolver resolver = ref.watch(appPathResolverProvider);
  return resolver.resolve();
});
