// 通过真正的预览进程对照同一脚本每次派发的画面、动作与资源授权。
import 'dart:io';
import 'dart:ui' as ui;

import 'package:fl_view_example/preview_transport.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:fushi_layout/session.dart';

final class _Transport implements FlTransport {
  _Transport(this.host);
  final PreviewTransport host;
  final reading = <int?>[];
  final history = <({bool offered, bool png, int? source})>[];

  @override
  Future<Map<String, dynamic>> send(Map<String, dynamic> message) async {
    final result = await host.send(message);
    if (message['request']['op'] == 'close') return result;
    reading.add(result['reuse_reading'] as int?);
    expect(result.containsKey('semantics'), reading.last == null);
    history.add((
      offered: message['request']['retained_views'] != null,
      png: result.containsKey('png'),
      source: result['reuse_view'] as int?,
    ));
    return result;
  }

  @override
  Future<void> close() => host.close();
}

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  test('连续点击与全量传输逐像素一致，每次重查字体，拒绝后停止复用', () async {
    final root = Directory.current.parent.parent.parent.path;
    final executable = Platform.environment['FL_TEST_EXE'] ??
        '$root/target/release/examples/fl_view_host${Platform.isWindows ? '.exe' : ''}';
    final fonts =
        Platform.environment['FL_TEST_FONTS'] ?? '$root/conformance/fonts';
    final font = await File('$fonts/files/NotoSerif.ttf').readAsBytes();
    bool granted = true;
    final reads = [0, 0];
    Future<_Transport> start(int which) async =>
        _Transport(await PreviewTransport.start(
            executable: executable,
            interactive: true,
            read: (kind, key, limit) async {
              if (kind != 'font' || key != 'face.ttf') return null;
              reads[which]++;
              return granted ? font : null;
            }));
    final wire = await start(0);
    final cached = FlSession(wire);
    addTearDown(cached.close);
    final control = await start(1);
    final full = FlSession(control, retainedBytes: 0);
    addTearDown(full.close);

    const html = '''<!doctype html><style>
        @font-face{font-family:F;src:url(face.ttf)}
        body{font:22px/32px F;margin:0}
        #tap{width:180px;height:60px}
      </style><body><div id="tap">A</div><script>
        let n=0, tap=document.getElementById("tap");
        tap.onclick=()=>{
          n++;
          tap.textContent=n%2?"AAA":"A";
          location.href="entry://press"+n;
        }
      </script>''';
    const settings = FlSettings(size: ui.Size(200, 90), dpr: 2);
    const point = ui.Offset(12, 12);
    var a = await cached.loadInteractive(html, settings);
    addTearDown(() => a.image.dispose());
    var b = await full.loadInteractive(html, settings);
    addTearDown(() => b.image.dispose());
    Future<void> compare(int index) async {
      expect(reads, [index + 1, index + 1]);
      expect(a.version.revision, index);
      expect(a.semantics.map((n) => n.label).join(),
          granted ? (index.isEven ? 'A' : 'AAA') : '',
          reason: '修订号 $index');
      expect(
          a.semantics.map((n) => (n.label, n.level, n.role, n.path, n.bounds)),
          b.semantics.map((n) => (n.label, n.level, n.role, n.path, n.bounds)));
      expect(control.reading.last, isNull);
      expect(b.version.revision, index);
      final left = await a.image.toByteData();
      final right = await b.image.toByteData();
      expect(
          listEquals(
              Uint8List.sublistView(left!), Uint8List.sublistView(right!)),
          isTrue,
          reason: '修订号 $index');
      expect(control.history.last, (offered: false, png: true, source: null));
    }

    await compare(0);
    expect(wire.history.last, (offered: false, png: true, source: null));
    for (int i = 1; i <= 9; i++) {
      granted = i != 9;
      final c = await cached.activate(a.version, point);
      a.image.dispose();
      a = c.page;
      final f = await full.activate(b.version, point);
      b.image.dispose();
      b = f.page;
      expect(c.action, (kind: FlActionKind.entry, target: 'press$i'));
      expect(c.action, f.action);
      await compare(i);
      final reuse = i >= 2 && granted;
      expect(wire.reading.last, reuse ? i - 2 : null);
      expect(wire.history.last,
          (offered: true, png: !reuse, source: reuse ? i - 2 : null));
    }
  });
}
