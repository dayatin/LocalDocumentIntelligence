import 'dart:async';

import 'package:flutter/foundation.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';

import '../../features/batch/batch_restoration_controller.dart';
import '../../features/library/library_controller.dart';
import '../../features/library/library_screen.dart' show selectedDocumentsProvider;
import '../layout/breakpoints.dart';
import '../platform/file_picker_service.dart';
import '../settings/app_settings_controller.dart';
import '../theme/app_tokens.dart';
import '../theme/theme_controller.dart';
import 'app_destinations.dart';

/// Adaptive navigation scaffold switching between bottom [NavigationBar] on mobile
/// and [NavigationRail] on tablet/desktop, with desktop keyboard shortcuts.
class AdaptiveShellScaffold extends ConsumerStatefulWidget {
  const AdaptiveShellScaffold({
    required this.navigationShell,
    this.location = '/library',
    super.key,
  });

  final StatefulNavigationShell navigationShell;
  final String location;

  @override
  ConsumerState<AdaptiveShellScaffold> createState() =>
      _AdaptiveShellScaffoldState();
}

class _AdaptiveShellScaffoldState extends ConsumerState<AdaptiveShellScaffold> {
  final FocusNode _shellFocusNode = FocusNode(debugLabel: 'AdaptiveShellFocus');

  @override
  void dispose() {
    _shellFocusNode.dispose();
    super.dispose();
  }

  void _goBranch(int index) {
    widget.navigationShell.goBranch(
      index,
      initialLocation: index == widget.navigationShell.currentIndex,
    );
    // Keep keyboard shortcuts active after switching away from an unfocused branch.
    _shellFocusNode.requestFocus();
  }

  Future<void> _importDocumentsFromShell() async {
    final List<SelectedDocumentFile> files =
        await ref.read(filePickerServiceProvider).pickDocuments();
    if (!mounted || files.isEmpty) {
      return;
    }
    ref.read(selectedDocumentsProvider.notifier).setFiles(files);
    await ref.read(libraryControllerProvider.notifier).importPickedFiles(files);
    if (mounted) {
      _goBranch(0);
    }
  }

  Future<void> _queueBatchScansFromShell() async {
    _goBranch(1);
    await ref.read(batchRestorationProvider.notifier).pickImages();
  }

  Widget _buildDesktopMenuBar(AppSettingsState settings) {
    final bool isMac = defaultTargetPlatform == TargetPlatform.macOS;
    return Container(
      decoration: BoxDecoration(
        color: Theme.of(context).colorScheme.surfaceContainerLow,
        border: Border(
          bottom: BorderSide(
            color: Theme.of(context).colorScheme.outlineVariant,
          ),
        ),
      ),
      child: Row(
        children: <Widget>[
          Expanded(
            child: MenuBar(
              key: const Key('desktop-menu-bar'),
              style: const MenuStyle(
                elevation: WidgetStatePropertyAll<double>(0),
                backgroundColor:
                    WidgetStatePropertyAll<Color>(Colors.transparent),
              ),
              children: <Widget>[
                SubmenuButton(
                  key: const Key('desktop-menu-file'),
                  menuChildren: <Widget>[
                    MenuItemButton(
                      key: const Key('desktop-menu-import'),
                      leadingIcon: const Icon(Icons.file_open_outlined, size: 18),
                      shortcut: SingleActivator(
                        LogicalKeyboardKey.keyO,
                        control: !isMac,
                        meta: isMac,
                      ),
                      onPressed: () {
                        unawaited(_importDocumentsFromShell());
                      },
                      child: const Text('Import Documents...'),
                    ),
                    MenuItemButton(
                      key: const Key('desktop-menu-batch-add'),
                      leadingIcon:
                          const Icon(Icons.add_photo_alternate_outlined, size: 18),
                      onPressed: () {
                        unawaited(_queueBatchScansFromShell());
                      },
                      child: const Text('Queue Scans for Batch...'),
                    ),
                    MenuItemButton(
                      key: const Key('desktop-menu-refresh'),
                      leadingIcon: const Icon(Icons.refresh_outlined, size: 18),
                      onPressed: () {
                        _goBranch(0);
                        unawaited(
                          ref.read(libraryControllerProvider.notifier).refresh(),
                        );
                      },
                      child: const Text('Refresh Workspace'),
                    ),
                  ],
                  child: const Text('File'),
                ),
                SubmenuButton(
                  key: const Key('desktop-menu-navigate'),
                  menuChildren: <Widget>[
                    MenuItemButton(
                      key: const Key('desktop-menu-nav-library'),
                      shortcut: SingleActivator(
                        LogicalKeyboardKey.digit1,
                        control: !isMac,
                        meta: isMac,
                      ),
                      onPressed: () => _goBranch(0),
                      child: const Text('Open Library Workspace'),
                    ),
                    MenuItemButton(
                      key: const Key('desktop-menu-nav-batch'),
                      shortcut: SingleActivator(
                        LogicalKeyboardKey.digit2,
                        control: !isMac,
                        meta: isMac,
                      ),
                      onPressed: () => _goBranch(1),
                      child: const Text('Open Batch Queue'),
                    ),
                    MenuItemButton(
                      key: const Key('desktop-menu-nav-models'),
                      shortcut: SingleActivator(
                        LogicalKeyboardKey.digit3,
                        control: !isMac,
                        meta: isMac,
                      ),
                      onPressed: () => _goBranch(2),
                      child: const Text('Open Model Manager'),
                    ),
                    MenuItemButton(
                      key: const Key('desktop-menu-nav-settings'),
                      shortcut: SingleActivator(
                        LogicalKeyboardKey.digit4,
                        control: !isMac,
                        meta: isMac,
                      ),
                      onPressed: () => _goBranch(3),
                      child: const Text('Open Settings'),
                    ),
                    MenuItemButton(
                      key: const Key('desktop-menu-nav-ocr-convert'),
                      shortcut: SingleActivator(
                        LogicalKeyboardKey.digit5,
                        control: !isMac,
                        meta: isMac,
                      ),
                      onPressed: () => _goBranch(4),
                      child: const Text('Open OCR & Convert'),
                    ),
                  ],
                  child: const Text('Navigate'),
                ),
                SubmenuButton(
                  key: const Key('desktop-menu-privacy'),
                  menuChildren: <Widget>[
                    MenuItemButton(
                      key: const Key('desktop-menu-toggle-offline'),
                      leadingIcon: Icon(
                        settings.offlineLockEnabled
                            ? Icons.lock_outline
                            : Icons.lock_open_outlined,
                        size: 18,
                      ),
                      onPressed: () {
                        ref
                            .read(appSettingsProvider.notifier)
                            .setOfflineLock(!settings.offlineLockEnabled);
                      },
                      child: Text(
                        settings.offlineLockEnabled
                            ? 'Disable Offline Lock'
                            : 'Enable Offline Lock',
                      ),
                    ),
                    MenuItemButton(
                      key: const Key('desktop-menu-cycle-theme'),
                      leadingIcon: const Icon(Icons.brightness_6_outlined, size: 18),
                      shortcut: SingleActivator(
                        LogicalKeyboardKey.keyT,
                        control: !isMac,
                        meta: isMac,
                        shift: true,
                      ),
                      onPressed: () =>
                          ref.read(themeModeProvider.notifier).cycleThemeMode(),
                      child: const Text('Cycle Theme'),
                    ),
                    MenuItemButton(
                      key: const Key('desktop-menu-shortcuts'),
                      leadingIcon: const Icon(Icons.keyboard_outlined, size: 18),
                      shortcut: SingleActivator(
                        LogicalKeyboardKey.slash,
                        control: !isMac,
                        meta: isMac,
                      ),
                      onPressed: () => showShortcutsHelpDialog(context),
                      child: const Text('Keyboard Shortcuts'),
                    ),
                  ],
                  child: const Text('Privacy'),
                ),
              ],
            ),
          ),
        ],
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    final WindowSizeClass sizeClass = AdaptiveLayout.of(context);
    final ThemeMode themeMode = ref.watch(themeModeProvider);
    final AppSettingsState settings = ref.watch(appSettingsProvider);
    final DocIntelSemanticColors semantic =
        Theme.of(context).extension<DocIntelSemanticColors>() ??
            DocIntelSemanticColors.light;

    final int currentIndex = widget.navigationShell.currentIndex;
    final AppDestination activeDestination =
        AppDestination.values[currentIndex];
    final bool isViewerRoute =
        currentIndex == 0 && widget.location.startsWith('/library/viewer');

    final Map<ShortcutActivator, VoidCallback> shortcuts =
        <ShortcutActivator, VoidCallback>{
      const SingleActivator(LogicalKeyboardKey.digit1, control: true): () =>
          _goBranch(0),
      const SingleActivator(LogicalKeyboardKey.digit1, meta: true): () =>
          _goBranch(0),
      const SingleActivator(LogicalKeyboardKey.digit2, control: true): () =>
          _goBranch(1),
      const SingleActivator(LogicalKeyboardKey.digit2, meta: true): () =>
          _goBranch(1),
      const SingleActivator(LogicalKeyboardKey.digit3, control: true): () =>
          _goBranch(2),
      const SingleActivator(LogicalKeyboardKey.digit3, meta: true): () =>
          _goBranch(2),
      const SingleActivator(LogicalKeyboardKey.digit4, control: true): () =>
          _goBranch(3),
      const SingleActivator(LogicalKeyboardKey.digit4, meta: true): () =>
          _goBranch(3),
      const SingleActivator(LogicalKeyboardKey.digit5, control: true): () =>
          _goBranch(4),
      const SingleActivator(LogicalKeyboardKey.digit5, meta: true): () =>
          _goBranch(4),
      const SingleActivator(
        LogicalKeyboardKey.keyT,
        control: true,
        shift: true,
      ): () => ref.read(themeModeProvider.notifier).cycleThemeMode(),
      const SingleActivator(
        LogicalKeyboardKey.keyT,
        meta: true,
        shift: true,
      ): () => ref.read(themeModeProvider.notifier).cycleThemeMode(),
      const SingleActivator(LogicalKeyboardKey.keyO, control: true): () {
        unawaited(_importDocumentsFromShell());
      },
      const SingleActivator(LogicalKeyboardKey.keyO, meta: true): () {
        unawaited(_importDocumentsFromShell());
      },
      const SingleActivator(
        LogicalKeyboardKey.keyO,
        control: true,
        shift: true,
      ): () => ref.read(appSettingsProvider.notifier).toggleOfflineLock(),
      const SingleActivator(
        LogicalKeyboardKey.keyO,
        meta: true,
        shift: true,
      ): () => ref.read(appSettingsProvider.notifier).toggleOfflineLock(),
      const SingleActivator(LogicalKeyboardKey.slash, control: true): () {
        unawaited(showShortcutsHelpDialog(context));
      },
      const SingleActivator(LogicalKeyboardKey.slash, meta: true): () {
        unawaited(showShortcutsHelpDialog(context));
      },
      const SingleActivator(LogicalKeyboardKey.f1): () {
        unawaited(showShortcutsHelpDialog(context));
      },
    };

    final AppBar appBar = AppBar(
      title: Text(
        activeDestination.label,
        maxLines: 1,
        overflow: TextOverflow.ellipsis,
      ),
      actions: <Widget>[
        Padding(
          padding: const EdgeInsets.only(right: AppTokens.spaceXs),
          child: Semantics(
            label: settings.offlineLockEnabled
                ? 'Offline Lock Active'
                : 'Local Processing Only',
            child: Chip(
              avatar: Icon(
                settings.offlineLockEnabled
                    ? Icons.lock_outline
                    : Icons.shield_outlined,
                size: 16,
                color: semantic.offlineVerified,
              ),
              label: Text(
                settings.offlineLockEnabled ? 'Offline Lock' : 'Local Only',
              ),
            ),
          ),
        ),
        IconButton(
          key: const Key('theme-cycle-button'),
          tooltip: 'Switch theme (${themeMode.label})',
          onPressed: () =>
              ref.read(themeModeProvider.notifier).cycleThemeMode(),
          icon: Icon(themeMode.icon),
        ),
        if (sizeClass != WindowSizeClass.expanded)
          PopupMenuButton<String>(
            key: const Key('mobile-shell-menu-button'),
            tooltip: 'Workspace actions',
            onSelected: (String value) {
              switch (value) {
                case 'import':
                  unawaited(_importDocumentsFromShell());
                case 'batch':
                  unawaited(_queueBatchScansFromShell());
                case 'offline':
                  ref
                      .read(appSettingsProvider.notifier)
                      .setOfflineLock(!settings.offlineLockEnabled);
                case 'theme':
                  ref.read(themeModeProvider.notifier).cycleThemeMode();
                case 'shortcuts':
                  unawaited(showShortcutsHelpDialog(context));
              }
            },
            itemBuilder: (BuildContext context) => <PopupMenuEntry<String>>[
              const PopupMenuItem<String>(
                key: Key('mobile-menu-import'),
                value: 'import',
                child: ListTile(
                  dense: true,
                  contentPadding: EdgeInsets.zero,
                  leading: Icon(Icons.file_open_outlined),
                  title: Text('Import Documents'),
                ),
              ),
              const PopupMenuItem<String>(
                key: Key('mobile-menu-batch'),
                value: 'batch',
                child: ListTile(
                  dense: true,
                  contentPadding: EdgeInsets.zero,
                  leading: Icon(Icons.layers_outlined),
                  title: Text('Queue Batch Scans'),
                ),
              ),
              const PopupMenuDivider(),
              PopupMenuItem<String>(
                key: const Key('mobile-menu-offline'),
                value: 'offline',
                child: ListTile(
                  dense: true,
                  contentPadding: EdgeInsets.zero,
                  leading: Icon(
                    settings.offlineLockEnabled
                        ? Icons.lock_outline
                        : Icons.lock_open_outlined,
                  ),
                  title: Text(
                    settings.offlineLockEnabled
                        ? 'Disable Offline Lock'
                        : 'Enable Offline Lock',
                  ),
                ),
              ),
              PopupMenuItem<String>(
                key: const Key('mobile-menu-theme'),
                value: 'theme',
                child: ListTile(
                  dense: true,
                  contentPadding: EdgeInsets.zero,
                  leading: Icon(themeMode.icon),
                  title: Text('Cycle Theme (${themeMode.label})'),
                ),
              ),
              const PopupMenuItem<String>(
                key: Key('mobile-menu-shortcuts'),
                value: 'shortcuts',
                child: ListTile(
                  dense: true,
                  contentPadding: EdgeInsets.zero,
                  leading: Icon(Icons.keyboard_outlined),
                  title: Text('Keyboard Shortcuts'),
                ),
              ),
            ],
          ),
      ],
    );

    final Widget scaffold = switch (sizeClass) {
      WindowSizeClass.compact => Scaffold(
          appBar: isViewerRoute ? null : appBar,
          body: SafeArea(child: widget.navigationShell),
          bottomNavigationBar: NavigationBar(
            key: const Key('adaptive-nav-bar'),
            selectedIndex: currentIndex,
            onDestinationSelected: _goBranch,
            destinations: AppDestination.values
                .map(
                  (AppDestination d) => NavigationDestination(
                    icon: Icon(d.icon),
                    selectedIcon: Icon(d.selectedIcon),
                    label: d.label,
                  ),
                )
                .toList(growable: false),
          ),
        ),
      WindowSizeClass.medium || WindowSizeClass.expanded => Scaffold(
          appBar: isViewerRoute ? null : appBar,
          body: SafeArea(
            child: Column(
              children: <Widget>[
                if (sizeClass == WindowSizeClass.expanded)
                  _buildDesktopMenuBar(settings),
                Expanded(
                  child: Row(
                    children: <Widget>[
                      NavigationRail(
                        key: const Key('adaptive-nav-rail'),
                        extended:
                            sizeClass == WindowSizeClass.expanded && !isViewerRoute,
                        selectedIndex: currentIndex,
                        onDestinationSelected: _goBranch,
                        destinations: AppDestination.values
                            .map(
                              (AppDestination d) => NavigationRailDestination(
                                icon: Icon(d.icon),
                                selectedIcon: Icon(d.selectedIcon),
                                label: Text(d.label),
                              ),
                            )
                            .toList(growable: false),
                      ),
                      const VerticalDivider(width: 1),
                      Expanded(child: widget.navigationShell),
                    ],
                  ),
                ),
              ],
            ),
          ),
        ),
    };

    return CallbackShortcuts(
      bindings: shortcuts,
      child: Focus(
        focusNode: _shellFocusNode,
        autofocus: true,
        child: scaffold,
      ),
    );
  }
}

/// Modal dialog listing DocIntel desktop/keyboard shortcuts & accessibility controls (`REQ-UX-007`).
Future<void> showShortcutsHelpDialog(BuildContext context) {
  const List<({String keys, String action})> items = <({String keys, String action})>[
    (keys: 'Ctrl / Cmd + 1..4', action: 'Switch Library, Batch Queue, Models, Settings'),
    (keys: 'Ctrl / Cmd + O', action: 'Import Local Document(s)'),
    (keys: 'Ctrl / Cmd + Shift + O', action: 'Toggle Offline Lock'),
    (keys: 'Ctrl / Cmd + Shift + T', action: 'Cycle System / Light / Dark Theme'),
    (keys: 'Ctrl / Cmd + F', action: 'Search Workspace FTS5 (Library) or Find in Document (Viewer)'),
    (keys: 'Ctrl / Cmd + G', action: 'Jump to Page (Viewer)'),
    (keys: 'Left / Right · PageUp / Down', action: 'Previous / Next PDF Page (Viewer)'),
    (keys: 'Ctrl / Cmd + I / B / T', action: 'Toggle Inspector, Outline, Thumbnails (Viewer)'),
    (keys: 'Ctrl / Cmd + = / - / 0', action: 'Zoom In, Zoom Out, Reset 100% (Viewer & Comparison)'),
    (keys: 'Ctrl / Cmd + / or F1', action: 'Open Keyboard Shortcuts Guide'),
  ];

  return showDialog<void>(
    context: context,
    builder: (BuildContext ctx) => AlertDialog(
      key: const Key('shortcuts-help-dialog'),
      title: const Text('Keyboard Shortcuts & Accessibility'),
      content: SingleChildScrollView(
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: <Widget>[
            for (final ({String keys, String action}) item in items)
              Padding(
                padding: const EdgeInsets.symmetric(vertical: AppTokens.spaceXs),
                child: Row(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: <Widget>[
                    ConstrainedBox(
                      constraints: const BoxConstraints(minWidth: 96, maxWidth: 124),
                      child: Text(
                        item.keys,
                        style: Theme.of(ctx).textTheme.labelMedium?.copyWith(
                              fontWeight: FontWeight.w700,
                            ),
                      ),
                    ),
                    const SizedBox(width: AppTokens.spaceSm),
                    Expanded(
                      child: Text(
                        item.action,
                        style: Theme.of(ctx).textTheme.bodySmall,
                      ),
                    ),
                  ],
                ),
              ),
          ],
        ),
      ),
      actions: <Widget>[
        FilledButton(
          key: const Key('shortcuts-help-close-button'),
          onPressed: () => Navigator.of(ctx).pop(),
          child: const Text('Close'),
        ),
      ],
    ),
  );
}
