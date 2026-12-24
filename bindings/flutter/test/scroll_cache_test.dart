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
