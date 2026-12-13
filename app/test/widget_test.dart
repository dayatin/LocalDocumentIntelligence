import 'package:docintel_app/app.dart';
import 'package:docintel_app/core/config/app_info.dart';
import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  testWidgets('DocIntelApp bootstraps with Riverpod, go_router, and all 5 target platform chips',
      (WidgetTester tester) async {
    await tester.pumpWidget(const ProviderScope(child: DocIntelApp()));
    await tester.pumpAndSettle();

    expect(find.text(AppInfo.appName), findsOneWidget);
    expect(find.text(AppInfo.appSubtitle), findsOneWidget);
    for (final String platform in AppInfo.targetPlatforms) {
      expect(find.text(platform), findsOneWidget);
    }
    expect(AppInfo.zeroDocumentEgress, isTrue);
  });

  testWidgets('DocIntelApp renders cleanly in dark mode with zero inert buttons',
      (WidgetTester tester) async {
    tester.platformDispatcher.platformBrightnessTestValue = Brightness.dark;
    addTearDown(tester.platformDispatcher.clearPlatformBrightnessTestValue);

    await tester.pumpWidget(const ProviderScope(child: DocIntelApp()));
    await tester.pumpAndSettle();

    expect(find.byType(ElevatedButton), findsNothing);
    expect(find.byType(FilledButton), findsNothing);
    expect(find.byType(OutlinedButton), findsNothing);
  });
}
