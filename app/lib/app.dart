import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';

import 'core/config/app_info.dart';
import 'core/navigation/app_router.dart';
import 'core/settings/app_settings_controller.dart';
import 'core/theme/app_theme.dart';
import 'core/theme/theme_controller.dart';

/// Root application widget using Material 3 adaptive themes, Riverpod, go_router,
/// and startup hydration of persisted SQLite preferences (`REQ-UX-008`).
class DocIntelApp extends ConsumerStatefulWidget {
  const DocIntelApp({super.key});

  @override
  ConsumerState<DocIntelApp> createState() => _DocIntelAppState();
}

class _DocIntelAppState extends ConsumerState<DocIntelApp> {
  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (mounted) {
        unawaited(ref.read(appSettingsProvider.notifier).hydrate());
      }
    });
  }

  @override
  Widget build(BuildContext context) {
    final GoRouter router = ref.watch(appRouterProvider);
    final ThemeMode themeMode = ref.watch(themeModeProvider);
    final bool highContrast =
        ref.watch(appSettingsProvider).highContrastEnabled;

    return MaterialApp.router(
      title: AppInfo.appName,
      debugShowCheckedModeBanner: false,
      theme: highContrast ? AppTheme.highContrastLight() : AppTheme.light(),
      darkTheme: highContrast ? AppTheme.highContrastDark() : AppTheme.dark(),
      highContrastTheme: AppTheme.highContrastLight(),
      highContrastDarkTheme: AppTheme.highContrastDark(),
      themeMode: themeMode,
      routerConfig: router,
    );
  }
}
