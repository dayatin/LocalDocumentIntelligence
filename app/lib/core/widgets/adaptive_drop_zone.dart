import 'dart:io';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../platform/file_picker_service.dart';
import '../theme/app_tokens.dart';

/// Platform drop bridge forwarding native desktop file drops (`dev.docintel/file_drop`)
/// to whichever foreground [AdaptiveDocumentDropZone] is currently active.
class DesktopFileDropBridge {
  DesktopFileDropBridge._();

  static const MethodChannel channel = MethodChannel('dev.docintel/file_drop');
  static bool _installed = false;
  static final List<_DropRegistration> _registrations = <_DropRegistration>[];

  static void _ensureInstalled() {
    if (_installed) {
      return;
    }
    _installed = true;
    channel.setMethodCallHandler((MethodCall call) async {
      if (call.method == 'dropFiles') {
        final dynamic args = call.arguments;
        final List<String> paths = args is List
            ? args.whereType<String>().toList(growable: false)
            : const <String>[];
        return dispatchDroppedPaths(paths);
      }
      return 0;
    });
  }

  /// Resolves local paths into [SelectedDocumentFile] records and delivers them
  /// to the foreground active drop target. Returns the count accepted.
  static int dispatchDroppedPaths(List<String> rawPaths) {
    if (rawPaths.isEmpty) {
      return 0;
    }
    final List<String> normalizedPaths = <String>[];
    final Set<String> seen = <String>{};
    for (final String raw in rawPaths) {
      final String? cleanPath = _normalizeDroppedPath(raw);
      if (cleanPath == null) {
        continue;
      }
      final String canonical = Platform.isWindows
          ? cleanPath.replaceAll('/', '\\')
          : cleanPath;
      final String dedupKey =
          Platform.isWindows ? canonical.toLowerCase() : canonical;
      if (!seen.add(dedupKey)) {
        continue;
      }
      if (Directory(canonical).existsSync()) {
        continue;
      }
      normalizedPaths.add(canonical);
    }
    if (normalizedPaths.isEmpty) {
      return 0;
    }
    for (final _DropRegistration reg in _registrations.reversed) {
      if (!reg.isActive()) {
        continue;
      }
      final List<SelectedDocumentFile> matched = <SelectedDocumentFile>[];
      for (final String path in normalizedPaths) {
        final String name = path.split(RegExp(r'[/\\]')).last;
        final int dot = name.lastIndexOf('.');
        final String ext = dot > 0 ? name.substring(dot + 1).toLowerCase() : '';
        if (reg.allowedExtensions.isNotEmpty &&
            !reg.allowedExtensions.contains(ext)) {
          continue;
        }
        final File ioFile = File(path);
        final int sizeBytes = ioFile.existsSync() ? ioFile.lengthSync() : 0;
        matched.add(
          SelectedDocumentFile(
            name: name.isEmpty ? path : name,
            path: path,
            sizeBytes: sizeBytes,
          ),
        );
      }
      if (matched.isNotEmpty) {
        reg.onFilesDropped(matched);
        return matched.length;
      }
    }
    return 0;
  }

  static String? _normalizeDroppedPath(String raw) {
    final String trimmed = raw.trim();
    if (trimmed.isEmpty) {
      return null;
    }
    if (trimmed.toLowerCase().startsWith('file://')) {
      final Uri? uri = Uri.tryParse(trimmed);
      if (uri == null ||
          uri.scheme.toLowerCase() != 'file' ||
          uri.host.isNotEmpty) {
        return null;
      }
      try {
        final String decoded = uri.toFilePath();
        return decoded.trim().isEmpty ? null : decoded;
      } on UnsupportedError {
        return null;
      }
    }
    return trimmed;
  }

  static void _register(_DropRegistration reg) {
    _ensureInstalled();
    _registrations.add(reg);
  }

  static void _unregister(_DropRegistration reg) {
    _registrations.remove(reg);
  }
}

class _DropRegistration {
  _DropRegistration({
    required this.allowedExtensions,
    required this.isActive,
    required this.onFilesDropped,
  });

  final Set<String> allowedExtensions;
  final bool Function() isActive;
  final ValueChanged<List<SelectedDocumentFile>> onFilesDropped;
}

/// Cross-platform drag-and-drop and touch-tap file intake surface (`REQ-UX-006`).
///
/// Accepts both in-app Flutter [DragTarget] drags ([SelectedDocumentFile] and
/// `List<SelectedDocumentFile>`) and desktop OS file drops delivered over
/// [DesktopFileDropBridge.channel], while providing a minimum 48dp touch tap target.
class AdaptiveDocumentDropZone extends StatefulWidget {
  const AdaptiveDocumentDropZone({
    required this.title,
    required this.subtitle,
    required this.onFilesDropped,
    this.allowedExtensions = const <String>{},
    this.onBrowsePressed,
    this.enabled = true,
    super.key,
  });

  final String title;
  final String subtitle;
  final Set<String> allowedExtensions;
  final ValueChanged<List<SelectedDocumentFile>> onFilesDropped;
  final VoidCallback? onBrowsePressed;
  final bool enabled;

  @override
  State<AdaptiveDocumentDropZone> createState() =>
      _AdaptiveDocumentDropZoneState();
}

class _AdaptiveDocumentDropZoneState extends State<AdaptiveDocumentDropZone> {
  bool _isDragging = false;
  late _DropRegistration _registration;

  @override
  void initState() {
    super.initState();
    _registration = _DropRegistration(
      allowedExtensions: widget.allowedExtensions,
      isActive: _isForegroundActive,
      onFilesDropped: _handleFiles,
    );
    DesktopFileDropBridge._register(_registration);
  }

  @override
  void didUpdateWidget(covariant AdaptiveDocumentDropZone oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.allowedExtensions != widget.allowedExtensions ||
        oldWidget.onFilesDropped != widget.onFilesDropped ||
        oldWidget.enabled != widget.enabled) {
      DesktopFileDropBridge._unregister(_registration);
      _registration = _DropRegistration(
        allowedExtensions: widget.allowedExtensions,
        isActive: _isForegroundActive,
        onFilesDropped: _handleFiles,
      );
      DesktopFileDropBridge._register(_registration);
    }
  }

  @override
  void dispose() {
    DesktopFileDropBridge._unregister(_registration);
    super.dispose();
  }

  bool _isForegroundActive() {
    if (!mounted || !widget.enabled) {
      return false;
    }
    if (!TickerMode.valuesOf(context).enabled) {
      return false;
    }
    bool hiddenOffstage = false;
    context.visitAncestorElements((Element element) {
      if (element.widget is Offstage && (element.widget as Offstage).offstage) {
        hiddenOffstage = true;
        return false;
      }
      return true;
    });
    return !hiddenOffstage;
  }

  bool _acceptsFile(SelectedDocumentFile file) {
    if (!widget.enabled) {
      return false;
    }
    if (widget.allowedExtensions.isEmpty) {
      return true;
    }
    final int dot = file.name.lastIndexOf('.');
    if (dot < 0) {
      return false;
    }
    final String ext = file.name.substring(dot + 1).toLowerCase();
    return widget.allowedExtensions.contains(ext);
  }

  void _handleFiles(List<SelectedDocumentFile> files) {
    final List<SelectedDocumentFile> accepted =
        files.where(_acceptsFile).toList(growable: false);
    if (accepted.isNotEmpty) {
      widget.onFilesDropped(accepted);
    }
  }

  @override
  Widget build(BuildContext context) {
    final ColorScheme colors = Theme.of(context).colorScheme;
    final TextTheme text = Theme.of(context).textTheme;

    return DragTarget<List<SelectedDocumentFile>>(
      onWillAcceptWithDetails: (DragTargetDetails<List<SelectedDocumentFile>> d) {
        final bool ok = widget.enabled && d.data.any(_acceptsFile);
        if (ok && !_isDragging) {
          setState(() => _isDragging = true);
        }
        return ok;
      },
      onLeave: (_) {
        if (_isDragging) {
          setState(() => _isDragging = false);
        }
      },
      onAcceptWithDetails: (DragTargetDetails<List<SelectedDocumentFile>> d) {
        setState(() => _isDragging = false);
        _handleFiles(d.data);
      },
      builder: (
        BuildContext context,
        List<List<SelectedDocumentFile>?> candidateList,
        _,
      ) {
        return DragTarget<SelectedDocumentFile>(
          onWillAcceptWithDetails: (DragTargetDetails<SelectedDocumentFile> d) {
            final bool ok = _acceptsFile(d.data);
            if (ok && !_isDragging) {
              setState(() => _isDragging = true);
            }
            return ok;
          },
          onLeave: (_) {
            if (_isDragging) {
              setState(() => _isDragging = false);
            }
          },
          onAcceptWithDetails: (DragTargetDetails<SelectedDocumentFile> d) {
            setState(() => _isDragging = false);
            _handleFiles(<SelectedDocumentFile>[d.data]);
          },
          builder: (
            BuildContext context,
            List<SelectedDocumentFile?> candidateSingle,
            _,
          ) {
            final bool activeHover = _isDragging ||
                candidateList.isNotEmpty ||
                candidateSingle.isNotEmpty;
            return Semantics(
              button: widget.onBrowsePressed != null,
              enabled: widget.enabled,
              label: '${widget.title}. ${widget.subtitle}',
              child: InkWell(
                onTap: widget.enabled ? widget.onBrowsePressed : null,
                borderRadius: BorderRadius.circular(AppTokens.radiusMd),
                child: AnimatedContainer(
                  duration: const Duration(milliseconds: 140),
                  constraints: const BoxConstraints(
                    minHeight: AppTokens.minTouchTarget,
                  ),
                  padding: const EdgeInsets.symmetric(
                    horizontal: AppTokens.spaceMd,
                    vertical: AppTokens.spaceSm,
                  ),
                  decoration: BoxDecoration(
                    color: activeHover
                        ? colors.primaryContainer.withValues(alpha: 0.45)
                        : colors.surfaceContainerLow,
                    borderRadius: BorderRadius.circular(AppTokens.radiusMd),
                    border: Border.all(
                      color: activeHover
                          ? colors.primary
                          : colors.outlineVariant,
                      width: activeHover ? 2 : 1,
                    ),
                  ),
                  child: Row(
                    children: <Widget>[
                      Icon(
                        activeHover
                            ? Icons.file_download_done_outlined
                            : Icons.upload_file_outlined,
                        color: activeHover
                            ? colors.primary
                            : colors.onSurfaceVariant,
                      ),
                      const SizedBox(width: AppTokens.spaceSm),
                      Expanded(
                        child: Column(
                          crossAxisAlignment: CrossAxisAlignment.start,
                          mainAxisSize: MainAxisSize.min,
                          children: <Widget>[
                            Text(
                              activeHover ? 'Drop files to add' : widget.title,
                              style: text.labelLarge?.copyWith(
                                color: activeHover
                                    ? colors.primary
                                    : colors.onSurface,
                              ),
                            ),
                            Text(
                              widget.subtitle,
                              style: text.bodySmall?.copyWith(
                                color: colors.onSurfaceVariant,
                              ),
                            ),
                          ],
                        ),
                      ),
                    ],
                  ),
                ),
              ),
            );
          },
        );
      },
    );
  }
}
