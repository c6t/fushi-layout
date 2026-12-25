import 'dart:convert';
import 'dart:typed_data';
import 'dart:ui' as ui;

import 'package:flutter_test/flutter_test.dart';
import 'package:fushi_layout/session.dart';

Future<Uint8List> _color(int size, int color) async {
  final recorder = ui.PictureRecorder();
  ui.Canvas(recorder).drawColor(ui.Color(color), ui.BlendMode.src);
  final picture = recorder.endRecording();
  final image = await picture.toImage(size, size);
  picture.dispose();
  try {
    return (await image.toByteData(format: ui.ImageByteFormat.png))!
        .buffer
        .asUint8List();
  } finally {
    image.dispose();
  }
}

// 端点仅在 offset 完全一致时复用。每个位置用不同颜色，核对命中后的实际像素。
final class _Source implements FlTransport {
  _Source(this.dpr);
  final double dpr;
  final Map<ui.Offset, Uint8List> colors = {};
  List<ui.Offset> last = [];
  int generation = 0;
  int sent = 0;
  int revision = 0;

  @override
  Future<Map<String, dynamic>> send(Map<String, dynamic> message) async {
    final req = message['request'] as Map<String, dynamic>;
    if (req['op'] == 'close') return {'protocol': 1, 'closed': true};
    final move = req['op'] == 'scroll';
    final offset = move
        ? ui.Offset((req['x'] as num).toDouble(), (req['y'] as num).toDouble())
        : ui.Offset.zero;
    final raw = req['retained']?['offsets'] as List?;
    last = [
      for (final p in raw ?? const [])
        ui.Offset((p[0] as num).toDouble(), (p[1] as num).toDouble())
    ];
    expect(last.toSet().length, last.length);
    final index = req['retained']?['generation'] == generation
        ? last.indexOf(offset)
        : -1;
    if (index < 0) {
      sent++;
      colors[offset] ??=
          await _color((4 * dpr).round(), 0xff000000 + colors.length + 1);
    }
    return {
      'protocol': 1,
      'schema': 'fl-display/2',
      'document': 1,
      'revision': revision++,
      'generation': generation,
      'viewport': [4, 4],
      'dpr': dpr,
      'scroll': [offset.dx, offset.dy],
      'limits': [
        [-32, 32],
        [-32, 32]
      ],
      if (index < 0) 'png': colors[offset],
      if (index >= 0)
        'reuse': {
          'index': index,
          'delta': [0, 0],
          'strip': [0, 0, 0, 0]
        },
    };
  }

  @override
  Future<void> close() async {}
}

Future<_Source> _exercise(double dpr, List<ui.Offset> positions,
    {int capacity = 3, int changeAt = -1}) async {
  final source = _Source(dpr);
  final pixels = (dpr * 4).round();
  final session =
      FlSession(source, retainedBytes: pixels * pixels * 4 * capacity);
  addTearDown(session.close);
  final frame = await session.load(
      '<p>起点</p>', FlSettings(size: const ui.Size(4, 4), dpr: dpr));
  var version = frame.version;
  final first = (await frame.image.toByteData())!.buffer.asUint8List();
  frame.image.dispose();
  for (int i = 0; i < positions.length; i++) {
    if (i == changeAt) source.generation++;
    final next = await session.scrollTo(version, positions[i]);
    version = next.version;
    try {
      expect(source.last.length, lessThanOrEqualTo(capacity));
      final bytes = (await next.image.toByteData())!.buffer.asUint8List();
      if (positions[i] == ui.Offset.zero) {
        expect(bytes, first);
      } else {
        expect(bytes, isNot(equals(first)));
      }
    } finally {
      next.image.dispose();
    }
  }
  return source;
}

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  _fullImages();
  _retainedViews();
  for (final vertical in [false, true]) {
    test(vertical ? '负向竖排保留唯一的原点区域' : '横排连续滚动后可直接回到起点', () async {
      ui.Offset to(double n) => vertical ? ui.Offset(-n, 0) : ui.Offset(0, n);
      final result = await _exercise(2, [
        for (final n in [1.0, 2.0, 3.0, 4.0, 8.0, 4.0, 0.0]) to(n)
      ]);
      expect(result.last, [to(4), to(8), to(0)]);
      expect(result.sent, 6);
    });
  }

  test('间隔超过视口、错轴和不同设备像素相位不能证明完全覆盖', () async {
    const origin = ui.Offset.zero;
    for (final entry in <(double, List<ui.Offset>)>[
      (
        1,
        [const ui.Offset(0, 2), const ui.Offset(0, 5), const ui.Offset(0, 10)]
      ),
      (
        1,
        [const ui.Offset(0, 1), const ui.Offset(1, 2), const ui.Offset(1, 3)]
      ),
      (
        1.5,
        [const ui.Offset(0, 1), const ui.Offset(0, 2), const ui.Offset(0, 3)]
      ),
      (
        2,
        [
          const ui.Offset(0, 0.5),
          const ui.Offset(0, 1),
          const ui.Offset(0, 1.5)
        ]
      ),
    ]) {
      final result = await _exercise(entry.$1, [...entry.$2, origin]);
      expect(result.last, entry.$2.reversed.toList());
      expect(result.sent, 5);
    }
  });

  test('换代清理首屏，单幅预算不因回退需求而增加', () async {
    const path = [
      ui.Offset(0, 1),
      ui.Offset(0, 2),
      ui.Offset(0, 3),
      ui.Offset.zero
    ];
    final changed = await _exercise(1, path, changeAt: 2);
    expect(changed.last, [path[2]]);
    expect(changed.sent, 5);
    final one = await _exercise(1, path, capacity: 1);
    expect(one.last, [path[2]]);
    expect(one.sent, 5);
  });
}

// 复用只省去解码，当前文档号和几何仍取自本次回复。
final class _FullSource implements FlTransport {
  _FullSource(this.pixels);
  Object pixels;
  int document = 0;
  int revision = 0;
  int calls = 0;

  @override
  Future<Map<String, dynamic>> send(Map<String, dynamic> message) async {
    final op = message['request']['op'];
    if (op == 'close') return {'protocol': 1, 'closed': true};
    if (op == 'load') {
      document++;
      revision = 0;
    } else {
      revision++;
    }
    calls++;
    return {
      'protocol': 1,
      'schema': 'fl-display/2',
      'document': document,
      'revision': revision,
      'generation': revision,
      'viewport': [4, 4],
      'dpr': 1.0,
      'scroll': [0, 0],
      'limits': [
        [0, 0],
        [0, calls]
      ],
      'png': pixels
    };
  }

  @override
  Future<void> close() async {}
}

void _fullImages() {
  const view = FlSettings(size: ui.Size(4, 4));
  test('同一画面经原生和标准流返回时复用解码，文档、几何、外部句柄各自独立', () async {
    final png = await _color(4, 0xff123456);
    final source = _FullSource(png);
    final session = FlSession(source);
    addTearDown(session.close);
    final first = await session.load('甲', view);
    source.pixels = base64Encode(png);
    final second = await session.load('乙', view);
    try {
      expect(second.version.document, isNot(first.version.document));
      expect(second.limits.bottom, 2);
      expect(source.calls, 2);
      expect(second.image.isCloneOf(first.image), isTrue);
    } finally {
      first.image.dispose();
    }
    await session.close();
    try {
      final data = (await second.image.toByteData())!.buffer.asUint8List();
      expect(data.take(4), [0x12, 0x34, 0x56, 0xff]);
    } finally {
      second.image.dispose();
    }
  });

  test('同长 PNG 就地改变时不可复用旧图，回到原画面可复用，换文档不保留另一幅', () async {
    final a = await _color(4, 0xff102030);
    final b = await _color(4, 0xff302010);
    expect(a.length, b.length);
    final input = Uint8List.fromList(a);
    final source = _FullSource(input);
    final session = FlSession(source);
    addTearDown(session.close);
    final first = await session.load('甲', view);
    addTearDown(first.image.dispose);
    input.setAll(0, b);
    final second = await session.reflow(first.version, view);
    addTearDown(second.image.dispose);
    expect(first.image.isCloneOf(second.image), isFalse);
    final raw = (await second.image.toByteData())!.buffer.asUint8List();
    expect(raw.take(4), [0x30, 0x20, 0x10, 0xff]);
    input.setAll(0, a);
    final third = await session.reflow(second.version, view);
    addTearDown(third.image.dispose);
    expect(third.image.isCloneOf(first.image), isTrue);
    final fresh = await session.load('乙', view);
    addTearDown(fresh.image.dispose);
    expect(fresh.image.isCloneOf(first.image), isTrue);
    input.setAll(0, b);
    final fourth = await session.reflow(fresh.version, view);
    addTearDown(fourth.image.dispose);
    expect(fourth.image.isCloneOf(second.image), isFalse);
    expect(source.calls, 5);
  });

  test('完整 PNG 的字节和解码图共用上限，单字节超限时放弃保留', () async {
    final png = await _color(4, 0xffABCDEF);
    final enough = png.length + 2 * 4 * 4 * 4;
    for (final budget in [0, enough - 1, enough]) {
      final source = _FullSource(png);
      final session = FlSession(source, retainedBytes: budget);
      final a = await session.load('甲', view);
      final b = await session.reflow(a.version, view);
      try {
        expect(a.image.isCloneOf(b.image), budget == enough, reason: '$budget');
      } finally {
        a.image.dispose();
        b.image.dispose();
        await session.close();
      }
    }
  });
}

// 交付的图像标识只用于省略完整 PNG。每次回复都带独立版本、动作和滚动范围。
final class _ViewFrames implements FlTransport {
  _ViewFrames(this.frame);
  Map<String, dynamic> frame;
  Object? offer;
  int document = 0;

  @override
  Future<Map<String, dynamic>> send(Map<String, dynamic> message) async {
    final request = message['request'] as Map<String, dynamic>;
    final operation = request['op'];
    if (operation == 'close') return {'protocol': 1, 'closed': true};
    final fresh = operation == 'load_interactive';
    if (fresh) document++;
    final revision = fresh ? 0 : (request['version']['revision'] as int) + 1;
    offer = request['retained_views'];
    return {
      'protocol': 1,
      'schema': 'fl-display/2',
      'document': document,
      'revision': revision,
      'generation': revision,
      'viewport': [4, 4],
      'dpr': 1,
      'scroll': [0, 0],
      'limits': [
        [0, 0],
        [0, revision]
      ],
      if (operation == 'activate')
        'action': {'kind': 'entry', 'target': 'press$revision'},
      ...frame
    };
  }

  @override
  Future<void> close() async {}
}

void _retainedViews() {
  const settings = FlSettings(size: ui.Size(4, 4));
  const point = ui.Offset(1, 1);
  const retained = {
    'retain_view': true,
    'retain_reading': true,
    'limits': [
      [0, 0],
      [0, 2]
    ]
  };
  Map<String, dynamic> label(String value) => {
        'label': value,
        'path': '0/2',
        'role': 'text',
        'level': 0,
        'rect': {'x': 0, 'y': 0, 'width': 2, 'height': 3}
      };

  test('按文档和交付修订号恢复只读朗读顺序，像素相同也要更新标签', () async {
    final red = await _color(4, 0xffff0000);
    final before = label('甲');
    final source = _ViewFrames({
      ...retained,
      'png': red,
      'semantics': [before]
    });
    final session = FlSession(source);
    addTearDown(session.close);
    final first = await session.loadInteractive('甲', settings);
    addTearDown(first.image.dispose);
    expect(() => first.semantics.clear(), throwsUnsupportedError);
    before['label'] = '篡改';
    source.frame = {...retained, 'reuse_view': 0, 'reuse_reading': 0};
    final repeated = await session.activate(first.version, point);
    addTearDown(repeated.page.image.dispose);
    expect(source.offer, {'document': 1, 'latest': 0, 'reading': true});
    expect(repeated.page.semantics.single, same(first.semantics.single));
    expect(repeated.page.semantics.single.label, '甲');
    expect(repeated.action?.target, 'press1');
    source.frame = {
      ...retained,
      'png': red,
      'semantics': [label('乙')]
    };
    final changed = await session.activate(repeated.page.version, point);
    addTearDown(changed.page.image.dispose);
    expect(changed.page.image.isCloneOf(first.image), isTrue);
    expect(changed.page.semantics.single.label, '乙');
    source.frame = {...retained, 'reuse_view': 2, 'reuse_reading': 2};
    final again = await session.activate(changed.page.version, point);
    addTearDown(again.page.image.dispose);
    expect(again.page.semantics.single.label, '乙');
    expect(again.action?.target, 'press3');
  });

  test('拒绝跨修订、重复、缺图和几何不一致的朗读引用，失败后仍能取回原版面', () async {
    final red = await _color(4, 0xffff0000);
    final source = _ViewFrames({
      ...retained,
      'png': red,
      'semantics': [label('甲')]
    });
    final session = FlSession(source);
    addTearDown(session.close);
    final first = await session.loadInteractive('甲', settings);
    first.image.dispose();
    final reference = {...retained, 'reuse_view': 0, 'reuse_reading': 0};
    for (final invalid in <Map<String, dynamic>>[
      {'reuse_reading': 0.0},
      {'reuse_reading': null},
      {'reuse_reading': 1},
      {'retain_reading': false},
      {'reuse_view': 1},
      {'document': 2},
      {'semantics': []},
      {'semantics': null},
      {'png': red},
      {
        'dpr': 2,
        'viewport': [2, 2]
      },
      {
        'scroll': [0, 1]
      },
      {
        'limits': [
          [0, 0],
          [0, 1]
        ]
      }
    ]) {
      source.frame = {...reference, ...invalid};
      await expectLater(
          session.activate(first.version, point), throwsFormatException,
          reason: '$invalid');
    }
    source.frame = {...retained, 'png': red, 'reuse_reading': 0};
    await expectLater(
        session.activate(first.version, point), throwsFormatException);
    source.frame = reference;
    final valid = await session.activate(first.version, point);
    addTearDown(valid.page.image.dispose);
    expect(valid.page.semantics.single.label, '甲');
  });

  test('保留预算先满足图片，未声明朗读能力时不发送也不接受朗读引用', () async {
    final red = await _color(4, 0xffff0000);
    final room = red.length + 4 * 4 * 4 * 2;
    for (final config in [(false, room + 4096), (true, room)]) {
      final source = _ViewFrames({
        'retain_view': true,
        if (config.$1) 'retain_reading': true,
        'png': red,
        'semantics': [label('甲')]
      });
      final session = FlSession(source, retainedBytes: config.$2);
      addTearDown(session.close);
      final first = await session.loadInteractive('甲', settings);
      first.image.dispose();
      source.frame = {...retained, 'reuse_view': 0, 'reuse_reading': 0};
      await expectLater(
          session.activate(first.version, point), throwsFormatException);
      expect(source.offer, {'document': 1, 'latest': 0});
      source.frame = {
        ...retained,
        'reuse_view': 0,
        'semantics': [label('乙')]
      };
      final next = await session.activate(first.version, point);
      addTearDown(next.page.image.dispose);
      expect(next.page.semantics.single.label, '乙');
    }
  });

  test('交替原生和标准流回复只复用位图，动作、几何、版本与持有者各自独立', () async {
    final red = await _color(4, 0xffff0000);
    final blue = await _color(4, 0xff0000ff);
    final source = _ViewFrames({'retain_view': true, 'png': red});
    final session = FlSession(source);
    addTearDown(session.close);
    final front = await session.loadInteractive('甲', settings);
    addTearDown(front.image.dispose);
    expect(source.offer, isNull);
    source.frame = {'retain_view': true, 'png': base64Encode(blue)};
    final back = await session.activate(front.version, point);
    addTearDown(back.page.image.dispose);
    expect(source.offer, {'document': 1, 'latest': 0});
    expect(back.page.image.isCloneOf(front.image), isFalse);
    red.fillRange(0, red.length, 0);
    var version = back.page.version;
    for (int i = 2; i < 12; i++) {
      source.frame = {'retain_view': true, 'reuse_view': i - 2};
      final next = await session.activate(version, point);
      try {
        expect(
            source.offer, {'document': 1, 'latest': i - 1, 'earlier': i - 2});
        expect(next.action?.target, 'press$i');
        expect(next.page.limits.bottom, i);
        expect(
            next.page.image.isCloneOf(i.isEven ? front.image : back.page.image),
            isTrue);
      } finally {
        next.page.image.dispose();
      }
      version = next.page.version;
    }
    source.frame = {'retain_view': true, 'reuse_view': version.revision};
    final current = await session.reflow(version, settings);
    addTearDown(current.image.dispose);
    expect(current.image.isCloneOf(back.page.image), isTrue);
    source.frame = {'retain_view': true, 'png': blue};
    final other = await session.loadInteractive('乙', settings);
    other.image.dispose();
    expect(source.offer, isNull);
    source.frame = {'retain_view': true, 'reuse_view': 0};
    final again = await session.activate(other.version, point);
    again.page.image.dispose();
    expect(source.offer, {'document': 2, 'latest': 0});
    await session.close();
    expect((await current.image.toByteData())!.buffer.asUint8List().take(4),
        [0, 0, 255, 255]);
  });

  test('拒绝过期、矛盾、未协商和超范围的复用回复，失败不覆盖缓存', () async {
    final red = await _color(4, 0xffff0000);
    final source = _ViewFrames({'retain_view': true, 'png': red});
    final session = FlSession(source);
    addTearDown(session.close);
    final first = await session.loadInteractive('甲', settings);
    addTearDown(first.image.dispose);
    for (final invalid in <Map<String, dynamic>>[
      {'reuse_view': 1},
      {'reuse_view': -1},
      {'reuse_view': 0.0},
      {'reuse_view': null},
      {'document': 2},
      {'revision': 0},
      {'revision': 2},
      {'retain_view': false},
      {'png': red},
      {'reuse': {}},
      {
        'origin_patch': [0, 0, 0, 0]
      },
      {
        'viewport': [3, 4]
      }
    ]) {
      source.frame = {'retain_view': true, 'reuse_view': 0, ...invalid};
      await expectLater(
          session.activate(first.version, point), throwsFormatException);
      expect(source.offer, {'document': 1, 'latest': 0});
    }
    source.frame = {'retain_view': true, 'reuse_view': 0};
    final next = await session.activate(first.version, point);
    addTearDown(next.page.image.dispose);
    expect(next.page.image.isCloneOf(first.image), isTrue);
  });

  test('不向旧宿主、错误文档或预算之外的整图发送修订号', () async {
    final red = await _color(4, 0xffff0000);
    final enough = red.length + 4 * 4 * 4 * 2;
    for (final config in [
      (false, enough),
      (true, 0),
      (true, enough - 1),
      (true, enough)
    ]) {
      final source =
          _ViewFrames({if (config.$1) 'retain_view': true, 'png': red});
      final session = FlSession(source, retainedBytes: config.$2);
      addTearDown(session.close);
      final first = await session.loadInteractive('甲', settings);
      first.image.dispose();
      source.frame = {'retain_view': true, 'reuse_view': 0};
      await expectLater(session.activate((document: 2, revision: 0), point),
          throwsFormatException);
      expect(source.offer, isNull);
      if (config.$1 && config.$2 == enough) {
        final next = await session.activate(first.version, point);
        next.page.image.dispose();
        expect(source.offer, {'document': 1, 'latest': 0});
      } else {
        await expectLater(
            session.activate(first.version, point), throwsFormatException);
        expect(source.offer, isNull);
      }
    }
  });
}
