import 'dart:io';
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

  test('SVG 视口、形状与裁剪在 Flutter 和脚本点击中一致', () async {
    final session = await open();
    final result = await session.loadResilient('''<!doctype html>
      <style>
      body{margin:0}
      svg{display:block;transform:translateX(10px);pointer-events:none}
      #ring{pointer-events:visiblePainted;cursor:help}
      #pen{pointer-events:stroke;cursor:pointer}
      </style><svg width="200" height="140" viewBox="0 0 100 70">
      <defs><clipPath id="cp"><rect width="30" height="44"/><circle cx="44" cy="25" r="7"/></clipPath></defs>
      <rect id="back" width="100" height="70" style="pointer-events:auto;cursor:wait"/>
      <path id="ring" clip-path="url(#cp)" fill-rule="evenodd" d="M2 2H50V50H2Z M12 12H24V26H12Z"/>
      <path id="pen" d="M52 30H96" fill="none" stroke="none" stroke-width="6" stroke-dasharray="10 10"/>
      <g id="group" transform="translate(76 50) rotate(45)" style="pointer-events:bounding-box;cursor:move"><rect x="-6" y="-6" width="12" height="12" style="pointer-events:none"/></g>
      </svg><script>document.onclick=e=>location.href="entry://"+e.target.id</script>''',
        const FlSettings(),
        scripts: true);
    var page = result.page;
    addTearDown(page.image.dispose);
    for (final (point, cursor, id) in [
      (const Offset(22, 12), SystemMouseCursors.help, 'ring'),
      (const Offset(42, 40), SystemMouseCursors.wait, 'back'),
      (const Offset(80, 20), SystemMouseCursors.wait, 'back'),
      (const Offset(98, 50), SystemMouseCursors.help, 'ring'),
      (const Offset(122, 60), SystemMouseCursors.click, 'pen'),
      (const Offset(144, 60), SystemMouseCursors.wait, 'back'),
      (const Offset(162, 100), SystemMouseCursors.move, 'group'),
      (const Offset(176, 114), SystemMouseCursors.wait, 'back')
    ]) {
      expect(page.pointerAt(point).cursor, cursor, reason: '$point');
      final reply = await session.activate(page.version, point);
      page = reply.page;
      addTearDown(page.image.dispose);
      expect(reply.action?.target, id, reason: '$point');
    }
  });

  test('边缘、透明孔和零面积对象框与脚本返回同一目标', () async {
    final session = await open();
    var page = await session.loadInteractive('''<!doctype html>
    <style>body{margin:0}svg{display:block}</style>
    <svg width="180" height="120">
      <rect id="base" width="180" height="120" style="cursor:help"/>
      <circle id="circle" cx="50" cy="50" r="20" style="cursor:move"/>
      <line x1="90" x2="160" y1="55" y2="55" stroke-width="8" stroke="red" id="line" style="cursor:pointer"/>
      <line x1="20" x2="160" y1="95" y2="95" stroke-width="8" stroke="red" pointer-events="bounding-box" id="box" style="cursor:wait"/>
      <path id="hole" d="M0 0H175V105H0Z M0 0H175V105H0Z" fill-rule="evenodd" style="cursor:text"/>
    </svg>
    <script>document.onclick=e=>location.href='entry://'+e.target.id</script>''',
        const FlSettings());
    addTearDown(page.image.dispose);
    for (final (x, y, id, cursor) in [
      (30.0, 50.0, 'circle', SystemMouseCursors.move),
      (70.0, 50.0, 'circle', SystemMouseCursors.move),
      (50.0, 30.0, 'circle', SystemMouseCursors.move),
      (50.0, 70.0, 'circle', SystemMouseCursors.move),
      (70.1, 50.0, 'base', SystemMouseCursors.help),
      (120.0, 51.0, 'line', SystemMouseCursors.click),
      (120.0, 59.0, 'line', SystemMouseCursors.click),
      (160.0, 55.0, 'line', SystemMouseCursors.click),
      (120.0, 60.0, 'base', SystemMouseCursors.help),
      (120.0, 95.0, 'box', SystemMouseCursors.wait),
      (120.0, 96.0, 'base', SystemMouseCursors.help)
    ]) {
      final point = Offset(x, y);
      expect(page.pointerAt(point).cursor, cursor, reason: '$point');
      final reply = await session.activate(page.version, point);
      page = reply.page;
      addTearDown(page.image.dispose);
      expect(reply.action?.target, id, reason: '$point');
    }
  });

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
}
