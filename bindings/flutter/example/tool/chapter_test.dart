import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';
import 'dart:ui' as ui;
import 'package:fl_view_example/preview_transport.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:fushi_layout/fushi_layout.dart';
import 'package:fushi_layout/session.dart';

Map<String, dynamic> readMap(String file) =>
    jsonDecode(File(file).readAsStringSync()) as Map<String, dynamic>;

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  final root = Directory.current.parent.parent.parent.path;
  final exe = Platform.environment['FL_TEST_EXE'] ??
      '$root/target/release/examples/fl_view_host${Platform.isWindows ? ".exe" : ""}';
  test('宿主确认后冻结动态书签，静态章节仍保留相邻文本边界', () async {
    final session = FlSession(await PreviewTransport.start(
        executable: exe,
        interactive: true,
        read: (kind, key, _) async {
          if (kind != 'font' || key != 'a.woff') return null;
          return File('$root/crates/fl_engine/tests/corpus/assets/ahem.woff')
              .readAsBytes();
        }));
    addTearDown(session.close);
    const html = '''<!doctype html><style>
      @font-face{font-family:A;src:url(a.woff)}
      body{margin:0;font:16px/2 A}p{margin:0}
      #dest{break-before:page}</style><body><p>start</p>
      <script>
      const p=document.createElement('p');p.id='dest';
      p.appendChild(document.createTextNode("one"));
      p.appendChild(document.createTextNode("two"));
      document.body.appendChild(p);
      </script>''';
    final live = await session.loadInteractive(
        html, const FlSettings(size: ui.Size(192, 176)));
    addTearDown(live.image.dispose);
    await expectLater(session.freezeChapter(live, chapter: 'dynamic', units: 2),
        throwsStateError);
    final doc = await session.freezeChapter(live, chapter: 'dynamic');
    addTearDown(doc.page.image.dispose);
    expect(doc.page.version.document, isNot(live.version.document));
    expect(doc.units, 3);
    expect(doc.page.timeline, isNull);
    final target = await session.pageForFragment(doc.page.version,
        chapter: 'dynamic', fragment: 'epubcfi(/4/6[dest]/1:3[one,two])');
    addTearDown(target.image.dispose);
    expect(target.index, 1);
    expect(target.fragmentPoint!.anchor.unit, 2);
    expect(target.fragmentPoint!.nodeIndex, 1);
    await expectLater(
        session.freezeChapter(doc.page, chapter: 'again'), throwsStateError);
    final point = await session.restoreFragment(doc.page.version,
        chapter: 'dynamic', fragment: 'dest');
    addTearDown(point.page.image.dispose);
    expect(point.point.rect.overlaps(ui.Offset.zero & doc.page.size), isTrue);
  });
  test('重复词的点击位置可在新会话、字号和书写方向之间恢复', () async {
    Future<FlSession> open() async => FlSession(await PreviewTransport.start(
        executable: exe,
        read: (kind, key, limit) async {
          if (kind != 'font' || key != 'face.woff') return null;
          return File('$root/crates/fl_engine/tests/corpus/assets/ahem.woff')
              .readAsBytes();
        }));
    final source = '''<!doctype html><html data-fl-flow="neutral"><style>
    @font-face{font-family:A;src:url(../face.woff)}
    body{margin:0;font-family:A}p{margin:0;line-height:2}</style>
    <body>${'<p>word word</p>' * 64}''';
    const view = FlSettings(size: ui.Size(240, 150));
    Future<FlRaster> load(FlSession session) =>
        session.loadChapter(source, view,
            chapter: 'book-v1/3', entry: 'text/ch.html', units: 128);
    final first = await open();
    addTearDown(first.close);
    final page = await load(first);
    addTearDown(page.image.dispose);
    final anchor =
        (await first.chapterPoints(page.version, [95])).single.anchor;
    final moved = await first.restoreAnchor(page.version, anchor);
    addTearDown(moved.page.image.dispose);
    expect(moved.page.offset.dy, greaterThan(0));
    final hit = await first.hit(moved.page.version, moved.point.rect.center);
    final stored = jsonEncode(hit.anchor!.toJson());
    expect(stored, jsonEncode(anchor.toJson()));
    await first.close();
    final reopened = await open();
    addTearDown(reopened.close);
    final next = await load(reopened);
    addTearDown(next.image.dispose);
    final vertical = await reopened.reflow(
        next.version,
        const FlSettings(
            size: ui.Size(220, 180), fontSize: 20, mode: 'vertical-rl'));
    addTearDown(vertical.image.dispose);
    final saved = FlChapterAnchor.fromJson(jsonDecode(stored));
    final restored = await reopened.restoreAnchor(vertical.version, saved);
    addTearDown(restored.page.image.dispose);
    expect(restored.page.offset.dx, lessThan(0));
    expect(restored.point.path, moved.point.path);
    expect(restored.point.offset, moved.point.offset);
    final again = await reopened.restoreAnchor(restored.page.version, saved);
    addTearDown(again.page.image.dispose);
    expect(again.page.version, restored.page.version);
    expect(again.page.offset, restored.page.offset);
    await expectLater(
        reopened.restoreBookmark(again.page,
            chapter: 'other', charOffset: 0, normCharOffset: 0),
        throwsStateError);
    final exact = await reopened.restoreBookmark(again.page,
        chapter: 'book-v1/3', charOffset: 95, normCharOffset: 10000);
    addTearDown(exact.page.image.dispose);
    expect(exact.landing, FlBookmarkLanding.exact);
    expect(exact.point!.anchor.unit, 95);
    await expectLater(
        reopened.restoreAnchor(
            again.page.version, const FlChapterAnchor('other', 95, 119)),
        throwsStateError);
    await expectLater(
        reopened.restoreAnchor(vertical.version, saved), throwsStateError);
    expect((await reopened.chapterPoints(again.page.version, [95])).single.rect,
        again.point.rect);
    expect(
        () => FlChapterAnchor.fromJson(
            {'chapter': 'wrong', 'unit': 0, 'cp': 0xd800}),
        throwsFormatException);
  });

  test('旧版章内进度与精确书签分开，章首和章末保留插图空间', () async {
    final session = FlSession(await PreviewTransport.start(
        executable: exe,
        interactive: true,
        read: (kind, key, limit) async {
          if (kind != 'font' || key != 'face.woff') return null;
          return File('$root/crates/fl_engine/tests/corpus/assets/ahem.woff')
              .readAsBytes();
        }));
    addTearDown(session.close);
    const view = FlSettings(size: ui.Size(240, 150));
    final html =
        '''<!doctype html><style>@font-face{font-family:A;src:url(face.woff)}body{margin:0;font:16px/2 A}aside{height:200px}</style>
      <body><aside></aside>${'<p>word</p>' * 40}<aside></aside>''';
    var page = await session.loadChapter(html, view, chapter: 'key', units: 40);
    addTearDown(page.image.dispose);
    for (final (unit, norm, landing) in [
      (-1, 5001, FlBookmarkLanding.approximate),
      (-1, 9899, FlBookmarkLanding.unresolved),
      (-1, 9900, FlBookmarkLanding.end),
      (0, 10000, FlBookmarkLanding.start),
      (39, 0, FlBookmarkLanding.exact),
      (40, 5000, FlBookmarkLanding.invalidStart),
      (-1, 12000, FlBookmarkLanding.end),
      (-1, -1, FlBookmarkLanding.start)
    ]) {
      final next = await session.restoreBookmark(page,
          chapter: 'key', charOffset: unit, normCharOffset: norm);
      page = next.page;
      addTearDown(page.image.dispose);
      expect(next.landing, landing);
      switch (landing) {
        case FlBookmarkLanding.unresolved:
          expect(next.point, isNull);
        case FlBookmarkLanding.end:
          expect(page.offset.dy, page.limits.bottom);
        case FlBookmarkLanding.start || FlBookmarkLanding.invalidStart:
          expect(page.offset, ui.Offset.zero);
        case FlBookmarkLanding.exact:
          expect(next.point!.anchor.unit, unit);
        case FlBookmarkLanding.approximate:
          expect(next.point!.anchor.unit, 21);
      }
    }
  });

  final out = Platform.environment['FL_READER_CASES'];
  test('Fushi 原创 EPUB 的连续模式逐点核对并恢复至当前帧', () async {
    final manifest = readMap('$out/manifest.json');
    final batch = manifest['run'] as String;
    expect(batch, matches(RegExp(r'^run-[a-zA-Z0-9]{6}$')));
    final report = readMap('$out/anchors.json');
    expect(report['run'], batch);
    expect(report['complete'], true);
    expect(report['pass'], true);
    final dir = '$out/$batch';
    final assets = <String, Uint8List>{};
    for (final font in readMap('$root/conformance/fonts/fonts.json')['files']) {
      final name = font['file'] as String;
      expect(name, matches(RegExp(r'^[a-zA-Z0-9_.-]+$')));
      assets['__fl_fonts/$name'] =
          await File('$root/conformance/fonts/files/$name').readAsBytes();
    }
    final session = FlSession(await PreviewTransport.start(
        executable: exe,
        read: (kind, key, limit) async {
          final bytes = assets[key];
          return kind == 'font' && bytes != null && bytes.length <= limit
              ? bytes
              : null;
        }));
    addTearDown(session.close);
    int cases = 0, matched = 0, visits = 0, moves = 0;
    int resolved = 0, unchanged = 0;
    int windows = 0, failures = 0, terminal = 0, distinct = 0;
    final differences = <double>[];
    final saved = <String, String>{};
    const profiles = {
      'desktop-horizontal',
      'desktop-vertical',
      'desktop-dark',
      'phone-horizontal',
      'phone-vertical',
      'phone-dark'
    };
    final seen = <String>{};
    for (final profile in manifest['profiles']) {
      final id = profile['id'] as String;
      if (!profiles.contains(id)) continue;
      for (final book in manifest['books']) {
        final b = book['id'] as String;
        expect(b, anyOf('b01', 'b02'));
        for (final chapter in book['chapters']) {
          final index = chapter['index'] as int;
          expect(index, anyOf(0, 1));
          final caseId = '$b/ch${index.toString().padLeft(4, '0')}/$id';
          expect(seen.add(caseId), isTrue);
          final caseDir = '$dir/cases/$caseId';
          final ref = readMap('$caseDir/anchor-map.json');
          expect(ref['caseId'], caseId);
          expect(ref['pass'], true);
          for (final stage in ['render', 'baseline']) {
            expect(ref['version'], readMap('$caseDir/$stage.json')['version']);
          }
          final entry = 'EPUB/${index == 0 ? "one" : "two"}.fl-$index-$id.html';
          final html = await File('$dir/books/$b/$entry').readAsString();
          final view = FlSettings(
              size: ui.Size((profile['width'] as num).toDouble(),
                  (profile['height'] as num).toDouble()),
              dpr: (profile['dpr'] as num).toDouble(),
              mode: chapter['served'][id]['writingMode'] as String,
              theme: id.endsWith('-dark') ? 'dark' : 'light');
          final expected = chapter['study']['anchors'] as List;
          final key = '$batch/$b/$index';
          var page = await session.loadChapter(html, view,
              entry: entry,
              chapter: key,
              units: chapter['study']['total'] as int);
          try {
            final points = await session.chapterPoints(
                page.version, [for (final a in expected) a[0] as int]);
            expect(points.length, (ref['positions'] as List).length);
            for (int i = 0; i < points.length; i++) {
              final p = points[i];
              expect([
                p.anchor.unit,
                p.path,
                p.nodeIndex,
                p.offset
              ], ref['positions'][i], reason: caseId);
              expect(p.anchor.codePoint, expected[i][1]);
              expect(p.anchor.chapter, key);
              matched++;
            }
            for (final i in [0, points.length ~/ 2, points.length - 1, 0]) {
              final before = page;
              // 各视图必须能读取首个视图保存的记录，不能从目标帧重建答案。
              final storageKey = '$key/${points[i].anchor.unit}';
              final stored = saved.putIfAbsent(
                  storageKey, () => jsonEncode(points[i].anchor.toJson()));
              final anchor = FlChapterAnchor.fromJson(jsonDecode(stored));
              final restored =
                  await session.restoreAnchor(page.version, anchor);
              page = restored.page;
              before.image.dispose();
              expect(restored.point.path, points[i].path);
              expect(restored.point.offset, points[i].offset);
              expect(restored.point.rect.overlaps(ui.Offset.zero & view.size),
                  true);
              final hit =
                  await session.hit(page.version, restored.point.rect.center);
              expect(hit.anchor?.toJson(), anchor.toJson(),
                  reason: '$caseId unit ${anchor.unit}');
              if (before.offset != page.offset) moves++;
              visits++;
            }
            final bookmarks = ref['bookmarks'] as List;
            expect(bookmarks.map((v) => v['norm']), [2500, 5000, 7500, 9899]);
            for (final mark in bookmarks) {
              final before = page;
              final next = await session.restoreBookmark(page,
                  chapter: key,
                  charOffset: -1,
                  normCharOffset: mark['norm'] as int);
              page = next.page;
              before.image.dispose();
              if (mark['unit'] == null) {
                expect(mark['before'], mark['after']);
                expect(next.landing, FlBookmarkLanding.unresolved);
                expect(page.offset, before.offset);
                expect(page.version, before.version);
                unchanged++;
              } else {
                expect(next.landing, FlBookmarkLanding.approximate);
                final point = next.point!;
                expect([
                  point.anchor.unit,
                  point.path,
                  point.nodeIndex
                ], [
                  mark['unit'],
                  mark['path'],
                  mark['node']
                ], reason: caseId);
                final after = mark['after'] as List;
                final delta = page.offset -
                    ui.Offset((after[0] as num).toDouble(),
                        (after[1] as num).toDouble());
                differences.add(delta.distance);
                // Chrome 将窗口滚动量取整。这里单独核对连续阅读落点，不改变布局容差。
                expect(delta.distance, lessThanOrEqualTo(0.5),
                    reason: '$caseId ${mark["norm"]} ${page.offset} $after');
                resolved++;
              }
            }
            final frames = ref['windows'] as List;
            expect(frames, hasLength(9));
            for (final frame in frames) {
              final before = page;
              final at = ui.Offset((frame['x'] as num).toDouble(),
                  (frame['y'] as num).toDouble());
              page = await session.scrollTo(page.version, at);
              before.image.dispose();
              expect((page.offset - at).distance, lessThanOrEqualTo(0.5));
              final window = await session.readingWindow(page);
              expect(window.total, chapter['study']['total']);
              final actual = [
                window.point?.anchor.unit,
                window.read,
                window.end
              ];
              final expected = [frame['start'], frame['read'], frame['end']];
              if (actual[0] != expected[0] ||
                  actual[1] != expected[1] ||
                  actual[2] != expected[2]) {
                failures++;
                print('区间差异 $caseId $at $actual $expected');
              }
              if (window.atEnd) terminal++;
              if (window.read != window.point?.anchor.unit) distinct++;
              windows++;
            }
            cases++;
          } finally {
            page.image.dispose();
          }
        }
      }
    }
    print('区间 $windows，差异 $failures，章末 $terminal，精确偏移与已读数不同 $distinct');
    expect(windows, 216);
    expect(failures, 0);
    expect(resolved, 84);
    expect(unchanged, 12);
    differences.sort();
    print('旧进度目标 $resolved，保留原位 $unchanged，滚动最大差（CSS px） ${differences.last}');
    expect(cases, 24);
    expect(matched, 876);
    expect(visits, 96);
    expect(saved.length, 12);
    expect(moves, 36);
    print('章节组合 $cases，定位 $matched，恢复 $visits，其中滚动 $moves');
  },
      skip: out == null ? '设置 FL_READER_CASES 后对照 Fushi 导出' : false,
      timeout: const Timeout(Duration(minutes: 5)));

  test('同名插图迟到、撤销和过期通知不能改变视口内的阅读点', () async {
    var pixels = 0;
    var reads = 0;
    final session = FlSession(await PreviewTransport.start(
        executable: exe,
        read: (kind, key, limit) async {
          if (kind == 'font' && key == 'face.woff') {
            return File('$root/crates/fl_engine/tests/corpus/assets/ahem.woff')
                .readAsBytes();
          }
          if (kind != 'image' || key != 'book/art.svg') return null;
          reads++;
          if (pixels == 0) return null;
          return Uint8List.fromList(utf8.encode(
              '<svg xmlns="http://www.w3.org/2000/svg" width="$pixels" height="$pixels"><rect width="$pixels" height="$pixels" fill="red"/></svg>'));
        }));
    addTearDown(session.close);
    final original = await session.loadChapter(
        '''<!doctype html><html data-fl-flow="neutral">
      <style>@font-face{font-family:A;src:url(../face.woff)}
      body{margin:0;font-family:A}p{margin:0;line-height:2}</style>
      <img style="display:block" src="art.svg">${'<p>word</p>' * 48}''',
        const FlSettings(size: ui.Size(240, 150)),
        chapter: 'volume/3',
        units: 48,
        entry: 'book/chapter.html');
    addTearDown(original.image.dispose);
    final old = await session.restoreAnchor(
        original.version, const FlChapterAnchor('volume/3', 23, 119));
    addTearDown(old.page.image.dispose);
    final first = (await session.firstVisibleUnit(old.page))!;
    pixels = 104;
    final loaded = await session.refreshChapter(old.page.version);
    addTearDown(loaded.page.image.dispose);
    expect(loaded.point!.rect, first.rect);
    expect(loaded.point!.anchor.toJson(), first.anchor.toJson());
    expect(loaded.page.offset.dy, greaterThan(old.page.offset.dy));
    expect(loaded.page.version.document, old.page.version.document);
    expect(loaded.page.version.revision, old.page.version.revision + 1);
    final count = reads;
    expect(count, greaterThan(0));
    await expectLater(
        session.refreshChapter(old.page.version), throwsStateError);
    await expectLater(
        session.refreshChapter(loaded.page.version,
            anchor: const FlChapterAnchor('other', 23, 119)),
        throwsStateError);
    expect(reads, count);
    pixels = 0;
    final removed = await session.refreshChapter(loaded.page.version,
        anchor: old.point.anchor);
    addTearDown(removed.page.image.dispose);
    expect(removed.page.offset, old.page.offset);
    expect(removed.point!.rect, old.point.rect);
    expect(removed.point!.anchor.toJson(), old.point.anchor.toJson());
  });
}
