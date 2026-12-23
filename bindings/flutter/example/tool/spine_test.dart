import 'dart:async';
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
