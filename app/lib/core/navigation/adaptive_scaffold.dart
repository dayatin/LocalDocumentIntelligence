import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';

import '../layout/breakpoints.dart';
import '../settings/app_settings_controller.dart';
import '../theme/app_tokens.dart';
import '../theme/theme_controller.dart';
import 'app_destinations.dart';

/// Adaptive navigation scaffold switching between bottom [NavigationBar] on mobile
/// and [NavigationRail] on tablet/desktop, with desktop keyboard shortcuts.
class AdaptiveShellScaffold extends ConsumerStatefulWidget {
  const AdaptiveShellScaffold({
    required this.navigationShell,
    super.key,
  });

  final StatefulNavigationShell navigationShell;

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

    final Map<ShortcutActivator, VoidCallback> shortcuts =
        <ShortcutActivator, VoidCallback>{
      const SingleActivator(LogicalKeyboardKey.digit1, control: true): () =>
          _goBranch(0),
      const SingleActivator(LogicalKeyboardKey.digit2, control: true): () =>
          _goBranch(1),
      const SingleActivator(LogicalKeyboardKey.digit3, control: true): () =>
          _goBranch(2),
      const SingleActivator(LogicalKeyboardKey.digit4, control: true): () =>
          _goBranch(3),
      const SingleActivator(
        LogicalKeyboardKey.keyT,
        control: true,
        shift: true,
      ): () => ref.read(themeModeProvider.notifier).cycleThemeMode(),
    };

    final AppBar appBar = AppBar(
      title: Text(activeDestination.label),
      actions: <Widget>[
        Padding(
          padding: const EdgeInsets.only(right: AppTokens.spaceSm),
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
      ],
    );

    final Widget scaffold = switch (sizeClass) {
      WindowSizeClass.compact => Scaffold(
          appBar: appBar,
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
          appBar: appBar,
          body: SafeArea(
            child: Row(
              children: <Widget>[
                NavigationRail(
                  key: const Key('adaptive-nav-rail'),
                  extended: sizeClass == WindowSizeClass.expanded,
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
