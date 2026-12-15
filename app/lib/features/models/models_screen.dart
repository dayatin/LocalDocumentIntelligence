import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';

import '../../core/ffi/docintel_ffi_service.dart';
import '../../core/layout/breakpoints.dart';
import '../../core/navigation/app_destinations.dart';
import '../../core/platform/file_picker_service.dart';
import '../../core/settings/app_settings_controller.dart';
import '../../core/theme/app_tokens.dart';
import '../../core/widgets/zero_egress_quickstart_card.dart';
import 'models_controller.dart';

/// Local AI & OCR model registry screen (`REQ-AI-005`).
///
/// Supports 100% offline local bundle/file import at all times, plus optional resumable
/// HTTPS downloads strictly gated by Offline Lock and explicit user opt-in confirmation.
class ModelsScreen extends ConsumerStatefulWidget {
  const ModelsScreen({super.key});

  @override
  ConsumerState<ModelsScreen> createState() => _ModelsScreenState();
}

class _ModelsScreenState extends ConsumerState<ModelsScreen> {
  final TextEditingController _urlController = TextEditingController();
  bool _optInConfirmed = false;
  bool _initialLoadRequested = false;

  @override
  void dispose() {
    _urlController.dispose();
    super.dispose();
  }

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    if (!_initialLoadRequested) {
      _initialLoadRequested = true;
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (mounted) {
          ref.read(modelsControllerProvider.notifier).refresh(quiet: true);
        }
      });
    }
  }

  Future<void> _handleOfflinePickAndImport() async {
    final ModelsController controller =
        ref.read(modelsControllerProvider.notifier);
    final SelectedDocumentFile? picked = await controller.pickPackageFile();
    if (picked == null || !mounted) {
      return;
    }

    if (picked.name.toLowerCase().endsWith('.json')) {
      await controller.importOfflineBundleFromManifestPath(picked.path);
      return;
    }

    // Prompt for metadata when importing a standalone `.onnx` weight file offline.
    final _OfflineFileMetadata? meta =
        await showDialog<_OfflineFileMetadata>(
      context: context,
      builder: (BuildContext ctx) => _SingleFileImportDialog(
        defaultName: picked.name,
        filePath: picked.path,
        computeSha256: controller.computeFileSha256,
      ),
    );
    if (meta == null || !mounted) {
      return;
    }

    await controller.importOfflineSingleFile(
      packageId: meta.packageId,
      version: meta.version,
      license: meta.license,
      kind: meta.kind,
      tier: meta.tier,
      onnxPath: picked.path,
      expectedSha256: meta.expectedSha256,
    );
  }

  @override
  Widget build(BuildContext context) {
    final WindowSizeClass sizeClass = AdaptiveLayout.of(context);
    final TextTheme text = Theme.of(context).textTheme;
    final ColorScheme colors = Theme.of(context).colorScheme;
    final AppSettingsState settings = ref.watch(appSettingsProvider);
    final ModelsState modelState = ref.watch(modelsControllerProvider);
    final ModelsController controller =
        ref.read(modelsControllerProvider.notifier);

    final bool canStartHttpsDownload = !settings.offlineLockEnabled &&
        _optInConfirmed &&
        !modelState.isBusy;

    return SingleChildScrollView(
      padding: AdaptiveLayout.contentPadding(sizeClass),
      child: Center(
        child: ConstrainedBox(
          constraints: const BoxConstraints(maxWidth: 920),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: <Widget>[
              Card(
                child: Padding(
                  padding: const EdgeInsets.all(AppTokens.spaceLg),
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: <Widget>[
                      Row(
                        children: <Widget>[
                          Expanded(
                            child: Text(
                              'Local Model Registry',
                              style: text.titleLarge,
                            ),
                          ),
                          IconButton(
                            key: const Key('models-refresh-button'),
                            tooltip: 'Refresh Installed Models',
                            onPressed:
                                modelState.isBusy ? null : controller.refresh,
                            icon: const Icon(Icons.refresh),
                          ),
                        ],
                      ),
                      const SizedBox(height: AppTokens.spaceXs),
                      _HardwareCapabilitySummary(
                        report: modelState.hardwareReport,
                        ocrStatus: modelState.ocrEngineStatus,
                      ),
                      const SizedBox(height: AppTokens.spaceXs),
                      SwitchListTile.adaptive(
                        key: const Key('models-inline-offline-lock-switch'),
                        dense: true,
                        visualDensity: VisualDensity.compact,
                        contentPadding: EdgeInsets.zero,
                        secondary: Icon(
                          settings.offlineLockEnabled
                              ? Icons.lock_outline
                              : Icons.lock_open_outlined,
                          size: 20,
                          color: settings.offlineLockEnabled
                              ? colors.primary
                              : colors.onSurfaceVariant,
                        ),
                        title: const Text('Offline Lock (Block Network Fetches)'),
                        subtitle: Text(
                          settings.offlineLockEnabled
                              ? 'Offline Lock is active: local file import with Ed25519 + SHA-256 verification enforced.'
                              : 'Optional HTTPS downloads are permitted for signed model packs only.',
                          key: const Key('models-offline-status'),
                          style: text.bodySmall?.copyWith(
                            color: colors.onSurfaceVariant,
                          ),
                        ),
                        value: settings.offlineLockEnabled,
                        onChanged: modelState.isBusy
                            ? null
                            : (bool next) => ref
                                .read(appSettingsProvider.notifier)
                                .setOfflineLock(next),
                      ),
                      const SizedBox(height: AppTokens.spaceXs),
                      Wrap(
                        spacing: AppTokens.spaceSm,
                        runSpacing: AppTokens.spaceSm,
                        children: <Widget>[
                          FilledButton.icon(
                            key: const Key('models-import-offline-button'),
                            onPressed: modelState.isBusy
                                ? null
                                : _handleOfflinePickAndImport,
                            icon: const Icon(Icons.folder_open),
                            label: const Text('Import Offline Package'),
                          ),
                          FilledButton.tonalIcon(
                            key: const Key('models-open-settings-button'),
                            onPressed: () => GoRouter.maybeOf(context)
                                ?.go(AppDestination.settings.path),
                            icon: const Icon(Icons.tune),
                            label: const Text('Manage Offline Lock in Settings'),
                          ),
                        ],
                      ),
                      if (modelState.ocrEngineStatus != null &&
                          (!modelState.ocrEngineStatus!.ready ||
                              modelState.ocrEngineStatus!.activeBackend ==
                                  'tesseract_cli_v1')) ...<Widget>[
                        const SizedBox(height: AppTokens.spaceSm),
                        _OcrRemediationCard(
                          ocrStatus: modelState.ocrEngineStatus!,
                          offlineLockEnabled: settings.offlineLockEnabled,
                          isBusy: modelState.isBusy,
                          onImportLocalBundle: _handleOfflinePickAndImport,
                          onUnlockAndDownloadRecommended: () => controller
                              .downloadRecommendedStarterPack(
                            offlineLockEnabled: settings.offlineLockEnabled,
                            unlockOfflineLock: settings.offlineLockEnabled,
                          ),
                          onUseDetectedTesseract:
                              controller.activateTesseractFallback,
                          onRefreshStatus: controller.refreshOcrStatus,
                        ),
                      ],
                      if (modelState.statusMessage != null) ...<Widget>[
                        const SizedBox(height: AppTokens.spaceSm),
                        Text(
                          modelState.statusMessage!,
                          key: const Key('models-status-banner'),
                          style: text.bodySmall?.copyWith(
                            color: colors.primary,
                          ),
                        ),
                      ],
                      if (modelState.errorMessage != null) ...<Widget>[
                        const SizedBox(height: AppTokens.spaceSm),
                        Text(
                          modelState.errorMessage!,
                          key: const Key('models-error-banner'),
                          style: text.bodySmall?.copyWith(
                            color: colors.error,
                          ),
                        ),
                      ],
                    ],
                  ),
                ),
              ),
              if (modelState.curatedPacks.isNotEmpty) ...<Widget>[
                const SizedBox(height: AppTokens.spaceMd),
                Card(
                  key: const Key('models-starter-packs-card'),
                  child: Padding(
                    padding: const EdgeInsets.all(AppTokens.spaceLg),
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: <Widget>[
                        Row(
                          children: <Widget>[
                            Icon(
                              Icons.auto_awesome_outlined,
                              color: colors.primary,
                            ),
                            const SizedBox(width: AppTokens.spaceSm),
                            Expanded(
                              child: Text(
                                'Curated Starter Packs',
                                style: text.titleMedium,
                              ),
                            ),
                          ],
                        ),
                        const SizedBox(height: AppTokens.spaceXs),
                        Text(
                          'Verified Apache-2.0 / MIT offline packs tailored to your probed device tier. Stage manifest URLs or download when Offline Lock is disabled.',
                          style: text.bodySmall?.copyWith(
                            color: colors.onSurfaceVariant,
                          ),
                        ),
                        const SizedBox(height: AppTokens.spaceMd),
                        for (final FfiCuratedStarterPack pack
                            in modelState.curatedPacks) ...<Widget>[
                          _StarterPackTile(
                            pack: pack,
                            isRecommended: modelState.hardwareReport != null &&
                                pack.tier ==
                                    modelState
                                        .hardwareReport!.recommendedModelTier,
                            isInstalled: modelState.models.any(
                              (FfiInstalledModelRecord m) =>
                                  m.packageId == pack.packageId,
                            ),
                            canDirectDownload: !settings.offlineLockEnabled &&
                                _optInConfirmed &&
                                !modelState.isBusy,
                            onUseUrl: () {
                              _urlController.text = pack.manifestUrl;
                              setState(() {});
                            },
                            onDownload: () {
                              _urlController.text = pack.manifestUrl;
                              setState(() {});
                              controller.downloadVerifiedBundle(
                                manifestUrl: pack.manifestUrl,
                                offlineLockEnabled:
                                    settings.offlineLockEnabled,
                                userOptInConfirmed: _optInConfirmed,
                              );
                            },
                          ),
                          if (pack != modelState.curatedPacks.last)
                            const Divider(height: AppTokens.spaceMd),
                        ],
                      ],
                    ),
                  ),
                ),
              ],
              const SizedBox(height: AppTokens.spaceMd),
              Card(
                child: Padding(
                  padding: const EdgeInsets.all(AppTokens.spaceLg),
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: <Widget>[
                      Text(
                        'Opt-In Verified HTTPS Download',
                        style: text.titleMedium,
                      ),
                      const SizedBox(height: AppTokens.spaceSm),
                      TextField(
                        key: const Key('models-manifest-url-field'),
                        controller: _urlController,
                        enabled: !settings.offlineLockEnabled &&
                            !modelState.isBusy,
                        decoration: const InputDecoration(
                          labelText: 'Signed Package Manifest URL (https://...)',
                          hintText: 'https://models.example.org/pack/manifest.json',
                          border: OutlineInputBorder(),
                        ),
                      ),
                      const SizedBox(height: AppTokens.spaceSm),
                      CheckboxListTile(
                        key: const Key('models-optin-checkbox'),
                        contentPadding: EdgeInsets.zero,
                        title: const Text(
                          'Confirm opt-in download of model weights/language packs only (never document data)',
                        ),
                        value: _optInConfirmed,
                        onChanged: settings.offlineLockEnabled
                            ? null
                            : (bool? val) {
                                setState(() {
                                  _optInConfirmed = val ?? false;
                                });
                              },
                      ),
                      const SizedBox(height: AppTokens.spaceSm),
                      Wrap(
                        spacing: AppTokens.spaceSm,
                        runSpacing: AppTokens.spaceSm,
                        crossAxisAlignment: WrapCrossAlignment.center,
                        children: <Widget>[
                          FilledButton.tonalIcon(
                            key: const Key('models-download-button'),
                            onPressed: canStartHttpsDownload &&
                                    modelState.activeDownloadJobId == null
                                ? () {
                                    controller.downloadVerifiedBundle(
                                      manifestUrl: _urlController.text.trim(),
                                      offlineLockEnabled:
                                          settings.offlineLockEnabled,
                                      userOptInConfirmed: _optInConfirmed,
                                    );
                                  }
                                : null,
                            icon: const Icon(Icons.cloud_download_outlined),
                            label: const Text('Download Verified Model'),
                          ),
                          if (modelState.activeDownloadJobId != null)
                            OutlinedButton.icon(
                              key: const Key('models-download-cancel-button'),
                              onPressed: controller.cancelActiveDownload,
                              icon: const Icon(Icons.cancel_outlined),
                              label: const Text('Cancel Download'),
                            ),
                        ],
                      ),
                      if (modelState.activeDownloadJobId != null) ...<Widget>[
                        const SizedBox(height: AppTokens.spaceMd),
                        Container(
                          key: const Key('models-download-progress-card'),
                          width: double.infinity,
                          padding: const EdgeInsets.all(AppTokens.spaceMd),
                          decoration: BoxDecoration(
                            color: colors.surfaceContainerHighest,
                            borderRadius: BorderRadius.circular(
                              AppTokens.radiusSm,
                            ),
                          ),
                          child: Column(
                            crossAxisAlignment: CrossAxisAlignment.start,
                            children: <Widget>[
                              Text(
                                modelState.downloadPackageId != null
                                    ? 'Downloading ${modelState.downloadPackageId} (${modelState.downloadFileRelPath ?? "manifest"})'
                                    : 'Connecting to verified manifest...',
                                style: text.labelLarge,
                              ),
                              const SizedBox(height: AppTokens.spaceXs),
                              LinearProgressIndicator(
                                value: (modelState.downloadTotalBytes != null &&
                                        modelState.downloadTotalBytes! > 0)
                                    ? (modelState.downloadedBytes /
                                            modelState.downloadTotalBytes!)
                                        .clamp(0.0, 1.0)
                                    : null,
                              ),
                              const SizedBox(height: AppTokens.spaceXs),
                              Text(
                                modelState.downloadTotalBytes != null &&
                                        modelState.downloadTotalBytes! > 0
                                    ? '${_formatBytes(modelState.downloadedBytes)} / ${_formatBytes(modelState.downloadTotalBytes!)}'
                                    : '${_formatBytes(modelState.downloadedBytes)} received',
                                style: text.bodySmall?.copyWith(
                                  color: colors.onSurfaceVariant,
                                ),
                              ),
                            ],
                          ),
                        ),
                      ],
                    ],
                  ),
                ),
              ),
              const SizedBox(height: AppTokens.spaceMd),
              Card(
                child: Padding(
                  padding: const EdgeInsets.all(AppTokens.spaceLg),
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: <Widget>[
                      Text(
                        'Installed Models (${modelState.models.length})',
                        key: const Key('models-installed-heading'),
                        style: text.titleMedium,
                      ),
                      const SizedBox(height: AppTokens.spaceSm),
                      if (modelState.isLoading)
                        Text(
                          'Scanning local model catalog...',
                          style: text.bodyMedium?.copyWith(
                            color: colors.onSurfaceVariant,
                          ),
                        )
                      else if (modelState.models.isEmpty)
                        ZeroEgressQuickstartCard(
                          key: const Key('models-empty-state'),
                          title: 'Zero-Egress Model Quickstart',
                          subtitle:
                              'No local model packages installed yet. Use Import Offline Package or opt-in HTTPS downloads.',
                          primaryActionLabel: 'Import Offline Package',
                          primaryActionIcon: Icons.folder_open_outlined,
                          primaryActionKey:
                              const Key('models-quickstart-import-button'),
                          onPrimaryAction: modelState.isBusy
                              ? null
                              : _handleOfflinePickAndImport,
                        )
                      else
                        for (final FfiInstalledModelRecord rec
                            in modelState.models)
                          ListTile(
                            key: Key('model-item-${rec.packageId}'),
                            contentPadding: EdgeInsets.zero,
                            leading: const Icon(Icons.memory_outlined),
                            title: Text('${rec.packageId} (${rec.version})'),
                            subtitle: Text(
                              '${rec.tier.name.toUpperCase()} · ${rec.license} · '
                              '${rec.signatureVerified ? 'Ed25519 Signed (${rec.signerKeyId ?? 'trusted'})' : 'Local SHA-256'} · '
                              'SHA ${rec.verifiedSha256.substring(0, rec.verifiedSha256.length >= 12 ? 12 : rec.verifiedSha256.length)}',
                            ),
                            trailing: Wrap(
                              spacing: 4,
                              children: <Widget>[
                                IconButton(
                                  key: Key('verify-model-${rec.packageId}'),
                                  tooltip: 'Verify Ed25519 & SHA-256',
                                  onPressed: modelState.isBusy
                                      ? null
                                      : () => controller
                                          .verifyModel(rec.packageId),
                                  icon: const Icon(Icons.verified_outlined),
                                ),
                                IconButton(
                                  key: Key('rollback-model-${rec.packageId}'),
                                  tooltip: 'Rollback Previous Version',
                                  onPressed: modelState.isBusy
                                      ? null
                                      : () => controller
                                          .rollbackModel(rec.packageId),
                                  icon: const Icon(Icons.history),
                                ),
                                IconButton(
                                  key: Key('remove-model-${rec.packageId}'),
                                  tooltip: 'Remove Package',
                                  onPressed: modelState.isBusy
                                      ? null
                                      : () => controller
                                          .removeModel(rec.packageId),
                                  icon: const Icon(Icons.delete_outline),
                                ),
                              ],
                            ),
                          ),
                    ],
                  ),
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }
}

class _OcrRemediationCard extends StatelessWidget {
  const _OcrRemediationCard({
    required this.ocrStatus,
    required this.offlineLockEnabled,
    required this.isBusy,
    required this.onImportLocalBundle,
    required this.onUnlockAndDownloadRecommended,
    required this.onUseDetectedTesseract,
    required this.onRefreshStatus,
  });

  final FfiOcrEngineStatus ocrStatus;
  final bool offlineLockEnabled;
  final bool isBusy;
  final VoidCallback onImportLocalBundle;
  final VoidCallback onUnlockAndDownloadRecommended;
  final VoidCallback onUseDetectedTesseract;
  final VoidCallback onRefreshStatus;

  @override
  Widget build(BuildContext context) {
    final ColorScheme colors = Theme.of(context).colorScheme;
    final TextTheme text = Theme.of(context).textTheme;
    final bool needsSetup = !ocrStatus.ready;

    return Container(
      key: const Key('models-remediation-card'),
      width: double.infinity,
      padding: const EdgeInsets.all(AppTokens.spaceMd),
      decoration: BoxDecoration(
        color: needsSetup
            ? colors.errorContainer.withValues(alpha: 0.35)
            : colors.secondaryContainer.withValues(alpha: 0.45),
        borderRadius: BorderRadius.circular(AppTokens.radiusSm),
        border: Border.all(
          color: needsSetup ? colors.error : colors.secondary,
        ),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: <Widget>[
          Row(
            children: <Widget>[
              Icon(
                needsSetup
                    ? Icons.build_circle_outlined
                    : Icons.auto_fix_high_outlined,
                color: needsSetup ? colors.error : colors.secondary,
              ),
              const SizedBox(width: AppTokens.spaceSm),
              Expanded(
                child: Text(
                  needsSetup
                      ? 'One-Click OCR Setup Remediation'
                      : 'Tesseract Fallback Active — Optional PaddleOCR Upgrade',
                  style: text.titleSmall,
                ),
              ),
              IconButton(
                key: const Key('models-remediate-refresh-button'),
                tooltip: 'Refresh OCR Readiness',
                onPressed: isBusy ? null : onRefreshStatus,
                icon: const Icon(Icons.refresh, size: 18),
              ),
            ],
          ),
          const SizedBox(height: AppTokens.spaceXs),
          Text(
            ocrStatus.diagnosticMessage ??
                (needsSetup
                    ? 'Import a verified local OCR bundle (det + rec ONNX + dict), download a signed starter pack, or install Tesseract locally.'
                    : 'Local Tesseract is active. You can also import or download a PaddleOCR ONNX bundle for accelerated recognition.'),
            style: text.bodySmall,
          ),
          if (ocrStatus.tesseractAvailable) ...<Widget>[
            const SizedBox(height: AppTokens.spaceSm),
            Wrap(
              spacing: AppTokens.spaceSm,
              runSpacing: AppTokens.spaceXs,
              crossAxisAlignment: WrapCrossAlignment.center,
              children: <Widget>[
                Chip(
                  key: const Key('models-tesseract-detected-chip'),
                  avatar: Icon(
                    Icons.terminal_outlined,
                    size: 16,
                    color: colors.primary,
                  ),
                  label: Text(
                    'Tesseract Detected (${ocrStatus.supportedLanguages.isEmpty ? 'default' : ocrStatus.supportedLanguages.join(', ')})',
                  ),
                  visualDensity: VisualDensity.compact,
                ),
                if (ocrStatus.tesseractBinaryPath != null)
                  Text(
                    ocrStatus.tesseractBinaryPath!,
                    style: text.bodySmall?.copyWith(
                      color: colors.onSurfaceVariant,
                    ),
                  ),
              ],
            ),
          ],
          const SizedBox(height: AppTokens.spaceSm),
          Wrap(
            spacing: AppTokens.spaceSm,
            runSpacing: AppTokens.spaceXs,
            children: <Widget>[
              FilledButton.icon(
                key: const Key('models-remediate-import-button'),
                onPressed: isBusy ? null : onImportLocalBundle,
                icon: const Icon(Icons.folder_open_outlined, size: 18),
                label: const Text('Import Local Bundle'),
              ),
              FilledButton.tonalIcon(
                key: const Key('models-remediate-download-button'),
                onPressed: isBusy ? null : onUnlockAndDownloadRecommended,
                icon: Icon(
                  offlineLockEnabled
                      ? Icons.lock_open_outlined
                      : Icons.cloud_download_outlined,
                  size: 18,
                ),
                label: Text(
                  offlineLockEnabled
                      ? 'Unlock & Download Starter Pack'
                      : 'Download Recommended Starter Pack',
                ),
              ),
              if (ocrStatus.tesseractAvailable)
                OutlinedButton.icon(
                  key: const Key('models-use-tesseract-button'),
                  onPressed: isBusy ? null : onUseDetectedTesseract,
                  icon: const Icon(Icons.check_circle_outline, size: 18),
                  label: const Text('Use Detected Tesseract'),
                ),
            ],
          ),
        ],
      ),
    );
  }
}

class _HardwareCapabilitySummary extends StatelessWidget {
  const _HardwareCapabilitySummary({
    required this.report,
    required this.ocrStatus,
  });

  final FfiHardwareCapabilityReport? report;
  final FfiOcrEngineStatus? ocrStatus;

  String _tierLabel(FfiDeviceTier tier) {
    switch (tier) {
      case FfiDeviceTier.lowResourceMobile:
        return 'Tier A · Low-Resource';
      case FfiDeviceTier.standardMobileOrLaptop:
        return 'Tier B · Standard';
      case FfiDeviceTier.highSpecDesktop:
        return 'Tier C · High-Spec';
    }
  }

  @override
  Widget build(BuildContext context) {
    final ColorScheme colors = Theme.of(context).colorScheme;
    final TextTheme text = Theme.of(context).textTheme;
    final FfiHardwareCapabilityReport? hw = report;
    final FfiOcrEngineStatus? ocr = ocrStatus;

    if (hw == null && ocr == null) {
      return const SizedBox.shrink();
    }

    return Container(
      key: const Key('models-hardware-summary'),
      width: double.infinity,
      padding: const EdgeInsets.all(AppTokens.spaceMd),
      decoration: BoxDecoration(
        color: colors.surfaceContainerLow,
        borderRadius: BorderRadius.circular(AppTokens.radiusSm),
        border: Border.all(color: colors.outlineVariant),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: <Widget>[
          Wrap(
            spacing: AppTokens.spaceSm,
            runSpacing: AppTokens.spaceXs,
            crossAxisAlignment: WrapCrossAlignment.center,
            children: <Widget>[
              if (hw != null)
                Chip(
                  key: const Key('models-device-tier-chip'),
                  avatar: const Icon(Icons.memory_outlined, size: 16),
                  label: Text(
                    '${_tierLabel(hw.deviceTier)} · Rec: ${hw.recommendedModelTier.name.toUpperCase()}',
                  ),
                ),
              if (ocr != null)
                Chip(
                  key: const Key('models-ocr-readiness-chip'),
                  avatar: Icon(
                    ocr.ready
                        ? Icons.check_circle_outline
                        : Icons.pending_outlined,
                    size: 16,
                    color: ocr.ready ? colors.primary : colors.onSurfaceVariant,
                  ),
                  label: Text(
                    ocr.ready
                        ? 'OCR Ready (${ocr.activeBackend})'
                        : 'OCR Needs Bundle',
                  ),
                ),
            ],
          ),
          if (hw != null) ...<Widget>[
            const SizedBox(height: AppTokens.spaceXs),
            Text(
              '${hw.os}/${hw.arch} · ${hw.logicalCores} threads · ${hw.availableRamMb}/${hw.totalRamMb} MiB free · EPs: ${hw.availableProviders.join(", ")} · Budget: ${hw.peakRssBudgetMb} MiB RSS / ${hw.tileCacheBudgetMb} MiB cache',
              style: text.bodySmall?.copyWith(color: colors.onSurfaceVariant),
            ),
          ],
          if (ocr?.diagnosticMessage != null) ...<Widget>[
            const SizedBox(height: AppTokens.spaceXs),
            Text(
              ocr!.diagnosticMessage!,
              style: text.bodySmall?.copyWith(color: colors.onSurfaceVariant),
            ),
          ],
        ],
      ),
    );
  }
}

class _StarterPackTile extends StatelessWidget {
  const _StarterPackTile({
    required this.pack,
    required this.isRecommended,
    required this.isInstalled,
    required this.canDirectDownload,
    required this.onUseUrl,
    required this.onDownload,
  });

  final FfiCuratedStarterPack pack;
  final bool isRecommended;
  final bool isInstalled;
  final bool canDirectDownload;
  final VoidCallback onUseUrl;
  final VoidCallback onDownload;

  @override
  Widget build(BuildContext context) {
    final TextTheme text = Theme.of(context).textTheme;
    final ColorScheme colors = Theme.of(context).colorScheme;

    return Padding(
      key: Key('starter-pack-${pack.packageId}'),
      padding: const EdgeInsets.symmetric(vertical: AppTokens.spaceXs),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: <Widget>[
          Text(pack.displayName, style: text.titleSmall),
          const SizedBox(height: AppTokens.spaceXs),
          Wrap(
            spacing: AppTokens.spaceSm,
            runSpacing: AppTokens.spaceXs,
            crossAxisAlignment: WrapCrossAlignment.center,
            children: <Widget>[
              Chip(
                label: Text('${pack.tier.name.toUpperCase()} · ${pack.estimatedSizeMb} MiB'),
                visualDensity: VisualDensity.compact,
              ),
              Chip(
                label: Text(pack.license),
                visualDensity: VisualDensity.compact,
              ),
              if (isRecommended)
                Chip(
                  avatar: Icon(Icons.star_outline, size: 16, color: colors.primary),
                  label: const Text('Recommended'),
                  visualDensity: VisualDensity.compact,
                ),
              if (isInstalled)
                Chip(
                  avatar: Icon(Icons.check_circle_outline, size: 16, color: colors.primary),
                  label: const Text('Installed'),
                  visualDensity: VisualDensity.compact,
                ),
            ],
          ),
          const SizedBox(height: AppTokens.spaceXs),
          Text(
            '${pack.description} Languages: ${pack.languages.join(", ")}',
            style: text.bodySmall?.copyWith(color: colors.onSurfaceVariant),
          ),
          const SizedBox(height: AppTokens.spaceSm),
          Wrap(
            spacing: AppTokens.spaceSm,
            runSpacing: AppTokens.spaceXs,
            children: <Widget>[
              OutlinedButton.icon(
                key: Key('starter-pack-use-${pack.packageId}'),
                onPressed: onUseUrl,
                icon: const Icon(Icons.link_outlined),
                label: const Text('Use Manifest URL'),
              ),
              FilledButton.tonalIcon(
                key: Key('starter-pack-download-${pack.packageId}'),
                onPressed: canDirectDownload ? onDownload : null,
                icon: const Icon(Icons.cloud_download_outlined),
                label: const Text('Download'),
              ),
            ],
          ),
        ],
      ),
    );
  }
}

class _OfflineFileMetadata {
  const _OfflineFileMetadata({
    required this.packageId,
    required this.version,
    required this.license,
    required this.kind,
    required this.tier,
    required this.expectedSha256,
  });

  final String packageId;
  final String version;
  final String license;
  final FfiModelPackageKind kind;
  final FfiModelPackageTier tier;
  final String expectedSha256;
}

class _SingleFileImportDialog extends StatefulWidget {
  const _SingleFileImportDialog({
    required this.defaultName,
    required this.filePath,
    required this.computeSha256,
  });

  final String defaultName;
  final String filePath;
  final Future<String?> Function(String path) computeSha256;

  @override
  State<_SingleFileImportDialog> createState() =>
      _SingleFileImportDialogState();
}

class _SingleFileImportDialogState extends State<_SingleFileImportDialog> {
  late final TextEditingController _idCtrl;
  final TextEditingController _versionCtrl =
      TextEditingController(text: '1.0.0');
  final TextEditingController _licenseCtrl =
      TextEditingController(text: 'Apache-2.0');
  final TextEditingController _shaCtrl = TextEditingController();
  FfiModelPackageKind _kind = FfiModelPackageKind.ocrBundle;
  FfiModelPackageTier _tier = FfiModelPackageTier.tiny;
  bool _computingSha = true;

  @override
  void initState() {
    super.initState();
    final String base = widget.defaultName
        .replaceAll('.onnx', '')
        .replaceAll(RegExp(r'[^a-zA-Z0-9._-]'), '-');
    _idCtrl = TextEditingController(text: base.isEmpty ? 'local-model' : base);
    _populateLocalSha256();
  }

  Future<void> _populateLocalSha256() async {
    final String? digest = await widget.computeSha256(widget.filePath);
    if (!mounted) {
      return;
    }
    setState(() {
      _computingSha = false;
      if (digest != null && digest.isNotEmpty && _shaCtrl.text.trim().isEmpty) {
        _shaCtrl.text = digest;
      }
    });
  }

  @override
  void dispose() {
    _idCtrl.dispose();
    _versionCtrl.dispose();
    _licenseCtrl.dispose();
    _shaCtrl.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    return AlertDialog(
      title: const Text('Offline Model Verification'),
      content: SingleChildScrollView(
        child: ConstrainedBox(
          constraints: const BoxConstraints(maxWidth: 420),
          child: Column(
            mainAxisSize: MainAxisSize.min,
            children: <Widget>[
              TextField(
                controller: _idCtrl,
                decoration: const InputDecoration(labelText: 'Package ID'),
              ),
              TextField(
                controller: _versionCtrl,
                decoration: const InputDecoration(labelText: 'Version'),
              ),
              TextField(
                controller: _licenseCtrl,
                decoration: const InputDecoration(labelText: 'SPDX License'),
              ),
              const SizedBox(height: AppTokens.spaceSm),
              DropdownButtonFormField<FfiModelPackageKind>(
                key: const Key('single-import-kind-dropdown'),
                initialValue: _kind,
                decoration: const InputDecoration(labelText: 'Package Kind'),
                items: FfiModelPackageKind.values
                    .where(
                      (FfiModelPackageKind k) =>
                          k != FfiModelPackageKind.appUpdate,
                    )
                    .map(
                      (FfiModelPackageKind k) =>
                          DropdownMenuItem<FfiModelPackageKind>(
                        value: k,
                        child: Text(k.name),
                      ),
                    )
                    .toList(),
                onChanged: (FfiModelPackageKind? v) {
                  if (v != null) {
                    setState(() => _kind = v);
                  }
                },
              ),
              const SizedBox(height: AppTokens.spaceSm),
              DropdownButtonFormField<FfiModelPackageTier>(
                initialValue: _tier,
                decoration: const InputDecoration(labelText: 'Target Tier'),
                items: FfiModelPackageTier.values
                    .map(
                      (FfiModelPackageTier t) =>
                          DropdownMenuItem<FfiModelPackageTier>(
                        value: t,
                        child: Text(t.name.toUpperCase()),
                      ),
                    )
                    .toList(),
                onChanged: (FfiModelPackageTier? v) {
                  if (v != null) {
                    setState(() => _tier = v);
                  }
                },
              ),
              const SizedBox(height: AppTokens.spaceSm),
              TextField(
                controller: _shaCtrl,
                decoration: InputDecoration(
                  labelText: 'Expected SHA-256 (64 hex)',
                  helperText: _computingSha
                      ? 'Computing local file SHA-256...'
                      : 'Verify against upstream checksum before confirming.',
                ),
              ),
            ],
          ),
        ),
      ),
      actions: <Widget>[
        TextButton(
          onPressed: () => Navigator.of(context).pop(),
          child: const Text('Cancel'),
        ),
        FilledButton(
          onPressed: () {
            Navigator.of(context).pop(
              _OfflineFileMetadata(
                packageId: _idCtrl.text.trim(),
                version: _versionCtrl.text.trim(),
                license: _licenseCtrl.text.trim(),
                kind: _kind,
                tier: _tier,
                expectedSha256: _shaCtrl.text.trim(),
              ),
            );
          },
          child: const Text('Import'),
        ),
      ],
    );
  }
}

String _formatBytes(int bytes) {
  if (bytes >= 1024 * 1024) {
    return '${(bytes / (1024 * 1024)).toStringAsFixed(1)} MiB';
  }
  if (bytes >= 1024) {
    return '${(bytes / 1024).toStringAsFixed(1)} KiB';
  }
  return '$bytes B';
}
