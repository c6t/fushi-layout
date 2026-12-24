import 'dart:io';
import 'dart:typed_data';

import 'package:flutter_test/flutter_test.dart';
import 'package:fushi_layout/native_transport.dart';

void main() {
  test('只接受宿主提供的绝对路径及有界队列', () async {
    await expectLater(
        FlNativeTransport.start(libraryPath: 'name.dll'), throwsArgumentError);
    await expectLater(
        FlNativeTransport.start(maxPending: 0), throwsArgumentError);
  });

  test('初始化失败能结束调用，不会遗留未捕获的 isolate 异常', () async {
    final missing = File('missing/native/library').absolute.path;
    for (var i = 0; i < 3; i++) {
      await expectLater(
          FlNativeTransport.start(libraryPath: missing), throwsStateError);
    }
  });

  test('授权时拒绝非法包内键及同用途重复项', () async {
    FlNativeAsset entry(String key) =>
        FlNativeAsset(FlAssetKind.image, key, Uint8List(0));
    for (final key in [
      '',
      '/',
      '/pic',
      '.',
      '..',
      './pic',
      '../pic',
      'c:/pic',
      'a//pic',
      'a/../pic',
      'a/',
      'a\\b',
      'a#b',
      'a?b',
      'a\x00b',
      '\ud800',
    ]) {
      await expectLater(
          FlNativeTransport.start(assets: [entry(key)]), throwsArgumentError,
          reason: key);
    }
    await expectLater(
        FlNativeTransport.start(assets: [entry('图.png'), entry('图.png')]),
        throwsArgumentError);
  });
}
