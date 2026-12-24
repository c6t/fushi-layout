// 仅消费 check_pagination.py 核对过的 6 本 W3C EPUB 测试书。
import 'dart:convert';
import 'dart:io';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:fushi_layout/device_fonts.dart';
import 'package:fushi_layout/preview_transport.dart';
import 'package:fushi_layout/rendition.dart';
import 'package:fushi_layout/session.dart';
import 'package:fushi_layout/spine.dart';
import 'package:fushi_layout/spread.dart';

typedef _Json = Map<String, dynamic>;

final class _Book {
  _Book(this.folder, this.name, this.data) {
    chapters = (data['chapters'] as List).cast<_Json>();
    spine = FlSpine([
      for (final (n, chapter) in chapters.indexed)
        FlSpineItem('$name/$n', chapter['resource'] as String),
    ]);
  }
  final String folder, name;
  final _Json data;
  late final List<_Json> chapters;
  late final FlSpine spine;
  int? fail;

  FlRenditionReader reader(
      {Size size = const Size(420, 520),
      bool paired = false,
      bool? rtl,
      Map<int, String> modes = const {},
      Map<int, String> properties = const {}}) {
    final root = Directory.current.parent.parent.parent.path;
    final exe = Platform.environment['FL_TEST_EXE'] ??
        '$root/target/release/examples/fl_view_host${Platform.isWindows ? ".exe" : ""}';
    // 同一份锁定字节也作为宿主后备，覆盖 code 等 UA 样式指向的通用等宽族。
    final font = File('$folder/NotoSerif.ttf');
    return FlRenditionReader(
      spine: spine,
      source: (
        connect: (item) => PreviewTransport.start(
            executable: exe,
            deviceFonts: [FlDeviceFont(font)],
            read: (kind, key, limit) async {
              if (kind != 'font' ||
                  key != 'NotoSerif.ttf' ||
                  await font.length() > limit) return null;
              return font.readAsBytes();
            }),
        load: (item, view) async {
          final n = spine.section(item.key);
          if (n == fail) throw const FileSystemException('章节读取中断');
          final ch = chapters[n];
          return (
            html: ch['html'] as String,
            units: ch['units'] as int,
            entry: null
          );
        },
      ),
      reverse: rtl ??
          switch (data['direction']) {
            'rtl' => true,
            'ltr' => false,
            _ => null
          },
      settings: FlSettings(size: size),
      paired: paired,
      screen: const Size(800, 600),
      renditions: [
        for (final (index, ch) in chapters.indexed)
          FlRendition.resolve(
            metadata: (data['metadata'] as _Json).cast<String, String>(),
            properties: "${ch['properties']} ${properties[index] ?? ''}",
            viewport: ch['viewport'] as String?,
            writingMode: modes[index] ?? ch['writingMode'] as String?,
          ),
      ],
    );
  }
}

Future<({int pages, int returns})> _pageCount(_Book book,
    {Size size = const Size(420, 520)}) async {
  final reader = book.reader(size: size);
  try {
    var total = 0, returns = 0;
    for (var n = 0; n < book.chapters.length; n++) {
      final screen = await reader.open(section: n);
      expect(screen.rendition.flow, FlEpubFlow.paginated);
      expect(screen.scroll, isNull);
      final first = screen.pages!.current!.spread.first;
      expect(first.index, 0);
      expect(first.unplaced, 0);
      expect(first.ordered, isTrue);
      expect(first.first!.anchor.chapter, book.spine.items[n].key);
      total += first.pages;
      if (n > 0 || book.chapters.length == 1) {
        expect(first.pages, greaterThan(1));
        final next = await reader.turn(true);
        expect(next.pages!.current!.spread.first.index, 1);
        expect(
            (await reader.turn(false)).pages!.current!.spread.first.index, 0);
      }
      if (n > 0) {
        final back = await reader.turn(false);
        expect(back.section, n - 1);
        final last = back.pages!.current!.spread.first;
        expect(last.index, last.pages - 1);
        final again = await reader.turn(true);
        expect(again.section, n);
        expect(again.pages!.current!.spread.first.index, 0);
        if (again.section == n && last.index == last.pages - 1) returns++;
      }
    }
    return (pages: total, returns: returns);
  } finally {
    await reader.close();
  }
}

Future<_Json> _continuous(_Book book) async {
  final reader = book.reader();
  try {
    final first = await reader.open();
    expect(first.rendition.flow, FlEpubFlow.scrolledContinuous);
    final scroll = first.scroll!;
    final mixed = <int>{}, revisited = <int>{};
    for (final forward in [true, false]) {
      var steps = 0;
      final seen = <int>{};
      while (true) {
        final view = scroll.current!;
        seen.addAll(view.slices.map((s) => s.section));
        if (!forward) revisited.addAll(seen);
        if (view.slices.length > 1) {
          final a = view.slices.first, b = view.slices[1];
          expect(b.section, a.section + 1);
          expect(a.clip.bottom, closeTo(b.clip.top, 0.01));
          expect(a.clip.height, greaterThan(0));
          expect(b.clip.height, greaterThan(0));
          mixed.add(b.section);
        }
        if (forward ? view.atEnd : view.atStart) break;
        expect(++steps, lessThan(512));
        expect(await reader.scrollBy(scroll.extent * (forward ? 0.77 : -0.87)),
            same(first));
      }
      expect(seen, {0, 1, 2, 3});
      expect(first.section, forward ? 3 : 0);
      expect(await reader.turn(forward), same(first));
    }
    expect(mixed, {1, 2, 3});
    return {
      'continuous': mixed.length == book.chapters.length - 1,
      'reverseScroll':
          revisited.length == book.chapters.length && scroll.current!.atStart,
    };
  } finally {
    await reader.close();
  }
}

Future<_Json> _separate(_Book book) async {
  final reader = book.reader();
  try {
    var page = await reader.open();
    final ends = <int>{};
    for (var n = 0; n < book.chapters.length; n++) {
      expect(page.rendition.flow, FlEpubFlow.scrolledDoc);
      expect(page.section, n);
      final scroll = page.scroll!;
      expect(scroll.current!.atStart, isTrue);
      var steps = 0;
      while (!scroll.current!.atEnd) {
        expect(++steps, lessThan(512));
        await reader.scrollBy(scroll.extent);
        expect(scroll.current!.slices.single.section, n);
      }
      if (n > 0) expect(steps, greaterThan(0));
      final edge = await reader.scrollBy(120);
      expect(edge.section, n);
      ends.add(edge.scroll!.current!.slices.single.section);
      page = await reader.turn(true);
    }
    expect((await reader.turn(false)).section, 2);
    expect(reader.current!.scroll!.current!.atEnd, isTrue);
    return {
      'scrolledDoc': ends.length == book.chapters.length,
      'boundary': reader.current!.section == ends.length - 2 &&
          reader.current!.scroll!.current!.atEnd,
    };
  } finally {
    await reader.close();
  }
}

Future<_Json> _fixed(_Book book) async {
  final reader = book.reader();
  try {
    final first = await reader.open();
    final scroll = first.scroll!;
    expect(first.rendition.flow, FlEpubFlow.scrolledContinuous);
    var count = 0;
    while (!scroll.current!.atEnd) {
      expect(++count, lessThan(128));
      await reader.turn(true);
      expect(scroll.current!.slices.single.section, 0);
    }
    book.fail = 1;
    await expectLater(reader.turn(true), throwsA(isA<FileSystemException>()));
    expect(reader.current, same(first));
    book.fail = null;
    final fixed = <int>{}, standalone = <int>{};
    final viewports = <Size>[];
    for (var n = 1; n <= 2; n++) {
      final page = await reader.turn(true);
      expect(page.section, n);
      expect(page.rendition.flow, FlEpubFlow.fixed);
      expect(page.fixed!.size, const Size(900, 600));
      expect(page.fixed!.image.width, 900);
      expect(page.fixed!.image.height, 600);
      expect(page.scroll, isNull);
      expect(page.pages, isNull);
      if (page.rendition.flow == FlEpubFlow.fixed) fixed.add(page.section);
      if (page.scroll == null && page.pages == null)
        standalone.add(page.section);
      viewports.add(page.fixed!.size);
      await expectLater(reader.scrollBy(20), throwsStateError);
    }
    final last = await reader.turn(true);
    final lastSection = last.scroll!.current!.slices.single.section;
    expect(lastSection, 3);
    expect(last.scroll!.current!.atStart, isTrue);
    expect((await reader.turn(false)).section, 2);
    expect((await reader.turn(false)).section, 1);
    final back = await reader.turn(false);
    expect(back.section, 0);
    expect(back.scroll!.current!.atEnd, isTrue);
    return {
      'prePaginated': fixed.length == 2,
      'ignoreFlow': standalone.length == 2 && lastSection == 3,
      'fixedViewport': viewports.length == 2 &&
          viewports.every((size) => size == const Size(900, 600)),
    };
  } finally {
    await reader.close();
  }
}

Future<_Json> _check(_Book book) async {
  switch (book.name) {
    case 'lay-pkg-flow-paginated':
      final count = await _pageCount(book);
      return {
        'paginated': count.pages > book.chapters.length,
        'return': count.returns == book.chapters.length - 1
      };
    case 'lay-pp-layout-default':
      final narrow = await _pageCount(book, size: const Size(300, 380));
      final wide = await _pageCount(book);
      expect(narrow.pages, greaterThan(wide.pages));
      return {
        'reflowable': wide.pages > 1,
        'resize': narrow.pages > wide.pages
      };
    case 'lay-pkg-flow-scrolled-continuous':
      return _continuous(book);
    case 'lay-pkg-flow-scrolled-doc':
      return _separate(book);
    case 'lay-rendition-flow-pre-pag':
      return _fixed(book);
    default:
      throw UnsupportedError(book.name);
  }
}

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  final folder = Platform.environment['FL_EPUB_RENDITION'];
  if (folder == null) {
    test('锁定的 EPUB 分页样本', () {}, skip: '由 check_pagination.py 核验并提供本机原书');
    return;
  }
  final books =
      (jsonDecode(File('$folder/books.json').readAsStringSync()) as _Json)
          .map((k, v) => MapEntry(k, _Book(folder, k, v as _Json)));
  final results = <String, _Json>{};
  final center = books.remove('lay-reflow-align-x-center')!;
  for (final book in books.values) {
    test(book.name, () async {
      final checks = await _check(book);
      expect(checks.values, everyElement(isTrue));
      results[book.name] = {'chapters': book.chapters.length, ...checks};
    }, timeout: const Timeout(Duration(minutes: 3)));
  }
  testWidgets(center.name, (tester) async {
    final reader = center.reader(size: const Size(350, 480), paired: true);
    try {
      final sizes = <Size>[], centered = <int>[];
      for (var n = 0; n < center.chapters.length; n++) {
        final page = (await tester.runAsync(() => reader.open(section: n)))!;
        final spread = page.pages!.current!.spread;
        expect(spread.reverse, isTrue);
        expect(page.rendition.center, n == 1);
        expect(spread.paired, n != 1);
        expect(spread.first.size, const Size(350, 480));
        expect(spread.first.unplaced, 0);
        await tester.pumpWidget(Directionality(
            textDirection: TextDirection.ltr,
            child: FlRenditionView(
                screen: page, onScroll: (_) {}, onTurn: (_) {})));
        final bounds = tester.getRect(find.byType(FlSpreadView));
        expect(bounds.left, n == 1 ? 225 : 0);
        expect(bounds.width, n == 1 ? 350 : 716);
        if (n == 1) expect(bounds.center.dx, 400);
        sizes.add(spread.first.size);
        if (bounds.center.dx == 400) centered.add(n);
        await tester.pumpWidget(const SizedBox.shrink());
      }
      results[center.name] = {
        'chapters': center.chapters.length,
        'center': centered.length == 1 && centered.single == 1,
        'pageSize': sizes.length == center.chapters.length &&
            sizes.every((size) => size == const Size(350, 480)),
      };
    } finally {
      await tester.runAsync(reader.close);
    }
  });
  test('可重排书脊指定第二个页槽时，空白没有页号且回翻恢复原页', () async {
    final input = books['lay-pp-layout-default']!;
    for (final rtl in [true, false]) {
      final reader = input.reader(paired: true, rtl: rtl, properties: {
        0: rtl ? 'rendition:page-spread-left' : 'page-spread-right'
      });
      try {
        final start = await reader.open();
        final first = start.pages!.current!.spread;
        expect(first.first.pages, greaterThan(2));
        expect(first.first.index, 0);
        expect(first.second, isNull);
        expect(rtl ? first.left : first.right, same(first.first));
        expect(rtl ? first.right : first.left, isNull);
        expect(first.next, 1);
        final second = (await reader.turn(true)).pages!.current!.spread;
        expect(second.first.index, 1);
        expect(second.second!.index, 2);
        expect(second.previous, 0);
        final original = (await reader.turn(false)).pages!.current!.spread;
        expect(original.first.index, 0);
        expect(original.second, isNull);
      } finally {
        await reader.close();
      }
    }
  });

  testWidgets('真实固定页按阅读方向无缝对开，跨章失败不提交半个对开', (tester) async {
    final input = books['lay-rendition-flow-pre-pag']!;
    final turns = <bool>[];
    for (final rtl in [false, true]) {
      final reader = input.reader(paired: true, rtl: rtl, properties: {
        1: rtl ? 'page-spread-right' : 'page-spread-left',
        2: rtl ? 'page-spread-left' : 'page-spread-right',
      });
      try {
        final screen = (await tester.runAsync(() async {
          final prior = await reader.open(section: 3);
          input.fail = 2;
          await expectLater(
              reader.open(section: 1), throwsA(isA<FileSystemException>()));
          expect(reader.current, same(prior));
          input.fail = null;
          return reader.open(section: 1);
        }))!;
        expect(rtl ? screen.right : screen.left, same(screen.fixed));
        expect(screen.left, isNot(same(screen.right)));
        await tester.pumpWidget(Directionality(
            textDirection: TextDirection.rtl,
            child: FlRenditionView(
                screen: screen,
                onTurn: turns.add,
                onScroll: (_) => fail('固定页面不应滚动'))));
        final images = find.byType(RawImage);
        expect(images, findsNWidgets(2));
        final left = tester.getRect(images.first),
            right = tester.getRect(images.last);
        expect(left.right, closeTo(right.left, 0.01));
        expect(left.width / left.height, closeTo(1.5, 0.001));
        await tester.drag(images.first, const Offset(-160, 0));
        expect(turns.removeLast(), !rtl);
        await tester.pumpWidget(const SizedBox.shrink());
        await tester.runAsync(() async {
          expect((await reader.turn(true)).section, 3);
          final previous = await reader.turn(false);
          expect(previous.section, 2);
          expect(previous.fixed, same(rtl ? previous.left : previous.right));
          expect((await reader.turn(false)).section, 0);
        });
      } finally {
        input.fail = null;
        await tester.runAsync(reader.close);
      }
    }
  });
  testWidgets('分章滚动的纵向拖动只滚动，横向拖动换章', (tester) async {
    final input = books['lay-pkg-flow-scrolled-doc']!;
    final reader = input.reader();
    try {
      final screen = (await tester.runAsync(() => reader.open(section: 1)))!;
      final turns = <bool>[], moves = <double>[];
      await tester.pumpWidget(Directionality(
          textDirection: TextDirection.ltr,
          child: FlRenditionView(
              screen: screen, onTurn: turns.add, onScroll: moves.add)));
      final view = find.byType(FlRenditionView);
      await tester.drag(view, const Offset(0, -130));
      expect(moves, isNotEmpty);
      expect(turns, isEmpty);
      moves.clear();
      await tester.drag(view, const Offset(-160, 0));
      expect(moves, isEmpty);
      expect(turns, [true]);
      await tester.pumpWidget(const SizedBox.shrink());
    } finally {
      await tester.runAsync(reader.close);
    }
  });
  testWidgets('居中适用于每张虚拟页，对齐不改变正文尺寸或页数', (tester) async {
    final input = books['lay-pp-layout-default']!;
    final expected = (await tester.runAsync(() => _pageCount(input)))!.pages;
    final reader =
        input.reader(paired: true, properties: {0: 'rendition:align-x-center'});
    try {
      var page = (await tester.runAsync(reader.open))!;
      expect(page.pages!.current!.spread.first.pages, expected);
      expect(expected, greaterThan(1));
      for (var n = 0; n < expected; n++) {
        final spread = page.pages!.current!.spread;
        expect(spread.paired, isFalse);
        expect(spread.first.index, n);
        expect(spread.first.size, const Size(420, 520));
        await tester.pumpWidget(Directionality(
            textDirection: TextDirection.rtl,
            child: FlRenditionView(
                screen: page, onTurn: (_) {}, onScroll: (_) {})));
        expect(tester.getRect(find.byType(FlSpreadView)).center.dx, 400);
        await tester.pumpWidget(const SizedBox.shrink());
        if (n + 1 < expected)
          page = (await tester.runAsync(() => reader.turn(true)))!;
      }
    } finally {
      await tester.runAsync(reader.close);
    }
  });
  test('连续流在书写轴或设备方向改变时双向停靠，连发翻页保持顺序', () async {
    final input = books['lay-pkg-flow-scrolled-continuous']!;
    final reader = input.reader(
        properties: {1: 'rendition:orientation-portrait'},
        modes: {1: 'vertical-rl'});
    try {
      final first = await reader.open();
      final scroll = first.scroll!;
      var steps = 0;
      while (!scroll.current!.atEnd) {
        expect(++steps, lessThan(20));
        await reader.scrollBy(scroll.extent);
      }
      expect(scroll.current!.slices.single.section, 0);
      final middle = await reader.turn(true);
      expect(middle.scroll!.vertical, isTrue);
      expect(middle.scroll!.reverse, isTrue);
      expect(middle.scroll!.current!.atStart, isTrue);
      expect(middle.scroll!.current!.slices.single.section, 1);
      expect(middle.rendition.orientation, FlEpubOrientation.portrait);
      await Future.wait([reader.turn(false), reader.turn(true)]);
      expect(reader.current!.section, 1);
    } finally {
      await reader.close();
    }
  });
  tearDownAll(() {
    expect(results.length, 6);
    File('$folder/result.json').writeAsStringSync(jsonEncode(results));
  });
}
