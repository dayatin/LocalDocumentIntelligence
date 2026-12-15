import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';

import '../../features/batch/batch_screen.dart';
import '../../features/library/library_screen.dart';
import '../../features/models/models_screen.dart';
import '../../features/ocr_convert/ocr_convert_screen.dart';
import '../../features/settings/settings_screen.dart';
import '../../features/viewer/document_viewer_screen.dart';
import '../platform/file_picker_service.dart';
import 'adaptive_scaffold.dart';
import 'app_destinations.dart';

/// Route arguments passed when launching [DocumentViewerScreen].
class ViewerLaunchArgs {
  const ViewerLaunchArgs({
    required this.filePath,
    required this.displayName,
    this.initialPageIndex = 0,
    this.mimeType,
    this.docId,
    this.workspaceDirPath,
  });

  final String filePath;
  final String displayName;
  final int initialPageIndex;
  final String? mimeType;
  final String? docId;
  final String? workspaceDirPath;
}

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
          return AdaptiveShellScaffold(
            navigationShell: navigationShell,
            location: state.uri.path,
          );
        },
        branches: <StatefulShellBranch>[
          StatefulShellBranch(
            routes: <RouteBase>[
              GoRoute(
                path: AppDestination.library.path,
                name: AppDestination.library.name,
                builder: (BuildContext context, GoRouterState state) =>
                    const LibraryScreen(),
                routes: <RouteBase>[
                  GoRoute(
                    path: 'viewer',
                    name: 'viewer',
                    builder: (BuildContext context, GoRouterState state) {
                      final Object? extra = state.extra;
                      if (extra is ViewerLaunchArgs) {
                        return DocumentViewerScreen(
                          filePath: extra.filePath,
                          displayName: extra.displayName,
                          initialPageIndex: extra.initialPageIndex,
                          mimeType: extra.mimeType,
                          docId: extra.docId,
                          workspaceDirPath: extra.workspaceDirPath,
                        );
                      }
                      if (extra is SelectedDocumentFile) {
                        return DocumentViewerScreen(
                          filePath: extra.path,
                          displayName: extra.name,
                        );
                      }
                      final String path =
                          state.uri.queryParameters['path'] ?? '';
                      final String name =
                          state.uri.queryParameters['name'] ?? 'Document Viewer';
                      final int pageIndex = int.tryParse(
                            state.uri.queryParameters['page'] ?? '',
                          ) ??
                          0;
                      final String? mime =
                          state.uri.queryParameters['mime'];
                      return DocumentViewerScreen(
                        filePath: path,
                        displayName: name,
                        initialPageIndex: pageIndex,
                        mimeType: mime,
                      );
                    },
                  ),
                ],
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
          StatefulShellBranch(
            routes: <RouteBase>[
              GoRoute(
                path: AppDestination.ocrConvert.path,
                name: AppDestination.ocrConvert.name,
                builder: (BuildContext context, GoRouterState state) =>
                    const OcrConvertScreen(),
              ),
            ],
          ),
        ],
      ),
    ],
  );
});
