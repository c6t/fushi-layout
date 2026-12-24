import 'dart:collection';
import 'dart:ui' show Offset;
import 'package:fushi_layout/fushi_layout.dart' show FlVersion;

typedef WheelInput = ({FlVersion version, Offset point, Offset delta});

/// 在途帧尚未画完时保留输入顺序。只合并同一版、同一点且各轴未反向的相邻输入。
/// 一次请求完成后，用同一文档最新发布的几何重新命中下一次输入。
final class WheelQueue {
  final Queue<WheelInput> _waiting = Queue();

  void add(FlVersion version, Offset point, Offset delta) {
    if (delta == Offset.zero) return;
    if (_waiting.isNotEmpty) {
      final last = _waiting.last;
      if (last.version == version &&
          last.point == point &&
          last.delta.dx.sign == delta.dx.sign &&
          last.delta.dy.sign == delta.dy.sign &&
          (last.delta + delta).isFinite) {
        delta = _waiting.removeLast().delta + delta;
      }
    }
    _waiting.add((version: version, point: point, delta: delta));
  }

  WheelInput? take(FlVersion latest) {
    while (_waiting.isNotEmpty) {
      final next = _waiting.removeFirst();
      if (next.version.document == latest.document &&
          next.version.revision <= latest.revision) {
        return (version: latest, point: next.point, delta: next.delta);
      }
    }
    return null;
  }

  void clear() => _waiting.clear();
}
