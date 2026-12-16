import 'package:flutter/foundation.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../ffi/docintel_ffi_service.dart';
import 'app_settings_controller.dart';

/// Canonical SQLite preset identifiers mirroring `crates/docintel-types/src/profile.rs`.
const String kPresetIdFastScan = 'preset_fast_scan';
const String kPresetIdCleanDigitalBook = 'preset_clean_digital_book';
const String kPresetIdArchivalHighAccuracy = 'preset_archival_high_accuracy';

/// Supported companion export options matching [FfiProfileCompanionFormat].
const List<({FfiProfileCompanionFormat format, String key, String label})>
    kProcessingCompanionOptions =
    <({FfiProfileCompanionFormat format, String key, String label})>[
  (format: FfiProfileCompanionFormat.txt, key: 'txt', label: 'TXT'),
  (format: FfiProfileCompanionFormat.docx, key: 'docx', label: 'DOCX'),
  (format: FfiProfileCompanionFormat.markdown, key: 'md', label: 'Markdown'),
  (format: FfiProfileCompanionFormat.html, key: 'html', label: 'HTML5'),
  (format: FfiProfileCompanionFormat.json, key: 'json', label: 'JSON'),
  (format: FfiProfileCompanionFormat.csv, key: 'csv', label: 'CSV Tables'),
  (format: FfiProfileCompanionFormat.tsv, key: 'tsv', label: 'TSV Tables'),
  (format: FfiProfileCompanionFormat.xlsx, key: 'xlsx', label: 'XLSX'),
  (
    format: FfiProfileCompanionFormat.extractedFigures,
    key: 'figures',
    label: 'Figures',
  ),
];

/// Supported OCR language options shown in preset and OCR config editors.
const List<({String code, String label})> kProcessingLanguageOptions =
    <({String code, String label})>[
  (code: 'en', label: 'English'),
  (code: 'fr', label: 'French'),
  (code: 'de', label: 'German'),
  (code: 'es', label: 'Spanish'),
  (code: 'zh', label: 'Chinese'),
  (code: 'ja', label: 'Japanese'),
  (code: 'ko', label: 'Korean'),
  (code: 'ru', label: 'Russian'),
  (code: 'ar', label: 'Arabic'),
  (code: 'hi', label: 'Hindi'),
];

String companionFormatToKey(FfiProfileCompanionFormat fmt) => switch (fmt) {
      FfiProfileCompanionFormat.txt => 'txt',
      FfiProfileCompanionFormat.docx => 'docx',
      FfiProfileCompanionFormat.json => 'json',
      FfiProfileCompanionFormat.csv => 'csv',
      FfiProfileCompanionFormat.tsv => 'tsv',
      FfiProfileCompanionFormat.xlsx => 'xlsx',
      FfiProfileCompanionFormat.markdown => 'md',
      FfiProfileCompanionFormat.html => 'html',
      FfiProfileCompanionFormat.extractedFigures => 'figures',
    };

FfiProfileCompanionFormat? companionFormatFromKey(String key) =>
    switch (key.trim().toLowerCase()) {
      'txt' => FfiProfileCompanionFormat.txt,
      'docx' => FfiProfileCompanionFormat.docx,
      'json' => FfiProfileCompanionFormat.json,
      'csv' => FfiProfileCompanionFormat.csv,
      'tsv' => FfiProfileCompanionFormat.tsv,
      'xlsx' => FfiProfileCompanionFormat.xlsx,
      'md' || 'markdown' => FfiProfileCompanionFormat.markdown,
      'html' || 'html5' || 'htm' => FfiProfileCompanionFormat.html,
      'figures' || 'extracted_figures' =>
        FfiProfileCompanionFormat.extractedFigures,
      _ => null,
    };

String epPreferenceToSlug(FfiProfileEpPreference ep) => switch (ep) {
      FfiProfileEpPreference.auto => 'auto',
      FfiProfileEpPreference.cpuOnly => 'cpu',
      FfiProfileEpPreference.directMl => 'directml',
      FfiProfileEpPreference.coreMl => 'coreml',
      FfiProfileEpPreference.xnnpack => 'xnnpack',
    };

FfiProfileEpPreference epPreferenceFromSlug(String slug) =>
    switch (slug.trim().toLowerCase()) {
      'cpu' || 'cpu_only' => FfiProfileEpPreference.cpuOnly,
      'directml' => FfiProfileEpPreference.directMl,
      'coreml' => FfiProfileEpPreference.coreMl,
      'xnnpack' => FfiProfileEpPreference.xnnpack,
      _ => FfiProfileEpPreference.auto,
    };

String epPreferenceLabel(FfiProfileEpPreference ep) => switch (ep) {
      FfiProfileEpPreference.auto => 'Auto',
      FfiProfileEpPreference.cpuOnly => 'CPU Only',
      FfiProfileEpPreference.directMl => 'DirectML',
      FfiProfileEpPreference.coreMl => 'CoreML',
      FfiProfileEpPreference.xnnpack => 'XNNPACK',
    };

String accuracyTierLabel(FfiProcessingAccuracyTier tier) => switch (tier) {
      FfiProcessingAccuracyTier.tiny => 'Tiny (Fast)',
      FfiProcessingAccuracyTier.standard => 'Standard',
      FfiProcessingAccuracyTier.accurate => 'Accurate',
    };

String compressionKindLabel(FfiProfileCompressionKind kind) => switch (kind) {
      FfiProfileCompressionKind.flate => 'Flate (Lossless)',
      FfiProfileCompressionKind.jpeg => 'JPEG (Compact)',
      FfiProfileCompressionKind.auto => 'Auto',
    };

/// Built-in default presets matching Rust `docintel-types::ProcessingProfile` 1:1.
List<FfiProcessingProfile> buildCanonicalProcessingPresets() =>
    <FfiProcessingProfile>[
      const FfiProcessingProfile(
        id: kPresetIdFastScan,
        name: 'Fast Scan',
        preset: FfiProcessingPresetKind.fastScan,
        isBuiltin: true,
        accuracyTier: FfiProcessingAccuracyTier.tiny,
        languages: <String>['en'],
        forceOcrAllPages: false,
        preserveLayoutColumns: true,
        detectTables: true,
        isolateFigures: true,
        detectHandwriting: false,
        embedOflFonts: true,
        includeProvenanceComments: false,
        drawTableRules: true,
        emitOutlines: true,
        uncertaintyThreshold: 0.70,
        autoOrient90180: true,
        deskew: true,
        autoCropPage: false,
        removeDarkMargins: false,
        rectifyPerspective: false,
        denoise: false,
        removeShadows: true,
        whitenBackground: true,
        preserveColorRegions: true,
        adaptiveThreshold: false,
        outputMode: FfiProfileOutputMode.cleanDigitalReconstructed,
        companionFormats: <FfiProfileCompanionFormat>[
          FfiProfileCompanionFormat.txt,
        ],
        combineImagesIntoPdf: true,
        compression: FfiProfileCompressionKind.jpeg,
        renderDpi: 150,
        epPreference: FfiProfileEpPreference.auto,
        workerThreads: 0,
        batchConcurrency: 0,
      ),
      const FfiProcessingProfile(
        id: kPresetIdCleanDigitalBook,
        name: 'Clean Digital Book',
        preset: FfiProcessingPresetKind.cleanDigitalBook,
        isBuiltin: true,
        accuracyTier: FfiProcessingAccuracyTier.standard,
        languages: <String>['en'],
        forceOcrAllPages: false,
        preserveLayoutColumns: true,
        detectTables: true,
        isolateFigures: true,
        detectHandwriting: true,
        embedOflFonts: true,
        includeProvenanceComments: true,
        drawTableRules: true,
        emitOutlines: true,
        uncertaintyThreshold: 0.72,
        autoOrient90180: true,
        deskew: true,
        autoCropPage: true,
        removeDarkMargins: true,
        rectifyPerspective: true,
        denoise: false,
        removeShadows: true,
        whitenBackground: true,
        preserveColorRegions: true,
        adaptiveThreshold: false,
        outputMode: FfiProfileOutputMode.cleanDigitalReconstructed,
        companionFormats: <FfiProfileCompanionFormat>[
          FfiProfileCompanionFormat.txt,
        ],
        combineImagesIntoPdf: true,
        compression: FfiProfileCompressionKind.flate,
        renderDpi: 200,
        epPreference: FfiProfileEpPreference.auto,
        workerThreads: 0,
        batchConcurrency: 0,
      ),
      const FfiProcessingProfile(
        id: kPresetIdArchivalHighAccuracy,
        name: 'Archival High-Accuracy',
        preset: FfiProcessingPresetKind.archivalHighAccuracy,
        isBuiltin: true,
        accuracyTier: FfiProcessingAccuracyTier.accurate,
        languages: <String>['en'],
        forceOcrAllPages: false,
        preserveLayoutColumns: true,
        detectTables: true,
        isolateFigures: true,
        detectHandwriting: true,
        embedOflFonts: true,
        includeProvenanceComments: true,
        drawTableRules: true,
        emitOutlines: true,
        uncertaintyThreshold: 0.75,
        autoOrient90180: true,
        deskew: true,
        autoCropPage: true,
        removeDarkMargins: true,
        rectifyPerspective: true,
        denoise: true,
        removeShadows: true,
        whitenBackground: true,
        preserveColorRegions: true,
        adaptiveThreshold: false,
        outputMode: FfiProfileOutputMode.cleanDigitalReconstructed,
        companionFormats: <FfiProfileCompanionFormat>[
          FfiProfileCompanionFormat.txt,
          FfiProfileCompanionFormat.docx,
          FfiProfileCompanionFormat.markdown,
          FfiProfileCompanionFormat.json,
        ],
        combineImagesIntoPdf: true,
        compression: FfiProfileCompressionKind.flate,
        renderDpi: 300,
        epPreference: FfiProfileEpPreference.auto,
        workerThreads: 0,
        batchConcurrency: 0,
      ),
    ];

/// Convenience helpers on generated immutable [FfiProcessingProfile].
extension FfiProcessingProfileX on FfiProcessingProfile {
  bool get hasAnyRestorationEnabled =>
      autoOrient90180 ||
      deskew ||
      autoCropPage ||
      removeDarkMargins ||
      rectifyPerspective ||
      denoise ||
      removeShadows ||
      whitenBackground ||
      preserveColorRegions ||
      adaptiveThreshold;

  int get activeRestorationCount {
    int count = 0;
    if (autoOrient90180) count++;
    if (deskew) count++;
    if (autoCropPage) count++;
    if (removeDarkMargins) count++;
    if (rectifyPerspective) count++;
    if (denoise) count++;
    if (removeShadows) count++;
    if (whitenBackground) count++;
    if (preserveColorRegions) count++;
    if (adaptiveThreshold) count++;
    return count;
  }

  Set<String> get companionExportKeys =>
      companionFormats.map(companionFormatToKey).toSet();

  FfiReconstructOptions toReconstructOptions({int reconstructPreviewDpi = 96}) =>
      FfiReconstructOptions(
        includeProvenanceComments: includeProvenanceComments,
        embedFigures: isolateFigures,
        embedOflFonts: embedOflFonts,
        drawTableRules: drawTableRules,
        emitOutlines: emitOutlines,
        uncertaintyThreshold: uncertaintyThreshold,
        renderDpi: reconstructPreviewDpi,
      );

  FfiProcessingProfile copyWith({
    String? id,
    String? name,
    FfiProcessingPresetKind? preset,
    bool? isBuiltin,
    FfiProcessingAccuracyTier? accuracyTier,
    List<String>? languages,
    bool? forceOcrAllPages,
    bool? preserveLayoutColumns,
    bool? detectTables,
    bool? isolateFigures,
    bool? detectHandwriting,
    bool? embedOflFonts,
    bool? includeProvenanceComments,
    bool? drawTableRules,
    bool? emitOutlines,
    double? uncertaintyThreshold,
    bool? autoOrient90180,
    bool? deskew,
    bool? autoCropPage,
    bool? removeDarkMargins,
    bool? rectifyPerspective,
    bool? denoise,
    bool? removeShadows,
    bool? whitenBackground,
    bool? preserveColorRegions,
    bool? adaptiveThreshold,
    FfiProfileOutputMode? outputMode,
    List<FfiProfileCompanionFormat>? companionFormats,
    bool? combineImagesIntoPdf,
    FfiProfileCompressionKind? compression,
    int? renderDpi,
    FfiProfileEpPreference? epPreference,
    int? workerThreads,
    int? batchConcurrency,
  }) {
    return FfiProcessingProfile(
      id: id ?? this.id,
      name: name ?? this.name,
      preset: preset ?? this.preset,
      isBuiltin: isBuiltin ?? this.isBuiltin,
      accuracyTier: accuracyTier ?? this.accuracyTier,
      languages: languages ?? this.languages,
      forceOcrAllPages: forceOcrAllPages ?? this.forceOcrAllPages,
      preserveLayoutColumns:
          preserveLayoutColumns ?? this.preserveLayoutColumns,
      detectTables: detectTables ?? this.detectTables,
      isolateFigures: isolateFigures ?? this.isolateFigures,
      detectHandwriting: detectHandwriting ?? this.detectHandwriting,
      embedOflFonts: embedOflFonts ?? this.embedOflFonts,
      includeProvenanceComments:
          includeProvenanceComments ?? this.includeProvenanceComments,
      drawTableRules: drawTableRules ?? this.drawTableRules,
      emitOutlines: emitOutlines ?? this.emitOutlines,
      uncertaintyThreshold: uncertaintyThreshold ?? this.uncertaintyThreshold,
      autoOrient90180: autoOrient90180 ?? this.autoOrient90180,
      deskew: deskew ?? this.deskew,
      autoCropPage: autoCropPage ?? this.autoCropPage,
      removeDarkMargins: removeDarkMargins ?? this.removeDarkMargins,
      rectifyPerspective: rectifyPerspective ?? this.rectifyPerspective,
      denoise: denoise ?? this.denoise,
      removeShadows: removeShadows ?? this.removeShadows,
      whitenBackground: whitenBackground ?? this.whitenBackground,
      preserveColorRegions: preserveColorRegions ?? this.preserveColorRegions,
      adaptiveThreshold: adaptiveThreshold ?? this.adaptiveThreshold,
      outputMode: outputMode ?? this.outputMode,
      companionFormats: companionFormats ?? this.companionFormats,
      combineImagesIntoPdf: combineImagesIntoPdf ?? this.combineImagesIntoPdf,
      compression: compression ?? this.compression,
      renderDpi: renderDpi ?? this.renderDpi,
      epPreference: epPreference ?? this.epPreference,
      workerThreads: workerThreads ?? this.workerThreads,
      batchConcurrency: batchConcurrency ?? this.batchConcurrency,
    );
  }
}

/// Persisted preset catalog and live editable [workingProfile] (`4.1.2`).
@immutable
class ProcessingProfilesState {
  ProcessingProfilesState({
    List<FfiProcessingProfile>? profiles,
    this.activeProfileId = kPresetIdCleanDigitalBook,
    FfiProcessingProfile? workingProfile,
    this.isHydrated = false,
    this.isPersisted = false,
    this.isBusy = false,
    this.hasUnsavedCustomEdits = false,
    this.statusMessage,
    this.errorMessage,
  })  : profiles = profiles ?? buildCanonicalProcessingPresets(),
        workingProfile = workingProfile ?? buildCanonicalProcessingPresets()[1];

  final List<FfiProcessingProfile> profiles;
  final String activeProfileId;
  final FfiProcessingProfile workingProfile;
  final bool isHydrated;
  final bool isPersisted;
  final bool isBusy;
  final bool hasUnsavedCustomEdits;
  final String? statusMessage;
  final String? errorMessage;

  FfiProcessingProfile get activePersistedProfile => profiles.firstWhere(
        (FfiProcessingProfile p) => p.id == activeProfileId,
        orElse: () => profiles.first,
      );

  ProcessingProfilesState copyWith({
    List<FfiProcessingProfile>? profiles,
    String? activeProfileId,
    FfiProcessingProfile? workingProfile,
    bool? isHydrated,
    bool? isPersisted,
    bool? isBusy,
    bool? hasUnsavedCustomEdits,
    String? statusMessage,
    bool clearStatus = false,
    String? errorMessage,
    bool clearError = false,
  }) {
    return ProcessingProfilesState(
      profiles: profiles ?? this.profiles,
      activeProfileId: activeProfileId ?? this.activeProfileId,
      workingProfile: workingProfile ?? this.workingProfile,
      isHydrated: isHydrated ?? this.isHydrated,
      isPersisted: isPersisted ?? this.isPersisted,
      isBusy: isBusy ?? this.isBusy,
      hasUnsavedCustomEdits:
          hasUnsavedCustomEdits ?? this.hasUnsavedCustomEdits,
      statusMessage: clearStatus ? null : (statusMessage ?? this.statusMessage),
      errorMessage: clearError ? null : (errorMessage ?? this.errorMessage),
    );
  }
}

/// Manages SQLite-backed processing profiles and live preset selection (`4.1.2`).
class ProcessingProfilesController extends Notifier<ProcessingProfilesState> {
  @override
  ProcessingProfilesState build() => ProcessingProfilesState();

  /// Hydrates profiles from SQLite only once unless [force] is true.
  Future<void> hydrate({bool force = false}) async {
    if (state.isHydrated && !force) {
      return;
    }
    try {
      final FfiProcessingProfilesSnapshot? snapshot =
          await ref.read(appSettingsStoreProvider).loadProcessingProfiles();
      if (!ref.mounted) {
        return;
      }
      if (snapshot == null || snapshot.profiles.isEmpty) {
        state = state.copyWith(isHydrated: true, isPersisted: false);
        return;
      }
      _applySnapshot(snapshot, statusMessage: null);
    } catch (_) {
      if (ref.mounted) {
        state = state.copyWith(isHydrated: true, isPersisted: false);
      }
    }
  }

  void _applySnapshot(
    FfiProcessingProfilesSnapshot snapshot, {
    String? statusMessage,
  }) {
    final List<FfiProcessingProfile> ordered =
        List<FfiProcessingProfile>.from(snapshot.profiles);
    final FfiProcessingProfile active = ordered.firstWhere(
      (FfiProcessingProfile p) => p.id == snapshot.activeProfileId,
      orElse: () => ordered.first,
    );
    state = state.copyWith(
      profiles: ordered,
      activeProfileId: active.id,
      workingProfile: active,
      isHydrated: true,
      isPersisted: true,
      isBusy: false,
      hasUnsavedCustomEdits: false,
      statusMessage: statusMessage,
      clearStatus: statusMessage == null,
      clearError: true,
    );
  }

  /// Selects a built-in or custom preset and persists active selection in SQLite.
  Future<void> selectProfile(String profileId) async {
    final FfiProcessingProfile target = state.profiles.firstWhere(
      (FfiProcessingProfile p) => p.id == profileId,
      orElse: () => state.activePersistedProfile,
    );
    state = state.copyWith(
      activeProfileId: target.id,
      workingProfile: target,
      hasUnsavedCustomEdits: false,
      statusMessage: 'Selected "${target.name}" profile.',
      clearError: true,
    );
    try {
      final FfiProcessingProfilesSnapshot? snapshot = await ref
          .read(appSettingsStoreProvider)
          .setActiveProcessingProfile(target.id);
      if (ref.mounted && snapshot != null && snapshot.profiles.isNotEmpty) {
        _applySnapshot(
          snapshot,
          statusMessage: 'Active profile: ${target.name} (saved in SQLite).',
        );
      }
    } catch (_) {
      // Keep local working selection responsive even in mocked/headless tests.
    }
  }

  /// Updates the active working profile immediately (marked Custom when edited).
  void updateWorkingProfile(
    FfiProcessingProfile Function(FfiProcessingProfile current) transform,
  ) {
    final FfiProcessingProfile updated = transform(state.workingProfile);
    final bool sameAsStored = updated == state.activePersistedProfile;
    state = state.copyWith(
      workingProfile: updated,
      hasUnsavedCustomEdits: !sameAsStored,
      clearStatus: true,
      clearError: true,
    );
  }

  /// Reverts unsaved custom tweaks back to the stored active preset.
  void resetUnsavedEdits() {
    final FfiProcessingProfile stored = state.activePersistedProfile;
    state = state.copyWith(
      workingProfile: stored,
      hasUnsavedCustomEdits: false,
      statusMessage: 'Reset edits to "${stored.name}".',
      clearError: true,
    );
  }

  /// Saves the working configuration as a custom SQLite preset and activates it.
  Future<bool> saveCustomProfile(String name) async {
    final String trimmed = name.trim();
    if (trimmed.isEmpty) {
      state = state.copyWith(errorMessage: 'Enter a name for the custom preset.');
      return false;
    }
    state = state.copyWith(isBusy: true, clearError: true);
    final String slug = trimmed
        .toLowerCase()
        .replaceAll(RegExp(r'[^a-z0-9]+'), '_')
        .replaceAll(RegExp(r'^_+|_+$'), '');
    final FfiProcessingProfile current = state.workingProfile;
    final bool updateExistingCustom =
        !current.isBuiltin && current.name.toLowerCase() == trimmed.toLowerCase();
    final String customId = updateExistingCustom
        ? current.id
        : 'custom_${slug.isEmpty ? 'profile' : slug}_${DateTime.now().millisecondsSinceEpoch}';
    final FfiProcessingProfile candidate = current.copyWith(
      id: customId,
      name: trimmed,
      preset: FfiProcessingPresetKind.custom,
      isBuiltin: false,
    );

    try {
      final FfiProcessingProfilesSnapshot? snapshot = await ref
          .read(appSettingsStoreProvider)
          .saveProcessingProfile(candidate, setActive: true);
      if (!ref.mounted) {
        return true;
      }
      if (snapshot != null && snapshot.profiles.isNotEmpty) {
        _applySnapshot(
          snapshot,
          statusMessage: 'Saved custom profile "$trimmed" to SQLite.',
        );
      } else {
        // Offline/in-memory fallback when store doesn't override profile APIs.
        final List<FfiProcessingProfile> next =
            List<FfiProcessingProfile>.from(state.profiles);
        final int idx = next.indexWhere((FfiProcessingProfile p) => p.id == customId);
        if (idx >= 0) {
          next[idx] = candidate;
        } else {
          next.add(candidate);
        }
        state = state.copyWith(
          profiles: next,
          activeProfileId: customId,
          workingProfile: candidate,
          isBusy: false,
          hasUnsavedCustomEdits: false,
          statusMessage: 'Saved custom profile "$trimmed".',
        );
      }
      return true;
    } catch (err) {
      if (ref.mounted) {
        state = state.copyWith(
          isBusy: false,
          errorMessage: 'Failed to save custom profile: $err',
        );
      }
      return false;
    }
  }

  /// Deletes a user custom preset from SQLite (built-in presets are protected).
  Future<void> deleteCustomProfile(String profileId) async {
    final FfiProcessingProfile? target = state.profiles
        .where((FfiProcessingProfile p) => p.id == profileId)
        .firstOrNull;
    if (target == null || target.isBuiltin) {
      return;
    }
    state = state.copyWith(isBusy: true, clearError: true);
    try {
      final FfiProcessingProfilesSnapshot? snapshot = await ref
          .read(appSettingsStoreProvider)
          .deleteProcessingProfile(profileId);
      if (!ref.mounted) {
        return;
      }
      if (snapshot != null && snapshot.profiles.isNotEmpty) {
        _applySnapshot(
          snapshot,
          statusMessage: 'Deleted custom profile "${target.name}".',
        );
      } else {
        final List<FfiProcessingProfile> remaining = state.profiles
            .where((FfiProcessingProfile p) => p.id != profileId)
            .toList(growable: false);
        final String nextId = state.activeProfileId == profileId
            ? remaining.first.id
            : state.activeProfileId;
        final FfiProcessingProfile nextActive = remaining.firstWhere(
          (FfiProcessingProfile p) => p.id == nextId,
          orElse: () => remaining.first,
        );
        state = state.copyWith(
          profiles: remaining,
          activeProfileId: nextActive.id,
          workingProfile: nextActive,
          isBusy: false,
          hasUnsavedCustomEdits: false,
          statusMessage: 'Deleted custom profile "${target.name}".',
        );
      }
    } catch (err) {
      if (ref.mounted) {
        state = state.copyWith(
          isBusy: false,
          errorMessage: 'Failed to delete custom profile: $err',
        );
      }
    }
  }
}

final NotifierProvider<ProcessingProfilesController, ProcessingProfilesState>
    processingProfilesProvider =
    NotifierProvider<ProcessingProfilesController, ProcessingProfilesState>(
  ProcessingProfilesController.new,
);
