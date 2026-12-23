import 'dart:async';
import 'dart:convert';
import 'dart:typed_data';
import 'dart:io';
import 'dart:ui';
import 'package:flutter_test/flutter_test.dart';
import 'package:fushi_layout/spine.dart';
import 'package:fushi_layout/session.dart';
import 'package:fushi_layout/preview_transport.dart';

final spine = FlSpine(const [
  FlSpineItem('book/0', 'Text/one.xhtml'),
  FlSpineItem('book/1', 'Notes/注 解.xhtml', linear: false),
  FlSpineItem('book/2', 'Text/two.xhtml'),
  FlSpineItem('book/3', 'Text/one.xhtml'),
]);

Future<FlTransport> connect(FlSpineItem item) {
  final root = Directory.current.parent.parent.parent.path;
  return PreviewTransport.start(
      executable: Platform.environment['FL_TEST_EXE'] ??
          '$root/target/release/examples/fl_view_host${Platform.isWindows ? ".exe" : ""}',
      resourceRoot:
          Platform.environment['FL_TEST_FONTS'] ?? '$root/conformance/fonts');
}

const layout = FlSettings(size: Size(224, 248));
FlChapterSource source(FlSpineItem item) {
  const path = '../Notes/%E6%B3%A8%20%E8%A7%A3.xhtml#%E4%BA%8C';
  const head =
      '<!doctype html><html data-fl-flow="neutral"><link rel="stylesheet" href="fonts.css"><style>body{margin:0;font-family:var(--fl-font-han-simplified)}p{margin:0}p+p{break-before:page}</style><body>';
  return switch (item.resource) {
    'Text/one.xhtml' => (
        html: '$head<p><a href="$path">山</a></p><p id="二">河</p><p>湾</p>',
        units: 3,
        entry: null
      ),
    'Text/two.xhtml' => (html: '$head<p>海</p>', units: 1, entry: null),
    _ => (html: '$head<p>注</p><p id="二">解</p>', units: 2, entry: null),
  };
}

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  test('主文档只有在宿主和书脊条目都授权后才执行，翻页沿用同代快照', () async {
    final spine = FlSpine(const [
      FlSpineItem('static', 'Text/one.xhtml'),
      FlSpineItem('dynamic', 'Text/one.xhtml',
          itemrefId: 'go', freezeScripts: true),
    ]);
    final root = Directory.current.parent.parent.parent.path;
    var reads = 0;
    final reader = FlSpineReader(
        spine: spine,
        settings: layout,
        paired: false,
        connect: (_) async => PreviewTransport.start(
            executable: Platform.environment['FL_TEST_EXE'] ??
                '$root/target/release/examples/fl_view_host${Platform.isWindows ? ".exe" : ""}',
            interactive: true,
            read: (kind, key, _) async {
              if (kind == 'font' && key == 'Text/a.woff') {
                return File(
                        '$root/crates/fl_engine/tests/corpus/assets/ahem.woff')
                    .readAsBytes();
              }
              if (kind != 'script' || key != 'Text/add.js') return null;
              reads++;
              return Uint8List.fromList(utf8.encode(
                  "const tag=document.createElement('p');tag.id='added';tag.textContent='last';document.body.appendChild(tag);"));
            }),
        load: (item, _) async => (
              html:
                  '<!doctype html><style>@font-face{font-family:A;src:url(a.woff)}body{font-family:A}#added{break-before:page}</style><body><p>first</p><script src="add.js"></script>',
              entry: item.resource,
              units: item.freezeScripts ? 2 : 1
            ));
    addTearDown(reader.close);
    await reader.show();
    expect(reads, 0);
    await expectLater(reader.follow('#added'), throwsStateError);
    expect(reads, 0);
    await reader.follow('#epubcfi(/6/4[go]!/4/6[added]/1:0)');
    expect(reader.current!.section, 1);
    expect(reader.current!.anchor!.unit, 1);
    expect(reader.current!.spread.first.index, 1);
    final count = reads;
    expect(count, 1);
    await reader.turn(false);
    expect(reader.current!.spread.first.index, 0);
    await reader.follow('#added');
    expect(reader.current!.spread.first.index, 1);
    expect(reads, count);
  });
  test('包 CFI 按 itemref 区分重复引用、支持更正序号且不越过登记路径', () {
    final book = FlSpine(const [
      FlSpineItem('k1', 'Text/one.xhtml', itemrefId: 'r1'),
      FlSpineItem('k2', 'Text/two.xhtml', itemrefId: 'r!二', linear: false),
      FlSpineItem('k3', 'Text/one.xhtml', itemrefId: 'r]3'),
    ], packageDocument: 'EPUB 包.opf', spineId: 'reading', spineStep: 8);
    const opf = '../EPUB%20包.opf#epubcfi';
    expect(book.resolve(0, '$opf(/8/6!/4/2/1:1[ab^,cd!])'),
        (section: 2, fragment: 'epubcfi(/4/2/1:1[ab^,cd!])'));
    expect(book.resolve(0, '#epubcfi(/8/4[r!二]!/4/4,/1:0,/1:3)'),
        (section: 1, fragment: 'epubcfi(/4/4,/1:0,/1:3)'));
    expect(book.resolve(2, '$opf(/6[reading]/2[r^]3]!/4/2)'),
        (section: 2, fragment: 'epubcfi(/4/2)'));
    expect(book.resolve(0, '$opf(/8/4[r!二;extra=a,b])'),
        (section: 1, fragment: null));
    expect(book.resolve(0, '#epubcfi(/4/2/1:0[,!])'),
        (section: 0, fragment: 'epubcfi(/4/2/1:0[,!])'));
    for (final bad in [
      '$opf(/6/2!/4)',
      '$opf(/8/1!/4)',
      '$opf(/8/08!/4)',
      '$opf(/8/8!/4)',
      '$opf(/8/2[absent]!/4)',
      '$opf(/8/2[]!/4)',
      '$opf(/8/2[r^a]!/4)',
      '$opf(/8/4[r!二;s=b]!/4)',
      '$opf(/8/4[;extra=]!/4)',
      '$opf(/8/2!)',
      '$opf(/8/2!https://bad)',
      '../other.opf#epubcfi(/8/2!/4)',
      '../EPUB%20包.opf#bare',
    ]) {
      expect(() => book.resolve(0, bad), throwsFormatException, reason: bad);
    }
    expect(
        () => FlSpine(const [
              FlSpineItem('k1', 'a', itemrefId: 'x'),
              FlSpineItem('k2', 'b', itemrefId: 'x'),
            ]),
        throwsArgumentError);
    expect(() => FlSpine(book.items, packageDocument: '../bad'),
        throwsArgumentError);
    expect(() => FlSpine(book.items, spineStep: 3), throwsArgumentError);
  });

  test('同文件不同书脊引用按 CFI 选页，修订后回退仍然解析原媒体片段', () async {
    final book = FlSpine(const [
      FlSpineItem('k1', 'Text/one.xhtml', itemrefId: 'first'),
      FlSpineItem('k2', 'Text/two.xhtml', linear: false, itemrefId: 'note'),
      FlSpineItem('k3', 'Text/one.xhtml', itemrefId: 'again'),
    ], packageDocument: 'package.opf');
    var insert = false;
    final reader = FlSpineReader(
        spine: book,
        settings: layout,
        paired: false,
        connect: connect,
        load: (item, _) async {
          final src = source(item);
          if (item.key != 'k3') return src;
          return (
            html: src.html +
                (insert ? '<p>月</p>' : '') +
                '<p id="media"><video width="120" height="60"></video></p>',
            units: insert ? 4 : 3,
            entry: src.entry
          );
        });
    addTearDown(reader.close);
    await reader.show();
    await reader.follow('../package.opf#epubcfi(/6/2[again]!/4/4/1:0)');
    expect(reader.current!.section, 2);
    expect(reader.current!.spread.first.index, 1);
    await reader.follow('#epubcfi(/4/8[media]/2~2.5@10:90)');
    final prior = reader.current!;
    expect(prior.spread.first.index, 3);
    expect(prior.media!.seconds, 2.5);
    expect(prior.media!.percent, const Offset(10, 90));
    expect(prior.media!.path, isNotEmpty);
    await expectLater(
        reader.follow('#epubcfi(/4/8[missing]/2~5)'), throwsStateError);
    await expectLater(
        reader.follow('#epubcfi(/6/4[note]!/4/6)'), throwsStateError);
    expect(reader.current, same(prior));
    // 仅有一个元素子节点时 /4 是 §3.1.1 允许的章末虚拟位置。
    await reader.follow('#epubcfi(/6/4[note]!/4/4)');
    expect(reader.current!.section, 1);
    insert = true;
    await reader.back();
    expect(reader.current!.section, 2);
    expect(reader.current!.spread.first.index, 4);
    expect(reader.current!.media!.seconds, 2.5);
    insert = false;
    await reader.refreshResources(reader.current!);
    expect(reader.current!.spread.first.index, 3);
    expect(reader.current!.media!.percent, const Offset(10, 90));
    await reader.back();
    expect(reader.current!.spread.first.index, 1);
    await reader.back();
    expect(reader.current!.section, 0);
    expect(reader.canGoBack, isFalse);
  });

  test('双页资源刷新保持焦点、历史和引用，旧画面的通知无效', () async {
    var joined = false;
    var broken = false;
    final reader = FlSpineReader(
        spine: spine,
        settings: layout,
        paired: true,
        connect: connect,
        load: (item, _) async {
          if (broken) throw StateError('资源不可用');
          final old = source(item);
          return (
            html: joined
                ? old.html.replaceAll('break-before:page', 'break-before:auto')
                : old.html,
            units: old.units,
            entry: old.entry
          );
        });
    addTearDown(reader.close);
    await reader.show(section: 3);
    await reader.follow('#二');
    final here = reader.current!;
    expect(here.section, 3);
    expect(reader.canGoBack, isTrue);
    broken = true;
    await expectLater(reader.refreshResources(here), throwsStateError);
    expect(reader.current, same(here));
    broken = false;
    joined = true;
    await reader.refreshResources(here);
    final updated = reader.current!;
    expect(updated.section, 3);
    expect(updated.anchor!.toJson(), here.anchor!.toJson());
    expect(updated.spread.first.index, 0);
    expect(reader.canGoBack, isTrue);
    await expectLater(reader.refreshResources(here), throwsStateError);
    expect(reader.current, same(updated));
    await reader.back();
    expect(reader.canGoBack, isFalse);
    expect(reader.current!.section, 3);
  });

  test('链接只解码一次并限制在书脊内，重复条目按出现位置区分', () {
    expect(spine.resolve(3, '#二'), (section: 3, fragment: '二'));
    expect(spine.resolve(3, 'one.xhtml#二'), (section: 0, fragment: '二'));
    expect(spine.resolve(2, '../Notes/%E6%B3%A8%20%E8%A7%A3.xhtml#二'),
        (section: 1, fragment: '二'));
    expect(spine.resolve(0, '../Notes/注%20解.xhtml#%E4%BA%8C'),
        (section: 1, fragment: '二'));
    for (final bad in [
      '%x',
      'one.xhtml#%fe',
      '//example.org',
      'https://example.org',
      'file:///one.xhtml',
      '../../Text/one.xhtml',
      '%2e%2e/Text/one.xhtml',
      '%2Fone.xhtml',
      '%5cone.xhtml',
      '..%2FText/one.xhtml',
      '%252e%252e/Text/one.xhtml',
      'missing.xhtml',
      'one.xhtml?x=1'
    ]) {
      expect(() => spine.resolve(0, bad), throwsFormatException, reason: bad);
    }
    expect(() => FlSpine([spine.items.first, spine.items.first]),
        throwsArgumentError);
    expect(() => FlSpine([spine.items[1]]), throwsArgumentError);
  });
  test('字体切换按原文锚点换页，失败保留书签、预取与返回历史的一致性', () async {
    final reader = FlSpineReader(
        spine: spine,
        settings: layout,
        connect: connect,
        load: (item, _) async => source(item));
    addTearDown(reader.close);
    await reader.show(page: 2);
    final anchor = reader.current!.anchor!;
    await reader.prepareBoundary(true);
    final requests = <String>[];
    final FlSpineSource changed = (
      connect: connect,
      load: (item, _) async {
        requests.add(item.key);
        final original = source(item);
        return (
          html: original.html
              .replaceAll('break-before:page', 'break-before:auto'),
          units: original.units,
          entry: original.entry
        );
      }
    );
    await reader.replaceSource(changed);
    expect(reader.current!.anchor, anchor);
    expect(reader.current!.spread.first.index, 0);
    await reader.turn(true);
    expect(reader.current!.section, 2);
    expect(requests, ['book/0', 'book/2']);
    await reader.show(anchor: anchor);
    await reader.follow('../Notes/注%20解.xhtml#二');
    final prior = reader.current!;
    expect(reader.canGoBack, isTrue);
    await expectLater(
        reader.replaceSource((
          connect: (_) async => throw StateError('拒绝候选字体'),
          load: changed.load
        )),
        throwsStateError);
    expect(reader.current, same(prior));
    expect(reader.canGoBack, isTrue);
    await reader.replaceSource(
        (connect: connect, load: (item, _) async => source(item)));
    await reader.back();
    expect(reader.current!.section, 0);
    expect(reader.current!.anchor, anchor);
    expect(reader.current!.spread.first.index, 2);
    expect(reader.canGoBack, isFalse);
  });
  test('顺读跳过非线性章，反向落到章尾，书签区分同资源的两次引用', () async {
    final loads = <String>[];
    final reader = FlSpineReader(
        spine: spine,
        paired: true,
        settings: layout,
        connect: connect,
        load: (item, view) async {
          loads.add(item.key);
          return source(item);
        });
    addTearDown(reader.close);
    await reader.show();
    final first = reader.current!;
    expect(reader.canTurn(false), false);
    final p = first.spread.first;
    final tap = await first.session.pickPage(p, p.first!.rect.center);
    await reader.follow(tap.href!);
    expect(reader.current!.section, 1);
    expect(reader.current!.anchor!.unit, 1);
    await reader.back();
    expect(reader.current!.section, 0);
    expect(reader.canGoBack, false);
    await reader.turn(true);
    expect(reader.current!.spread.first.index, 2);
    await reader.prepareBoundary(true);
    final total = loads.length;
    await reader.turn(true);
    expect(reader.current!.section, 2);
    expect(reader.current!.spread.first.index, 0);
    expect(loads, hasLength(total));
    await reader.prepareBoundary(false);
    await reader.turn(false);
    expect(reader.current!.section, 0);
    expect(reader.current!.spread.first.index, 2);
    final last = reader.current!.anchor!;
    await reader.turn(true);
    await reader.turn(true);
    expect(reader.current!.section, 3);
    await reader.follow('#二');
    final second = reader.current!.anchor!;
    expect(second.chapter, 'book/3');
    expect(second.unit, 1);
    await reader.show(
        anchor: last,
        paired: false,
        settings: const FlSettings(size: Size(240, 280), mode: 'vertical-rl'));
    expect(reader.current!.section, 0);
    expect(reader.current!.spread.first.index, 2);
    await reader.show(anchor: second);
    expect(reader.current!.section, 3);
    expect(reader.current!.spread.first.index, 1);
    await reader.turn(true);
    expect(reader.canTurn(true), false);
    expect(reader.current!.spread.first.index, 2);
  }, timeout: const Timeout(Duration(minutes: 2)));
  test('相邻章损坏、目标不存在或重复输入时保留已显示页', () async {
    final gate = Completer<void>();
    bool block = false;
    final reader = FlSpineReader(
        spine: spine,
        settings: layout,
        connect: connect,
        load: (item, view) async {
          if (block) await gate.future;
          if (item.key == 'book/2')
            return (html: '<p>one</p>', units: 2, entry: null);
          return source(item);
        });
    addTearDown(reader.close);
    await reader.show(page: 2);
    final prior = reader.current!;
    await expectLater(reader.prepareBoundary(true), throwsStateError);
    await expectLater(reader.turn(true), throwsStateError);
    await expectLater(reader.follow('#absent'), throwsStateError);
    await expectLater(
        reader.follow('../Notes/注 解.xhtml#absent'), throwsStateError);
    expect(reader.canGoBack, false);
    expect(reader.current, same(prior));
    final page = prior.spread.first;
    final hit = await prior.session.pickPage(page, page.first!.rect.center);
    expect(hit.anchor!.unit, 2);
    block = true;
    final pending = reader.show(section: 3);
    await expectLater(reader.turn(false), throwsStateError);
    expect(reader.current, same(prior));
    gate.complete();
    await pending;
    expect(reader.current!.section, 3);
    expect(reader.current!.spread.first.index, 0);
  }, timeout: const Timeout(Duration(minutes: 2)));
  test('关闭期间拒绝尚未完成的章节，不创建迟到的宿主进程', () async {
    final gate = Completer<FlChapterSource>();
    final started = Completer<void>();
    int opened = 0;
    final reader = FlSpineReader(
        spine: spine,
        settings: layout,
        connect: (item) {
          opened++;
          return connect(item);
        },
        load: (item, view) {
          started.complete();
          return gate.future;
        });
    final pending = expectLater(reader.show(), throwsStateError);
    await started.future;
    final closed = reader.close();
    gate.complete(source(spine.items.first));
    await pending;
    await closed;
    expect(opened, 0);
    expect(reader.current, isNull);
  });
}
