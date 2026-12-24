import 'dart:convert';
import 'dart:io';
import 'dart:ui' as ui;

import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:fushi_layout/fushi_layout.dart';
import 'package:fushi_layout/session.dart';
import 'package:fushi_layout/realtime.dart';

Future<(FlRaster, FlOverlay)> fixture(String name) async {
  final String base = 'example/assets/$name';
  final Map<String, dynamic> data =
      jsonDecode(File('$base.json').readAsStringSync());
  final FlVersion version =
      (document: data['document'] as int, revision: data['revision'] as int);
  final ui.Codec codec =
      await ui.instantiateImageCodec(File('$base.png').readAsBytesSync());
  final ui.Image image = (await codec.getNextFrame()).image;
  codec.dispose();
  return (
    FlRaster.fromFrame(version, image, data),
    FlOverlay.fromCommands(version, data['overlay'])
  );
}

Widget host(Widget child) => Directionality(
    textDirection: TextDirection.ltr,
    child: Align(
        alignment: Alignment.topLeft,
        child: SizedBox(
            width: 360,
            height: 640,
            child: RepaintBoundary(
                key: const ValueKey<String>('page'), child: child))));

void main() {
  test('加载诊断拒绝缺项、任意文本、非法计数与不一致的脚本状态', () {
    const valid = <String, dynamic>{
      'unknown_properties': 1,
      'unsupported_values': 2,
      'unknown_at_rules': 3,
      'rejected_selectors': 4,
      'resource_errors': 5,
      'permission_denied': 6,
      'script_errors': null,
      'static_fallback': false,
    };
    expect(FlDiagnostics.fromJson(valid, scripts: false).permissionDenied, 6);
    for (final bad in [
      {...valid}..remove('script_errors'),
      {...valid, 'url': 'private'},
      {...valid, 'unknown_properties': -1},
      {...valid, 'resource_errors': 1.5},
      {...valid, 'permission_denied': '1'},
      {...valid, 'script_errors': 0},
      {...valid, 'static_fallback': true},
    ]) {
      expect(() => FlDiagnostics.fromJson(bad, scripts: false),
          throwsFormatException);
    }
    for (final errors in [null, 0]) {
      expect(
          () => FlDiagnostics.fromJson({
                ...valid,
                'script_errors': errors,
                'static_fallback': true,
              }, scripts: true),
          throwsFormatException);
    }
  });

  test('控制台计数只在请求后返回，缺失、伪造和未知项仍被拒绝', () {
    const running = <String, dynamic>{
      'unknown_properties': 0,
      'unsupported_values': 0,
      'unknown_at_rules': 0,
      'rejected_selectors': 0,
      'resource_errors': 0,
      'permission_denied': 0,
      'script_errors': 0,
      'static_fallback': false,
    };
    const active = {...running, 'console_errors': 2};
    final fallback = {...running, 'static_fallback': true, 'script_errors': 1};
    expect(
        FlDiagnostics.fromJson(running, scripts: true).consoleErrors, isNull);
    expect(
        FlDiagnostics.fromJson(active, scripts: true, reportConsole: true)
            .consoleErrors,
        2);
    expect(
        FlDiagnostics.fromJson(fallback, scripts: true, reportConsole: true)
            .consoleErrors,
        isNull);
    expect(() => FlDiagnostics.fromJson(active, scripts: true),
        throwsFormatException);
    expect(
        () => FlDiagnostics.fromJson({...running, 'script_errors': null},
            scripts: false, reportConsole: true),
        throwsFormatException);
    for (final bad in [
      running,
      {...running, 'message': 'secret'},
      {...active, 'other': 0},
      {...fallback, 'console_errors': 0},
      for (final n in <Object?>[null, -1, '0', 1.5, false])
        {...active, 'console_errors': n},
    ]) {
      expect(
          () => FlDiagnostics.fromJson(bad, scripts: true, reportConsole: true),
          throwsFormatException);
    }
  });

  test('FlSettings 排版增强参数默认省略，开启后按协议 1 字段序列化', () {
    const FlSettings defaults = FlSettings();
    final Map<String, dynamic> defaultJson = defaults.toJson();
    expect(defaultJson, <String, dynamic>{
      'width': 360.0,
      'height': 640.0,
      'dpr': 1.0,
      'font_size': 16.0,
      'writing_mode': 'horizontal-tb',
      'theme': 'light',
    });
    expect(defaultJson.containsKey('default_lang'), isFalse);
    expect(defaultJson.containsKey('kihon_hanmen'), isFalse);
    expect(defaultJson.containsKey('hanging_punctuation'), isFalse);
    const FlSettings off = FlSettings(hangingPunctuation: false);
    expect(off.hangingPunctuation, isFalse);
    expect(off.copyWith(hangingPunctuation: null).hangingPunctuation, isNull);
    expect(off.toJson()['hanging_punctuation'], isFalse);
    expect(off, isNot(const FlSettings()));
    expect(off.copyWith(hangingPunctuation: null), const FlSettings());
    expect(off.copyWith(dpr: 2).toJson()['hanging_punctuation'], isFalse);
    expect(defaultJson.containsKey('harmonize_fonts'), isFalse);
    expect(defaultJson.containsKey('punctuation_style'), isFalse);

    const FlSettings enhanced = FlSettings(
      size: Size(210, 640),
      dpr: 2,
      fontSize: 20,
      mode: 'vertical-rl',
      theme: 'sepia',
      pointers: <FlPointer>[FlPointer.coarse],
      defaultLang: 'zh-Hans',
      kihonHanmen: true,
      hangingPunctuation: true,
      harmonizeFonts: true,
      punctuationStyle: 'kaiming',
    );
    expect(enhanced.toJson(), <String, dynamic>{
      'width': 210.0,
      'height': 640.0,
      'dpr': 2.0,
      'font_size': 20.0,
      'writing_mode': 'vertical-rl',
      'theme': 'sepia',
      'pointers': <String>['coarse'],
      'default_lang': 'zh-Hans',
      'kihon_hanmen': true,
      'hanging_punctuation': true,
      'harmonize_fonts': true,
      'punctuation_style': 'kaiming',
    });

    const FlSettings partial = FlSettings(
      kihonHanmen: true,
      punctuationStyle: 'fullwidth',
    );
    final Map<String, dynamic> partialJson = partial.toJson();
    expect(partialJson['kihon_hanmen'], isTrue);
    expect(partialJson['punctuation_style'], 'fullwidth');
    expect(partialJson.containsKey('default_lang'), isFalse);
    expect(partialJson.containsKey('hanging_punctuation'), isFalse);
    expect(partialJson.containsKey('harmonize_fonts'), isFalse);
  });

  test('FlSettings 支持值相等、hashCode 与可空字段清空语义的 copyWith', () {
    final FlSettings a = FlSettings(
      size: const Size(210, 640),
      dpr: 2,
      fontSize: 20,
      mode: 'vertical-rl',
      theme: 'sepia',
      pointers: <FlPointer>[FlPointer.coarse, FlPointer.fineHover],
      defaultLang: 'zh-Hans',
      kihonHanmen: true,
      hangingPunctuation: true,
      harmonizeFonts: true,
      punctuationStyle: 'kaiming',
    );
    final FlSettings b = FlSettings(
      size: const Size(210, 640),
      dpr: 2,
      fontSize: 20,
      mode: 'vertical-rl',
      theme: 'sepia',
      pointers: <FlPointer>[FlPointer.coarse, FlPointer.fineHover],
      defaultLang: 'zh-Hans',
      kihonHanmen: true,
      hangingPunctuation: true,
      harmonizeFonts: true,
      punctuationStyle: 'kaiming',
    );
    expect(identical(a, b), isFalse);
    expect(a, equals(b));
    expect(a.hashCode, equals(b.hashCode));

    // 任意字段（含 pointers 顺序或长度）发生变化时均不再相等。
    final List<FlSettings> differing = <FlSettings>[
      a.copyWith(size: const Size(240, 640)),
      a.copyWith(dpr: 1.5),
      a.copyWith(fontSize: 18),
      a.copyWith(mode: 'horizontal-tb'),
      a.copyWith(theme: 'dark'),
      a.copyWith(pointers: <FlPointer>[FlPointer.fineHover, FlPointer.coarse]),
      a.copyWith(pointers: <FlPointer>[FlPointer.coarse]),
      a.copyWith(defaultLang: 'ja'),
      a.copyWith(kihonHanmen: false),
      a.copyWith(hangingPunctuation: false),
      a.copyWith(harmonizeFonts: false),
      a.copyWith(punctuationStyle: 'fullwidth'),
    ];
    for (final FlSettings other in differing) {
      expect(a, isNot(equals(other)));
    }

    // 省略参数时 copyWith 完整保留原值与可空字段。
    final FlSettings same = a.copyWith();
    expect(same, equals(a));
    expect(same.hashCode, equals(a.hashCode));

    final FlSettings toggled = a.copyWith(kihonHanmen: false);
    expect(toggled.kihonHanmen, isFalse);
    expect(toggled.defaultLang, 'zh-Hans');
    expect(toggled.punctuationStyle, 'kaiming');
    expect(toggled.hangingPunctuation, isTrue);
    expect(toggled.harmonizeFonts, isTrue);

    // 显式传入 null 时应精确清空可空字段而不影响另一可空字段。
    final FlSettings clearedLang = a.copyWith(defaultLang: null);
    expect(clearedLang.defaultLang, isNull);
    expect(clearedLang.punctuationStyle, 'kaiming');
    expect(clearedLang.toJson().containsKey('default_lang'), isFalse);
    expect(clearedLang.toJson()['punctuation_style'], 'kaiming');

    final FlSettings clearedPunct = a.copyWith(punctuationStyle: null);
    expect(clearedPunct.punctuationStyle, isNull);
    expect(clearedPunct.defaultLang, 'zh-Hans');
    expect(clearedPunct.toJson().containsKey('punctuation_style'), isFalse);
    expect(clearedPunct.toJson()['default_lang'], 'zh-Hans');

    // 全部 11 个字段均可通过 copyWith 更新。
    final FlSettings replaced = a.copyWith(
      size: const Size(320, 480),
      dpr: 1,
      fontSize: 14,
      mode: 'vertical-lr',
      theme: 'dark',
      pointers: const <FlPointer>[FlPointer.fine],
      defaultLang: 'ja',
      kihonHanmen: false,
      hangingPunctuation: false,
      harmonizeFonts: false,
      punctuationStyle: 'normal',
    );
    const FlSettings expected = FlSettings(
      size: Size(320, 480),
      dpr: 1,
      fontSize: 14,
      mode: 'vertical-lr',
      theme: 'dark',
      pointers: <FlPointer>[FlPointer.fine],
      defaultLang: 'ja',
      kihonHanmen: false,
      hangingPunctuation: false,
      harmonizeFonts: false,
      punctuationStyle: 'normal',
    );
    expect(replaced, equals(expected));
    expect(replaced.hashCode, equals(expected.hashCode));
  });
  for (final String name in ['horizontal', 'vertical']) {
    testWidgets('$name 的高亮与原帧', (WidgetTester tester) async {
      await tester.binding.setSurfaceSize(const Size(400, 700));
      addTearDown(() => tester.binding.setSurfaceSize(null));
      final (FlRaster page, FlOverlay overlay) =
          (await tester.runAsync(() => fixture(name)))!;
      addTearDown(page.image.dispose);
      final Finder finder = find.byKey(const ValueKey<String>('page'));
      await tester.pumpWidget(host(FlView(raster: page, overlay: overlay)));
      await expectLater(finder, matchesGoldenFile('goldens/$name.png'));
      await tester.pumpWidget(host(FlView(raster: page)));
      await expectLater(finder, matchesReferenceImage(page.image));
    });
  }

  testWidgets('缩放和平移后传回 CSS 坐标，换页中断旧手势', (WidgetTester tester) async {
    final (FlRaster page, FlOverlay overlay) =
        (await tester.runAsync(() => fixture('horizontal')))!;
    final (FlRaster next, _) =
        (await tester.runAsync(() => fixture('vertical')))!;
    addTearDown(page.image.dispose);
    addTearDown(next.image.dispose);
    final TransformationController controller = TransformationController();
    addTearDown(controller.dispose);
    final List<(FlVersion, Offset)> events = [];
    void emit(FlVersion v, Offset point) => events.add((v, point));
    Widget view(FlRaster raster) => host(FlView(
        raster: raster,
        controller: controller,
        onTap: emit,
        onLongPress: emit));
    await tester.pumpWidget(view(page));
    controller.value = Matrix4.diagonal3Values(2, 2, 1)
      ..setTranslationRaw(-40, -60, 0);
    await tester.pump();
    await tester.tapAt(const Offset(60, 80));
    await tester.longPressAt(const Offset(80, 120));
    expect(events, [
      (page.version, const Offset(50, 70)),
      (page.version, const Offset(60, 90))
    ]);
    final TestGesture pending = await tester.startGesture(const Offset(40, 80));
    await tester.pumpWidget(view(next));
    await pending.up();
    expect(events.length, 2);
    await tester.pumpWidget(host(FlView(raster: next, overlay: overlay)));
    expect(tester.takeException(), isA<StateError>());
  });

  test('连续流兼容旧光标，拒绝不属于所报音节的端点', () async {
    const version = (document: 1, revision: 0);
    const start = {'path': '1/0', 'node_index': 0, 'offset': 2};
    const end = {'path': '1/0/0', 'node_index': 0, 'offset': 1};
    final reply = <String, dynamic>{
      'protocol': 1,
      'document': 1,
      'revision': 0,
      'matches': 0,
      'overlay': [],
      'caret': start,
    };
    final session = FlSession(_RecordingTransport((_) => reply));
    addTearDown(session.close);
    Future<FlMark> hit() => session.hit(version, ui.Offset.zero);
    final legacy = await hit();
    expect(legacy.offset, 2);
    expect(legacy.position, isNull);
    expect(legacy.caret, (path: '1/0', nodeIndex: 0, offset: 2));
    reply['position'] = start;
    reply['caret'] = end;
    await expectLater(hit(), throwsFormatException);
    reply['cluster_end'] = end;
    expect((await hit()).caret, (path: '1/0/0', nodeIndex: 0, offset: 1));
    for (final bad in [
      null,
      {...end, 'offset': 2},
      {...start, 'node_index': 1}
    ]) {
      reply['caret'] = bad;
      await expectLater(hit(), throwsFormatException);
    }
    reply['caret'] = start;
    for (final bad in [
      null,
      start,
      {...end, 'offset': 0},
      {...end, 'offset': -1},
      {...end, 'node_index': 0x100000000},
      {...end, 'offset': 0x100000000}
    ]) {
      reply['cluster_end'] = bad;
      await expectLater(hit(), throwsFormatException);
    }
    reply.remove('position');
    reply['cluster_end'] = end;
    await expectLater(hit(), throwsFormatException);
  });

  test('协议与图层校验', () async {
    final (FlRaster page, _) = await fixture('vertical');
    addTearDown(page.image.dispose);
    expect(
        () => FlRaster.fromFrame(page.version, page.image, {
              'schema': 'fl-display/3',
              'dpr': 1,
              'viewport': [360, 640]
            }),
        throwsFormatException);
    expect(
        () => FlRaster.fromFrame(page.version, page.image, {
              'schema': 'fl-display/2',
              'dpr': 2,
              'viewport': [360, 640]
            }),
        throwsFormatException);
    expect(
        () => FlOverlay.fromCommands(page.version, [
              {'op': 'push', 'opacity': 1}
            ]),
        throwsFormatException);
    expect(
        () => FlOverlay.fromCommands(page.version, [
              {'op': 'pop'}
            ]),
        throwsFormatException);
  });

  testWidgets('正文按段落朗读，不重复基文和注音', (WidgetTester tester) async {
    final SemanticsHandle handle = tester.ensureSemantics();
    try {
      await tester.binding.setSurfaceSize(const Size(400, 700));
      addTearDown(() => tester.binding.setSurfaceSize(null));
      final (FlRaster page, FlOverlay overlay) =
          (await tester.runAsync(() => fixture('vertical')))!;
      addTearDown(page.image.dispose);
      await tester.pumpWidget(host(FlView(raster: page, overlay: overlay)));
      expect(page.semantics.length, 3);
      for (final FlReadingNode node in page.semantics) {
        expect(find.bySemanticsLabel(node.label), findsOneWidget);
      }
      expect(find.bySemanticsLabel(RegExp('かんじ')), findsNothing);
      expect(page.semantics[1].label, contains('漢字'));
    } finally {
      handle.dispose();
    }
  });

  test('加载时只转发显式指定的主文档位置和脚本预载', () async {
    final Map<String, dynamic> meta =
        jsonDecode(File('example/assets/horizontal.json').readAsStringSync());
    final String pngBase64 =
        base64Encode(File('example/assets/horizontal.png').readAsBytesSync());
    final List<Map<String, dynamic>> sent = <Map<String, dynamic>>[];
    final _RecordingTransport transport = _RecordingTransport((message) {
      final Map<String, dynamic> request =
          Map<String, dynamic>.from(message['request'] as Map<String, dynamic>);
      sent.add(request);
      final Map<String, dynamic> reply = <String, dynamic>{
        'protocol': 1,
        ...meta,
        'revision': 0,
        'png': pngBase64,
      };
      if (request['op'] == 'load_realtime') {
        reply['timeline'] = {'elapsed_ms': 0, 'next_ms': null};
      }
      if (request['op'] == 'load_resilient') {
        reply['diagnostics'] = <String, dynamic>{
          'unknown_properties': 0,
          'unsupported_values': 0,
          'unknown_at_rules': 0,
          'rejected_selectors': 0,
          'resource_errors': 0,
          'permission_denied': 0,
          'script_errors': request['scripts'] == true ? 0 : null,
          'static_fallback': false,
        };
      }
      return reply;
    });
    final FlSession session = FlSession(transport);
    addTearDown(session.close);
    const FlSettings view = FlSettings();

    final FlRaster r1 = await session.load('<p>a</p>', view);
    addTearDown(r1.image.dispose);
    final FlRaster r2 =
        await session.load('<p>b</p>', view, entry: 'Text/ch1.xhtml');
    addTearDown(r2.image.dispose);
    final res1 = await session.loadResilient('<p>c</p>', view);
    addTearDown(res1.page.image.dispose);
    final res2 = await session.loadResilient('<p>d</p>', view,
        scripts: true, entry: 'OEBPS/ch2.xhtml');
    addTearDown(res2.page.image.dispose);

    final FlRaster r3 = await session.loadRealtime('<p>e</p>', view);
    addTearDown(r3.image.dispose);
    final FlRaster r4 = await session.loadRealtime('<p>f</p>', view,
        frameDocument: 'Pages/home.html', scriptPreloads: ['main.js']);
    addTearDown(r4.image.dispose);

    expect(sent.length, 6);
    expect(sent[4]['op'], 'load_realtime');
    expect(sent[4].containsKey('frame_document'), isFalse);
    expect(sent[5]['frame_document'], 'Pages/home.html');
    expect(sent[5]['script_preloads'], ['main.js']);
    expect(sent[0]['op'], 'load');
    expect(sent[0].containsKey('entry'), isFalse);
    expect(sent[1]['op'], 'load');
    expect(sent[1]['entry'], 'Text/ch1.xhtml');
    expect(sent[2]['op'], 'load_resilient');
    expect(sent[2].containsKey('entry'), isFalse);
    expect(sent[3]['op'], 'load_resilient');
    expect(sent[3]['entry'], 'OEBPS/ch2.xhtml');
    expect(res2.diagnostics.scriptErrors, 0);
    expect(sent[2].containsKey('report_console'), isFalse);
    expect(sent[3].containsKey('report_console'), isFalse);

    final FlPlayback playback =
        FlPlayback(FlSession(transport), const TestVSync());
    addTearDown(playback.dispose);
    await playback.load('<iframe></iframe>', view,
        frameDocument: 'demo/live.html', scriptPreloads: ['move.js']);
    expect(playback.failed, isFalse);
    expect(playback.finished, isTrue);
    expect(playback.playing, isFalse);
    expect(sent.last['frame_document'], 'demo/live.html');
    expect(sent.last['script_preloads'], ['move.js']);
  });
}

final class _RecordingTransport implements FlTransport {
  _RecordingTransport(this._handler);
  final Map<String, dynamic> Function(Map<String, dynamic>) _handler;

  @override
  Future<Map<String, dynamic>> send(Map<String, dynamic> message) async =>
      _handler(message);

  @override
  Future<void> close() async {}
}
