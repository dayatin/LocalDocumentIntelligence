import 'dart:async';
import 'dart:io';
import 'dart:typed_data';
import 'dart:ui' as ui;

import 'package:flutter_riverpod/flutter_riverpod.dart';

typedef RgbaImageDecoder = Future<ui.Image> Function(
  Uint8List rgbaBytes,
  int width,
  int height,
);

typedef EncodedImageFileDecoder = Future<ui.Image> Function(String path);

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

/// Decodes an encoded local image file (`PNG`, `JPEG`, `WebP`, etc.) into a [ui.Image].
Future<ui.Image> decodeEncodedImageFile(String path) async {
  final Uint8List bytes = await File(path).readAsBytes();
  final ui.Codec codec = await ui.instantiateImageCodec(bytes);
  try {
    final ui.FrameInfo frame = await codec.getNextFrame();
    return frame.image;
  } finally {
    codec.dispose();
  }
}

final Provider<RgbaImageDecoder> rgbaImageDecoderProvider =
    Provider<RgbaImageDecoder>((Ref ref) => decodeRgbaPixels);

final Provider<EncodedImageFileDecoder> encodedImageFileDecoderProvider =
    Provider<EncodedImageFileDecoder>((Ref ref) => decodeEncodedImageFile);
