import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';

import '../../features/batch/batch_screen.dart';
import '../../features/library/library_screen.dart';
import '../../features/models/models_screen.dart';
import '../../features/settings/settings_screen.dart';
import 'adaptive_scaffold.dart';
import 'app_destinations.dart';

/// Root declarative router with stateful multi-branch adaptive shell.
final Provider<GoRouter> appRouterProvider = Provider<GoRouter>((Ref ref) {
  return GoRouter(
    initialLocation: AppDestination.library.path,
    routes: <RouteBase>[
      StatefulShellRoute.indexedStack(
        builder: (
          BuildContext context,
          GoRouterState state,
          StatefulNavigationShell navigationShell,
        ) {
          return AdaptiveShellScaffold(navigationShell: navigationShell);
        },
        branches: <StatefulShellBranch>[
          StatefulShellBranch(
            routes: <RouteBase>[
              GoRoute(
                path: AppDestination.library.path,
                name: AppDestination.library.name,
                builder: (BuildContext context, GoRouterState state) =>
                    const LibraryScreen(),
              ),
            ],
          ),
          StatefulShellBranch(
            routes: <RouteBase>[
              GoRoute(
                path: AppDestination.batch.path,
                name: AppDestination.batch.name,
                builder: (BuildContext context, GoRouterState state) =>
                    const BatchScreen(),
              ),
            ],
          ),
          StatefulShellBranch(
            routes: <RouteBase>[
              GoRoute(
                path: AppDestination.models.path,
                name: AppDestination.models.name,
                builder: (BuildContext context, GoRouterState state) =>
                    const ModelsScreen(),
              ),
            ],
          ),
          StatefulShellBranch(
            routes: <RouteBase>[
              GoRoute(
                path: AppDestination.settings.path,
                name: AppDestination.settings.name,
                builder: (BuildContext context, GoRouterState state) =>
                    const SettingsScreen(),
              ),
            ],
          ),
        ],
      ),
    ],
  );
});
