import 'dart:io';
import 'dart:ui' as ui;

import 'package:flutter_test/flutter_test.dart';
import 'package:fushi_layout/preview_transport.dart';
import 'package:fushi_layout/session.dart';

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  test('版本化按钮操作越过视觉遮挡，动作和标签仅来自当前宿主回复', () async {
    final root = Directory.current.parent.parent.parent.path;
    final exe = Platform.environment['FL_TEST_EXE'] ??
        '$root/target/release/examples/fl_view_host${Platform.isWindows ? ".exe" : ""}';
    final session = FlSession(await PreviewTransport.start(
        executable: exe,
        interactive: true,
        read: (kind, key, limit) async => null));
    addTearDown(session.close);
    const html = '''<!doctype html><body style="margin:0">
      <button id="tap" aria-label="Start" style="width:160px;height:60px">A</button>
      <button aria-label="Covered" disabled style="position:absolute;inset:0;width:160px;height:60px">B</button>
      <script>
      let el=document.getElementById("tap");
      el.onclick=()=>{el.setAttribute("aria-label","Stop");location.href="entry://first"};
      </script>''';
    final before = await session.loadInteractive(
        html, const FlSettings(size: ui.Size(230, 140)));
    addTearDown(before.image.dispose);
    final keys =
        before.semantics.where((n) => n.buttonEnabled != null).toList();
    expect(keys.map((n) => n.label), ['Start', 'Covered']);
    expect(keys.last.buttonEnabled, isFalse);
    await expectLater(session.activateButton(before.version, keys.last.path),
        throwsStateError);
    final next = await session.activateButton(before.version, keys.first.path);
    addTearDown(next.page.image.dispose);
    expect(next.action, (kind: FlActionKind.entry, target: 'first'));
    expect(next.page.version.revision, before.version.revision + 1);
    expect(next.page.semantics.first.label, 'Stop');
    await expectLater(session.activateButton(before.version, keys.first.path),
        throwsStateError);
  });
}
