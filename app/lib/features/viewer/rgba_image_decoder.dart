import 'dart:async';
import 'dart:typed_data';
import 'dart:ui' as ui;

import 'package:flutter_riverpod/flutter_riverpod.dart';

typedef RgbaImageDecoder = Future<ui.Image> Function(
  Uint8List rgbaBytes,
  int width,
  int height,
);

/// Decodes tightly packed RGBA8888 pixel bytes into a GPU-backed [ui.Image].
Future<ui.Image> decodeRgbaPixels(
  Uint8List rgbaBytes,
  int width,
  int height,
) {
  final Completer<ui.Image> completer = Completer<ui.Image>();
  ui.decodeImageFromPixels(
    rgbaBytes,
    width,
    height,
    ui.PixelFormat.rgba8888,
    completer.complete,
  );
  return completer.future;
}

final Provider<RgbaImageDecoder> rgbaImageDecoderProvider =
    Provider<RgbaImageDecoder>((Ref ref) => decodeRgbaPixels);
