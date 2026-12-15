import 'dart:io';

import 'package:file_selector/file_selector.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

/// Metadata for a user-selected local document ready for offline processing.
@immutable
class SelectedDocumentFile {
  const SelectedDocumentFile({
    required this.name,
    required this.path,
    required this.sizeBytes,
  });

  final String name;
  final String path;
  final int sizeBytes;
}

/// Thin platform abstraction over OS-native file open/save dialogs.
abstract class FileSelectorBackend {
  Future<List<XFile>> openFiles({
    required List<XTypeGroup> acceptedTypeGroups,
  });

  Future<FileSaveLocation?> getSaveLocation({
    required List<XTypeGroup> acceptedTypeGroups,
    required String suggestedName,
  });
}

class NativeFileSelectorBackend implements FileSelectorBackend {
  const NativeFileSelectorBackend();

  @override
  Future<List<XFile>> openFiles({
    required List<XTypeGroup> acceptedTypeGroups,
  }) {
    return openFilesDialogProxy(acceptedTypeGroups: acceptedTypeGroups);
  }

  @override
  Future<FileSaveLocation?> getSaveLocation({
    required List<XTypeGroup> acceptedTypeGroups,
    required String suggestedName,
  }) {
    return getSaveLocationDialogProxy(
      acceptedTypeGroups: acceptedTypeGroups,
      suggestedName: suggestedName,
    );
  }
}

Future<String?> getDirectoryPathDialogProxy() => getDirectoryPath();

Future<List<XFile>> openFilesDialogProxy({
  required List<XTypeGroup> acceptedTypeGroups,
}) =>
    openFiles(acceptedTypeGroups: acceptedTypeGroups);

Future<FileSaveLocation?> getSaveLocationDialogProxy({
  required List<XTypeGroup> acceptedTypeGroups,
  required String suggestedName,
}) =>
    getSaveLocation(
      acceptedTypeGroups: acceptedTypeGroups,
      suggestedName: suggestedName,
    );

/// Scoped native file picker and export save dialog service.
class FilePickerService {
  const FilePickerService(
    this._backend, {
    this.directoryPicker,
  });

  final FileSelectorBackend _backend;
  final Future<String?> Function()? directoryPicker;

  static const XTypeGroup supportedDocumentsGroup = XTypeGroup(
    label: 'Documents & Scans',
    extensions: <String>['pdf', 'png', 'jpg', 'jpeg', 'tif', 'tiff', 'bmp', 'webp'],
  );

  /// Prompts the user to pick a local directory (for folder OCR or output folder selection).
  Future<String?> pickDirectory() =>
      (directoryPicker ?? getDirectoryPathDialogProxy)();

  static const XTypeGroup supportedModelPackagesGroup = XTypeGroup(
    label: 'Model Manifests & Weights',
    extensions: <String>['json', 'onnx'],
  );

  /// Prompts the user to select a local model bundle `manifest.json` or `.onnx` weight file.
  Future<SelectedDocumentFile?> pickModelPackageFile() async {
    final List<XFile> picked = await _backend.openFiles(
      acceptedTypeGroups: const <XTypeGroup>[supportedModelPackagesGroup],
    );
    for (final XFile file in picked) {
      if (file.path.isEmpty) {
        continue;
      }
      final File ioFile = File(file.path);
      final int sizeBytes =
          ioFile.existsSync() ? ioFile.lengthSync() : await file.length();
      return SelectedDocumentFile(
        name: file.name,
        path: file.path,
        sizeBytes: sizeBytes,
      );
    }
    return null;
  }

  /// Prompts the user to select one or more local PDF or image documents.
  Future<List<SelectedDocumentFile>> pickDocuments() async {
    final List<XFile> picked = await _backend.openFiles(
      acceptedTypeGroups: const <XTypeGroup>[supportedDocumentsGroup],
    );
    final List<SelectedDocumentFile> result = <SelectedDocumentFile>[];
    for (final XFile file in picked) {
      if (file.path.isEmpty) {
        continue;
      }
      final File ioFile = File(file.path);
      final int sizeBytes =
          ioFile.existsSync() ? ioFile.lengthSync() : await file.length();
      result.add(
        SelectedDocumentFile(
          name: file.name,
          path: file.path,
          sizeBytes: sizeBytes,
        ),
      );
    }
    return result;
  }

  /// Prompts the user to choose a destination path for an exported document.
  Future<String?> pickExportSavePath({
    required String suggestedName,
    required String extension,
  }) async {
    final FileSaveLocation? location = await _backend.getSaveLocation(
      acceptedTypeGroups: <XTypeGroup>[
        XTypeGroup(
          label: extension.toUpperCase(),
          extensions: <String>[extension],
        ),
      ],
      suggestedName: suggestedName,
    );
    return location?.path;
  }
}

final Provider<FileSelectorBackend> fileSelectorBackendProvider =
    Provider<FileSelectorBackend>((Ref ref) => const NativeFileSelectorBackend());

final Provider<FilePickerService> filePickerServiceProvider =
    Provider<FilePickerService>(
  (Ref ref) => FilePickerService(ref.watch(fileSelectorBackendProvider)),
);
