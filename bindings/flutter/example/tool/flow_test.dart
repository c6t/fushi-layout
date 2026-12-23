import 'dart:async';
import 'dart:io';
import 'dart:ui';
import 'package:flutter_test/flutter_test.dart';
import 'package:fushi_layout/flow.dart';
import 'package:fushi_layout/spine.dart';
import 'package:fushi_layout/session.dart';
import 'package:fushi_layout/preview_transport.dart';

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  final root = Directory.current.parent.parent.parent.path;
  final exe = Platform.environment['FL_TEST_EXE'] ??
      '$root/target/release/examples/fl_view_host${Platform.isWindows ? ".exe" : ""}';
  Future<FlTransport> open(FlSpineItem item) => PreviewTransport.start(
      executable: exe,
      read: (kind, key, limit) async {
        if (kind != 'font' || key != 'a.woff') return null;
        return File('$root/crates/fl_engine/tests/corpus/assets/ahem.woff')
            .readAsBytes();
      });
  FlChapterSource body(int n) {
    const head =
        '<!doctype html><html data-fl-flow="neutral"><style>@font-face{font-family:A;src:url(a.woff)}body{font-family:A;margin:0}p{margin:0;line-height:2}</style><body>';
    return (html: head + '<p>word</p>' * n, units: n, entry: null);
  }

  for (final mode in ['horizontal-tb', 'vertical-rl', 'vertical-lr']) {
    test('连续流可跨重复、非线性章节恢复 CFI，地址失效不改变当前视口 $mode', () async {
      var more = 0;
      final book = FlSpine(const [
        FlSpineItem('one', 'one.html', itemrefId: 'first'),
        FlSpineItem('note', 'note.html', itemrefId: 'note', linear: false),
        FlSpineItem('again', 'one.html', itemrefId: 'again'),
      ], packageDocument: 'pub.opf');
      final reader = FlFlowReader(
          spine: book,
          settings:
              FlSettings(size: const Size(160, 160), fontSize: 16, mode: mode),
          connect: open,
          load: (item, v) async {
            final tail = body(item.linear ? 12 : 1);
            final before = item.linear ? 8 + more : 0;
            return (
              html: tail.html.replaceFirst('<body>',
                  '<body>${"<p>prev</p>" * before}<a id="spot"></a><p id="dest">goal</p>'),
              units: tail.units + before + 1,
              entry: null
            );
          });
      addTearDown(reader.close);
      final start = await reader.open();
      final next = await reader.follow(
          start, 0, 'pub.opf#epubcfi(/6/2[again]!/4/20[dest]/1:2[go,al])');
      expect(next.section, 2);
      expect(next.sequence, start.sequence + 1);
      expect(next.offset, greaterThan(160));
      expect(next.active.clip.contains(next.target!.rect.center), isTrue);
      final hit = await reader.tap(next, next.target!.rect.center);
      expect(hit!.mark.anchor!.unit, 8);
      await expectLater(reader.follow(start, 0, '#spot'), throwsStateError);
      await expectLater(reader.follow(next, 2, '#absent'), throwsStateError);
      await expectLater(reader.follow(next, 2, '#epubcfi(/6/4[note]!/4/44)'),
          throwsStateError);
      expect(reader.current, same(next));
      more = 3;
      final updated = await reader.refreshResources(next);
      expect(updated.offset, closeTo(next.offset + 96, 0.01));
      expect(updated.target!.rect, next.target!.rect);
      expect(updated.sequence, next.sequence);
      final note = await reader.follow(
          updated, 2, '#epubcfi(/6/4[note]!/4/4[dest]/1:0)');
      expect(note.section, 1);
      expect(note.target!.rect.overlaps(note.active.clip), isTrue);
      final before = await reader.follow(note, 1, 'one.html#spot');
      expect(before.section, 0);
      expect(before.target!.rect.overlaps(before.active.clip), isTrue);
      final moved = await reader.scrollBy(40);
      expect(moved.target, isNull);
    });
    test('重新排版同屏两章，失败保留原切片，恢复时按活动章的屏上位置补偿 $mode', () async {
      var extra = 0;
      var broken = false;
      final reader = FlFlowReader(
          spine: FlSpine(const [
            FlSpineItem('one', 'one.html'),
            FlSpineItem('two', 'two.html'),
          ]),
          settings:
              FlSettings(size: const Size(160, 160), fontSize: 16, mode: mode),
          connect: open,
          load: (item, v) async {
            if (broken && item.key == 'two') throw StateError('相邻章不可用');
            final chapter = body(10);
            final property = mode == 'horizontal-tb' ? 'height' : 'width';
            return (
              html: chapter.html.replaceFirst('<body>',
                  '<body><div style="$property:${item.key == "one" ? extra : 0}px"></div>'),
              units: chapter.units,
              entry: null
            );
          });
      addTearDown(reader.close);
      await reader.open();
      await reader.scrollBy(160);
      final near = await reader.scrollBy(103);
      final position = (await reader.bookmark(near))!;
      expect(near.slices.length, 2);
      broken = true;
      extra = 56;
      await expectLater(reader.refreshResources(near), throwsStateError);
      expect(reader.current, same(near));
      expect((await reader.bookmark(near))!.inset, position.inset);
      broken = false;
      final fresh = await reader.refreshResources(near);
      final saved = (await reader.bookmark(fresh))!;
      expect(fresh.sequence, near.sequence);
      expect(fresh.section, near.section);
      expect(fresh.slices.map((s) => s.section), [0, 1]);
      expect(fresh.slices.last.start, near.slices.last.start);
      expect(fresh.offset, near.offset + extra);
      expect(saved.anchor.toJson(), position.anchor.toJson());
      expect(saved.inset, position.inset);
      await expectLater(reader.refreshResources(near), throwsStateError);
      await expectLater(reader.reading(near), throwsStateError);
      expect(reader.current, same(fresh));
    });
  }

  test('资源刷新不等待旧预取，迟到的邻章不能进入新视口', () async {
    final gate = Completer<void>();
    var pendingCount = 0;
    final reader = FlFlowReader(
        spine: FlSpine(const [
          FlSpineItem('one', 'one.html'),
          FlSpineItem('two', 'two.html')
        ]),
        settings: const FlSettings(size: Size(160, 160), fontSize: 16),
        connect: open,
        load: (item, v) async {
          if (item.key == 'two' && ++pendingCount == 1) {
            await gate.future;
            return body(1);
          }
          return body(10);
        });
    addTearDown(reader.close);
    final old = await reader.open();
    final pending = reader.prepareNeighbor(true);
    try {
      final fresh = await reader
          .refreshResources(old)
          .timeout(const Duration(seconds: 5));
      expect(fresh.atStart, isTrue);
      expect(fresh.active.raster.image.debugDisposed, isFalse);
      await reader.prepareNeighbor(true);
      expect(pendingCount, 2);
    } finally {
      gate.complete();
    }
    await pending;
    await reader.scrollBy(160);
    final moved = await reader.scrollBy(160);
    expect(moved.section, 1);
    expect(moved.atEnd, isFalse);
    expect((await reader.reading(moved)).total, 10);
    expect(pendingCount, 2);
  });

  test('邻章预取挂起时本章仍可滚动，重复请求只加载一次', () async {
    final gate = Completer<void>();
    int requested = 0;
    final reader = FlFlowReader(
        spine: FlSpine(const [
          FlSpineItem('one', 'one.html'),
          FlSpineItem('two', 'two.html')
        ]),
        settings: const FlSettings(size: Size(160, 160), fontSize: 16),
        connect: open,
        load: (item, v) async {
          if (item.key == 'two') {
            requested++;
            await gate.future;
          }
          return body(10);
        });
    addTearDown(reader.close);
    await reader.open();
    final pending = reader.prepareNeighbor(true);
    final also = reader.prepareNeighbor(true);
    try {
      final inside =
          await reader.scrollBy(32).timeout(const Duration(seconds: 5));
      expect(inside.offset, 32);
      expect(inside.section, 0);
      expect(requested, 1);
    } finally {
      gate.complete();
    }
    await Future.wait([pending, also]);
    final joined = await reader.scrollBy(160);
    expect(joined.slices.length, 2);
    expect(requested, 1);
  });
  test('手动进入短非线性末章后仍能重开，普通顺读不含该章', () async {
    final reader = FlFlowReader(
        spine: FlSpine(const [
          FlSpineItem('one', 'one.html'),
          FlSpineItem('note', 'note.html', linear: false)
        ]),
        settings: const FlSettings(size: Size(160, 160), fontSize: 16),
        connect: open,
        load: (item, v) async => body(item.linear ? 10 : 2));
    addTearDown(reader.close);
    final note = await reader.open(section: 1);
    expect(note.section, 1);
    expect(note.slices.map((s) => s.section), [0, 1]);
    final mark = (await reader.bookmark(note))!;
    await reader.open(section: 0);
    expect((await reader.scrollBy(160)).atEnd, true);
    expect(reader.current!.slices.length, 1);
    expect((await reader.open(bookmark: mark)).section, 1);
  });

  for (final mode in ['horizontal-tb', 'vertical-rl', 'vertical-lr']) {
    test('两章共同可见、24px 迟滞、跨缝点击、卸载与恢复 $mode', () async {
      final spine = FlSpine(const [
        FlSpineItem('one', 'one.xhtml'),
        FlSpineItem('note', 'note.xhtml', linear: false),
        FlSpineItem('two', 'two.xhtml'),
        FlSpineItem('three', 'three.xhtml'),
        FlSpineItem('four', 'four.xhtml')
      ]);
      final loads = <String>[];
      final reader = FlFlowReader(
          spine: spine,
          settings:
              FlSettings(size: const Size(160, 160), fontSize: 16, mode: mode),
          connect: open,
          load: (item, v) async {
            loads.add(item.key);
            return body(10);
          });
      addTearDown(reader.close);
      final first = await reader.open();
      expect(first.atStart, true);
      expect(first.atEnd, false);
      await reader.prepareNeighbor(true);
      expect(reader.current, same(first));
      await reader.scrollBy(160);
      final near = await reader.scrollBy(103);
      expect(near.section, 0);
      expect(near.slices.map((s) => s.section), [0, 2]);
      expect(near.slices.first.end, 57);
      expect(near.slices.last.start, 57);
      expect(near.sequence, 0);
      expect((await reader.reading(near, section: 2)).end, 3);
      final crossed = await reader.scrollBy(1);
      expect(crossed.section, 2);
      expect(crossed.sequence, 1);
      expect(crossed.slices.first.end, 56);
      await expectLater(reader.reading(near), throwsStateError);
      final mark = (await reader.bookmark(crossed))!;
      expect(mark.anchor.chapter, 'two');
      expect(mark.anchor.unit, 0);
      final back = await reader.scrollBy(-47);
      expect(back.section, 2);
      expect(back.sequence, 1);
      final returned = await reader.scrollBy(-1);
      expect(returned.section, 0);
      expect(returned.sequence, 2);
      expect(loads, ['one', 'two']);
      final next = returned.slices.last;
      final local = mode == 'horizontal-tb'
          ? const Offset(8, 16)
          : Offset(mode == 'vertical-rl' ? 144 : 16, 8);
      final origin = returned.slices.first.shift +
          (mode == 'horizontal-tb'
              ? const Offset(24, 144)
              : Offset(mode == 'vertical-rl' ? 16 : 144, 24));
      final focus = next.shift +
          (mode == 'horizontal-tb'
              ? const Offset(40, 16)
              : Offset(mode == 'vertical-rl' ? 144 : 16, 40));
      final forward = await reader.select(returned, origin, focus);
      final reverse = await reader.select(returned, focus, origin);
      expect(forward.text, 'ord\nwor');
      expect(reverse.text, forward.text);
      expect(reverse.backward, true);
      expect(forward.backward, false);
      expect(forward.parts.map((v) => v.chapter), ['one', 'two']);
      expect(forward.parts.first.selection.ranges, [(start: 37, end: 40)]);
      expect(forward.parts.last.selection.ranges, [(start: 0, end: 3)]);
      expect(reader.current, same(returned));
      for (final p in forward.parts) {
        final bounds =
            returned.slices.firstWhere((s) => s.section == p.section).clip;
        expect(p.rects, hasLength(3));
        for (final rect in p.rects) {
          expect(bounds.intersect(rect), rect);
        }
      }
      final hit = await reader.tap(returned, local + next.shift);
      expect(hit!.mark.anchor?.chapter, 'two');
      expect(reader.current!.section, 2);
      expect(reader.current!.sequence, 3);
      expect(reader.current!.slices, same(returned.slices));
      await expectLater(reader.tap(returned, local), throwsStateError);
      await expectLater(
          reader.select(returned, origin, focus), throwsStateError);
      for (int i = 0; i < 8; i++) {
        await reader.scrollBy(160);
      }
      expect(reader.current!.atEnd, true);
      expect(reader.current!.section, 4);
      final restored = await reader.open(bookmark: mark);
      expect(restored.section, 2);
      expect(restored.slices.map((s) => s.section), [0, 2]);
      expect(restored.active.shift, crossed.active.shift);
      expect((await reader.bookmark(restored))!.anchor.toJson(),
          mark.anchor.toJson());
      expect(loads.where((v) => v == 'two').length, 2);
      expect(loads.contains('note'), false);
    });
  }
  test('短章不补一屏空白，损坏邻章不修改旧文档或进度', () async {
    final reader = FlFlowReader(
        spine:
            FlSpine([for (int i = 0; i < 6; i++) FlSpineItem('$i', '$i.html')]),
        settings: const FlSettings(size: Size(160, 160), fontSize: 16),
        connect: open,
        load: (item, v) async {
          if (item.key == '5') throw StateError('章损坏');
          return body(2);
        });
    addTearDown(reader.close);
    final initial = await reader.open();
    expect(initial.slices.length, 3);
    final cross = await reader.select(
        initial, const Offset(8, 144), const Offset(56, 48));
    expect(cross.text, 'd\nwordword\nw');
    expect(cross.parts.map((p) => p.section), [0, 1, 2]);
    expect(cross.backward, true);
    expect(initial.slices.map((s) => s.start), [0, 64, 128]);
    final before = await reader.scrollBy(160);
    expect(before.slices.map((s) => s.section), [2, 3, 4]);
    expect(before.section, 3);
    await expectLater(reader.scrollBy(1), throwsStateError);
    expect(reader.current, same(before));
    expect(
        (await reader.tap(before, const Offset(8, 16)))!.mark.anchor!.chapter,
        '2');
  });
}
