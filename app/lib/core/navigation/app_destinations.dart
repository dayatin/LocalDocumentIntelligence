import 'package:flutter/material.dart';

/// Top-level adaptive navigation destinations for DocIntel.
enum AppDestination {
  library(
    path: '/library',
    label: 'Library',
    icon: Icons.folder_outlined,
    selectedIcon: Icons.folder,
  ),
  batch(
    path: '/batch',
    label: 'Batch Queue',
    icon: Icons.layers_outlined,
    selectedIcon: Icons.layers,
  ),
  models(
    path: '/models',
    label: 'Models',
    icon: Icons.memory_outlined,
    selectedIcon: Icons.memory,
  ),
  settings(
    path: '/settings',
    label: 'Settings',
    icon: Icons.settings_outlined,
    selectedIcon: Icons.settings,
  ),
  ocrConvert(
    path: '/ocr-convert',
    label: 'OCR & Convert',
    icon: Icons.document_scanner_outlined,
    selectedIcon: Icons.document_scanner,
  );

  const AppDestination({
    required this.path,
    required this.label,
    required this.icon,
    required this.selectedIcon,
  });

  final String path;
  final String label;
  final IconData icon;
  final IconData selectedIcon;
}
