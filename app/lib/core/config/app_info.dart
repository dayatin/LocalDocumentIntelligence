/// Compile-time metadata for the Local-First Cross-Platform Document Intelligence app.
class AppInfo {
  const AppInfo._();

  static const String appName = 'DocIntel';
  static const String appSubtitle =
      'Local-First Cross-Platform Document Intelligence';
  static const String version = '2.2.8';
  static const bool zeroDocumentEgress = true;

  static const List<String> targetPlatforms = <String>[
    'Android',
    'iOS / iPadOS',
    'Windows',
    'Linux',
    'macOS',
  ];
}
