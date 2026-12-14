import 'package:docintel_app/app.dart';
import 'package:docintel_app/core/config/app_info.dart';
import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  testWidgets('DocIntelApp bootstraps cleanly on Library without developer platform chips (v2-1.3.1)',
      (WidgetTester tester) async {
    await tester.pumpWidget(const ProviderScope(child: DocIntelApp()));
    await tester.pumpAndSettle();

    expect(find.text(AppInfo.appSubtitle), findsOneWidget);
    for (final String platform in AppInfo.targetPlatforms) {
      expect(find.text(platform), findsNothing);
    }
    expect(AppInfo.zeroDocumentEgress, isTrue);
  });

  testWidgets('DocIntelApp renders cleanly in dark mode with interactive Library button',
      (WidgetTester tester) async {
    tester.platformDispatcher.platformBrightnessTestValue = Brightness.dark;
    addTearDown(tester.platformDispatcher.clearPlatformBrightnessTestValue);

    await tester.pumpWidget(const ProviderScope(child: DocIntelApp()));
    await tester.pumpAndSettle();

    final FilledButton button = tester.widget<FilledButton>(
      find.byKey(const Key('library-select-document-button')),
    );
    expect(button.onPressed, isNotNull);
  });
}
