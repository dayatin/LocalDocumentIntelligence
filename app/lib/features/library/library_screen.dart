import 'package:flutter/material.dart';

import '../../core/config/app_info.dart';
import '../../core/layout/breakpoints.dart';
import '../../core/theme/app_tokens.dart';

/// Local document library workspace (connected to SQLite/FTS5 in Stage 1.5 / 7.1).
class LibraryScreen extends StatelessWidget {
  const LibraryScreen({super.key});

  @override
  Widget build(BuildContext context) {
    final WindowSizeClass sizeClass = AdaptiveLayout.of(context);
    final ColorScheme colors = Theme.of(context).colorScheme;
    final TextTheme text = Theme.of(context).textTheme;
    final DocIntelSemanticColors semantic =
        Theme.of(context).extension<DocIntelSemanticColors>() ??
            DocIntelSemanticColors.light;

    return SingleChildScrollView(
      padding: AdaptiveLayout.contentPadding(sizeClass),
      child: Center(
        child: ConstrainedBox(
          constraints: const BoxConstraints(maxWidth: 880),
          child: Card(
            child: Padding(
              padding: const EdgeInsets.all(AppTokens.spaceLg),
              child: Column(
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
                    'Your local document workspace is ready. All PDF rendering, image restoration, OCR, and AI inference execute 100% locally with zero document-data egress.',
                    style: text.bodyMedium?.copyWith(
                      color: colors.onSurfaceVariant,
                    ),
                  ),
                  const SizedBox(height: AppTokens.spaceMd),
                  Wrap(
                    spacing: AppTokens.spaceSm,
                    runSpacing: AppTokens.spaceSm,
                    children: AppInfo.targetPlatforms
                        .map((String platform) => Chip(label: Text(platform)))
                        .toList(growable: false),
                  ),
                ],
              ),
            ),
          ),
        ),
      ),
    );
  }
}
