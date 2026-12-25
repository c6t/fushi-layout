import 'dart:io';
import 'dart:ui' as ui;
import 'package:fl_view_example/live.dart';
import 'package:fl_view_example/preview_transport.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:fushi_layout/fushi_layout.dart';
import 'package:fushi_layout/session.dart';

class RecordingTransport implements FlTransport {
  RecordingTransport(this.transport);
  final FlTransport transport;
  int originPatches = 0;
  bool stalePreview = false;
  int complete = 0, partial = 0, reused = 0, prepared = 0;
  @override
  Future<Map<String, dynamic>> send(Map<String, dynamic> request) async {
    final Map<String, dynamic> data = await transport.send(request);
    if (request['request']['op'] == 'native_page' &&
        data['origin_patch'] != null &&
        data['png'] != null) originPatches++;
    if (request['request']['op'] == 'preview_scroll') {
      prepared++;
      if (stalePreview) return {...data, 'generation': -1};
    }
    if (request['request']['op'] == 'scroll') {
      if (data['reuse'] == null) {
        complete++;
      } else if (data['png'] == null) {
        reused++;
      } else {
        partial++;
      }
    }
    return data;
  }

  @override
  Future<void> close() => transport.close();
}

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  test('预取范围内的不等距滚动与逐帧出图完全一致，脚本修改后失效', () async {
    final base = Directory.current.parent.parent.parent.path;
    final suffix = Platform.isWindows ? '.exe' : '';
    final font = File('$base/conformance/fonts/files/NotoSansJP.ttf');
    Future<PreviewTransport> start() => PreviewTransport.start(
        executable: Platform.environment['FL_TEST_EXE'] ??
            '$base/target/release/examples/fl_view_host$suffix',
        interactive: true,
        read: (kind, key, limit) async {
          if (kind == 'font' && key == 'jp.ttf' && await font.length() <= limit)
            return font.readAsBytes();
          return null;
        });
    final record = RecordingTransport(await start());
    final fast = FlSession(record,
        prefetchScroll: true, retainedBytes: 220 * 280 * 4 * 4 * 3);
    final full = FlSession(await start(), retainedBytes: 0);
    addTearDown(fast.close);
    addTearDown(full.close);
    final rows = List.generate(
            80,
            (i) =>
                '<p style="background:rgba(${20 + i},75,${210 - i},.3)">第${i}節　雪の山</p>')
        .join();
    final html = '''<!doctype html><html lang="ja" data-fl-flow="neutral">
    <style>@font-face{font-family:J;src:url(jp.ttf)}body{margin:0;font:18px/31px J}p{margin:0}</style>
    <body>$rows<script>
    let n=0; addEventListener('scroll',()=>{ if(++n===6){
      document.querySelector('p').textContent='春の川';
      document.body.style.backgroundColor='#eec';
    }});
    </script></body></html>''';
    for (final mode in ['horizontal-tb', 'vertical-rl', 'vertical-lr']) {
      for (final ratio in [1.5, 2.0]) {
        final view =
            FlSettings(size: const ui.Size(220, 280), dpr: ratio, mode: mode);
        var a = await fast.loadInteractive(html, view);
        var b = await full.loadInteractive(html, view);
        ui.Offset position(double v) => mode == 'horizontal-tb'
            ? ui.Offset(0, v)
            : ui.Offset(mode == 'vertical-rl' ? -v : v, 0);
        final attempts = record.prepared;
        record.stalePreview = true;
        expect(await fast.prepareScroll(a, position(-16)), isFalse);
        expect(record.prepared, attempts + 1);
        record.stalePreview = false;
        final prepared = record.prepared;
        final reused = record.reused;
        final complete = record.complete;
        Future<void> advance(double v) async {
          final to = position(v);
          a.image.dispose();
          b.image.dispose();
          a = await fast.scrollTo(a.version, to);
          b = await full.scrollTo(b.version, to);
          expect(a.offset, to, reason: '$mode $ratio $v');
          expect(a.version, b.version);
          expect(a.offset, b.offset);
          expect(a.limits, b.limits);
          final pa = (await a.image.toByteData())!.buffer.asUint8List();
          final pb = (await b.image.toByteData())!.buffer.asUint8List();
          expect(listEquals(pa, pb), isTrue, reason: '$mode $ratio $v');
        }

        for (final v in [
          16.0,
          22.0,
          40.0,
          34.0,
          38.0,
          52.0,
          66.0,
          70.0,
          108.0,
          178.0,
          520.0,
          0.0
        ]) {
          await advance(v);
          if (v == 52) {
            expect(record.complete, greaterThan(complete));
            expect((await fast.search(a.version, '春の川')).matches, 1);
          }
        }
        expect(record.prepared - prepared, inInclusiveRange(1, 8));
        expect(record.reused - reused, greaterThanOrEqualTo(3));

        // 新一代原点已经交付。即使只能放三帧，拼图也不能挤掉
        // 回到起点必需的像素，且第一次向前整屏移动不能影响回滚。
        final extent = mode == 'horizontal-tb' ? 280.0 : 220.0;
        for (double v = 16; v < extent; v += 16) {
          await advance(v);
        }
        await advance(extent);
        await advance(2 * extent);
        final prior = record.reused;
        await advance(extent);
        await advance(0);
        expect(record.reused - prior, 2, reason: '$mode $ratio');
        a.image.dispose();
        b.image.dispose();
      }
    }
  }, timeout: const Timeout(Duration(minutes: 2)));
  test('首次滚动补片、往返复用、跨屏换页和重排后均与整帧逐像素相同', () async {
    final String base = Directory.current.parent.parent.parent.path;
    final String suffix = Platform.isWindows ? '.exe' : '';
    Future<PreviewTransport> start({String? executable}) =>
        PreviewTransport.start(
            executable: executable ??
                Platform.environment['FL_TEST_EXE'] ??
                '$base/target/release/examples/fl_view_host$suffix',
            resourceRoot: Platform.environment['FL_TEST_FONTS'] ??
                '$base/conformance/fonts');
    final RecordingTransport record = RecordingTransport(await start());
    final FlSession fast = FlSession(record);
    final FlSession full = FlSession(
        await start(executable: Platform.environment['FL_TEST_FULL_RENDERER']),
        retainedBytes: 0);
    addTearDown(fast.close);
    addTearDown(full.close);
    const ui.Size size = ui.Size(260, 310);
    for (final String mode in ['horizontal-tb', 'vertical-rl', 'vertical-lr']) {
      final FlSettings settings =
          FlSettings(size: size, dpr: 2, fontSize: 18, mode: mode);
      final String html = buildDocument(sample * 5);
      FlRaster a = await fast.load(html, settings);
      FlRaster b = await full.load(html, settings);
      Future<void> check() async {
        expect(a.offset, b.offset);
        final Uint8List aa = (await a.image.toByteData())!.buffer.asUint8List();
        final Uint8List bb = (await b.image.toByteData())!.buffer.asUint8List();
        expect(listEquals(aa, bb), isTrue, reason: '$mode ${a.offset} 的像素不一致');
        a.image.dispose();
        b.image.dispose();
      }

      await check();
      for (final double v in [
        13,
        73,
        0,
        122,
        500,
        421,
        733,
        492,
        600,
        150,
        0
      ]) {
        final ui.Offset p = mode == 'horizontal-tb'
            ? ui.Offset(0, v)
            : ui.Offset(mode == 'vertical-rl' ? -v : v, 0);
        a = await fast.scrollTo(a.version, p);
        b = await full.scrollTo(b.version, p);
        await check();
      }
      final start = record.reused;
      for (int i = 1; i <= 6; i++) {
        final step = mode == 'horizontal-tb'
            ? const ui.Offset(0, 18)
            : ui.Offset(mode == 'vertical-rl' ? -18 : 18, 0);
        final p = step * i.toDouble();
        a = await fast.scrollTo(a.version, p);
        b = await full.scrollTo(b.version, p);
        expect(await fast.prepareScroll(a, p - step), isTrue);
        expect(await full.prepareScroll(b, p - step), isFalse);
        await check();
      }
      expect(record.reused - start, greaterThanOrEqualTo(5));
      final FlSettings changed = FlSettings(
          size: size, dpr: 2, fontSize: 20, theme: 'dark', mode: mode);
      a = await fast.reflow(a.version, changed);
      b = await full.reflow(b.version, changed);
      await check();
      a = await fast.scrollTo(a.version, ui.Offset.zero);
      b = await full.scrollTo(b.version, ui.Offset.zero);
      await check();
    }
    expect(record.prepared, greaterThanOrEqualTo(18));
    expect(record.partial, greaterThanOrEqualTo(9));
    expect(record.reused, greaterThanOrEqualTo(3));
    expect(record.complete, greaterThanOrEqualTo(3));
  }, timeout: const Timeout(Duration(minutes: 2)));
  test('连续章滚动后分页，原点补片逐像素等于完整页，命中、语义和学习单位一致', () async {
    final root = Directory.current.parent.parent.parent.path;
    final exe = Platform.environment['FL_TEST_EXE'] ??
        '$root/target/release/examples/fl_view_host${Platform.isWindows ? ".exe" : ""}';
    Future<RecordingTransport> start() async =>
        RecordingTransport(await PreviewTransport.start(
            executable: exe,
            read: (kind, key, limit) async => kind == 'font' &&
                    key == 'face.woff'
                ? File('$root/crates/fl_engine/tests/corpus/assets/ahem.woff')
                    .readAsBytes()
                : null));
    final record = await start();
    // 三张双倍密度图。滚动超出一个视口后，原点和最近两帧仍能同时保留。
    final fast = FlSession(record, retainedBytes: 3 * 240 * 150 * 4 * 4);
    final full = FlSession(await start(), retainedBytes: 0);
    addTearDown(fast.close);
    addTearDown(full.close);
    final html = '''<!doctype html><html data-fl-flow="neutral"><style>
      @font-face{font-family:A;src:url(face.woff)}
      body{margin:0;font-family:A}p{margin:0;line-height:32px;orphans:1;widows:1}</style>
      <body>${'<p>abcd</p>' * 28}''';
    for (final mode in ['horizontal-tb', 'vertical-rl', 'vertical-lr']) {
      final move = mode == 'horizontal-tb'
          ? const ui.Offset(0, 64)
          : ui.Offset(mode == 'vertical-lr' ? 64 : -64, 0);
      for (final scale in [1.0, 1.5, 2.0]) {
        final view =
            FlSettings(size: const ui.Size(240, 150), dpr: scale, mode: mode);
        Future<FlNativePage> open(FlSession session) async {
          var current =
              await session.loadChapter(html, view, chapter: 'c', units: 28);
          for (int i = 1; i <= 8; i++) {
            final prior = current;
            current =
                await session.scrollTo(prior.version, move * i.toDouble());
            try {
              expect(current.offset, move * i.toDouble());
              if (session == fast) {
                expect(
                    await session.prepareScroll(current, prior.offset), isTrue);
              }
            } finally {
              prior.image.dispose();
            }
          }
          current.image.dispose();
          return session.pageAt(current.version, 0);
        }

        final a = await open(fast);
        final b = await open(full);
        try {
          final aa = (await a.image.toByteData())!.buffer.asUint8List();
          final bb = (await b.image.toByteData())!.buffer.asUint8List();
          expect(listEquals(aa, bb), isTrue, reason: '$mode $scale');
          expect(a.first?.rect, b.first?.rect);
          expect(a.last?.rect, b.last?.rect);
          expect(a.unplaced, 0);
          expect(a.count, b.count);
          List<Object> entries(FlNativePage page) => [
                for (final n in page.semantics)
                  (n.label, n.path, n.bounds, n.role, n.level)
              ];
          expect(entries(a), entries(b));
          final first = await fast.pickPage(a, a.first!.rect.center);
          final last = await fast.pickPage(a, a.last!.rect.center);
          final start = await full.pickPage(b, b.first!.rect.center);
          final end = await full.pickPage(b, b.last!.rect.center);
          expect(first.position, isNotNull);
          expect(first.position, start.position);
          expect(last.caret, end.caret);
          expect(first.anchor?.toJson(), start.anchor?.toJson());
          final selection = (await fast.selectPages(a, first, last)).selection!;
          final reference = (await full.selectPages(b, start, end)).selection!;
          expect(selection.text, reference.text);
          expect(selection.ranges, reference.ranges);
          expect(selection.rects, reference.rects);
        } finally {
          a.image.dispose();
          b.image.dispose();
        }
      }
    }
    expect(record.originPatches, 9);
  });
}
