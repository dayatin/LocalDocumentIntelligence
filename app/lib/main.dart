import 'package:flutter/widgets.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import 'app.dart';
import 'core/platform/file_open_service.dart';

void main([List<String> args = const <String>[]]) {
  WidgetsFlutterBinding.ensureInitialized();
  runApp(
    ProviderScope(
      overrides: [
        initialFileOpenArgsProvider.overrideWithValue(
          List<String>.unmodifiable(args),
        ),
      ],
      child: const DocIntelApp(),
    ),
  );
}
