import 'dart:io';
import 'package:fl_view_example/wheel.dart';
import 'package:fl_view_example/preview_transport.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:fushi_layout/session.dart';

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  Future<FlSession> open() async {
    final root = Directory.current.parent.parent.parent.path;
    final suffix = Platform.isWindows ? ".exe" : "";
    final session = FlSession(await PreviewTransport.start(
        executable: Platform.environment['FL_TEST_EXE'] ??
            '$root/target/release/examples/fl_view_host$suffix',
        interactive: true,
        read: (kind, key, limit) async => null));
    addTearDown(session.close);
    return session;
  }

  test('原生宿主输出的局部轴、裁剪和可点击区域直接由 Flutter 消费', () async {
    final session = await open();
    final result = await session.loadResilient('''<!doctype html>
    <style>
    body{margin:0}
    section{height:80px;width:80px;transform:rotate(90deg);touch-action:pan-x pinch-zoom;
      overflow:hidden;pointer-events:none}
    div{height:80px;width:120px;cursor:pointer;pointer-events:auto;
      -webkit-touch-callout:none;-webkit-user-drag:none;user-drag:none;
      -webkit-tap-highlight-color:transparent}
    </style><section><div draggable=true></div></section>''',
        const FlSettings());
    final page = result.page;
    addTearDown(page.image.dispose);
    expect(result.diagnostics.unknownProperties, 0);
    expect(result.diagnostics.unsupportedValues, 0);
    const origin = Offset(30, 30);
    final hit = page.pointerAt(origin);
    expect(hit.cursor, SystemMouseCursors.click);
    expect(hit.highlight, const Color(0));
    expect(hit.draggable, isFalse);
    expect(hit.allowCallout, isFalse);
    expect(hit.allowZoom, isTrue);
    expect(hit.beginPan(origin, const Offset(0, 10)).allowed, isTrue);
    expect(hit.beginPan(origin, const Offset(10, 0)).allowed, isFalse);
    expect(page.pointerAt(const Offset(30, 95)).cursor, MouseCursor.defer);
  });

  test('不支持的图片光标与无效触摸值保留诊断，不能掩盖上一条有效值', () async {
    final session = await open();
    final result =
        await session.loadResilient('''<!doctype html><body style="margin:0">
      <div style="cursor:help; cursor:url(private.png),move;touch-action:none;
        touch-action:pan-left pan-right; height:60px;-webkit-user-drag:bad"></div>
    </body>''', const FlSettings());
    addTearDown(result.page.image.dispose);
    expect(result.diagnostics.unknownProperties, 0);
    expect(result.diagnostics.unsupportedValues, 3);
    final hit = result.page.pointerAt(const Offset(30, 30));
    expect(hit.cursor, SystemMouseCursors.help);
    expect(hit.allowZoom, isFalse);
  });

  test('圆角、裁剪路径、负向比例组合直接限制光标和手势', () async {
    final session = await open();
    final result = await session.loadResilient('''<!doctype html>
    <style>
    body{margin:0;cursor:help}
    section{width:100px;height:100px;overflow:hidden;border-radius:50%;pointer-events:none}
    article{height:100px;clip-path:polygon(0 0,100% 0,0 100%)}
    div{height:100px;cursor:copy;transform:scale(-1,1);touch-action:pan-left;pointer-events:auto}
    </style><section><article><div></div></article></section>''',
        const FlSettings());
    final page = result.page;
    addTearDown(page.image.dispose);
    expect(result.diagnostics.unknownProperties, 0);
    expect(result.diagnostics.unsupportedValues, 0);
    for (final point in [const Offset(3, 3), const Offset(70, 70)]) {
      expect(page.pointerAt(point).cursor, SystemMouseCursors.help);
    }
    const origin = Offset(40, 30);
    final hit = page.pointerAt(origin);
    expect(hit.cursor, SystemMouseCursors.copy);
    expect(hit.beginPan(origin, const Offset(-15, 1)).allowed, isTrue);
    expect(hit.beginPan(origin, const Offset(15, 1)).allowed, isFalse);
  });
  test('滚轮连续输入不跨文档、命中点或方向合并', () {
    final queue = WheelQueue();
    const v = (document: 3, revision: 0);
    const v1 = (document: 3, revision: 1);
    const first = Offset(10, 10),
        second = Offset(40, 40),
        forward = Offset(0, 6);
    queue.add(v, first, forward);
    queue.add(v, first, forward);
    queue.add(v, second, forward);
    queue.add(v, second, -forward);
    expect(queue.take(v1), (version: v1, point: first, delta: forward * 2));
    expect(queue.take(v1), (version: v1, point: second, delta: forward));
    expect(queue.take(v1), (version: v1, point: second, delta: -forward));
    queue.add(v1, first, forward);
    expect(queue.take((document: 4, revision: 0)), isNull);
  });

  test('原生宿主按命中点分配滚动，一个方向截断，另一个方向留给外层', () async {
    final session = await open();
    const html = '''<!doctype html><style>
        body{margin:0}
        section{height:100px;width:100px;overflow:auto;overscroll-behavior:none auto;scrollbar-width:none}
        div{height:260px;width:200px;background:linear-gradient(red,blue)}
        </style><section><div></div></section>''';
    for (final load in [
      session.load,
      session.loadInteractive,
      session.loadRealtime
    ]) {
      final entry =
          await load(html, const FlSettings(size: Size(300, 300), dpr: 2));
      addTearDown(entry.image.dispose);
      final moved = await session.scrollAt(
          entry.version, const Offset(25, 20), const Offset(135, 178));
      addTearDown(moved.image.dispose);
      expect(moved.overscroll,
          (remaining: const Offset(0, 18), allowX: false, allowY: true));
      expect(moved.offset, Offset.zero);
      expect(moved.version.revision, entry.version.revision + 1);
      expect(moved.timeline == null, entry.timeline == null);
      final edge = await session.scrollAt(
          moved.version, const Offset(25, 20), const Offset(1, 30));
      addTearDown(edge.image.dispose);
      expect(edge.version, moved.version);
      expect(edge.overscroll?.remaining, const Offset(0, 30));
      expect(edge.timeline == null, entry.timeline == null);
      await expectLater(
          session.scrollAt(
              edge.version, const Offset(double.infinity, 0), Offset.zero),
          throwsArgumentError);
      final reset = await session.scrollTo(edge.version, Offset.zero);
      addTearDown(reset.image.dispose);
      expect(reset.overscroll, isNull);
    }
  });
}
