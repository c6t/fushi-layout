// 真正穿过 dart:ffi、C 适配器、fl_ffi 工作线程和 Flutter 解码器。
// 构建库及运行命令见 ../native/README.md。
import 'dart:convert';
import 'dart:io';
import 'dart:isolate';
import 'dart:typed_data';
import 'dart:ui' as ui;

import 'package:flutter_test/flutter_test.dart';
import 'package:fushi_layout/native_transport.dart';
import 'package:fushi_layout/session.dart';

const view = FlSettings(size: ui.Size(240, 128), dpr: 2);
const style = '@font-face{font-family:A;src:url(../face.woff)}'
    'body{margin:0;font:16px/24px A} p{margin:0}';
const html = '<!doctype html><style>$style</style><body><p>word</p>';
const entry = 'text/book.html';

FlNativeAsset font() => FlNativeAsset(
    FlAssetKind.font,
    'face.woff',
    File('../../crates/fl_engine/tests/corpus/assets/ahem.woff')
        .readAsBytesSync());

Future<FlNativeTransport> open(
        {List<FlNativeAsset>? assets,
        bool interactive = false,
        int maxPending = 8}) =>
    FlNativeTransport.start(
        libraryPath: Platform.environment['FL_DART_LIBRARY']!,
        assets: assets ?? [font()],
        interactive: interactive,
        maxPending: maxPending);

Map<String, dynamic> packet(Map<String, dynamic> request) =>
    {'protocol': 1, 'request': request};
final load =
    packet({'op': 'load', 'view': view.toJson(), 'html': html, 'entry': entry});

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  test('二进制 PNG 与协议错误分开，读取后立即释放结果', () async {
    final channel = await open();
    addTearDown(channel.close);
    await expectLater(
        channel.send({'protocol': 2, 'request': {}}), throwsFormatException);
    await expectLater(
        channel.send(packet({'html': '字' * 350000})), throwsFormatException);
    expect((await channel.send(packet({'op': 'missing'})))['error'],
        'invalid_request');
    final data = await channel.send(load);
    expect(data['protocol'], 1);
    final firstId = data['document'] as int;
    expect(firstId, greaterThan(0));
    expect(data['revision'], 0);
    final png = data['png'] as Uint8List;
    expect(png.take(8), [137, 80, 78, 71, 13, 10, 26, 10]);
    final session = FlSession(channel);
    addTearDown(session.close);
    final page = await session.load(html, view, entry: entry);
    addTearDown(page.image.dispose);
    expect(page.version.document, firstId + 1);
    expect(page.image.width, 480);
    expect(page.image.height, 256);
    final again = await channel.send(load);
    expect(again['png'], orderedEquals(png));
    expect(identical(png, again['png']), isFalse);
  });

  test('按用途匹配包内 UTF-8 键，授权快照不受修改，也不跨会话共享', () async {
    const key = '样式/本文.css';
    const source = '<!doctype html><link rel="stylesheet" href="../$key">'
        '<body><p>word</p>';
    final css = utf8.encode(style);
    final asset = FlNativeAsset(FlAssetKind.stylesheet, key, css);
    final wrong = FlNativeAsset(FlAssetKind.image, key, css);
    final full = open(assets: [
      wrong,
      font(),
      FlNativeAsset(FlAssetKind.stylesheet, '𐀀/x.css', css),
      asset,
      FlNativeAsset(FlAssetKind.stylesheet, '样式/本.css', Uint8List(0)),
      FlNativeAsset(FlAssetKind.stylesheet, '$key.more', Uint8List(0))
    ]);
    css.fillRange(0, css.length, 0);
    final session = FlSession(await full);
    addTearDown(session.close);
    final ok = await session.loadResilient(source, view, entry: entry);
    addTearDown(ok.page.image.dispose);
    expect(ok.diagnostics.resourceErrors, 0);
    expect(ok.page.semantics.single.label, 'word');
    expect(ok.page.semantics.single.bounds.width, 64);
    final other = FlSession(await open(assets: [wrong, font()]));
    addTearDown(other.close);
    final denied = await other.loadResilient(source, view, entry: entry);
    addTearDown(denied.page.image.dispose);
    expect(denied.diagnostics.resourceErrors, greaterThan(0));
    expect((await session.search(ok.page.version, 'word')).matches, 1);
  });

  test('版面版本驱动滚动、原生分页和重排，失效版本被拒后仍可搜索', () async {
    final channel = await open();
    final session = FlSession(channel);
    addTearDown(session.close);
    final source = '<!doctype html><html data-fl-flow="neutral">'
        '<style>$style</style><body>${'<p>word word</p>' * 48}';
    final first = await session.loadChapter(source, view,
        chapter: 'book/0', entry: entry, units: 96);
    addTearDown(first.image.dispose);
    final page = await session.pageAt(first.version, 1);
    addTearDown(page.image.dispose);
    expect(page.index, 1);
    expect(page.pages, greaterThan(1));
    expect(page.image.width, 480);
    expect(page.semantics, isNotEmpty);
    final moved = await session.scrollTo(first.version, const ui.Offset(0, 48));
    addTearDown(moved.image.dispose);
    expect(moved.offset.dy, 48);
    final changed = await session.reflow(
        moved.version, view.copyWith(size: const ui.Size(160, 144)));
    addTearDown(changed.image.dispose);
    expect(changed.image.width, 320);
    expect(changed.version.revision, greaterThan(first.version.revision));
    await expectLater(
        session.search(first.version, 'word'),
        throwsA(isA<StateError>()
            .having((e) => e.message, '错误', contains('stale'))));
    expect((await session.search(changed.version, 'word')).matches, 96);
  });

  test('脚本默认禁用，仅信任的交互会话处理真实点击并返回数据', () async {
    final source =
        '<!doctype html><style>${style.replaceAll("../", "")}</style><body>'
        '<p id="p">first</p><a href="entry://word">open</a>'
        '<script>document.getElementById("p").textContent="second"</script>';
    final plain = FlSession(await open());
    addTearDown(plain.close);
    await expectLater(plain.loadInteractive(source, view), throwsStateError);
    final original = await plain.load(source, view);
    addTearDown(original.image.dispose);
    expect(original.semantics.first.label, 'first');
    final session = FlSession(await open(interactive: true));
    addTearDown(session.close);
    final page = await session.loadInteractive(source, view);
    addTearDown(page.image.dispose);
    expect(page.semantics.first.label, 'second');
    final point =
        page.semantics.singleWhere((s) => s.label == 'open').bounds.center;
    final click = await session.activate(page.version, point);
    addTearDown(click.page.image.dispose);
    expect(click.action, (kind: FlActionKind.entry, target: 'word'));
    expect(click.page.version.revision, page.version.revision + 1);
  });

  test('队列有界，关闭排在已接收的请求后面，重复关闭安全', () async {
    final channel = await open(maxPending: 1);
    addTearDown(channel.close);
    final first = channel.send(load);
    expect((await channel.send(load))['error'], 'queue_full');
    final done = channel.close();
    await expectLater(channel.send(load), throwsStateError);
    expect((await first)['document'], greaterThan(0));
    await Future.wait([done, channel.close()]);
    await channel.close();
    await expectLater(channel.send(load), throwsStateError);
  });

  test('所有者退出时自动关闭，达到原生容量后明确拒绝，归还后可以再次打开', () async {
    await Isolate.run(() async {
      final abandoned = await open();
      final frame = await abandoned.send(load);
      if (frame['revision'] != 0) throw StateError('未完成初次加载');
      // 模拟宿主 isolate 因窗口关闭而整体退出。
    });
    final sessions = <FlNativeTransport>[];
    try {
      // 原生 ABI 1.0 最多同时持有 32 个会话，失败分配也应归还其资源包。
      for (var i = 0; i < 32; i++) {
        sessions.add(await open());
      }
      for (var i = 0; i < 3; i++) {
        await expectLater(
            open(),
            throwsA(isA<StateError>()
                .having((e) => e.message, '容量', '排版 ABI 错误 7')));
      }
      await sessions.removeLast().close();
      sessions.add(await open());
      final frame = await sessions.last.send(load);
      expect(frame['revision'], 0);
    } finally {
      await Future.wait(sessions.map((s) => s.close()));
    }
  });

  test('超过全局容量的串行会话不会耗尽句柄，连续发送按到达顺序回复', () async {
    int? previous;
    for (var i = 0; i < 35; i++) {
      final channel = await open();
      try {
        final answers =
            await Future.wait([channel.send(load), channel.send(load)]);
        final current = answers.first['document'] as int;
        if (previous != null) expect(current, previous + 1);
        expect(answers.last['document'], current + 1);
        previous = current + 1;
      } finally {
        await channel.close();
      }
    }
  });
}
