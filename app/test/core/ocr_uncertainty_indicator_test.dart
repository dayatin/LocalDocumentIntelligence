import 'package:docintel_app/core/ffi/generated/api.dart';
import 'package:docintel_app/core/theme/app_theme.dart';
import 'package:docintel_app/core/widgets/ocr_uncertainty_indicator.dart';
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  testWidgets(
    'OcrUncertaintySummaryCard displays abstained/handwriting status and dispatches region selection',
    (WidgetTester tester) async {
      const FfiUncertaintyReport report = FfiUncertaintyReport(
        totalWords: 4,
        uncertainWordCount: 2,
        handwrittenWordCount: 1,
        abstainedLineCount: 1,
        handwritingSuspected: true,
        indicators: <FfiUncertaintyIndicator>[
          FfiUncertaintyIndicator(
            x0: 0.1,
            y0: 0.2,
            x1: 0.5,
            y1: 0.3,
            confidence: 0.62,
            handwritingScore: 0.78,
            handwritingSuspected: true,
            abstained: false,
            reason: FfiUncertaintyReason.lowConfidenceHandwriting,
          ),
          FfiUncertaintyIndicator(
            x0: 0.1,
            y0: 0.4,
            x1: 0.6,
            y1: 0.5,
            confidence: 0.14,
            handwritingScore: 0.84,
            handwritingSuspected: true,
            abstained: true,
            reason: FfiUncertaintyReason.unreadableAbstained,
          ),
        ],
      );

      FfiUncertaintyIndicator? tapped;
      await tester.pumpWidget(
        MaterialApp(
          theme: AppTheme.dark(),
          home: Scaffold(
            body: Padding(
              padding: const EdgeInsets.all(16),
              child: OcrUncertaintySummaryCard(
                report: report,
                onSelectIndicator: (FfiUncertaintyIndicator item) {
                  tapped = item;
                },
              ),
            ),
          ),
        ),
      );

      expect(find.text('1 unreadable region(s) abstained'), findsOneWidget);
      expect(
        find.text(
          'Low-confidence handwritten regions were intentionally withheld rather than guessed.',
        ),
        findsOneWidget,
      );

      await tester.tap(find.byKey(const ValueKey<String>('toggle_uncertainty_details')));
      await tester.pumpAndSettle();

      expect(find.textContaining('Low-conf handwriting'), findsOneWidget);
      expect(find.textContaining('Abstained (illegible)'), findsOneWidget);

      await tester.tap(find.byKey(const ValueKey<String>('uncertainty_row_1')));
      await tester.pump();
      expect(tapped, isNotNull);
      expect(tapped?.abstained, isTrue);
    },
  );

  testWidgets('OcrUncertaintyBadge shows verified state in light theme when report is clean',
      (WidgetTester tester) async {
    const FfiUncertaintyReport clean = FfiUncertaintyReport(
      totalWords: 12,
      uncertainWordCount: 0,
      handwrittenWordCount: 0,
      abstainedLineCount: 0,
      handwritingSuspected: false,
      indicators: <FfiUncertaintyIndicator>[],
    );

    await tester.pumpWidget(
      MaterialApp(
        theme: AppTheme.light(),
        home: const Scaffold(
          body: OcrUncertaintyBadge(report: clean),
        ),
      ),
    );

    expect(find.text('Confidence verified'), findsOneWidget);
  });
}
