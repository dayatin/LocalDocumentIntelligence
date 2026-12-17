import 'package:flutter/material.dart';

import '../ffi/generated/api.dart';
import '../theme/app_tokens.dart';

/// Compact semantic status badge surfacing OCR handwriting and uncertainty state (`REQ-OCR-007`).
class OcrUncertaintyBadge extends StatelessWidget {
  const OcrUncertaintyBadge({
    required this.report,
    this.meanConfidence,
    this.uncertainRegionCount = 0,
    super.key,
  });

  final FfiUncertaintyReport report;
  final double? meanConfidence;
  final int uncertainRegionCount;

  @override
  Widget build(BuildContext context) {
    final ThemeData theme = Theme.of(context);
    final DocIntelSemanticColors? semantic =
        theme.extension<DocIntelSemanticColors>();

    final bool hasAbstained = report.abstainedLineCount > 0;
    final bool hasHandwriting =
        report.handwritingSuspected || report.handwrittenWordCount > 0;
    final bool hasUncertain =
        report.uncertainWordCount > 0 ||
        report.indicators.isNotEmpty ||
        uncertainRegionCount > 0;
    final bool hasLowMeanConfidence =
        meanConfidence != null && meanConfidence! < 0.85;

    final Color accent;
    final IconData icon;
    final String label;

    if (hasAbstained) {
      accent = semantic?.confidenceLow ?? theme.colorScheme.error;
      icon = Icons.block_outlined;
      label =
          '${report.abstainedLineCount} unreadable region(s) abstained';
    } else if (hasHandwriting) {
      accent = semantic?.confidenceMedium ?? theme.colorScheme.tertiary;
      icon = Icons.draw_outlined;
      label =
          'Handwriting suspected (${report.handwrittenWordCount > 0 ? report.handwrittenWordCount : report.indicators.length})';
    } else if (hasLowMeanConfidence) {
      accent = (meanConfidence! < 0.70)
          ? (semantic?.confidenceLow ?? theme.colorScheme.error)
          : (semantic?.confidenceMedium ?? theme.colorScheme.secondary);
      icon = Icons.warning_amber_rounded;
      final int pct = (meanConfidence! * 100).round();
      label = uncertainRegionCount > 0
          ? 'Low confidence ($pct% · $uncertainRegionCount uncertain)'
          : 'Low confidence ($pct% — review)';
    } else if (hasUncertain) {
      accent = semantic?.confidenceMedium ?? theme.colorScheme.secondary;
      icon = Icons.help_outline;
      final int count = report.uncertainWordCount > 0
          ? report.uncertainWordCount
          : (uncertainRegionCount > 0
              ? uncertainRegionCount
              : report.indicators.length);
      final String unit =
          report.uncertainWordCount > 0 ? 'span(s)' : 'region(s)';
      label = '$count uncertain $unit';
    } else {
      accent = semantic?.confidenceHigh ?? theme.colorScheme.primary;
      icon = Icons.verified_outlined;
      label = 'Confidence verified';
    }

    return Semantics(
      label: 'OCR certainty status: $label',
      child: Container(
        padding: const EdgeInsets.symmetric(
          horizontal: AppTokens.spaceSm,
          vertical: AppTokens.spaceXs,
        ),
        decoration: BoxDecoration(
          color: accent.withValues(alpha: 0.12),
          borderRadius: BorderRadius.circular(AppTokens.radiusSm),
          border: Border.all(color: accent.withValues(alpha: 0.45)),
        ),
        child: Row(
          mainAxisSize: MainAxisSize.min,
          children: <Widget>[
            Icon(icon, size: 16, color: accent),
            const SizedBox(width: AppTokens.spaceXs),
            Text(
              label,
              style: theme.textTheme.labelMedium?.copyWith(
                color: accent,
                fontWeight: FontWeight.w600,
              ),
            ),
          ],
        ),
      ),
    );
  }
}

/// Interactive review card listing low-confidence, handwritten, and abstained regions (`REQ-OCR-007`).
class OcrUncertaintySummaryCard extends StatefulWidget {
  const OcrUncertaintySummaryCard({
    required this.report,
    this.onSelectIndicator,
    this.initiallyExpanded = false,
    super.key,
  });

  final FfiUncertaintyReport report;
  final ValueChanged<FfiUncertaintyIndicator>? onSelectIndicator;
  final bool initiallyExpanded;

  @override
  State<OcrUncertaintySummaryCard> createState() =>
      _OcrUncertaintySummaryCardState();
}

class _OcrUncertaintySummaryCardState extends State<OcrUncertaintySummaryCard> {
  late bool _expanded = widget.initiallyExpanded;

  @override
  Widget build(BuildContext context) {
    final ThemeData theme = Theme.of(context);
    final DocIntelSemanticColors? semantic =
        theme.extension<DocIntelSemanticColors>();
    final List<FfiUncertaintyIndicator> items = widget.report.indicators;

    return Card(
      margin: EdgeInsets.zero,
      child: Padding(
        padding: const EdgeInsets.all(AppTokens.spaceMd),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: <Widget>[
            Row(
              children: <Widget>[
                Expanded(child: OcrUncertaintyBadge(report: widget.report)),
                if (items.isNotEmpty)
                  TextButton.icon(
                    key: const ValueKey<String>('toggle_uncertainty_details'),
                    onPressed: () {
                      setState(() {
                        _expanded = !_expanded;
                      });
                    },
                    icon: Icon(
                      _expanded ? Icons.expand_less : Icons.expand_more,
                      size: 18,
                    ),
                    label: Text(_expanded
                        ? 'Hide ${items.length}'
                        : 'Inspect ${items.length}'),
                  ),
              ],
            ),
            if (widget.report.abstainedLineCount > 0 ||
                widget.report.handwritingSuspected) ...<Widget>[
              const SizedBox(height: AppTokens.spaceSm),
              Text(
                widget.report.abstainedLineCount > 0
                    ? 'Low-confidence handwritten regions were intentionally withheld rather than guessed.'
                    : 'Irregular handwritten strokes detected; review highlighted tokens carefully.',
                style: theme.textTheme.bodySmall?.copyWith(
                  color: theme.colorScheme.onSurfaceVariant,
                ),
              ),
            ],
            if (_expanded && items.isNotEmpty) ...<Widget>[
              const SizedBox(height: AppTokens.spaceSm),
              const Divider(height: 1),
              const SizedBox(height: AppTokens.spaceSm),
              for (int i = 0; i < items.length; i++)
                _IndicatorRow(
                  index: i,
                  indicator: items[i],
                  semantic: semantic,
                  onTap: widget.onSelectIndicator == null
                      ? null
                      : () => widget.onSelectIndicator!(items[i]),
                ),
            ],
          ],
        ),
      ),
    );
  }
}

class _IndicatorRow extends StatelessWidget {
  const _IndicatorRow({
    required this.index,
    required this.indicator,
    required this.semantic,
    this.onTap,
  });

  final int index;
  final FfiUncertaintyIndicator indicator;
  final DocIntelSemanticColors? semantic;
  final VoidCallback? onTap;

  @override
  Widget build(BuildContext context) {
    final ThemeData theme = Theme.of(context);
    final Color statusColor = indicator.abstained
        ? (semantic?.confidenceLow ?? theme.colorScheme.error)
        : (indicator.handwritingSuspected
            ? (semantic?.confidenceMedium ?? theme.colorScheme.tertiary)
            : theme.colorScheme.onSurfaceVariant);

    final int confPct = (indicator.confidence * 100).round().clamp(0, 100);
    final int hwPct =
        (indicator.handwritingScore * 100).round().clamp(0, 100);

    return InkWell(
      key: ValueKey<String>('uncertainty_row_$index'),
      borderRadius: BorderRadius.circular(AppTokens.radiusSm),
      onTap: onTap,
      child: Padding(
        padding: const EdgeInsets.symmetric(
          horizontal: AppTokens.spaceSm,
          vertical: AppTokens.spaceXs,
        ),
        child: Row(
          children: <Widget>[
            Icon(
              indicator.abstained
                  ? Icons.block
                  : (indicator.handwritingSuspected
                      ? Icons.draw
                      : Icons.warning_amber_rounded),
              size: 16,
              color: statusColor,
            ),
            const SizedBox(width: AppTokens.spaceSm),
            Expanded(
              child: Text(
                '${_reasonLabel(indicator.reason)} · conf $confPct% · hw $hwPct%',
                style: theme.textTheme.bodySmall,
              ),
            ),
            if (onTap != null)
              Icon(
                Icons.my_location_outlined,
                size: 16,
                color: theme.colorScheme.primary,
              ),
          ],
        ),
      ),
    );
  }

  String _reasonLabel(FfiUncertaintyReason reason) {
    switch (reason) {
      case FfiUncertaintyReason.lowContrastOrNoise:
        return 'Low contrast';
      case FfiUncertaintyReason.handwritingIrregularity:
        return 'Handwritten ink';
      case FfiUncertaintyReason.lowConfidenceHandwriting:
        return 'Low-conf handwriting';
      case FfiUncertaintyReason.unreadableAbstained:
        return 'Abstained (illegible)';
      case FfiUncertaintyReason.emptyRecognition:
        return 'No confident tokens';
    }
  }
}
