import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';

import 'core/config/app_info.dart';
import 'core/ffi/docintel_ffi_service.dart';
import 'core/navigation/app_router.dart';
import 'core/platform/file_open_service.dart';
import 'core/settings/app_settings_controller.dart';
import 'core/settings/processing_profile_controller.dart';
import 'core/theme/app_theme.dart';
import 'core/theme/theme_controller.dart';
import 'features/library/library_controller.dart';

/// Root application widget using Material 3 adaptive themes, Riverpod, go_router,
/// startup SQLite hydration, and OS file/CLI deep-link routing (`REQ-UX-008`, `v1.1-1.2.1`).
class DocIntelApp extends ConsumerStatefulWidget {
  const DocIntelApp({super.key});

  @override
  ConsumerState<DocIntelApp> createState() => _DocIntelAppState();
}

class _DocIntelAppState extends ConsumerState<DocIntelApp> {
  Future<void> Function(List<String> paths)? _openHandler;

  @override
  void initState() {
    super.initState();
    _openHandler = _openExternalPaths;
    FileOpenBridge.setOpenHandler(_openHandler);
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (mounted) {
        unawaited(ref.read(appSettingsProvider.notifier).hydrate());
        unawaited(ref.read(processingProfilesProvider.notifier).hydrate());
        unawaited(_initializeDeepLinkOpen());
      }
    });
  }

  @override
  void dispose() {
    FileOpenBridge.setOpenHandler(null);
    _openHandler = null;
    super.dispose();
  }

  Future<void> _initializeDeepLinkOpen() async {
    final List<String> resolvedCli = FileOpenBridge.normalizeDocumentPaths(
      ref.read(initialFileOpenArgsProvider),
    );
    if (resolvedCli.isNotEmpty) {
      await _openExternalPaths(resolvedCli);
      return;
    }
    final List<String> pendingNative =
        await FileOpenBridge.consumePendingNativeFiles();
    if (!mounted || pendingNative.isEmpty) {
      return;
    }
    await _openExternalPaths(pendingNative);
  }

  Future<void> _openExternalPaths(List<String> validPaths) async {
    if (!mounted || validPaths.isEmpty) {
      return;
    }
    final LibraryController libraryCtrl =
        ref.read(libraryControllerProvider.notifier);
    FfiLibraryDocument? firstDoc;
    for (final String path in validPaths) {
      final FfiLibraryDocument? imported = await libraryCtrl.importFilePath(path);
      firstDoc ??= imported;
    }
    if (!mounted) {
      return;
    }
    final String firstPath = validPaths.first;
    final String fallbackTitle = firstPath.split(RegExp(r'[/\\]')).last;
    final String wsDir = ref.read(libraryControllerProvider).workspaceDirPath;
    ref.read(appRouterProvider).goNamed(
          'viewer',
          extra: firstDoc != null
              ? ViewerLaunchArgs(
                  filePath: firstDoc.absoluteBlobPath,
                  displayName: firstDoc.title,
                  mimeType: firstDoc.mimeType,
                  docId: firstDoc.id,
                  workspaceDirPath: wsDir.isEmpty ? null : wsDir,
                )
              : ViewerLaunchArgs(
                  filePath: firstPath,
                  displayName: fallbackTitle.isEmpty ? 'Document' : fallbackTitle,
                ),
        );
  }

  @override
  Widget build(BuildContext context) {
    final GoRouter router = ref.watch(appRouterProvider);
    final ThemeMode themeMode = ref.watch(themeModeProvider);
    final AppSettingsState settings = ref.watch(appSettingsProvider);
    final bool highContrast = settings.highContrastEnabled;
    final palette = settings.accentPalette;
    final bool readerSepia = settings.readerSepiaEnabled;

    return MaterialApp.router(
      title: AppInfo.appName,
      debugShowCheckedModeBanner: false,
      theme: AppTheme.themeFor(
        brightness: Brightness.light,
        palette: palette,
        highContrast: highContrast,
        readerSepia: readerSepia,
      ),
      darkTheme: AppTheme.themeFor(
        brightness: Brightness.dark,
        palette: palette,
        highContrast: highContrast,
        readerSepia: readerSepia,
      ),
      highContrastTheme: AppTheme.highContrastLight(
        palette: palette,
        readerSepia: readerSepia,
      ),
      highContrastDarkTheme: AppTheme.highContrastDark(
        palette: palette,
        readerSepia: readerSepia,
      ),
      themeMode: themeMode,
      routerConfig: router,
    );
  }
}
