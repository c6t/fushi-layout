import 'dart:async';
import 'dart:ui';
import 'package:flutter_test/flutter_test.dart';
import 'package:fushi_layout/rendition.dart';
import 'package:fushi_layout/session.dart';
import 'package:fushi_layout/spine.dart';

const fixed = {'rendition:layout': 'pre-paginated'};
const wide = Size(800, 600), tall = Size(600, 800);

void main() {
  test('全局默认和逐项覆盖分开，同一资源可以出现多次', () {
    const metadata = {
      'rendition:flow': ' scrolled-doc ',
      'rendition:layout': 'reflowable'
    };
    expect(FlRendition.resolve().flow, FlEpubFlow.paginated);
    expect(
        FlRendition.resolve(metadata: metadata).flow, FlEpubFlow.scrolledDoc);
    final automatic = FlRendition.resolve(
        metadata: metadata,
        properties: 'rendition:flow-auto',
        fallback: FlEpubFlow.scrolledContinuous);
    expect(automatic.flow, FlEpubFlow.scrolledContinuous);
    final explicit = FlRendition.resolve(
        metadata: metadata,
        properties: 'rendition:flow-paginated rendition:flow-paginated',
        viewport: 'bad');
    expect(explicit.flow, FlEpubFlow.paginated);
    expect(explicit.viewport, isNull);
    expect(
        FlRendition.resolve(
                metadata: fixed,
                properties:
                    'rendition:layout-reflowable rendition:flow-scrolled-doc')
            .flow,
        FlEpubFlow.scrolledDoc);
    expect(
        () => FlRendition.resolve(
            properties: 'rendition:flow-scrolled-doc rendition:flow-paginated'),
        throwsFormatException);
    expect(() => FlRendition.resolve(fallback: FlEpubFlow.fixed),
        throwsArgumentError);
    expect(() => FlRendition.resolve(writingMode: 'rtl'), throwsArgumentError);
  });

  test('固定页忽略全部流向指令，按第一次声明取视口数字前缀，不能由书改设备倍率', () {
    final page = FlRendition.resolve(
        metadata: fixed,
        properties: 'rendition:flow-paginated rendition:flow-scrolled-doc',
        writingMode: 'vertical-lr',
        viewport:
            'minimum-scale=4, WIDTH = 800px, width=42; height=600 height=0');
    expect(page.flow, FlEpubFlow.fixed);
    expect(page.viewport, wide);
    final settings = page.settings(const FlSettings(dpr: 2));
    expect(settings.dpr, 2);
    expect(settings.mode, 'vertical-lr');
    expect(settings.size, wide);
    for (final v in [
      null,
      'width=1',
      'height=1',
      'width=-2 height=4',
      'width=NaN,height=5',
      'width=0,width=300,height=200',
      'width=device-width, height=1',
      'width=,height=1'
    ]) {
      expect(() => FlRendition.resolve(metadata: fixed, viewport: v),
          throwsFormatException,
          reason: v);
    }
  });

  test('对开、方向、居中和指定页侧各按当前书脊覆盖', () {
    const metadata = {
      'rendition:orientation': 'portrait',
      'rendition:spread': 'both'
    };
    final rule = FlRendition.resolve(
        metadata: metadata,
        properties:
            'rendition:spread-landscape rendition:orientation-landscape page-spread-right');
    expect(rule.paired(wide), isTrue);
    expect(rule.paired(tall, fallback: true), isFalse);
    expect(rule.orientation, FlEpubOrientation.landscape);
    expect(rule.side, FlEpubSide.right);
    expect(
        FlRendition.resolve(properties: 'rendition:spread-portrait')
            .paired(wide),
        isTrue);
    expect(
        FlRendition.resolve(properties: 'rendition:spread-portrait')
            .paired(tall),
        isTrue);
    for (final opt in [
      'rendition:spread-none',
      'rendition:align-x-center',
      'rendition:page-spread-center'
    ]) {
      expect(
          FlRendition.resolve(metadata: metadata, properties: opt)
              .paired(wide, fallback: true),
          isFalse);
    }
    expect(
        () => FlRendition.resolve(
            properties: 'rendition:page-spread-left page-spread-right'),
        throwsFormatException);
  });

  test('关闭与加载并发时不再连接，也不提交候选页或启动队列里的下一次打开', () async {
    final entered = Completer<void>(), release = Completer<void>();
    var calls = 0;
    final reader = FlRenditionReader(
        spine: FlSpine([const FlSpineItem('a', 'EPUB/a.xhtml')]),
        source: (
          connect: (_) async => fail('关闭后不应该再连接'),
          load: (_, __) async {
            calls++;
            entered.complete();
            await release.future;
            return (html: '<p>A</p>', units: 1, entry: null);
          }
        ),
        settings: const FlSettings(),
        renditions: [
          FlRendition.resolve(metadata: fixed, viewport: 'width=200,height=300')
        ]);
    final a = expectLater(reader.open(), throwsStateError);
    await entered.future;
    final b = expectLater(reader.open(), throwsStateError);
    final close = reader.close();
    expect(reader.close(), same(close));
    release.complete();
    await Future.wait([a, b, close]);
    expect(reader.current, isNull);
    expect(calls, 1);
    expect(() => reader.open(), throwsStateError);
  });
}
