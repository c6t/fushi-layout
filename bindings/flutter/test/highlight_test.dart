import 'package:flutter_test/flutter_test.dart';
import 'package:fushi_layout/fushi_layout.dart';

void main() {
  const outer = {'op': 'push', 'opacity': 0.5};
  const box = {
    'op': 'box',
    'rect': {'x': 0, 'y': 0, 'width': 40, 'height': 40},
    'color': [255, 90, 40, 255]
  };
  const pop = {'op': 'pop'};
  Map<String, dynamic> transform(List<num> matrix) =>
      {'op': 'push_transform', 'matrix': matrix};
  Map<String, dynamic> clip(String rule, List<dynamic> verbs) =>
      {'op': 'push_path', 'fill_rule': rule, 'path': verbs};
  List<dynamic> square(int a, int b) => [
        {
          'verb': 'move',
          'to': [a, a]
        },
        {
          'verb': 'line',
          'to': [b, a]
        },
        {
          'verb': 'line',
          'to': [b, b]
        },
        {
          'verb': 'line',
          'to': [a, b]
        },
        {'verb': 'close'}
      ];
  test('镜像与普通高亮重叠后保持并集', () {
    final path = FlOverlay.selectionPath([
      outer,
      transform([-1, 0, 60, 0, 1, 0, 0, 0, 1]),
      box,
      pop,
      box,
      pop
    ]);
    for (final x in [5.0, 30.0, 55.0]) {
      expect(path.contains(Offset(x, 20)), isTrue);
    }
    expect(path.contains(const Offset(65, 20)), isFalse);
  });
  test('偶奇与非零绕数、二次和三次曲线裁剪', () {
    for (final rule in ['evenodd', 'nonzero']) {
      final p = FlOverlay.selectionPath([
        outer,
        clip(rule, [...square(0, 40), ...square(10, 30)]),
        box,
        pop,
        pop
      ]);
      expect(p.contains(const Offset(20, 20)), rule == 'nonzero');
      expect(p.contains(const Offset(5, 5)), isTrue);
    }
    final q = FlOverlay.selectionPath([
      outer,
      clip('nonzero', [
        {
          'verb': 'move',
          'to': [0, 20]
        },
        {
          'verb': 'quad',
          'ctrl': [20, -20],
          'to': [40, 20]
        },
        {
          'verb': 'cubic',
          'ctrl': [
            [40, 46],
            [0, 46]
          ],
          'to': [0, 20]
        },
        {'verb': 'close'}
      ]),
      box,
      pop,
      pop
    ]);
    expect(q.contains(const Offset(2, 2)), isFalse);
    expect(q.contains(const Offset(20, 15)), isTrue);
    expect(q.contains(const Offset(3, 37)), isFalse);
    expect(q.contains(const Offset(20, 35)), isTrue);
  });
  test('保留透视分母并限制输出坐标', () {
    final p = FlOverlay.selectionPath([
      outer,
      transform([1, 0, 0, 0, 1, 0, 0.025, 0, 1]),
      box,
      pop,
      pop
    ]);
    expect(p.contains(const Offset(15, 15)), isTrue);
    expect(p.contains(const Offset(25, 15)), isFalse);
    expect(p.contains(const Offset(17, 30)), isFalse);
  });
  test('拒绝非法裁剪、退化矩阵、未知路径和不配对的栈操作', () {
    for (final op in [
      transform([1, 0, 0, 0, 0, 0, 0, 0, 1]),
      transform([1, 0, double.infinity, 0, 1, 0, 0, 0, 1]),
      transform([1, 0]),
      clip('invalid', square(0, 40)),
      clip('evenodd', [
        {
          'verb': 'line',
          'to': [10, 20]
        }
      ]),
      clip('nonzero', [
        {
          'verb': 'move',
          'to': [10, double.nan]
        }
      ]),
      {
        'op': 'push',
        'opacity': 1,
        'clip': {'radii': []}
      },
      {'op': 'push', 'opacity': 0.5},
      pop
    ]) {
      expect(() => FlOverlay.selectionPath([outer, op, box, pop, pop]),
          throwsFormatException);
    }
    expect(() => FlOverlay.selectionPath([outer, box, pop, outer, box, pop]),
        throwsFormatException);
  });
}
