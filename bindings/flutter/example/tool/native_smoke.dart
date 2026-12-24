// 仅用随包的样式和锁定字体。以这个文件作为 Flutter 应用入口运行设备冒烟，
// 完成后继续打开真实阅读器。验证不能依赖仅调试构建才启用的 assert。
import 'dart:ui' as ui;

import 'package:flutter/widgets.dart';
import 'package:fushi_layout/native_transport.dart';
import 'package:fushi_layout/session.dart';

import '../lib/native.dart' as reader;

const _document = '<!doctype html><html lang="zh" data-fl-flow="neutral">'
    '<link rel="stylesheet" href="fonts.css">'
    '<style>body{font:16px/24px var(--fl-font-han-simplified);margin:0}'
    'p{margin:0}</style><body>';

void _check(bool valid, String operation) {
  if (!valid) throw StateError('原生通道验证失败，$operation');
}

Future<void> _chapter() async {
  final host = FlSession(await reader.connectNative());
  final frames = <ui.Image>[];
  try {
    const view = FlSettings(size: Size(240, 160), dpr: 2);
    final first = await host.loadChapter(_document + '<p>车站</p>' * 48, view,
        chapter: 'test/0', entry: 'station.xhtml', units: 96);
    frames.add(first.image);
    _check(first.image.width == 480 && first.image.height == 320, '首帧尺寸');
    _check(first.semantics.length == 48, '阅读节点');
    _check((await host.search(first.version, '车站')).matches == 48, '搜索');
    final pixels =
        await first.image.toByteData(format: ui.ImageByteFormat.rawRgba);
    _check(pixels != null && pixels.lengthInBytes == 480 * 320 * 4, '位图读回');
    final page = await host.pageAt(first.version, 1);
    frames.add(page.image);
    _check(
        page.pages > 1 && page.index == 1 && page.semantics.isNotEmpty, '分页');
    final moved = await host.scrollTo(first.version, const Offset(0, 45));
    frames.add(moved.image);
    _check(moved.offset.dy == 45, '滚动');
    final vertical = await host.reflow(
        moved.version, view.copyWith(mode: 'vertical-rl', theme: 'dark'));
    frames.add(vertical.image);
    _check(
        vertical.version.revision > moved.version.revision &&
            (await host.search(vertical.version, '车站')).matches == 48,
        '竖排重排');
    debugPrint(
        'FL_READER_READY pages=${page.pages} labels=${first.semantics.length}');
  } finally {
    for (final frame in frames) {
      frame.dispose();
    }
    await host.close();
  }
}

Future<void> _interactive() async {
  final host = FlSession(await FlNativeTransport.start(
      interactive: true, assets: await reader.readerAssets()));
  try {
    final frame = await host.loadInteractive(
        '$_document<p id="p">首站</p><a href="entry://word">词条</a>'
        '<script>document.getElementById("p").textContent="车站"+6*7</script>',
        const FlSettings(theme: 'sepia', dpr: 2));
    try {
      _check(frame.semantics.any((node) => node.label == '车站42'), '脚本执行');
      final link = frame.semantics.singleWhere((node) => node.label == '词条');
      final tap = await host.activate(frame.version, link.bounds.center);
      try {
        _check(
            tap.action == (kind: FlActionKind.entry, target: 'word') &&
                tap.page.version.revision == frame.version.revision + 1,
            '链接命中和宿主动作');
      } finally {
        tap.page.image.dispose();
      }
    } finally {
      frame.image.dispose();
    }
  } finally {
    await host.close();
  }
}

Future<void> main() async {
  WidgetsFlutterBinding.ensureInitialized();
  try {
    await _chapter();
    await _interactive();
    debugPrint('FL_NATIVE_OK');
    reader.main();
  } catch (error) {
    debugPrint('FL_NATIVE_FAIL $error');
    rethrow;
  }
}
