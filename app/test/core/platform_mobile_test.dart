import 'dart:io';

import 'package:docintel_app/core/platform/mobile_platform_config.dart';
import 'package:flutter_test/flutter_test.dart';

String _readAppFile(String relativePath) {
  final List<String> candidates = <String>[
    relativePath,
    'app/$relativePath',
  ];
  for (final String candidate in candidates) {
    final File file = File(candidate);
    if (file.existsSync()) {
      return file.readAsStringSync();
    }
  }
  throw StateError('Unable to locate $relativePath from ${Directory.current.path}');
}

void main() {
  group('Android and iOS runner configuration invariants', () {
    test('AndroidManifest enforces scoped storage, backup=false, foreground dataSync, and zero INTERNET', () {
      final String manifest =
          _readAppFile('android/app/src/main/AndroidManifest.xml');

      expect(manifest, contains('android:label="DocIntel"'));
      expect(manifest, contains('android:allowBackup="false"'));
      expect(manifest, contains('android.permission.FOREGROUND_SERVICE'));
      expect(manifest, contains('android.permission.FOREGROUND_SERVICE_DATA_SYNC'));

      // Privacy invariants: no broad storage or unconditional INTERNET permissions
      expect(manifest, isNot(contains('READ_EXTERNAL_STORAGE')));
      expect(manifest, isNot(contains('WRITE_EXTERNAL_STORAGE')));
      expect(manifest, isNot(contains('MANAGE_EXTERNAL_STORAGE')));
      expect(manifest, isNot(contains('android.permission.INTERNET')));
    });

    test('Android build.gradle.kts enforces API 28+, arm64/x86_64 ABIs, and jniLibs', () {
      final String gradle = _readAppFile('android/app/build.gradle.kts');

      expect(gradle, contains('minSdk = maxOf(flutter.minSdkVersion, 28)'));
      expect(gradle, contains('"arm64-v8a"'));
      expect(gradle, contains('"x86_64"'));
      expect(gradle, contains('jniLibs.srcDirs("src/main/jniLibs")'));
      expect(gradle, contains('key.properties'));
    });

    test('iOS Info.plist and xcconfig enforce iOS 15.0+, in-place docs, BGTask, and export compliance key', () {
      final String plist =
          _readAppFile('ios/Runner/Info.plist').replaceAll('\r\n', '\n');
      final String debugXcconfig = _readAppFile('ios/Flutter/Debug.xcconfig');
      final String releaseXcconfig = _readAppFile('ios/Flutter/Release.xcconfig');

      expect(plist, contains('<string>DocIntel</string>'));
      expect(plist, contains('LSSupportsOpeningDocumentsInPlace'));
      expect(plist, contains('BGTaskSchedulerPermittedIdentifiers'));
      expect(plist, contains('dev.docintel.docintel_app.batch_processing'));
      expect(plist, contains('ITSAppUsesNonExemptEncryption'));
      expect(plist, contains('<key>UIFileSharingEnabled</key>\n\t<false/>'));

      expect(debugXcconfig, contains('IPHONEOS_DEPLOYMENT_TARGET=15.0'));
      expect(releaseXcconfig, contains('IPHONEOS_DEPLOYMENT_TARGET=15.0'));
      expect(releaseXcconfig, contains('aarch64-apple-ios'));
    });
  });

  group('PlatformIntegrationProfile', () {
    test('provides accurate profiles across all 5 target platforms', () {
      final PlatformIntegrationProfile android =
          PlatformIntegrationProfile.forOperatingSystem('android');
      expect(android.isMobile, isTrue);
      expect(android.recommendedDefaultRssCapMb, 450);
      expect(android.excludeWorkingDataFromCloudBackup, isTrue);
      expect(android.scopedStorageMechanism, contains('SAF'));

      final PlatformIntegrationProfile ios =
          PlatformIntegrationProfile.forOperatingSystem('ios');
      expect(ios.isMobile, isTrue);
      expect(ios.recommendedDefaultRssCapMb, 450);
      expect(ios.backgroundExecutionStrategy, contains('BGProcessingTask'));

      for (final String desktop in <String>['windows', 'linux', 'macos']) {
        final PlatformIntegrationProfile profile =
            PlatformIntegrationProfile.forOperatingSystem(desktop);
        expect(profile.isMobile, isFalse);
        expect(profile.recommendedDefaultRssCapMb, 3072);
      }

      expect(PlatformIntegrationProfile.current().osName, Platform.operatingSystem);
    });
  });
}
