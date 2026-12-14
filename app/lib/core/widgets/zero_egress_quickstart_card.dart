import 'package:flutter/material.dart';

import '../theme/app_tokens.dart';

/// Shared 3-step Zero-Egress Quickstart onboarding card shown in empty
/// `LibraryScreen` and `ModelsScreen` workspaces (`v1.1-3.1.1`).
class ZeroEgressQuickstartCard extends StatelessWidget {
  const ZeroEgressQuickstartCard({
    super.key,
    required this.title,
    required this.subtitle,
    this.primaryActionLabel,
    this.primaryActionIcon = Icons.file_open_outlined,
    this.primaryActionKey,
    this.onPrimaryAction,
    this.secondaryActionLabel,
    this.secondaryActionIcon = Icons.download_for_offline_outlined,
    this.secondaryActionKey,
    this.onSecondaryAction,
  });

  final String title;
  final String subtitle;
  final String? primaryActionLabel;
  final IconData primaryActionIcon;
  final Key? primaryActionKey;
  final VoidCallback? onPrimaryAction;
  final String? secondaryActionLabel;
  final IconData secondaryActionIcon;
  final Key? secondaryActionKey;
  final VoidCallback? onSecondaryAction;

  static const List<(String, String, IconData)> _steps =
      <(String, String, IconData)>[
    (
      '1. Import local PDF / scans',
      'Drag & drop or pick PDFs, PNG, JPEG, TIFF, or WebP files straight into app-private SHA-256 storage.',
      Icons.upload_file_outlined,
    ),
    (
      '2. Pick offline OCR / AI tier or drop .onnx',
      'Auto-tune CPU, DirectML, CoreML, or XNNPACK — or drop signed offline .onnx bundles in Models.',
      Icons.memory_outlined,
    ),
    (
      '3. Search, restore & reconstruct 100% offline',
      'Run SQLite FTS5 full-text search, PII redaction, table CSV/XLSX export, and DOCX/PDF rebuilds locally.',
      Icons.shield_outlined,
    ),
  ];

  @override
  Widget build(BuildContext context) {
    final ColorScheme colors = Theme.of(context).colorScheme;
    final TextTheme text = Theme.of(context).textTheme;
    final DocIntelSemanticColors semantic =
        Theme.of(context).extension<DocIntelSemanticColors>() ??
            DocIntelSemanticColors.light;

    return Card(
      color: colors.surfaceContainerLow,
      child: Padding(
        padding: const EdgeInsets.all(AppTokens.spaceLg),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: <Widget>[
            Row(
              children: <Widget>[
                Icon(
                  Icons.verified_user_outlined,
                  color: semantic.offlineVerified,
                ),
                const SizedBox(width: AppTokens.spaceSm),
                Expanded(
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: <Widget>[
                      Text(title, style: text.titleMedium),
                      const SizedBox(height: 2),
                      Text(
                        subtitle,
                        style: text.bodySmall?.copyWith(
                          color: colors.onSurfaceVariant,
                        ),
                      ),
                    ],
                  ),
                ),
              ],
            ),
            const SizedBox(height: AppTokens.spaceMd),
            LayoutBuilder(
              builder: (BuildContext context, BoxConstraints constraints) {
                final bool horizontal = constraints.maxWidth >= 720;
                final List<Widget> stepWidgets = <Widget>[
                  for (int i = 0; i < _steps.length; i++)
                    Container(
                      padding: const EdgeInsets.all(AppTokens.spaceMd),
                      decoration: BoxDecoration(
                        color: colors.surface,
                        borderRadius: BorderRadius.circular(AppTokens.radiusMd),
                        border: Border.all(color: colors.outlineVariant),
                      ),
                      child: Row(
                        crossAxisAlignment: CrossAxisAlignment.start,
                        children: <Widget>[
                          CircleAvatar(
                            radius: 16,
                            backgroundColor: colors.primaryContainer,
                            foregroundColor: colors.onPrimaryContainer,
                            child: Icon(_steps[i].$3, size: 17),
                          ),
                          const SizedBox(width: AppTokens.spaceSm),
                          Expanded(
                            child: Column(
                              crossAxisAlignment: CrossAxisAlignment.start,
                              children: <Widget>[
                                Text(
                                  _steps[i].$1,
                                  style: text.labelLarge?.copyWith(
                                    fontWeight: FontWeight.w700,
                                  ),
                                ),
                                const SizedBox(height: 4),
                                Text(
                                  _steps[i].$2,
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
                ];

                if (!horizontal) {
                  return Column(
                    crossAxisAlignment: CrossAxisAlignment.stretch,
                    children: <Widget>[
                      for (int i = 0; i < stepWidgets.length; i++) ...<Widget>[
                        if (i > 0) const SizedBox(height: AppTokens.spaceSm),
                        stepWidgets[i],
                      ],
                    ],
                  );
                }

                return IntrinsicHeight(
                  child: Row(
                    crossAxisAlignment: CrossAxisAlignment.stretch,
                    children: <Widget>[
                      for (int i = 0; i < stepWidgets.length; i++) ...<Widget>[
                        if (i > 0) const SizedBox(width: AppTokens.spaceSm),
                        Expanded(child: stepWidgets[i]),
                      ],
                    ],
                  ),
                );
              },
            ),
            if (onPrimaryAction != null || onSecondaryAction != null) ...<Widget>[
              const SizedBox(height: AppTokens.spaceMd),
              Wrap(
                spacing: AppTokens.spaceSm,
                runSpacing: AppTokens.spaceSm,
                children: <Widget>[
                  if (primaryActionLabel != null && onPrimaryAction != null)
                    FilledButton.icon(
                      key: primaryActionKey,
                      onPressed: onPrimaryAction,
                      icon: Icon(primaryActionIcon, size: 18),
                      label: Text(primaryActionLabel!),
                    ),
                  if (secondaryActionLabel != null && onSecondaryAction != null)
                    OutlinedButton.icon(
                      key: secondaryActionKey,
                      onPressed: onSecondaryAction,
                      icon: Icon(secondaryActionIcon, size: 18),
                      label: Text(secondaryActionLabel!),
                    ),
                ],
              ),
            ],
          ],
        ),
      ),
    );
  }
}
