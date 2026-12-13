import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';

import 'core/config/app_info.dart';
import 'core/layout/breakpoints.dart';
import 'core/theme/app_theme.dart';
import 'core/theme/app_tokens.dart';
import 'core/theme/theme_controller.dart';

/// Root router provider; expanded with feature routes in Subphase 1.2.2.
final Provider<GoRouter> appRouterProvider = Provider<GoRouter>((Ref ref) {
  return GoRouter(
    initialLocation: '/',
    routes: <RouteBase>[
      GoRoute(
        path: '/',
        name: 'home',
        builder: (BuildContext context, GoRouterState state) {
          return const _FoundationHomeScreen();
        },
      ),
    ],
  );
});

/// Root application widget using Material 3 adaptive themes, Riverpod, and go_router.
class DocIntelApp extends ConsumerWidget {
  const DocIntelApp({super.key});

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final GoRouter router = ref.watch(appRouterProvider);
    final ThemeMode themeMode = ref.watch(themeModeProvider);

    return MaterialApp.router(
      title: AppInfo.appName,
      debugShowCheckedModeBanner: false,
      theme: AppTheme.light(),
      darkTheme: AppTheme.dark(),
      themeMode: themeMode,
      routerConfig: router,
    );
  }
}

class _FoundationHomeScreen extends ConsumerWidget {
  const _FoundationHomeScreen();

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final ColorScheme colors = Theme.of(context).colorScheme;
    final TextTheme text = Theme.of(context).textTheme;
    final DocIntelSemanticColors semantic =
        Theme.of(context).extension<DocIntelSemanticColors>() ??
            DocIntelSemanticColors.light;
    final ThemeMode themeMode = ref.watch(themeModeProvider);
    final WindowSizeClass sizeClass = AdaptiveLayout.of(context);

    return Scaffold(
      appBar: AppBar(
        title: const Text(AppInfo.appName),
        actions: <Widget>[
          IconButton(
            key: const Key('theme-cycle-button'),
            tooltip: 'Switch theme (${themeMode.label})',
            onPressed: () =>
                ref.read(themeModeProvider.notifier).cycleThemeMode(),
            icon: Icon(themeMode.icon),
          ),
        ],
      ),
      body: SafeArea(
        child: Center(
          child: SingleChildScrollView(
            padding: AdaptiveLayout.contentPadding(sizeClass),
            child: ConstrainedBox(
              constraints: const BoxConstraints(maxWidth: 720),
              child: Card(
                child: Padding(
                  padding: const EdgeInsets.all(AppTokens.spaceLg),
                  child: Column(
                    mainAxisSize: MainAxisSize.min,
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: <Widget>[
                      Row(
                        children: <Widget>[
                          Icon(
                            Icons.shield_outlined,
                            color: semantic.offlineVerified,
                            semanticLabel: 'Local-first privacy shield',
                          ),
                          const SizedBox(width: AppTokens.spaceSm),
                          Expanded(
                            child: Text(
                              AppInfo.appSubtitle,
                              style: text.titleLarge,
                            ),
                          ),
                        ],
                      ),
                      const SizedBox(height: AppTokens.spaceMd),
                      Text(
                        'All document processing, OCR, and AI inference run 100% locally with zero document-data egress.',
                        style: text.bodyMedium?.copyWith(
                          color: colors.onSurfaceVariant,
                        ),
                      ),
                      const SizedBox(height: AppTokens.spaceMd),
                      Wrap(
                        spacing: AppTokens.spaceSm,
                        runSpacing: AppTokens.spaceSm,
                        children: AppInfo.targetPlatforms
                            .map(
                              (String platform) => Chip(
                                label: Text(platform),
                              ),
                            )
                            .toList(growable: false),
                      ),
                    ],
                  ),
                ),
              ),
            ),
          ),
        ),
      ),
    );
  }
}
