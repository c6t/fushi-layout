import 'dart:convert';
import 'dart:io';
import 'dart:ui' as ui;
import 'package:flutter/foundation.dart';
import 'package:fushi_layout/device_fonts.dart';
import 'package:fushi_layout/fushi_layout.dart';
import 'package:fl_view_example/preview_transport.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:fushi_layout/session.dart';

import 'mdx_comparison.dart';

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  test('旧版八字段加载诊断、显式控制台计数与静态回退互不混淆', () async {
    final root = Directory.current.parent.parent.parent.path;
    final suffix = Platform.isWindows ? ".exe" : "";
    final session = FlSession(await PreviewTransport.start(
        executable: Platform.environment['FL_TEST_EXE'] ??
            '$root/target/release/examples/fl_view_host$suffix',
        interactive: true,
        read: (kind, key, limit) async => null));
    addTearDown(session.close);
    const view = FlSettings();
    const error =
        "<!doctype html><script>console.error('private');console.assert(false)</script>";
    await expectLater(session.loadResilient(error, view, reportConsole: true),
        throwsArgumentError);
    for (final (html, requested, errors, fallback) in [
      (error, false, null, false),
      (error, true, 2, false),
      ("<!doctype html><script>console.warn('warn')</script>", true, 0, false),
      (
        "<!doctype html><script>console.error('private');throw Error()</script>",
        true,
        null,
        true
      ),
      (error, false, null, false),
    ]) {
      final result = await session.loadResilient(html, view,
          scripts: true, reportConsole: requested);
      addTearDown(result.page.image.dispose);
      expect(result.diagnostics.consoleErrors, errors);
      expect(result.diagnostics.staticFallback, fallback);
      expect(result.diagnostics.scriptErrors,
          fallback ? greaterThan(0) : equals(0));
    }
  });
  final frames = Platform.environment['FL_TEST_FRAME_REFERENCE'];
  test('Chrome 子框架正文、消息顺序、移除和再交互', () async {
    final root = Directory.current.parent.parent.parent.path;
    final corpus = '$root/conformance/corpus/dict/mdx';
    final dir =
        Platform.environment['FL_TEST_FONTS'] ?? '$root/conformance/fonts';
    const fontKey = 'files/NotoSerif.ttf';
    const frameFiles = [
      'iframe-content-child.html',
      'iframe-content-script-child.html',
      'iframe-content-self.html'
    ];
    Future<String> source(String file) async =>
        (await File('$corpus/$file').readAsString())
            .replaceAll('../../../fonts/', '');
    final assets = {
      ('font', fontKey): await File('$dir/$fontKey').readAsBytes(),
      ('stylesheet', 'fonts.css'): utf8.encode(
          (await File('$dir/fonts.css').readAsLines())
              .where((line) =>
                  !line.startsWith('@font-face') || line.contains(fontKey))
              .join('\n')),
      for (final child in frameFiles)
        ('frame', child): utf8.encode(await source(child))
    };
    Future<FlSession> openSession() async =>
        FlSession(await PreviewTransport.start(
            executable: Platform.environment['FL_TEST_EXE'] ??
                '$root/target/release/examples/fl_view_host${Platform.isWindows ? ".exe" : ""}',
            // 孙文档仅有默认字体，不继承父页注册的 @font-face。单独授权锁定的宿主后备。
            deviceFonts: [FlDeviceFont(File('$dir/$fontKey'))],
            interactive: true,
            read: (kind, key, limit) async {
              final bytes = assets[(kind, key)];
              return bytes != null && bytes.length <= limit ? bytes : null;
            }));
    final session = await openSession();
    addTearDown(session.close);
    const view = FlSettings(size: ui.Size(360, 640), dpr: 2);
    // 以同一文件的独立章节排版测量各词首字。用 Chrome 给出的内容盒裁切，
    // 断行可随排版策略变化，逐字核验的依据不依赖子框架的朗读节点。
    Future<List<String>> selfLabels(
        List<dynamic> children, List<String> expected) async {
      expect(
          expected, ['loop', 'A road that bends back to the gate it left by.']);
      final measurement = await openSession();
      addTearDown(measurement.close);
      final html = await source('iframe-content-self.html');
      final labels = <String>[];
      final boxes = children.where((e) => e['tag'] == 'iframe').toList();
      expect(boxes, hasLength(2));
      final words = RegExp('[a-zA-Z]+').allMatches(expected.last).toList();
      for (final box in boxes) {
        final rect = box['rect'];
        // 自引用用例的两侧边框各占 2 CSS px。
        final size = ui.Size((rect['width'] as num).toDouble() - 4,
            (rect['height'] as num).toDouble() - 4);
        final probe = await measurement.loadChapter(
            html, view.copyWith(size: size),
            chapter: 'self', units: 1 + words.length);
        try {
          final points = await measurement.chapterPoints(
              probe.version, List.generate(words.length + 1, (i) => i));
          final viewport = ui.Offset.zero & size;
          expect(viewport.overlaps(points.first.rect), isTrue);
          int end = expected.last.length;
          for (int i = 0; i < words.length; i++) {
            final point = points[i + 1];
            expect(point.offset, words[i].start);
            if (!viewport.overlaps(point.rect)) {
              if (end == expected.last.length) end = words[i].start;
            } else {
              expect(words[i].start, lessThan(end));
            }
          }
          expect(end, greaterThan(0));
          expect(end < expected.last.length, box == boxes.last);
          labels.addAll([expected.first, expected.last.substring(0, end)]);
        } finally {
          probe.image.dispose();
        }
      }
      return labels;
    }

    for (final name in [
      'iframe-post-message',
      'iframe-post-message-removed',
      'iframe-frames-access',
      'iframe-sandbox-tokens',
      'iframe-content-self',
      'iframe-content-script',
      'iframe-event-handler-attributes'
    ]) {
      Future<List<ui.Offset>> compare(FlRaster frame, String step) async {
        final path =
            '$frames/dict/mdx/$name/w360-h640-dpr2-f16-lhnormal-hor-light-s1$step';
        final tree = jsonDecode(await File('$path.json').readAsString())
            as Map<String, dynamic>;
        final body = (tree['root']['children'] as List).last;
        final children = body['children'] as List;
        final expected = <String>[
          for (final p in children)
            if (p['tag'] == 'p')
              [
                for (final text in p['texts'])
                  for (final cluster in text['clusters']) cluster['text']
              ].join()
        ];
        // Chrome 的 fl-tree 只导出顶层文档。保留对全部主体段落的逐项比较，
        // 再核对同源子窗口的脚本终态、朗读顺序与各级路径。不可访问的窗口没有条目。
        final childLabels = switch (name) {
          'iframe-frames-access' => ['quill, set by the entry', 'ember'],
          'iframe-sandbox-tokens' => [
              'shared, edited by the entry',
              'quiet page',
              'grand quiet',
              'ran 31'
            ],
          'iframe-post-message' => [
              '1:3,1,4:2001:sepia:true${step.isEmpty ? '' : ' 2:3,1,4:2001:sepia:true'}'
            ],
          'iframe-content-script' => [
              'random 651 perf 0 / 30',
              'child 0 at 0',
              '40 / 0 then 10'
            ],
          'iframe-event-handler-attributes' => ['inner load'],
          'iframe-content-self' => await selfLabels(children, expected),
          'iframe-post-message-removed' => <String>[],
          _ => fail('未登记的子文档 $name'),
        };
        expect(
            frame.semantics.map((s) => s.label), [...expected, ...childLabels],
            reason: '$name$step');
        expect(
            frame.semantics
                .map((s) => '/::document/'.allMatches(s.path).length),
            [
              for (final _ in expected) 0,
              for (final text in childLabels) text == 'grand quiet' ? 2 : 1
            ],
            reason: '$name$step');
        final buttons = <ui.Offset>[];
        void collect(Map<String, dynamic> element) {
          if (element['tag'] == 'button') {
            final rect = element['rect'];
            buttons.add(ui.Offset((rect['x'] as num).toDouble() + 3,
                (rect['y'] as num).toDouble() + 3));
          }
          for (final child in element['children'] ?? const []) {
            collect(child as Map<String, dynamic>);
          }
        }

        collect(body as Map<String, dynamic>);
        return buttons;
      }

      final page = await session.loadInteractive(
          await source('$name.html'), view,
          frameDocument: '$name.html');
      addTearDown(page.image.dispose);
      var buttons = await compare(page, '');
      final clicks = switch (name) {
        'iframe-post-message' || 'iframe-content-script' => const [0],
        'iframe-event-handler-attributes' => const [0, 1, 0],
        _ => const <int>[],
      };
      var version = page.version;
      for (var step = 0; step < clicks.length; step++) {
        final next = await session.activate(version, buttons[clicks[step]]);
        addTearDown(next.page.image.dispose);
        expect(next.action, isNull);
        buttons = await compare(next.page, '-step${step + 1}');
        version = next.page.version;
      }
    }
  }, skip: frames == null ? '设置 FL_TEST_FRAME_REFERENCE 后复核子框架' : false);
  final reference = Platform.environment['FL_TEST_CLOCK_REFERENCE'];
  test('Chrome 脚本顺序、定时器上限和点击后三帧逐像素一致', () async {
    final root = Directory.current.parent.parent.parent.path;
    final corpus = '$root/conformance/corpus/dict/mdx';
    const jquery = 'vendor/jquery-3.7.1.min.js';
    final library = await File('$corpus/$jquery').readAsBytes();
    final session = FlSession(await PreviewTransport.start(
      executable: Platform.environment['FL_TEST_EXE'] ??
          '$root/target/release/examples/fl_view_host${Platform.isWindows ? ".exe" : ""}',
      interactive: true,
      read: (kind, key, limit) async =>
          kind == 'script' && key == jquery && library.length <= limit
              ? library
              : null,
    ));
    addTearDown(session.close);
    const view = FlSettings(size: ui.Size(360, 640), dpr: 2);
    for (final name in ['script-clock-order', 'script-clock-cap']) {
      final html = await File('$corpus/$name.html').readAsString();
      final page = await session
          .loadInteractive(html, view, scriptPreloads: const [jquery]);
      addTearDown(page.image.dispose);
      Future<void> check(FlRaster frame, String step) async {
        final file = File(
            '$reference/dict/mdx/$name/w360-h640-dpr2-f16-lhnormal-hor-light-s1$step.png');
        final codec = await ui.instantiateImageCodec(await file.readAsBytes());
        addTearDown(codec.dispose);
        final expected = (await codec.getNextFrame()).image;
        addTearDown(expected.dispose);
        expect(frame.image.width, expected.width);
        expect(frame.image.height, expected.height);
        final rgba = await frame.image.toByteData();
        final baseline = await expected.toByteData();
        expect(
            listEquals(
                rgba!.buffer.asUint8List(), baseline!.buffer.asUint8List()),
            isTrue,
            reason: '$name$step');
      }

      await check(page, '');
      if (name == 'script-clock-cap') {
        final clicked =
            await session.activate(page.version, const ui.Offset(10, 271));
        addTearDown(clicked.page.image.dispose);
        await check(clicked.page, '-step1');
      }
    }
  },
      skip: reference == null
          ? '设置 FL_TEST_CLOCK_REFERENCE 后复核 Chrome 像素'
          : false);
  test('候选脚本与初始脚本共享 4 MiB 上限且超额不替换旧帧', () async {
    final root = Directory.current.parent.parent.parent.path;
    final requests = <String>[];
    final host = await PreviewTransport.start(
        executable: Platform.environment['FL_TEST_EXE'] ??
            '$root/target/release/examples/fl_view_host${Platform.isWindows ? ".exe" : ""}',
        interactive: true,
        read: (kind, key, limit) async {
          requests.add(key);
          return switch (key) {
            'large.js' => Uint8List(4 * 1024 * 1024 - 1),
            'one.js' => Uint8List.fromList([32]),
            'two.js' => Uint8List(2),
            _ => null,
          };
        });
    addTearDown(host.close);
    Future<Map<String, dynamic>> load(String extra) => host.send({
          'protocol': 1,
          'request': {
            'op': 'load_interactive',
            'html':
                '<!doctype html><body style="background:green"><script src="one.js"></script>',
            'script_preloads': ['large.js', extra],
            'view': const FlSettings(size: ui.Size(100, 100)).toJson()
          }
        });
    final exact = await load('one.js');
    expect(exact['png'], isNotNull);
    expect(requests, ['one.js', 'large.js']);
    final overflow = await load('two.js');
    expect(overflow['error'], 'invalid_request');
    final current = await host.send({
      'protocol': 1,
      'request': {
        'op': 'frame',
        'version': {'document': exact['document'], 'revision': 0}
      }
    });
    expect(current['png'] == exact['png'], isTrue);
  });

  test('原创 MDX 容错首帧与严格交互或静态原文一致', () async {
    final root = Directory.current.parent.parent.parent.path;
    final corpus = Directory('$root/conformance/corpus/dict/mdx');
    final fonts =
        Platform.environment['FL_TEST_FONTS'] ?? '$root/conformance/fonts';
    final files = <(String, String), Uint8List>{};
    for (final name in [
      'NotoSerif.ttf',
      'NotoSansSC.ttf',
      'NotoSansJP.ttf',
      'NotoSansHebrew.ttf'
    ]) {
      files[('font', 'files/$name')] =
          await File('$fonts/files/$name').readAsBytes();
    }
    final lines = await File('$fonts/fonts.css').readAsLines();
    files[('stylesheet', 'fonts.css')] = utf8.encode(lines
        .where((line) =>
            !line.startsWith('@font-face') ||
            files.keys.any((k) => line.contains(k.$2)))
        .join('\n'));
    const jquery = 'vendor/jquery-3.7.1.min.js';
    final fontReads = <String>[];
    files[('script', jquery)] =
        await File('${corpus.path}/$jquery').readAsBytes();
    final host = await PreviewTransport.start(
        executable: Platform.environment['FL_TEST_EXE'] ??
            '$root/target/release/examples/fl_view_host${Platform.isWindows ? ".exe" : ""}',
        interactive: true,
        read: (kind, key, limit) async {
          if (kind == 'font') fontReads.add(key);
          final bytes = files[(kind, key)];
          return bytes != null && bytes.length <= limit ? bytes : null;
        });
    addTearDown(host.close);
    // 仅登记语料内直接引用的文档。包根对应原语料的 fonts 目录。
    for (final child in [
      'iframe-content-child.html',
      'iframe-content-script-child.html',
      'iframe-content-self.html',
      'iframe-default-size.html'
    ]) {
      files[('frame', child)] = utf8.encode(
          (await File('${corpus.path}/$child').readAsString())
              .replaceAll('../../../fonts/', ''));
    }
    final pages = corpus
        .listSync(followLinks: false)
        .whereType<File>()
        .where((f) => f.path.endsWith('.html'))
        .toList()
      ..sort((a, b) => a.path.compareTo(b.path));
    expect(pages.length, greaterThanOrEqualTo(59));
    final referenceDir = Platform.environment['FL_TEST_MDX_REFERENCE'];
    MdxComparison? comparison;
    if (referenceDir != null) {
      final temp = await Directory.systemTemp.createTemp('fl-mdx-');
      addTearDown(() => temp.delete(recursive: true));
      comparison = MdxComparison(
          referenceDir,
          '$root/target/release/fl-engine${Platform.isWindows ? ".exe" : ""}',
          temp);
    }
    var readable = 0;
    for (final file in pages) {
      final name = file.uri.pathSegments.last;
      final html =
          (await file.readAsString()).replaceAll('../../../fonts/', '');
      Future<Map<String, dynamic>> load(String op, [String? source]) =>
          host.send({
            'protocol': 1,
            'request': {
              'op': op,
              'html': source ?? html,
              if (op != 'load') 'script_preloads': const [jquery],
              if (op != 'load') 'frame_document': name,
              if (op == 'load_resilient') 'scripts': true,
              'view': {
                'width': 410,
                'height': 580,
                'dpr': 1,
                'font_size': 16,
                'writing_mode': 'horizontal-tb',
                'theme': 'light'
              }
            }
          });
      if (comparison != null) {
        fontReads.clear();
        Future<Map<String, dynamic>> probePage() => host.send({
              'protocol': 1,
              'request': {
                'op': 'load_resilient',
                'html': html,
                'scripts': true,
                'frame_document': name,
                'script_preloads': const [jquery],
                'view':
                    const FlSettings(size: ui.Size(360, 640), dpr: 2).toJson()
              }
            });
        final probe = await probePage();
        expect(fontReads, isNotEmpty, reason: name);
        expect(fontReads.toSet().length, fontReads.length, reason: name);
        final stats =
            FlDiagnostics.fromJson(probe['diagnostics'], scripts: true);
        expect(stats.staticFallback, isFalse, reason: name);
        expect(stats.resourceErrors + stats.permissionDenied, 0, reason: name);
        await comparison.check(file, probe, host);
        // 交互对照可能已点击过，重新加载同一个页面再做视口往返。
        final original = await probePage();
        var current = original;
        const start = FlSettings(size: ui.Size(360, 640), dpr: 2);
        const other = FlSettings(size: ui.Size(420, 520), dpr: 1.25);
        for (final (step, settings) in [start, other, start].indexed) {
          current = await host.send({
            'protocol': 1,
            'request': {
              'op': 'reflow',
              'view': settings.toJson(),
              'version': {
                'document': current['document'],
                'revision': current['revision']
              }
            }
          });
          expect(current['document'], original['document'], reason: name);
          expect(current['revision'], step, reason: name);
          expect(current.containsKey('action'), isFalse, reason: name);
          if (step == 0)
            expect(current['png'] == original['png'], isTrue, reason: name);
        }
        expect(current['semantics'], original['semantics'], reason: name);
        // 非实时脚本的每个有效重排都是一个任务。两页的计时器仍会向前结算。
        final settled = switch (name) {
          'script-clock-cap.html' => '#x{height:768px}#ext{width:120px}',
          'script-clock-timers.html' =>
            '#chain{height:100px}#frames{height:30px}#anim{width:200px}#ticks{height:60px}#late{height:50px}#clock{width:50px;height:50px}#tr{width:300px}',
          _ => null
        };
        final expected = settled == null
            ? original
            : await host.send({
                'protocol': 1,
                'request': {
                  'op': 'load',
                  'html': html.replaceFirst(
                      '</head>', '<style>$settled</style></head>'),
                  'view': start.toJson()
                }
              });
        expect(expected['png'], isNotNull, reason: name);
        expect(current['png'] == expected['png'], isTrue, reason: '$name 视口往返');
      }
      final page = await load('load_resilient');
      expect(page['png'], isA<String>().having((v) => v.isNotEmpty, '非空', true),
          reason: name);
      final diag = FlDiagnostics.fromJson(page['diagnostics'], scripts: true);
      final strict = await load('load_interactive');
      expect(diag.staticFallback, strict['error'] != null, reason: name);
      expect(diag.staticFallback, isFalse, reason: name);
      expect(diag.scriptErrors, 0, reason: name);
      expect(diag.resourceErrors, 0, reason: name);
      expect(diag.permissionDenied, 0, reason: name);
      final reference = strict;
      final labels =
          (page['semantics'] as List).map((n) => n['label']).toList();
      switch (name) {
        case 'iframe-frames-access.html':
          expect(labels, [
            'ink:true/ink',
            '3 true quill true p true SecurityError true',
            'quill, set by the entry',
            'ember'
          ]);
        case 'iframe-sandbox-tokens.html':
          expect(labels, [
            'true shared true ran 31',
            'shared, edited by the entry',
            'quiet page',
            'ran 31'
          ]);
        case 'iframe-post-message-removed.html':
          expect(labels, ['t1 kept-re:first t2:none t3']);
        case 'iframe-post-message.html':
          expect(labels, [
            'sent1 a1 b1 reply1',
            'back 4 kept 3 from frame true true',
            '1:3,1,4:2001:sepia:true'
          ]);
      }
      expect(page['png'] == reference['png'], isTrue, reason: name);
      expect(page['semantics'], reference['semantics'], reason: name);
      if ((page['semantics'] as List).isNotEmpty) readable++;
      // 对照手写静态终态，避免两个脚本入口以同一种错误顺序运行也通过。
      if (name == 'script-clock-order.html') {
        const colors = ['c9d6e4', '1d4e89', '5a6470', 'c0392b', '000000'];
        final marks = [
          for (var i = 0; i < colors.length; i++)
            '<span style="width:${(i + 1) * 6}px;background:#${colors[i]}"></span>'
        ].join();
        final expected = await load(
            'load',
            html.replaceFirst(
                '<div id="order"></div>', '<div id="order">$marks</div>'));
        expect(page['png'] == expected['png'], isTrue, reason: name);
      }
      if (name == 'script-clock-cap.html') {
        final clicked = await host.send({
          'protocol': 1,
          'request': {
            'op': 'activate',
            'version': {
              'document': strict['document'],
              'revision': strict['revision']
            },
            'x': 10,
            'y': 271
          }
        });
        // Chrome 实测 jQuery 初始化占一次定时器额度。空脚本时才是 257 和 513。
        for (final (frame, height) in [(page, 256), (clicked, 512)]) {
          final expected = await load(
              'load',
              html
                  .replaceFirst('id="x"', 'id="x" style="height:${height}px"')
                  .replaceFirst('id="ext"', 'id="ext" style="width:120px"'));
          expect(expected['png'], isNotNull);
          expect(frame['png'] == expected['png'], isTrue,
              reason: '$name $height');
        }
      }
    }
    comparison?.report(pages.length);
    print('MDX ${pages.length} 页，无静态回退，有语义节点 $readable 页');
  }, timeout: const Timeout(Duration(minutes: 3)));
}
