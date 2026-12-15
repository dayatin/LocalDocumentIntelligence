import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../core/ffi/docintel_ffi_service.dart';
import '../../core/settings/processing_profile_controller.dart';
import '../../core/theme/app_tokens.dart';

/// Prompts the user to save the current working profile as a named custom SQLite preset.
Future<void> promptSaveCustomProcessingProfile(
  BuildContext context,
  WidgetRef ref,
) async {
  final String? chosenName = await showDialog<String>(
    context: context,
    builder: (BuildContext ctx) => const _SaveCustomProfileDialog(),
  );
  if (chosenName != null && chosenName.trim().isNotEmpty) {
    await ref
        .read(processingProfilesProvider.notifier)
        .saveCustomProfile(chosenName.trim());
  }
}

class _SaveCustomProfileDialog extends StatefulWidget {
  const _SaveCustomProfileDialog();

  @override
  State<_SaveCustomProfileDialog> createState() =>
      _SaveCustomProfileDialogState();
}

class _SaveCustomProfileDialogState extends State<_SaveCustomProfileDialog> {
  final TextEditingController _controller = TextEditingController();

  @override
  void dispose() {
    _controller.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    return AlertDialog(
      title: const Text('Save Custom Processing Profile'),
      content: TextField(
        key: const Key('profile-custom-name-input'),
        controller: _controller,
        autofocus: true,
        decoration: const InputDecoration(
          labelText: 'Profile Name',
          hintText: 'e.g. Custom Invoice Archival',
          border: OutlineInputBorder(),
        ),
        onSubmitted: (String value) => Navigator.of(context).pop(value),
      ),
      actions: <Widget>[
        TextButton(
          onPressed: () => Navigator.of(context).pop(),
          child: const Text('Cancel'),
        ),
        FilledButton(
          key: const Key('profile-custom-save-confirm'),
          onPressed: () => Navigator.of(context).pop(_controller.text),
          child: const Text('Save Preset'),
        ),
      ],
    );
  }
}

/// Opens the full Material 3 [ProcessingProfileEditorPanel] inside an adaptive dialog.
Future<void> showProcessingProfileEditorDialog(BuildContext context) async {
  await showDialog<void>(
    context: context,
    builder: (BuildContext ctx) => Dialog(
      insetPadding: const EdgeInsets.all(AppTokens.spaceMd),
      child: ConstrainedBox(
        constraints: const BoxConstraints(maxWidth: 780, maxHeight: 720),
        child: Column(
          children: <Widget>[
            Padding(
              padding: const EdgeInsets.symmetric(
                horizontal: AppTokens.spaceMd,
                vertical: AppTokens.spaceSm,
              ),
              child: Row(
                children: <Widget>[
                  const Icon(Icons.tune_outlined),
                  const SizedBox(width: AppTokens.spaceSm),
                  Expanded(
                    child: Text(
                      'Configure Processing Profile',
                      style: Theme.of(ctx).textTheme.titleMedium,
                    ),
                  ),
                  IconButton(
                    key: const Key('profile-editor-dialog-close'),
                    tooltip: 'Close',
                    onPressed: () => Navigator.of(ctx).pop(),
                    icon: const Icon(Icons.close),
                  ),
                ],
              ),
            ),
            const Divider(height: 1),
            const Expanded(
              child: SingleChildScrollView(
                padding: EdgeInsets.all(AppTokens.spaceMd),
                child: ProcessingProfileEditorPanel(),
              ),
            ),
          ],
        ),
      ),
    ),
  );
}

/// Compact reusable preset selector + summary bar used across OCR, Batch, Viewer & Settings (`4.1.2`).
class ProcessingProfileSelectorBar extends ConsumerWidget {
  const ProcessingProfileSelectorBar({
    super.key,
    this.compact = false,
    this.showCustomizeButton = true,
  });

  final bool compact;
  final bool showCustomizeButton;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final ProcessingProfilesState profilesState =
        ref.watch(processingProfilesProvider);
    final ProcessingProfilesController ctrl =
        ref.read(processingProfilesProvider.notifier);
    final FfiProcessingProfile active = profilesState.workingProfile;
    final ColorScheme scheme = Theme.of(context).colorScheme;
    final TextTheme text = Theme.of(context).textTheme;

    if (compact) {
      return Container(
        key: const Key('processing-profile-selector-bar'),
        padding: const EdgeInsets.symmetric(
          horizontal: AppTokens.spaceXs,
          vertical: 4,
        ),
        decoration: BoxDecoration(
          color: scheme.surfaceContainerLow,
          borderRadius: BorderRadius.circular(AppTokens.radiusSm),
          border: Border.all(color: scheme.outlineVariant),
        ),
        child: Row(
          children: <Widget>[
            Icon(Icons.tune_outlined, size: 15, color: scheme.primary),
            const SizedBox(width: 6),
            Expanded(
              child: DropdownButtonHideUnderline(
                child: DropdownButton<String>(
                  key: const Key('processing-profile-compact-dropdown'),
                  isExpanded: true,
                  isDense: true,
                  style: text.labelMedium,
                  value: profilesState.profiles
                          .any((FfiProcessingProfile p) => p.id == active.id)
                      ? active.id
                      : profilesState.profiles.first.id,
                  items: <DropdownMenuItem<String>>[
                    for (final FfiProcessingProfile profile
                        in profilesState.profiles)
                      DropdownMenuItem<String>(
                        value: profile.id,
                        child: Text(
                          profilesState.hasUnsavedCustomEdits &&
                                  profile.id == profilesState.activeProfileId
                              ? '${profile.name} (Custom)'
                              : profile.name,
                          overflow: TextOverflow.ellipsis,
                        ),
                      ),
                  ],
                  onChanged: (String? id) {
                    if (id != null) {
                      ctrl.selectProfile(id);
                    }
                  },
                ),
              ),
            ),
            if (profilesState.hasUnsavedCustomEdits)
              IconButton(
                key: const Key('profile-save-custom-button'),
                visualDensity: VisualDensity.compact,
                tooltip: 'Save as custom preset',
                onPressed: () =>
                    promptSaveCustomProcessingProfile(context, ref),
                icon: const Icon(Icons.bookmark_add_outlined, size: 16),
              ),
            if (showCustomizeButton)
              IconButton(
                key: const Key('profile-customize-button'),
                visualDensity: VisualDensity.compact,
                tooltip: 'Configure Processing Profile',
                onPressed: () => showProcessingProfileEditorDialog(context),
                icon: const Icon(Icons.tune_outlined, size: 16),
              ),
          ],
        ),
      );
    }

    return Container(
      key: const Key('processing-profile-selector-bar'),
      padding: const EdgeInsets.all(AppTokens.spaceSm),
      decoration: BoxDecoration(
        color: scheme.surfaceContainerLow,
        borderRadius: BorderRadius.circular(AppTokens.radiusMd),
        border: Border.all(color: scheme.outlineVariant),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: <Widget>[
          Wrap(
            spacing: AppTokens.spaceXs,
            runSpacing: AppTokens.spaceXs,
            crossAxisAlignment: WrapCrossAlignment.center,
            children: <Widget>[
              Icon(Icons.tune_outlined, size: 16, color: scheme.primary),
              Text(
                profilesState.hasUnsavedCustomEdits
                    ? 'Profile: Custom (unsaved edits)'
                    : 'Profile: ${active.name}',
                key: const Key('processing-profile-active-label'),
                style: text.labelLarge,
              ),
              if (profilesState.hasUnsavedCustomEdits)
                TextButton.icon(
                  key: const Key('profile-reset-edits-button'),
                  onPressed: ctrl.resetUnsavedEdits,
                  icon: const Icon(Icons.undo_outlined, size: 16),
                  label: const Text('Reset'),
                ),
              if (!active.isBuiltin && !profilesState.hasUnsavedCustomEdits)
                IconButton(
                  key: const Key('profile-delete-custom-button'),
                  tooltip: 'Delete custom preset',
                  onPressed: () => ctrl.deleteCustomProfile(active.id),
                  icon: const Icon(Icons.delete_outline, size: 18),
                ),
              if (showCustomizeButton)
                OutlinedButton.icon(
                  key: const Key('profile-customize-button'),
                  onPressed: () => showProcessingProfileEditorDialog(context),
                  icon: const Icon(Icons.tune_outlined, size: 16),
                  label: const Text('Customize'),
                ),
            ],
          ),
          const SizedBox(height: AppTokens.spaceXs),
          Wrap(
            spacing: AppTokens.spaceXs,
            runSpacing: AppTokens.spaceXs,
            crossAxisAlignment: WrapCrossAlignment.center,
            children: <Widget>[
              for (final FfiProcessingProfile profile in profilesState.profiles)
                ChoiceChip(
                  key: Key('profile-chip-${profile.id}'),
                  label: Text(profile.name),
                  selected: !profilesState.hasUnsavedCustomEdits &&
                      profilesState.activeProfileId == profile.id,
                  onSelected: (_) => ctrl.selectProfile(profile.id),
                ),
              if (profilesState.hasUnsavedCustomEdits)
                ActionChip(
                  key: const Key('profile-save-custom-button'),
                  avatar: const Icon(Icons.bookmark_add_outlined, size: 16),
                  label: const Text('Save as Custom...'),
                  onPressed: () => promptSaveCustomProcessingProfile(context, ref),
                ),
            ],
          ),
          if (!compact) ...<Widget>[
            const SizedBox(height: AppTokens.spaceXs),
            Text(
              '${accuracyTierLabel(active.accuracyTier)} · '
              '${active.renderDpi} DPI · '
              '${active.outputMode == FfiProfileOutputMode.cleanDigitalReconstructed ? 'Clean Digital PDF (#FFFFFF)' : 'Preserve Original Scan'} · '
              '${active.activeRestorationCount}/10 restorations · '
              'EP: ${epPreferenceLabel(active.epPreference)} · '
              'Concurrency: ${active.batchConcurrency == 0 ? 'Auto' : active.batchConcurrency}',
              key: const Key('processing-profile-summary-text'),
              style: text.bodySmall?.copyWith(color: scheme.onSurfaceVariant),
            ),
          ],
          if (profilesState.statusMessage != null) ...<Widget>[
            const SizedBox(height: 4),
            Text(
              profilesState.statusMessage!,
              key: const Key('processing-profile-status-message'),
              style: text.bodySmall?.copyWith(color: scheme.primary),
            ),
          ],
          if (profilesState.errorMessage != null) ...<Widget>[
            const SizedBox(height: 4),
            Text(
              profilesState.errorMessage!,
              key: const Key('processing-profile-error-message'),
              style: text.bodySmall?.copyWith(color: scheme.error),
            ),
          ],
        ],
      ),
    );
  }
}

/// Complete configuration form wired to every field on [FfiProcessingProfile] (`4.1.2`).
class ProcessingProfileEditorPanel extends ConsumerWidget {
  const ProcessingProfileEditorPanel({
    super.key,
    this.includeSelectorBar = true,
  });

  final bool includeSelectorBar;

  void _toggleLanguage(
    ProcessingProfilesController ctrl,
    FfiProcessingProfile current,
    String code,
  ) {
    final List<String> next = List<String>.from(current.languages);
    if (next.contains(code)) {
      if (next.length > 1) {
        next.remove(code);
      }
    } else {
      next.add(code);
    }
    ctrl.updateWorkingProfile((FfiProcessingProfile p) => p.copyWith(languages: next));
  }

  void _toggleCompanion(
    ProcessingProfilesController ctrl,
    FfiProcessingProfile current,
    FfiProfileCompanionFormat format,
  ) {
    final List<FfiProfileCompanionFormat> next =
        List<FfiProfileCompanionFormat>.from(current.companionFormats);
    if (next.contains(format)) {
      next.remove(format);
    } else {
      next.add(format);
    }
    ctrl.updateWorkingProfile(
      (FfiProcessingProfile p) => p.copyWith(companionFormats: next),
    );
  }

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final ProcessingProfilesState profilesState =
        ref.watch(processingProfilesProvider);
    final ProcessingProfilesController ctrl =
        ref.read(processingProfilesProvider.notifier);
    final FfiProcessingProfile profile = profilesState.workingProfile;
    final TextTheme text = Theme.of(context).textTheme;
    final ColorScheme scheme = Theme.of(context).colorScheme;

    return Column(
      key: const Key('processing-profile-editor-panel'),
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: <Widget>[
        if (includeSelectorBar) ...<Widget>[
          const ProcessingProfileSelectorBar(showCustomizeButton: false),
          const SizedBox(height: AppTokens.spaceMd),
        ],

        // 1. Accuracy, Languages & Output Mode
        Text('OCR Accuracy & Output Synthesis', style: text.titleSmall),
        const SizedBox(height: AppTokens.spaceXs),
        FittedBox(
          fit: BoxFit.scaleDown,
          alignment: Alignment.centerLeft,
          child: SegmentedButton<FfiProcessingAccuracyTier>(
            key: const Key('profile-accuracy-segmented'),
            segments: const <ButtonSegment<FfiProcessingAccuracyTier>>[
              ButtonSegment<FfiProcessingAccuracyTier>(
                value: FfiProcessingAccuracyTier.tiny,
                label: Text('Tiny (Fast)'),
              ),
              ButtonSegment<FfiProcessingAccuracyTier>(
                value: FfiProcessingAccuracyTier.standard,
                label: Text('Standard'),
              ),
              ButtonSegment<FfiProcessingAccuracyTier>(
                value: FfiProcessingAccuracyTier.accurate,
                label: Text('Accurate'),
              ),
            ],
            selected: <FfiProcessingAccuracyTier>{profile.accuracyTier},
            onSelectionChanged: (Set<FfiProcessingAccuracyTier> sel) {
              if (sel.isNotEmpty) {
                ctrl.updateWorkingProfile(
                  (FfiProcessingProfile p) => p.copyWith(accuracyTier: sel.first),
                );
              }
            },
          ),
        ),
        const SizedBox(height: AppTokens.spaceSm),
        FittedBox(
          fit: BoxFit.scaleDown,
          alignment: Alignment.centerLeft,
          child: SegmentedButton<FfiProfileOutputMode>(
            key: const Key('profile-output-mode-segmented'),
            segments: const <ButtonSegment<FfiProfileOutputMode>>[
              ButtonSegment<FfiProfileOutputMode>(
                value: FfiProfileOutputMode.cleanDigitalReconstructed,
                icon: Icon(Icons.auto_fix_high_outlined, size: 16),
                label: Text('Clean Digital PDF (#FFFFFF)'),
              ),
              ButtonSegment<FfiProfileOutputMode>(
                value: FfiProfileOutputMode.preserveOriginalScan,
                icon: Icon(Icons.layers_outlined, size: 16),
                label: Text('Preserve Original Scan'),
              ),
            ],
            selected: <FfiProfileOutputMode>{profile.outputMode},
            onSelectionChanged: (Set<FfiProfileOutputMode> sel) {
              if (sel.isNotEmpty) {
                ctrl.updateWorkingProfile(
                  (FfiProcessingProfile p) => p.copyWith(outputMode: sel.first),
                );
              }
            },
          ),
        ),
        const SizedBox(height: AppTokens.spaceSm),
        Text('OCR Languages', style: text.labelLarge),
        const SizedBox(height: AppTokens.spaceXs),
        Wrap(
          spacing: AppTokens.spaceXs,
          runSpacing: AppTokens.spaceXs,
          children: <Widget>[
            for (final lang in kProcessingLanguageOptions)
              FilterChip(
                key: Key('profile-lang-${lang.code}'),
                label: Text(lang.label),
                selected: profile.languages.contains(lang.code),
                onSelected: (_) => _toggleLanguage(ctrl, profile, lang.code),
              ),
          ],
        ),
        SwitchListTile(
          key: const Key('profile-force-ocr-switch'),
          contentPadding: EdgeInsets.zero,
          title: const Text('Force OCR on Digital Pages'),
          subtitle: const Text(
            'Re-OCR pages that already contain embedded PDF text streams.',
          ),
          value: profile.forceOcrAllPages,
          onChanged: (bool v) => ctrl.updateWorkingProfile(
            (FfiProcessingProfile p) => p.copyWith(forceOcrAllPages: v),
          ),
        ),
        const Divider(),

        // 2. Photo-Safe Image Restoration Toggles
        Text('Photo-Safe Image Restoration Pipeline', style: text.titleSmall),
        const SizedBox(height: AppTokens.spaceXs),
        Wrap(
          spacing: AppTokens.spaceXs,
          runSpacing: AppTokens.spaceXs,
          children: <Widget>[
            FilterChip(
              key: const Key('profile-restore-auto-orient'),
              label: const Text('Auto Orient 90°/180°'),
              selected: profile.autoOrient90180,
              onSelected: (bool v) => ctrl.updateWorkingProfile(
                (FfiProcessingProfile p) => p.copyWith(autoOrient90180: v),
              ),
            ),
            FilterChip(
              key: const Key('profile-restore-deskew'),
              label: const Text('Deskew (±15°)'),
              selected: profile.deskew,
              onSelected: (bool v) => ctrl.updateWorkingProfile(
                (FfiProcessingProfile p) => p.copyWith(deskew: v),
              ),
            ),
            FilterChip(
              key: const Key('profile-restore-auto-crop'),
              label: const Text('Auto Crop Page'),
              selected: profile.autoCropPage,
              onSelected: (bool v) => ctrl.updateWorkingProfile(
                (FfiProcessingProfile p) => p.copyWith(autoCropPage: v),
              ),
            ),
            FilterChip(
              key: const Key('profile-restore-dark-margins'),
              label: const Text('Remove Dark Margins'),
              selected: profile.removeDarkMargins,
              onSelected: (bool v) => ctrl.updateWorkingProfile(
                (FfiProcessingProfile p) => p.copyWith(removeDarkMargins: v),
              ),
            ),
            FilterChip(
              key: const Key('profile-restore-perspective'),
              label: const Text('Rectify Perspective'),
              selected: profile.rectifyPerspective,
              onSelected: (bool v) => ctrl.updateWorkingProfile(
                (FfiProcessingProfile p) => p.copyWith(rectifyPerspective: v),
              ),
            ),
            FilterChip(
              key: const Key('profile-restore-denoise'),
              label: const Text('Denoise'),
              selected: profile.denoise,
              onSelected: (bool v) => ctrl.updateWorkingProfile(
                (FfiProcessingProfile p) => p.copyWith(denoise: v),
              ),
            ),
            FilterChip(
              key: const Key('profile-restore-shadows'),
              label: const Text('Remove Shadows'),
              selected: profile.removeShadows,
              onSelected: (bool v) => ctrl.updateWorkingProfile(
                (FfiProcessingProfile p) => p.copyWith(removeShadows: v),
              ),
            ),
            FilterChip(
              key: const Key('profile-restore-whiten'),
              label: const Text('Whiten Background (#FFFFFF)'),
              selected: profile.whitenBackground,
              onSelected: (bool v) => ctrl.updateWorkingProfile(
                (FfiProcessingProfile p) => p.copyWith(whitenBackground: v),
              ),
            ),
            FilterChip(
              key: const Key('profile-restore-preserve-color'),
              label: const Text('Preserve Color Regions'),
              selected: profile.preserveColorRegions,
              onSelected: (bool v) => ctrl.updateWorkingProfile(
                (FfiProcessingProfile p) => p.copyWith(preserveColorRegions: v),
              ),
            ),
            FilterChip(
              key: const Key('profile-restore-adaptive-threshold'),
              label: const Text('Sauvola B&W Threshold'),
              selected: profile.adaptiveThreshold,
              onSelected: (bool v) => ctrl.updateWorkingProfile(
                (FfiProcessingProfile p) => p.copyWith(adaptiveThreshold: v),
              ),
            ),
          ],
        ),
        const Divider(),

        // 3. Semantic Layout & Reconstruction
        Text('Layout, Figures & Digital Reconstruction', style: text.titleSmall),
        const SizedBox(height: AppTokens.spaceXs),
        Wrap(
          spacing: AppTokens.spaceXs,
          runSpacing: AppTokens.spaceXs,
          children: <Widget>[
            FilterChip(
              key: const Key('profile-layout-columns'),
              label: const Text('Multi-Column Reading Order'),
              selected: profile.preserveLayoutColumns,
              onSelected: (bool v) => ctrl.updateWorkingProfile(
                (FfiProcessingProfile p) => p.copyWith(preserveLayoutColumns: v),
              ),
            ),
            FilterChip(
              key: const Key('profile-layout-tables'),
              label: const Text('Detect & Normalize Tables'),
              selected: profile.detectTables,
              onSelected: (bool v) => ctrl.updateWorkingProfile(
                (FfiProcessingProfile p) => p.copyWith(detectTables: v),
              ),
            ),
            FilterChip(
              key: const Key('profile-layout-figures'),
              label: const Text('Isolate Figures & Diagrams'),
              selected: profile.isolateFigures,
              onSelected: (bool v) => ctrl.updateWorkingProfile(
                (FfiProcessingProfile p) => p.copyWith(isolateFigures: v),
              ),
            ),
            FilterChip(
              key: const Key('profile-layout-handwriting'),
              label: const Text('Flag Handwriting'),
              selected: profile.detectHandwriting,
              onSelected: (bool v) => ctrl.updateWorkingProfile(
                (FfiProcessingProfile p) => p.copyWith(detectHandwriting: v),
              ),
            ),
            FilterChip(
              key: const Key('profile-layout-ofl-fonts'),
              label: const Text('Embed OFL Vector Fonts'),
              selected: profile.embedOflFonts,
              onSelected: (bool v) => ctrl.updateWorkingProfile(
                (FfiProcessingProfile p) => p.copyWith(embedOflFonts: v),
              ),
            ),
            FilterChip(
              key: const Key('profile-layout-provenance'),
              label: const Text('DOCX Provenance Comments'),
              selected: profile.includeProvenanceComments,
              onSelected: (bool v) => ctrl.updateWorkingProfile(
                (FfiProcessingProfile p) =>
                    p.copyWith(includeProvenanceComments: v),
              ),
            ),
            FilterChip(
              key: const Key('profile-layout-table-rules'),
              label: const Text('Draw PDF Table Rules'),
              selected: profile.drawTableRules,
              onSelected: (bool v) => ctrl.updateWorkingProfile(
                (FfiProcessingProfile p) => p.copyWith(drawTableRules: v),
              ),
            ),
            FilterChip(
              key: const Key('profile-layout-outlines'),
              label: const Text('Emit /Outlines Bookmarks'),
              selected: profile.emitOutlines,
              onSelected: (bool v) => ctrl.updateWorkingProfile(
                (FfiProcessingProfile p) => p.copyWith(emitOutlines: v),
              ),
            ),
          ],
        ),
        Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: <Widget>[
            Text(
              'Uncertainty Threshold: ${(profile.uncertaintyThreshold * 100).round()}%',
              style: text.labelLarge,
            ),
            Slider(
              key: const Key('profile-uncertainty-slider'),
              min: 0.40,
              max: 0.95,
              divisions: 11,
              value: profile.uncertaintyThreshold.clamp(0.40, 0.95),
              label: '${(profile.uncertaintyThreshold * 100).round()}%',
              onChanged: (double v) => ctrl.updateWorkingProfile(
                (FfiProcessingProfile p) => p.copyWith(
                  uncertaintyThreshold: double.parse(v.toStringAsFixed(2)),
                ),
              ),
            ),
          ],
        ),
        const Divider(),

        // 4. Companion Export Formats, Compression & DPI
        Text('Companion Exports, Compression & DPI', style: text.titleSmall),
        const SizedBox(height: AppTokens.spaceXs),
        Wrap(
          spacing: AppTokens.spaceXs,
          runSpacing: AppTokens.spaceXs,
          children: <Widget>[
            for (final opt in kProcessingCompanionOptions)
              FilterChip(
                key: Key('profile-export-${opt.key}'),
                label: Text(opt.label),
                selected: profile.companionFormats.contains(opt.format),
                onSelected: (_) => _toggleCompanion(ctrl, profile, opt.format),
              ),
          ],
        ),
        SwitchListTile(
          key: const Key('profile-combine-images-switch'),
          contentPadding: EdgeInsets.zero,
          title: const Text('Combine Multi-Images into Single PDF'),
          value: profile.combineImagesIntoPdf,
          onChanged: (bool v) => ctrl.updateWorkingProfile(
            (FfiProcessingProfile p) => p.copyWith(combineImagesIntoPdf: v),
          ),
        ),
        Wrap(
          spacing: AppTokens.spaceSm,
          runSpacing: AppTokens.spaceXs,
          crossAxisAlignment: WrapCrossAlignment.center,
          children: <Widget>[
            Text('Compression:', style: text.labelLarge),
            for (final kind in FfiProfileCompressionKind.values)
              ChoiceChip(
                key: Key('profile-compression-${kind.name}'),
                label: Text(compressionKindLabel(kind)),
                selected: profile.compression == kind,
                onSelected: (_) => ctrl.updateWorkingProfile(
                  (FfiProcessingProfile p) => p.copyWith(compression: kind),
                ),
              ),
          ],
        ),
        const SizedBox(height: AppTokens.spaceXs),
        Wrap(
          spacing: AppTokens.spaceXs,
          runSpacing: AppTokens.spaceXs,
          crossAxisAlignment: WrapCrossAlignment.center,
          children: <Widget>[
            Text('Render DPI:', style: text.labelLarge),
            for (final int dpi in <int>[100, 150, 200, 300, 400, 600])
              ChoiceChip(
                key: Key('profile-dpi-$dpi'),
                label: Text('$dpi DPI'),
                selected: profile.renderDpi == dpi,
                onSelected: (_) => ctrl.updateWorkingProfile(
                  (FfiProcessingProfile p) => p.copyWith(renderDpi: dpi),
                ),
              ),
          ],
        ),
        const Divider(),

        // 5. Execution Provider & Bounded Concurrency
        Text('Hardware Execution & Concurrency', style: text.titleSmall),
        const SizedBox(height: AppTokens.spaceXs),
        Wrap(
          spacing: AppTokens.spaceXs,
          runSpacing: AppTokens.spaceXs,
          children: <Widget>[
            for (final ep in FfiProfileEpPreference.values)
              ChoiceChip(
                key: Key('profile-ep-${ep.name}'),
                label: Text(epPreferenceLabel(ep)),
                selected: profile.epPreference == ep,
                onSelected: (_) => ctrl.updateWorkingProfile(
                  (FfiProcessingProfile p) => p.copyWith(epPreference: ep),
                ),
              ),
          ],
        ),
        const SizedBox(height: AppTokens.spaceSm),
        Wrap(
          spacing: AppTokens.spaceMd,
          runSpacing: AppTokens.spaceSm,
          crossAxisAlignment: WrapCrossAlignment.center,
          children: <Widget>[
            Wrap(
              spacing: AppTokens.spaceXs,
              crossAxisAlignment: WrapCrossAlignment.center,
              children: <Widget>[
                Text('Worker Threads:', style: text.labelLarge),
                DropdownButton<int>(
                  key: const Key('profile-worker-threads-dropdown'),
                  value: <int>{0, 1, 2, 4, 6, 8, 12, 16}
                          .contains(profile.workerThreads)
                      ? profile.workerThreads
                      : 0,
                  items: const <DropdownMenuItem<int>>[
                    DropdownMenuItem<int>(value: 0, child: Text('Auto (0)')),
                    DropdownMenuItem<int>(value: 1, child: Text('1')),
                    DropdownMenuItem<int>(value: 2, child: Text('2')),
                    DropdownMenuItem<int>(value: 4, child: Text('4')),
                    DropdownMenuItem<int>(value: 6, child: Text('6')),
                    DropdownMenuItem<int>(value: 8, child: Text('8')),
                    DropdownMenuItem<int>(value: 12, child: Text('12')),
                    DropdownMenuItem<int>(value: 16, child: Text('16')),
                  ],
                  onChanged: (int? v) {
                    if (v != null) {
                      ctrl.updateWorkingProfile(
                        (FfiProcessingProfile p) => p.copyWith(workerThreads: v),
                      );
                    }
                  },
                ),
              ],
            ),
            Wrap(
              spacing: AppTokens.spaceXs,
              crossAxisAlignment: WrapCrossAlignment.center,
              children: <Widget>[
                Text('Batch Concurrency:', style: text.labelLarge),
                DropdownButton<int>(
                  key: const Key('profile-batch-concurrency-dropdown'),
                  value: <int>{0, 1, 2, 4, 6, 8}
                          .contains(profile.batchConcurrency)
                      ? profile.batchConcurrency
                      : 0,
                  items: const <DropdownMenuItem<int>>[
                    DropdownMenuItem<int>(value: 0, child: Text('Auto (Tier Cap)')),
                    DropdownMenuItem<int>(value: 1, child: Text('1')),
                    DropdownMenuItem<int>(value: 2, child: Text('2')),
                    DropdownMenuItem<int>(value: 4, child: Text('4')),
                    DropdownMenuItem<int>(value: 6, child: Text('6')),
                    DropdownMenuItem<int>(value: 8, child: Text('8')),
                  ],
                  onChanged: (int? v) {
                    if (v != null) {
                      ctrl.updateWorkingProfile(
                        (FfiProcessingProfile p) =>
                            p.copyWith(batchConcurrency: v),
                      );
                    }
                  },
                ),
              ],
            ),
            if (!profile.isBuiltin || profilesState.hasUnsavedCustomEdits)
              FilledButton.icon(
                key: const Key('profile-editor-save-custom'),
                onPressed: profilesState.isBusy
                    ? null
                    : () => promptSaveCustomProcessingProfile(context, ref),
                icon: const Icon(Icons.save_outlined, size: 16),
                label: Text(
                  'Save as Custom Preset',
                  style: TextStyle(color: scheme.onPrimary),
                ),
              ),
          ],
        ),
      ],
    );
  }
}
