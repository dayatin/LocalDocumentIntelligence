import 'package:flutter/material.dart';

import '../../core/layout/breakpoints.dart';
import '../../core/theme/app_tokens.dart';

/// Local processing batch queue status (connected to `docintel-core` stream in Stage 1.6 / 7.5).
class BatchScreen extends StatelessWidget {
  const BatchScreen({super.key});

  @override
  Widget build(BuildContext context) {
    final WindowSizeClass sizeClass = AdaptiveLayout.of(context);
    final TextTheme text = Theme.of(context).textTheme;
    final ColorScheme colors = Theme.of(context).colorScheme;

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
                  Text('No active processing jobs', style: text.titleLarge),
                  const SizedBox(height: AppTokens.spaceSm),
                  Text(
                    'Batch restoration, OCR, and reconstruction tasks run with bounded concurrency, cooperative cancellation, and crash-safe local SQLite checkpoints.',
                    style: text.bodyMedium?.copyWith(
                      color: colors.onSurfaceVariant,
                    ),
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
