import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';
import 'dart:ui' as ui;
import 'package:flutter_test/flutter_test.dart';
import 'package:fushi_layout/preview_transport.dart';
import 'package:fushi_layout/session.dart';
import 'package:fushi_layout/reader.dart';

Map<String, dynamic> readMap(String file) =>
    jsonDecode(File(file).readAsStringSync()) as Map<String, dynamic>;

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  final root = Directory.current.parent.parent.parent.path;
  final exe = Platform.environment['FL_TEST_EXE'] ??
      '$root/target/release/examples/fl_view_host${Platform.isWindows ? ".exe" : ""}';
  final out = Platform.environment['FL_READER_CASES'];

  test('连续流和分页保留跨节点音节的两端', () async {
    final fonts =
        Platform.environment['FL_TEST_FONTS'] ?? '$root/conformance/fonts';
    final session = FlSession(
        await PreviewTransport.start(executable: exe, resourceRoot: fonts));
    addTearDown(session.close);
    const html =
        '<!doctype html><html data-fl-flow="neutral"><link rel="stylesheet" href="fonts.css"><style>body{font-family:var(--fl-font-devanagari);margin:0}p{margin:0;line-height:2}</style><p>क्<span>ष</span></p>';
    const start = (path: '1/0', nodeIndex: 0, offset: 0);
    const end = (path: '1/0/0', nodeIndex: 0, offset: 1);
    for (final mode in ['horizontal-tb', 'vertical-rl']) {
      final view =
          FlSettings(size: const ui.Size(240, 150), fontSize: 32, mode: mode);
      final raster =
          await session.loadChapter(html, view, chapter: 'test', units: 2);
      addTearDown(raster.image.dispose);
      final point = (await session.chapterPoints(raster.version, [0])).single;
      final page = await session.pageAt(raster.version, 0);
      addTearDown(page.image.dispose);
      for (final f in [0.25, 0.75]) {
        ui.Offset probe(ui.Rect r) => mode == 'horizontal-tb'
            ? ui.Offset(r.left + r.width * f, r.center.dy)
            : ui.Offset(r.center.dx, r.top + r.height * f);
        final mark = await session.hit(raster.version, probe(point.rect));
        final hit = await session.pickPage(page, probe(page.first!.rect));
        final edge = f < 0.5 ? start : end;
        expect(
            (mark.position, mark.clusterEnd, mark.caret), (start, end, edge));
        expect(mark.offset, edge.offset);
        expect((hit.position, hit.clusterEnd, hit.caret), (start, end, edge));
        expect(mark.anchor?.unit, 0);
        expect(hit.anchor?.unit, 0);
        expect(hit.selection?.text, 'क्ष');
      }
    }
  });

  test('原生分页逐页查验正文首尾，翻回和改变视图后仍找回原锚', () async {
    final manifest = readMap('$out/manifest.json');
    final batch = manifest['run'] as String;
    expect(batch, matches(RegExp(r'^run-[a-zA-Z0-9]{6}$')));
    final dir = '$out/$batch';
    final fonts = <String, Uint8List>{};
    for (final font in readMap('$root/conformance/fonts/fonts.json')['files']) {
      final name = font['file'] as String;
      expect(name, matches(RegExp(r'^[a-zA-Z0-9_.-]+$')));
      fonts['__fl_fonts/$name'] =
          await File('$root/conformance/fonts/files/$name').readAsBytes();
    }
    final session = FlSession(await PreviewTransport.start(
        executable: exe,
        read: (kind, key, limit) async {
          final bytes = fonts[key];
          return kind == 'font' && bytes != null && bytes.length <= limit
              ? bytes
              : null;
        }));
    addTearDown(session.close);
    int picks = 0, drags = 0, readingNodes = 0, readChapters = 0;
    int combinations = 0,
        pages = 0,
        anchors = 0,
        restored = 0,
        bookmarks = 0,
        moved = 0,
        failures = 0,
        empty = 0;
    final saved = <String, ({FlPagePoint point, int index})>{};
    for (final id in [
      'desktop-horizontal',
      'desktop-vertical',
      'desktop-dark',
      'phone-horizontal',
      'phone-vertical',
      'phone-dark'
    ]) {
      final profile =
          (manifest['profiles'] as List).singleWhere((p) => p['id'] == id);
      for (final book in manifest['books']) {
        final b = book['id'] as String;
        expect(b, anyOf('b01', 'b02'));
        for (final chapter in book['chapters']) {
          final section = chapter['index'] as int;
          expect(section, anyOf(0, 1));
          final key = '$batch/$b/$section';
          final entry =
              'EPUB/${section == 0 ? "one" : "two"}.fl-$section-$id.html';
          final html = await File('$dir/books/$b/$entry').readAsString();
          final total = chapter['study']['total'] as int;
          final mode = chapter['served'][id]['writingMode'] as String;
          final view = FlSettings(
              size: ui.Size((profile['width'] as num).toDouble(),
                  (profile['height'] as num).toDouble()),
              mode: mode,
              dpr: (profile['dpr'] as num).toDouble(),
              theme: id.endsWith('-dark') ? 'dark' : 'light');
          // 使用连续流的净化原文。分页完全由原生碎片化完成，不导入旧多栏页号。
          // 从导出文件里只取宿主样式的结束位置，模拟装配时追加原生页样式。
          // 保留原始文件供连续流和参考端使用。
          final native = fushiNativePageDocument(html);
          final raster = await session.loadChapter(native, view,
              chapter: key, units: total, entry: entry);
          final version = raster.version;
          final expectedReading = raster.semantics.map((s) => s.label).join();
          final spoken = StringBuffer();
          raster.image.dispose();
          FlPagePick? previous;
          int next = 0, limit = 1;
          bool valid = true;
          for (int i = 0; i < limit; i++) {
            final page = await session.pageAt(version, i);
            try {
              if (i == 0) limit = page.pages;
              expect(page.pages, limit);
              expect(page.semantics, isNotEmpty);
              for (final node in page.semantics) {
                expect(node.bounds.intersect(ui.Offset.zero & page.size),
                    node.bounds);
                spoken.write(node.label);
                readingNodes++;
              }
              expect(page.index, i);
              expect(page.size, view.size);
              expect(page.dpr, view.dpr);
              if (limit > 1) expect(page.reverse, mode == 'vertical-rl');
              if (!page.ordered || page.unplaced != 0) valid = false;
              if (page.count == 0) {
                empty++;
                final data = (await page.image.toByteData())!;
                final pixels = data.buffer
                    .asUint32List(data.offsetInBytes, data.lengthInBytes ~/ 4);
                print(
                    '无正文 $b $section $id $i/$limit 纯色 ${pixels.every((v) => v == pixels.first)}');
                continue;
              }
              final first = page.first!, last = page.last!;
              final data = (await page.image.toByteData())!;
              final pixels = data.buffer
                  .asUint32List(data.offsetInBytes, data.lengthInBytes ~/ 4);
              bool hasInk(ui.Rect r) {
                final w = page.image.width, h = page.image.height;
                final right = (r.right * page.dpr).ceil().clamp(0, w);
                final bottom = (r.bottom * page.dpr).ceil().clamp(0, h);
                int? initial;
                for (int y = (r.top * page.dpr).floor().clamp(0, h);
                    y < bottom;
                    y++) {
                  for (int x = (r.left * page.dpr).floor().clamp(0, w);
                      x < right;
                      x++) {
                    final c = pixels[w * y + x];
                    initial ??= c;
                    if (c != initial) return true;
                  }
                }
                return false;
              }

              if (first.anchor.unit != next ||
                  last.anchor.unit != next + page.count - 1) valid = false;
              final points = await session.chapterPoints(
                  version, [first.anchor.unit, last.anchor.unit]);
              for (final pair in [(first, points.first), (last, points.last)]) {
                final (p, q) = pair;
                expect(p.anchor.toJson(), q.anchor.toJson());
                expect([p.path, p.nodeIndex, p.offset],
                    [q.path, q.nodeIndex, q.offset]);
                if (!hasInk(p.rect)) {
                  print(
                      '缺墨 $b $section $id $i/$limit ${p.anchor.unit} ${p.rect}');
                  valid = false;
                }
                final hit = await session.pickPage(
                    page, p.rect.intersect(ui.Offset.zero & page.size).center);
                if (hit.anchor?.unit != p.anchor.unit) {
                  print(
                      '分页点击差异 $b $section $id $i ${p.anchor.unit} -> ${hit.anchor?.unit} ${hit.path}');
                  valid = false;
                } else {
                  expect(hit.anchor!.toJson(), p.anchor.toJson());
                  expect([
                    hit.position!.path,
                    hit.position!.nodeIndex,
                    hit.position!.offset
                  ], [
                    p.path,
                    p.nodeIndex,
                    p.offset
                  ]);
                  expect(
                      hit.selection!.rects
                          .any((r) => r.contains(hit.origin.point)),
                      true);
                  picks++;
                  if (previous != null && previous.origin.page != i) {
                    final forward =
                        await session.selectPages(page, previous, hit);
                    final reverse =
                        await session.selectPages(page, hit, previous);
                    expect(forward.selection!.backward, isFalse);
                    expect(reverse.selection!.backward, isTrue);
                    expect(forward.selection!.text, reverse.selection!.text);
                    expect(
                        forward.selection!.ranges, reverse.selection!.ranges);
                    expect(forward.selection!.rects, reverse.selection!.rects);
                    expect(
                        forward.selection!.rects
                            .any((r) => r.contains(hit.origin.point)),
                        true);
                    drags++;
                  }
                  previous = hit;
                }
                anchors++;
              }
              next += page.count;
              if (i == limit ~/ 2)
                saved.putIfAbsent(key, () => (point: last, index: i));
            } finally {
              page.image.dispose();
            }
          }
          expect(spoken.toString() == expectedReading, true,
              reason: '$b $section $id 朗读内容不一致');
          readChapters++;
          pages += limit;
          combinations++;
          if (!valid || next != total) {
            print('分页异常 $b $section $id 页 $limit 已分配 $next 总数 $total');
            failures++;
            continue;
          }
          final prior = saved[key]!;
          final reopened = await session.pageForAnchor(
              version,
              FlChapterAnchor.fromJson(
                  jsonDecode(jsonEncode(prior.point.anchor.toJson()))));
          try {
            final p = reopened.selected!;
            expect([p.path, p.nodeIndex, p.offset],
                [prior.point.path, prior.point.nodeIndex, prior.point.offset]);
            if (reopened.index != prior.index) moved++;
            restored++;
            final caseDir = '$dir/cases/$b/ch000$section/$id';
            final map = readMap('$caseDir/anchor-map.json');
            expect(map['pass'], true);
            expect(map['version'], readMap('$caseDir/render.json')['version']);
            final legacy = (map['bookmarks'] as List)
                .singleWhere((m) => m['norm'] == 5000);
            for (final (offset, norm, landing) in [
              (0, 10000, FlBookmarkLanding.start),
              (-1, 5000, FlBookmarkLanding.approximate),
              (-1, 9900, FlBookmarkLanding.end),
              (prior.point.anchor.unit, 0, FlBookmarkLanding.exact),
              (total, 5000, FlBookmarkLanding.invalidStart)
            ]) {
              final target = await session.pageForBookmark(version,
                  chapter: key, charOffset: offset, normCharOffset: norm);
              try {
                expect(target.landing, landing);
                switch (landing) {
                  case FlBookmarkLanding.start ||
                        FlBookmarkLanding.invalidStart:
                    expect(target.index, 0);
                  case FlBookmarkLanding.end:
                    expect(target.index, limit - 1);
                  case FlBookmarkLanding.approximate:
                    expect(target.selected!.anchor.unit, legacy['unit']);
                    expect(target.selected!.nodeIndex, legacy['node']);
                    expect(target.selected!.path, legacy['path']);
                  case FlBookmarkLanding.exact:
                    expect(target.index, reopened.index);
                    expect(target.selected!.anchor.toJson(),
                        prior.point.anchor.toJson());
                  case FlBookmarkLanding.unresolved:
                    fail('原创书有可用目标');
                }
                bookmarks++;
              } finally {
                target.image.dispose();
              }
            }
          } finally {
            reopened.image.dispose();
          }
        }
      }
    }
    print(
        '原生分页 组合 $combinations 页 $pages 无正文 $empty 首尾 $anchors 恢复 $restored 变页 $moved 书签 $bookmarks 点击 $picks 跨页 $drags 异常 $failures');
    print('原生页朗读节点 $readingNodes 全章内容一致 $readChapters');
    expect(readChapters, 24);
    expect(failures, 0);
    expect(picks, anchors);
    expect(drags, pages - combinations);
    expect(empty, 0);
    expect(combinations, 24);
    expect(bookmarks, 120);
    expect(saved.length, 4);
    expect(restored, 24);
    expect(moved, greaterThan(0));
  },
      skip: out == null ? '需提供 FL_READER_CASES 的原创 EPUB' : false,
      timeout: const Timeout(Duration(minutes: 5)));
}
