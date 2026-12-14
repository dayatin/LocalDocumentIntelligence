import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:go_router/go_router.dart';

import '../../core/ffi/docintel_ffi_service.dart';
import '../../core/layout/breakpoints.dart';
import '../../core/navigation/app_destinations.dart';
import '../../core/platform/file_picker_service.dart';
import '../../core/settings/app_settings_controller.dart';
import '../../core/theme/app_tokens.dart';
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
      builder: (BuildContext ctx) =>
          _SingleFileImportDialog(defaultName: picked.name),
    );
    if (meta == null || !mounted) {
      return;
    }

    await controller.importOfflineSingleFile(
      packageId: meta.packageId,
      version: meta.version,
      license: meta.license,
      kind: FfiModelPackageKind.ocrBundle,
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
                      const SizedBox(height: AppTokens.spaceSm),
                      Text(
                        settings.offlineLockEnabled
                            ? 'Offline Lock is active: optional HTTPS model downloads are disabled. Local file import with Ed25519 + SHA-256 verification is enforced.'
                            : 'Optional HTTPS downloads are permitted for signed models and language packs only. Document contents are never transmitted.',
                        key: const Key('models-offline-status'),
                        style: text.bodyMedium?.copyWith(
                          color: colors.onSurfaceVariant,
                        ),
                      ),
                      const SizedBox(height: AppTokens.spaceMd),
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
                            onPressed: () =>
                                context.go(AppDestination.settings.path),
                            icon: const Icon(Icons.tune),
                            label: const Text('Manage Offline Lock in Settings'),
                          ),
                        ],
                      ),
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
                      FilledButton.tonalIcon(
                        key: const Key('models-download-button'),
                        onPressed: canStartHttpsDownload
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
                        Text(
                          'No local model packages installed yet. Use Import Offline Package or opt-in HTTPS downloads.',
                          key: const Key('models-empty-state'),
                          style: text.bodyMedium?.copyWith(
                            color: colors.onSurfaceVariant,
                          ),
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

class _OfflineFileMetadata {
  const _OfflineFileMetadata({
    required this.packageId,
    required this.version,
    required this.license,
    required this.tier,
    required this.expectedSha256,
  });

  final String packageId;
  final String version;
  final String license;
  final FfiModelPackageTier tier;
  final String expectedSha256;
}

class _SingleFileImportDialog extends StatefulWidget {
  const _SingleFileImportDialog({required this.defaultName});

  final String defaultName;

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
  FfiModelPackageTier _tier = FfiModelPackageTier.tiny;

  @override
  void initState() {
    super.initState();
    final String base = widget.defaultName
        .replaceAll('.onnx', '')
        .replaceAll(RegExp(r'[^a-zA-Z0-9._-]'), '-');
    _idCtrl = TextEditingController(text: base.isEmpty ? 'local-model' : base);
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
            TextField(
              controller: _shaCtrl,
              decoration:
                  const InputDecoration(labelText: 'Expected SHA-256 (64 hex)'),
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
          ],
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
