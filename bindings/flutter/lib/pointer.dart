/// CSS 视口命中。可由自绘宿主单独使用，不安装 Flutter 的手势识别器。
part of 'fushi_layout.dart';

// 名字来自 CSS Basic User Interface 4 §5.1，不把作者字符串交给系统通道。
const _cursors = <String, MouseCursor>{
  'auto': MouseCursor.defer,
  'default': SystemMouseCursors.basic,
  'none': SystemMouseCursors.none,
  'context-menu': SystemMouseCursors.contextMenu,
  'help': SystemMouseCursors.help,
  'pointer': SystemMouseCursors.click,
  'progress': SystemMouseCursors.progress,
  'wait': SystemMouseCursors.wait,
  'cell': SystemMouseCursors.cell,
  'crosshair': SystemMouseCursors.precise,
  'text': SystemMouseCursors.text,
  'vertical-text': SystemMouseCursors.verticalText,
  'alias': SystemMouseCursors.alias,
  'copy': SystemMouseCursors.copy,
  'move': SystemMouseCursors.move,
  'no-drop': SystemMouseCursors.noDrop,
  'not-allowed': SystemMouseCursors.forbidden,
  'grab': SystemMouseCursors.grab,
  'grabbing': SystemMouseCursors.grabbing,
  'e-resize': SystemMouseCursors.resizeRight,
  'n-resize': SystemMouseCursors.resizeUp,
  'ne-resize': SystemMouseCursors.resizeUpRight,
  'nw-resize': SystemMouseCursors.resizeUpLeft,
  's-resize': SystemMouseCursors.resizeDown,
  'se-resize': SystemMouseCursors.resizeDownRight,
  'sw-resize': SystemMouseCursors.resizeDownLeft,
  'w-resize': SystemMouseCursors.resizeLeft,
  'ew-resize': SystemMouseCursors.resizeLeftRight,
  'ns-resize': SystemMouseCursors.resizeUpDown,
  'nesw-resize': SystemMouseCursors.resizeUpRightDownLeft,
  'nwse-resize': SystemMouseCursors.resizeUpLeftDownRight,
  'col-resize': SystemMouseCursors.resizeColumn,
  'row-resize': SystemMouseCursors.resizeRow,
  'all-scroll': SystemMouseCursors.allScroll,
  'zoom-in': SystemMouseCursors.zoomIn,
  'zoom-out': SystemMouseCursors.zoomOut,
};

Never _invalidPointer() => throw const FormatException('指针区域、局部坐标或手势限制非法');

List<double> _numbers(Object? raw, int n) {
  if (raw is! List || raw.length != n) _invalidPointer();
  return List<double>.generate(n, (int i) {
    final v = raw[i];
    return v is num && v.isFinite ? v.toDouble() : _invalidPointer();
  }, growable: false);
}

bool _flag(Map m, String key, bool initial) {
  if (!m.containsKey(key)) return initial;
  final v = m[key];
  return v is bool ? v : _invalidPointer();
}

// 引擎发来的矩阵按行保存，把视口点映回投影前的局部平面。w 非正时在投影中心背后。
final class _Plane {
  const _Plane(this._m);
  static const identity = _Plane(null);
  final List<double>? _m;

  factory _Plane.parse(Map raw) {
    if (!raw.containsKey('inverse')) return identity;
    final result = _Plane(_numbers(raw['inverse'], 9));
    if (!result.forward.storage.every((v) => v.isFinite)) _invalidPointer();
    return result;
  }

  Offset? local(Offset point) {
    final m = _m;
    if (m == null) return point;
    final x = point.dx, y = point.dy;
    final w = m[6] * x + m[7] * y + m[8];
    if (!(w > 0 && w.isFinite)) return null;
    final p = Offset(
        (m[0] * x + m[1] * y + m[2]) / w, (m[3] * x + m[4] * y + m[5]) / w);
    return p.isFinite ? p : null;
  }

  Matrix4 get inverse {
    final m = _m;
    if (m == null) return Matrix4.identity();
    return Matrix4(m[0], m[3], 0, m[6], m[1], m[4], 0, m[7], 0, 0, 1, 0, m[2],
        m[5], 0, m[8]);
  }

  Matrix4 get forward => Matrix4.tryInvert(inverse) ?? _invalidPointer();
}

abstract interface class _ClipRegion {
  Offset? hit(Offset point);
  void clip(Canvas canvas);
}

// 复用选区的局部裁剪规则。命中时先逆投影，透视背后的路径不能遮住前方区域。
final class _MaskShape implements _ClipRegion {
  _MaskShape(this.path, this.plane);
  final Path path;
  final _Plane plane;

  @override
  Offset? hit(Offset point) {
    final p = plane.local(point);
    return p != null && path.contains(p) ? p : null;
  }

  @override
  void clip(Canvas canvas) {
    canvas.clipPath(plane == _Plane.identity
        ? path
        : path.transform(plane.forward.storage));
  }

  static _Plane _local(Matrix4 transform) {
    final m = Matrix4.tryInvert(transform);
    if (m == null || !m.storage.every((n) => n.isFinite)) _invalidPointer();
    return _Plane([
      for (final i in [0, 1, 3])
        for (final j in [0, 1, 3]) m.entry(i, j)
    ]);
  }

  static List<_ClipRegion> parse(Object? raw) {
    if (raw is! List || raw.isEmpty) _invalidPointer();
    final result = <_ClipRegion>[];
    var forward = Matrix4.identity();
    var plane = _Plane.identity;
    for (final command in raw) {
      switch (command) {
        case {'op': 'push_transform', 'matrix': final m}:
          forward = forward * _project(m);
          plane = _local(forward);
        case {'op': 'push', 'clip': final clip} when clip != null:
          result.add(_MaskShape(_clipGroup(clip).clip!, plane));
        case {'op': 'push_path', 'fill_rule': String rule, 'path': List verbs}:
          result.add(_MaskShape(_contour(rule, verbs), plane));
        default:
          _invalidPointer();
      }
    }
    return result;
  }
}

// SVG 轮廓与区域框共享一张局部平面。子节点只能引用已经解析的项。
// 命中逐路径判断，按压高亮才求几何并集或交集，避免合并曲线时的精度损失改变命中。
final class _VectorShape {
  _VectorShape.path(this._path)
      : bounds = null,
        plane = _Plane.identity,
        parts = const [],
        intersect = false;
  _VectorShape.box(this.bounds, this.plane)
      : _path = null,
        parts = const [],
        intersect = false;
  _VectorShape.group(this.parts, this.intersect)
      : bounds = null,
        plane = _Plane.identity,
        _path = null;
  final Rect? bounds;
  final _Plane plane;
  final List<_VectorShape> parts;
  final bool intersect;
  Path? _path;

  static _VectorShape lookup(Object? id, List<_VectorShape> items) {
    if (id is! int || id < 0 || id >= items.length) _invalidPointer();
    return items[id];
  }

  static _VectorShape read(Object? raw, List<_VectorShape> items) {
    switch (raw) {
      case {'path': List verbs, 'fill_rule': String rule} when raw.length == 2:
        return _VectorShape.path(_contour(rule, verbs));
      case {'bounds': final corners, 'inverse': List _} when raw.length == 2:
        final v = _numbers(corners, 4);
        if (v[0] > v[2] || v[1] > v[3]) _invalidPointer();
        return _VectorShape.box(
            Rect.fromLTRB(v[0], v[1], v[2], v[3]), _Plane.parse(raw));
      case {'union': List ids} when raw.length == 1:
        return _VectorShape.group(
            [for (final id in ids) lookup(id, items)], false);
      case {'intersection': [final left, final right]} when raw.length == 1:
        return _VectorShape.group(
            [lookup(left, items), lookup(right, items)], true);
      default:
        _invalidPointer();
    }
  }

  static List<_VectorShape> parse(Object? rows) {
    if (rows is! List) _invalidPointer();
    final items = <_VectorShape>[];
    for (final row in rows) {
      items.add(read(row, items));
    }
    return items;
  }

  // 外部帧可能有很深的合法链或重复引用。用显式栈后序遍历，每次只处理可达项一次。
  T _evaluate<T extends Object>(T Function(_VectorShape, Iterable<T>) visit) {
    final values = <_VectorShape, T>{};
    final stack = [this];
    while (stack.isNotEmpty) {
      final current = stack.removeLast();
      if (values.containsKey(current)) continue;
      final pending = current.parts.where((n) => !values.containsKey(n));
      if (pending.isNotEmpty) {
        stack.add(current);
        stack.addAll(pending);
      } else {
        values[current] =
            visit(current, current.parts.map((part) => values[part]!));
      }
    }
    return values[this]!;
  }

  bool contains(Offset point) {
    if (parts.isEmpty) return _leafContains(point);
    return _evaluate<bool>((shape, children) {
      if (shape.parts.isEmpty) return shape._leafContains(point);
      return shape.intersect
          ? children.every((v) => v)
          : children.any((v) => v);
    });
  }

  bool _leafContains(Offset point) {
    final rect = bounds;
    if (rect == null) return _path?.contains(point) ?? false;
    final p = plane.local(point);
    return p != null &&
        p.dx >= rect.left &&
        p.dx <= rect.right &&
        p.dy >= rect.top &&
        p.dy <= rect.bottom;
  }

  Path get outline => _path ??= _evaluate<Path>((shape, children) {
        final ready = shape._path;
        if (ready != null) return ready;
        final box = shape.bounds;
        if (box != null)
          return (Path()..addRect(box)).transform(shape.plane.forward.storage);
        if (children.isEmpty) return Path();
        final op = shape.intersect
            ? ui.PathOperation.intersect
            : ui.PathOperation.union;
        return children.reduce((a, b) => Path.combine(op, a, b));
      });
}

final class _VectorClip implements _ClipRegion {
  const _VectorClip(this.shape, this.plane);
  final _VectorShape shape;
  final _Plane plane;
  @override
  Offset? hit(Offset point) {
    final p = plane.local(point);
    return p != null && shape.contains(p) ? p : null;
  }

  @override
  void clip(Canvas canvas) {
    _MaskShape(shape.outline, plane).clip(canvas);
  }
}

final class _HitBox implements _ClipRegion {
  const _HitBox(this.rect, this.plane);
  final Rect rect;
  final _Plane plane;

  factory _HitBox.parse(Object? value) {
    if (value is! Map) _invalidPointer();
    final v = _numbers(value['rect'], 4);
    final box = Rect.fromLTWH(v[0], v[1], v[2], v[3]);
    if (!box.isFinite || v[2] < 0 || v[3] < 0) _invalidPointer();
    return _HitBox(box, _Plane.parse(value));
  }

  Offset? hit(Offset point) {
    final p = plane.local(point);
    return p != null && rect.contains(p) ? p : null;
  }

  void clip(Canvas canvas) {
    if (plane == _Plane.identity) {
      canvas.clipRect(rect);
    } else {
      canvas.clipPath((Path()..addRect(rect)).transform(plane.forward.storage));
    }
  }
}

final class _AxisRule {
  const _AxisRule(this.parent, this.plane, this.x, this.y);
  final _AxisRule? parent;
  final _Plane plane;
  final String? x, y;

  static _AxisRule? lookup(Map data, String field, List<_AxisRule> previous) {
    if (!data.containsKey(field)) return null;
    final n = data[field];
    return n is int && n >= 0 && n < previous.length
        ? previous[n]
        : _invalidPointer();
  }

  factory _AxisRule.parse(Object? raw, List<_AxisRule> previous) {
    if (raw is! Map) _invalidPointer();
    final action = raw['action'];
    if (action is! String) _invalidPointer();
    String? x, y;
    if (action != 'none' && action != 'pinch-zoom') {
      final parts = action.split(' ');
      if (parts.last == 'pinch-zoom') parts.removeLast();
      for (final k in parts) {
        if (x == null &&
            (k == 'pan-x' || k == 'pan-left' || k == 'pan-right')) {
          x = k;
        } else if (y == null &&
            (k == 'pan-y' || k == 'pan-up' || k == 'pan-down')) {
          y = k;
        } else {
          _invalidPointer();
        }
      }
    }
    return _AxisRule(
        _AxisRule.lookup(raw, 'parent', previous), _Plane.parse(raw), x, y);
  }
}

final class _FrameBox {
  const _FrameBox(this.plane, this.bounds, this.layer);
  final _Plane plane;
  final RRect bounds;
  final FlPointerLayer? layer;

  factory _FrameBox.parse(Object? raw, int depth) {
    if (raw is! Map || depth >= 6) _invalidPointer();
    final size = _numbers(raw['viewport'], 2);
    final radii = raw['radii'];
    if (radii is! List || radii.length != 4 || size.any((d) => d < 0))
      _invalidPointer();
    Radius corner(int i) {
      final v = _numbers(radii[i], 2);
      if (v.any((d) => d < 0)) _invalidPointer();
      return Radius.elliptical(v[0], v[1]);
    }

    final bounds = RRect.fromRectAndCorners(
        Rect.fromLTWH(0, 0, size[0], size[1]),
        topLeft: corner(0),
        topRight: corner(1),
        bottomRight: corner(2),
        bottomLeft: corner(3));
    return _FrameBox(
        _Plane.parse(raw),
        bounds,
        raw.containsKey('layer')
            ? FlPointerLayer.parse(raw['layer'], depth + 1)
            : null);
  }
}

final class _Area {
  const _Area(this.box, this.clips, this.cursor, this.callout, this.drag,
      this.zoom, this.color, this.pan, this.frame);
  final _HitBox box;
  final List<_ClipRegion> clips;
  final MouseCursor cursor;
  final bool callout, drag, zoom;
  final Color? color;
  final _AxisRule? pan;
  final _FrameBox? frame;

  factory _Area.parse(Object? raw, List<_AxisRule> rules,
      List<List<_ClipRegion>> masks, List<_VectorShape> vectors, int depth) {
    if (raw is! Map) _invalidPointer();
    final cursor = _cursors[raw.containsKey('cursor') ? raw['cursor'] : 'auto'];
    final clips = raw.containsKey('clips') ? raw['clips'] : const [];
    if (cursor == null || clips is! List) _invalidPointer();
    final mask = raw['mask'];
    if (raw.containsKey('mask') &&
        (mask is! int || mask < 0 || mask >= masks.length)) _invalidPointer();
    Color? color;
    if (raw.containsKey('highlight')) {
      final v = raw['highlight'];
      if (v is! List ||
          v.length != 4 ||
          v.any((n) => n is! int || n < 0 || n > 255)) _invalidPointer();
      color = Color.fromARGB(v[3], v[0], v[1], v[2]);
    }
    final box = _HitBox.parse(raw);
    return _Area(
        box,
        List.unmodifiable([
          ...clips.map(_HitBox.parse),
          if (mask is int) ...masks[mask],
          if (raw.containsKey('vector'))
            _VectorClip(_VectorShape.lookup(raw['vector'], vectors), box.plane)
        ]),
        cursor,
        _flag(raw, 'callout', true),
        _flag(raw, 'drag', false),
        _flag(raw, 'zoom', true),
        color,
        _AxisRule.lookup(raw, 'pan', rules),
        raw.containsKey('frame') ? _FrameBox.parse(raw['frame'], depth) : null);
  }
}

final class FlPointerLayer {
  const FlPointerLayer._(this._areas);
  final List<_Area> _areas;

  factory FlPointerLayer.parse(Object? raw, [int depth = 0]) {
    if (raw case {'areas': List areas, 'axes': List axes}) {
      final groups = raw.containsKey('masks') ? raw['masks'] : const [];
      if (groups is! List) _invalidPointer();
      final masks = groups.map(_MaskShape.parse).toList(growable: false);
      final vectors = _VectorShape.parse(
          raw.containsKey('vectors') ? raw['vectors'] : const []);
      final rules = <_AxisRule>[];
      for (final row in axes) {
        rules.add(_AxisRule.parse(row, rules));
      }
      return FlPointerLayer._(List.unmodifiable(
          areas.map((a) => _Area.parse(a, rules, masks, vectors, depth))));
    }
    _invalidPointer();
  }

  FlPointerHit hit(Offset point) => _hit(point, const []);

  FlPointerHit _hit(Offset point, List<_Area> parents) {
    for (final area in _areas.reversed) {
      final local = area.box.hit(point);
      if (local == null || area.clips.any((c) => c.hit(point) == null))
        continue;
      final frame = area.frame;
      if (frame != null) {
        final child = frame.plane.local(local);
        if (child != null && frame.bounds.contains(child)) {
          return frame.layer?._hit(child, [...parents, area]) ??
              FlPointerHit.empty;
        }
      }
      return FlPointerHit._(area, parents);
    }
    return FlPointerHit.empty;
  }
}

/// 在手势开始的帧里判定方向，以后只按这条轴投影，包括惯性滚动和中途反向。
final class FlPan {
  const FlPan._(this.allowed, this._axis);
  static const _free = FlPan._(true, null);
  static const _blocked = FlPan._(false, null);
  final bool allowed;
  final Offset? _axis;

  Offset constrain(Offset delta) {
    if (!allowed) return Offset.zero;
    final axis = _axis;
    if (axis == null) return delta;
    return axis * (delta.dx * axis.dx + delta.dy * axis.dy);
  }
}

/// 一个 CSS 视口点命中的指针策略。嵌入文档使用自己的手势规则。
final class FlPointerHit {
  const FlPointerHit._(this._area, this._frames);
  static const empty = FlPointerHit._(null, []);
  final _Area? _area;
  final List<_Area> _frames;
  MouseCursor get cursor => _area?.cursor ?? MouseCursor.defer;
  bool get allowZoom => _area?.zoom ?? true;
  bool get allowCallout => _area?.callout ?? true;
  bool get draggable => _area?.drag ?? false;
  Color? get highlight => _area?.color;

  // pan-left 指向滚动方向，手指在局部画面中向右移动。
  static bool _allows(_AxisRule rule, Offset delta) {
    if (!delta.isFinite || delta == Offset.zero) return false;
    final horizontal = delta.dx.abs() >= delta.dy.abs();
    return switch (horizontal ? rule.x : rule.y) {
      'pan-x' || 'pan-y' => true,
      'pan-left' => delta.dx > 0,
      'pan-right' => delta.dx < 0,
      'pan-up' => delta.dy > 0,
      'pan-down' => delta.dy < 0,
      _ => false,
    };
  }

  // 齐次变换中，局部坐标 u 不变要求 d(X-uW)=0。取该约束的切向量，
  // 可用于斜切、非均匀缩放和三维透视，与视口包围盒的方向无关。
  static Offset? _axis(Matrix4 m, int row, double value) {
    final vector = Offset(m.entry(row, 1) - value * m.entry(3, 1),
        value * m.entry(3, 0) - m.entry(row, 0));
    final length = vector.distance;
    if (!length.isFinite || length == 0) return null;
    return vector / length;
  }

  /// 起点与第一次有效移动均使用 CSS 像素。单向限制只在此处检查一次。
  FlPan beginPan(Offset origin, Offset delta) {
    var rule = _area?.pan;
    if (rule == null) return FlPan._free;
    var a = origin, b = origin + delta;
    var toFrame = Matrix4.identity();
    for (final parent in _frames) {
      for (final plane in [parent.box.plane, parent.frame!.plane]) {
        final start = plane.local(a), end = plane.local(b);
        if (start == null || end == null) return FlPan._blocked;
        a = start;
        b = end;
        toFrame = plane.inverse * toFrame;
      }
    }
    Offset? axis;
    while (rule != null) {
      final start = rule.plane.local(a), end = rule.plane.local(b);
      if (start == null || end == null || !_allows(rule, end - start))
        return FlPan._blocked;
      if (rule.x == null || rule.y == null) {
        final m = rule.plane.inverse * toFrame;
        final along =
            rule.x == null ? _axis(m, 0, start.dx) : _axis(m, 1, start.dy);
        if (along == null) return FlPan._blocked;
        if (axis != null &&
            (along.dx * axis.dy - along.dy * axis.dx).abs() > 1e-9)
          return FlPan._blocked;
        axis = along;
      }
      rule = rule.parent;
    }
    return FlPan._(true, axis);
  }

  bool get restrictsPan => _area?.pan != null;

  void paintHighlight(Canvas canvas) {
    final area = _area;
    final color = highlight;
    if (area == null || color == null || color == const Color(0)) return;
    canvas.save();
    for (final parent in _frames) {
      for (final clip in parent.clips) {
        clip.clip(canvas);
      }
      canvas.transform(parent.box.plane.forward.storage);
      canvas.clipRect(parent.box.rect);
      final frame = parent.frame!;
      canvas.transform(frame.plane.forward.storage);
      canvas.clipRRect(frame.bounds);
    }
    for (final clip in area.clips) {
      clip.clip(canvas);
    }
    canvas.transform(area.box.plane.forward.storage);
    canvas.drawRect(area.box.rect, Paint()..color = color);
    canvas.restore();
  }
}
