import 'dart:io';

import 'package:flutter/foundation.dart';

/// Describes OS storage, backup, and background execution rules per target platform.
@immutable
class PlatformIntegrationProfile {
  const PlatformIntegrationProfile({
    required this.osName,
    required this.isMobile,
    required this.scopedStorageMechanism,
    required this.backgroundExecutionStrategy,
    required this.excludeWorkingDataFromCloudBackup,
    required this.recommendedDefaultRssCapMb,
  });

  final String osName;
  final bool isMobile;
  final String scopedStorageMechanism;
  final String backgroundExecutionStrategy;
  final bool excludeWorkingDataFromCloudBackup;
  final int recommendedDefaultRssCapMb;

  static PlatformIntegrationProfile forOperatingSystem(String os) {
    return switch (os) {
      'android' => const PlatformIntegrationProfile(
          osName: 'android',
          isMobile: true,
          scopedStorageMechanism: 'Android Storage Access Framework (SAF)',
          backgroundExecutionStrategy:
              'ForegroundService(dataSync) + SQLite per-page checkpoint',
          excludeWorkingDataFromCloudBackup: true,
          recommendedDefaultRssCapMb: 450,
        ),
      'ios' => const PlatformIntegrationProfile(
          osName: 'ios',
          isMobile: true,
          scopedStorageMechanism:
              'UIDocumentPickerViewController + security-scoped URLs',
          backgroundExecutionStrategy:
              'BGProcessingTask (batch_processing) + SQLite checkpoint resume',
          excludeWorkingDataFromCloudBackup: true,
          recommendedDefaultRssCapMb: 450,
        ),
      'windows' => const PlatformIntegrationProfile(
          osName: 'windows',
          isMobile: false,
          scopedStorageMechanism: 'Win32 File Picker + LocalAppData sandbox',
          backgroundExecutionStrategy: 'Bounded Tokio/Rayon worker pool',
          excludeWorkingDataFromCloudBackup: true,
          recommendedDefaultRssCapMb: 3072,
        ),
      'linux' => const PlatformIntegrationProfile(
          osName: 'linux',
          isMobile: false,
          scopedStorageMechanism: 'xdg-desktop-portal / GTK FileChooser + XDG',
          backgroundExecutionStrategy: 'Bounded Tokio/Rayon worker pool',
          excludeWorkingDataFromCloudBackup: true,
          recommendedDefaultRssCapMb: 3072,
        ),
      'macos' => const PlatformIntegrationProfile(
          osName: 'macos',
          isMobile: false,
          scopedStorageMechanism:
              'App Sandbox user-selected.read-write + bookmarks',
          backgroundExecutionStrategy:
              'Bounded Tokio/Rayon pool + NSProcessInfo activity assertion',
          excludeWorkingDataFromCloudBackup: true,
          recommendedDefaultRssCapMb: 3072,
        ),
      _ => PlatformIntegrationProfile(
          osName: os,
          isMobile: false,
          scopedStorageMechanism: 'App-private fallback',
          backgroundExecutionStrategy: 'Bounded worker pool',
          excludeWorkingDataFromCloudBackup: true,
          recommendedDefaultRssCapMb: 900,
        ),
    };
  }

  static PlatformIntegrationProfile current() {
    return forOperatingSystem(Platform.operatingSystem);
  }
}
