import 'dart:convert';
import 'dart:io';
import 'dart:ui' as ui;

import 'package:fl_view_example/preview_transport.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:fushi_layout/fushi_layout.dart';
import 'package:fushi_layout/session.dart';

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  for (final touch in [false, true]) {
    final profile = touch ? '触控模拟' : '桌面';
    test('$profile · 媒体查询逐项匹配 Chrome 的值与变化次数', () async {
      final root = Directory.current.parent.parent.parent.path;
      const axes = <List<num>>[
        [360, 640, 2],
        [390, 844, 3],
        [480, 270, 1],
        [400, 900, 2],
        [300, 200, 1],
        [299, 600, 1.5],
        [360, 640, 2]
      ];
      final run = await Process.run('node', [
        '$root/crates/fl_host/tests/viewport.mjs',
        jsonEncode(axes),
        touch ? '--media-touch' : '--media',
        '--with-pointers'
      ]);
      expect(run.exitCode, 0, reason: run.stderr.toString());
      final snapshot = jsonDecode(run.stdout as String) as Map;
      final states = snapshot['states'] as List;
      expect(states.length, axes.length);
      final queries = [for (final item in states.first) item[0] as String];
      expect(queries.length, greaterThanOrEqualTo(57));
      final session = FlSession(await PreviewTransport.start(
          executable: Platform.environment['FL_TEST_EXE'] ??
              '$root/target/release/examples/fl_view_host${Platform.isWindows ? ".exe" : ""}',
          interactive: true,
          read: (kind, key, limit) async {
            if (kind != 'font' || key != 'face.woff') return null;
            return File('$root/crates/fl_engine/tests/corpus/assets/ahem.woff')
                .readAsBytes();
          }));
      addTearDown(session.close);
      final html =
          '''<!doctype html><style>@font-face{font-family:A;src:url(face.woff)}body{font:7px A}</style>
      <body><p id=log></p><script>
      const queries=${jsonEncode(queries).replaceAll('<', r'\u003c')};
      const lists=queries.map(s=>matchMedia(s));
      const values=lists.map(q=>Number(q.matches)), hits=lists.map(()=>0);
      function publish(){document.getElementById('log').textContent=values.join('')+'~'+hits.join(',')}
      lists.forEach((q,i)=>{q.onchange=e=>{values[i]=Number(e.matches);hits[i]++;publish()}});
      publish();
      </script>''';
      // 使用空白页独立记录的主、次指针能力。操作系统名称不能说明无头进程有没有鼠标。
      final devices = snapshot['pointers'] as String;
      final pointers = [
        if (devices != 'none')
          for (final value in devices.split(','))
            FlPointer.values.singleWhere((p) => p.wire == value)
      ];
      if (touch) expect(pointers, [FlPointer.coarse]);
      final expected = List<int>.filled(queries.length, 0);
      final differences = <String>{};
      FlRaster? prior;
      for (var i = 0; i < axes.length; i++) {
        final axis = axes[i];
        final view = FlSettings(
            size: ui.Size(axis[0].toDouble(), axis[1].toDouble()),
            dpr: axis[2].toDouble(),
            pointers: pointers);
        final page = prior == null
            ? await session.loadInteractive(html, view)
            : await session.reflow(prior.version, view);
        addTearDown(page.image.dispose);
        final parts = page.semantics.single.label.split('~');
        expect(parts.first.length, queries.length);
        final counts = parts.last.split(',').map(int.parse).toList();
        for (var j = 0; j < queries.length; j++) {
          final row = states[i][j];
          expect(row[0], queries[j]);
          if (i > 0 && row[1] != states[i - 1][j][1]) expected[j]++;
          if (parts.first[j] != row[1].toString()) differences.add(queries[j]);
          expect(counts[j], expected[j], reason: '$axis ${queries[j]}');
        }
        prior = page;
      }
      print(
          '查询 ${queries.length}，视图 ${axes.length}，变化 ${expected.reduce((a, b) => a + b)}，不同查询 $differences');
      expect(expected.reduce((a, b) => a + b), greaterThan(0));
      expect(differences, isEmpty);
    },
        skip: Platform.environment['FL_CHROME'] == null
            ? '需设置 FL_CHROME'
            : false);
  }
}
