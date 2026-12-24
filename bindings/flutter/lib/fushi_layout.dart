/// Flutter 宿主原型。正文位图由调用者持有，生命周期必须覆盖控件使用时间。
library;

import 'dart:ui' as ui;
import 'package:flutter/widgets.dart';
import 'package:flutter/services.dart' show KeyDownEvent, LogicalKeyboardKey;
import 'package:flutter/gestures.dart';
import 'package:flutter/semantics.dart';

part 'highlight.dart';
part 'pointer.dart';

typedef FlVersion = ({int document, int revision});
typedef FlTap = void Function(FlVersion version, Offset cssPoint);

/// 只携带可朗读内容与元素路径。宿主负责在用户激活时校验版本和导航权限。
final class FlReadingNode {
  const FlReadingNode._(this.label, this.path, this.bounds, this.role,
      this.level, this.buttonEnabled);

  /// 普通阅读节点为 null。按钮可用性由当前帧的宿主状态决定。
  final bool? buttonEnabled;
  final String label, path, role;
  final int level;
  final Rect bounds;
  factory FlReadingNode.fromJson(Object? entry) {
    if (entry
        case {
          'label': String label,
          'path': String path,
          'role': String role,
          'level': int level,
          'rect': {'x': num x, 'y': num y, 'width': num w, 'height': num h}
        }) {
      if (label.trim().isNotEmpty &&
          const {'text', 'link', 'image', 'heading'}.contains(role) &&
          (role == 'heading' ? level >= 1 && level <= 6 : level == 0) &&
          w > 0 &&
          h > 0 &&
          [x, y, w, h, x + w, y + h].every((num n) => n.isFinite)) {
        bool? enabled;
        if (entry.containsKey('control')) {
          if (entry['control'] case {'kind': 'button', 'enabled': bool value}
              when role == 'text' && path.isNotEmpty) {
            enabled = value;
          } else {
            throw const FormatException('无效的阅读控件');
          }
        }
        return FlReadingNode._(
            label,
            path,
            Rect.fromLTWH(
                x.toDouble(), y.toDouble(), w.toDouble(), h.toDouble()),
            role,
            level,
            enabled);
      }
    }
    throw const FormatException('无效的阅读节点');
  }
}

/// 文档加载后经过的时间。next 为空表示没有需要推进的任务。
typedef FlTimeline = ({Duration elapsed, Duration? next});

/// 用户滚动到达边界后的反馈。remaining 是可传到宿主的 CSS 像素量。
/// allowX / allowY 指示对应方向可显示局部边缘反馈，不授权导航。
typedef FlOverscroll = ({Offset remaining, bool allowX, bool allowY});

FlOverscroll _readOverscroll(Object? value) {
  if (value
      case {
        'remaining': [num x, num y],
        'affordance': [bool allowX, bool allowY],
      }) {
    if (x.isFinite && y.isFinite && (allowX || x == 0) && (allowY || y == 0)) {
      return (
        remaining: Offset(x.toDouble(), y.toDouble()),
        allowX: allowX,
        allowY: allowY
      );
    }
  }
  throw const FormatException('无效的滚动边界回复');
}

/// 解析帧元数据，在第一帧之前拒绝错误协议、缩放和尺寸。
final class FlRaster {
  FlRaster.fromFrame(this.version, this.image, Map<String, dynamic> frame) {
    if (frame['schema'] != 'fl-display/2' ||
        version.document <= 0 ||
        version.revision < 0) {
      throw const FormatException('不支持的绘制帧或文档版本');
    }
    if (frame['viewport'] case [num w, num h]) {
      final Object? d = frame['dpr'];
      if (d is num &&
          d.isFinite &&
          d > 0 &&
          w.isFinite &&
          h.isFinite &&
          w > 0 &&
          h > 0 &&
          (w * d).isFinite &&
          (h * d).isFinite &&
          (w * d).round() == image.width &&
          (h * d).round() == image.height) {
        size = Size(w.toDouble(), h.toDouble());
        dpr = d.toDouble();
        if (frame['scroll'] case [num x, num y]) {
          if (frame['limits']
              case [[num left, num right], [num top, num bottom]]) {
            if (![x, y, left, right, top, bottom]
                    .every((num v) => v.isFinite) ||
                x < left ||
                x > right ||
                y < top ||
                y > bottom) {
              throw const FormatException('视口滚动范围非法');
            }
            offset = Offset(x.toDouble(), y.toDouble());
            limits = Rect.fromLTRB(left.toDouble(), top.toDouble(),
                right.toDouble(), bottom.toDouble());
          } else {
            throw const FormatException('缺少视口滚动范围');
          }
        } else if (frame.containsKey('scroll') || frame.containsKey('limits')) {
          throw const FormatException('视口滚动数据不完整');
        } else {
          offset = Offset.zero;
          limits = Rect.zero;
        }
        overscroll = frame.containsKey('overscroll')
            ? _readOverscroll(frame['overscroll'])
            : null;
        final clock = frame['timeline'];
        if (clock == null) {
          timeline = null;
        } else if (clock case {'elapsed_ms': int now, 'next_ms': final next}) {
          if (now < 0 ||
              now > 9005499254740991 ||
              (next != null &&
                  (next is! int || next <= now || next > 9007199254740991))) {
            throw const FormatException('实时帧时间非法');
          }
          timeline = (
            elapsed: Duration(milliseconds: now),
            next: next is int ? Duration(milliseconds: next) : null
          );
        } else {
          throw const FormatException('缺少实时帧时间');
        }
        _pointers = frame.containsKey('pointer')
            ? FlPointerLayer.parse(frame['pointer'])
            : null;
        final Object? nodes = frame['semantics'] ?? const [];
        if (nodes is! List) throw const FormatException('阅读节点应为数组');
        semantics =
            List<FlReadingNode>.unmodifiable(nodes.map(FlReadingNode.fromJson));
        return;
      }
    }
    throw const FormatException('绘制帧与位图尺寸不符');
  }
  final FlVersion version;
  final ui.Image image;
  late final FlPointerLayer? _pointers;
  bool get hasPointerStyles => _pointers != null;
  FlPointerHit pointerAt(Offset cssPoint) => size.contains(cssPoint)
      ? _pointers?.hit(cssPoint) ?? FlPointerHit.empty
      : FlPointerHit.empty;

  late final List<FlReadingNode> semantics;
  late final FlTimeline? timeline;

  /// 只属于发起滚动的那次请求，普通帧没有边界反馈。
  late final FlOverscroll? overscroll;
  late final Offset offset;
  late final Rect limits;
  late final Size size;
  late final double dpr;
}

class FlView extends StatefulWidget {
  const FlView(
      {super.key,
      required this.raster,
      this.overlay,
      this.onTap,
      this.onLongPress,
      this.onDrag,
      this.onScroll,
      this.onScrollAt,
      this.onActivateLink,
      this.onActivateButton,
      this.controller});
  final FlRaster raster;
  final FlOverlay? overlay;
  final FlTap? onTap;

  /// 长按唤起宿主默认菜单，受触摸呼出策略控制。普通点击和无障碍激活不受影响。
  final FlTap? onLongPress;

  /// 鼠标拖动事件的坐标使用 CSS 像素。只有允许拖动的目标会触发。
  final FlDrag? onDrag;

  /// 设置时滚轮交由宿主处理文档滚动，缩放仍可用双指手势。
  final void Function(FlVersion version, Offset cssDelta)? onScroll;

  /// 滚轮命中点与增量都经过视图和祖先变换，坐标单位为 CSS 像素。
  /// 需要处理嵌套滚动口时设置它。与 onScroll 同时提供时只调用本回调。
  final void Function(FlVersion version, Offset cssPoint, Offset cssDelta)?
      onScrollAt;
  final void Function(FlVersion version, String path)? onActivateLink;
  final void Function(FlVersion version, String path)? onActivateButton;
  final TransformationController? controller;
  @override
  State<FlView> createState() => _FlViewState();
}

final class _PressedPainter extends CustomPainter {
  const _PressedPainter(this.hit);
  final FlPointerHit hit;
  @override
  void paint(Canvas canvas, Size size) {
    canvas.clipRect(Offset.zero & size);
    hit.paintHighlight(canvas);
  }

  @override
  bool shouldRepaint(_PressedPainter oldDelegate) => hit != oldDelegate.hit;
}

/// 只通知宿主被允许的鼠标拖放。载荷、目标检查和平台拖放由宿主负责。
enum FlDragPhase { start, update, end, cancel }

typedef FlDrag = void Function(
    FlVersion version, FlDragPhase phase, Offset cssPoint);

final class _Contact {
  _Contact(this.event, this.origin, this.hit);
  final PointerDownEvent event;
  final Offset origin;
  final FlPointerHit hit;
  bool dragging = false;
  late Offset last = origin;
  bool get direct => switch (event.kind) {
        ui.PointerDeviceKind.touch ||
        ui.PointerDeviceKind.stylus ||
        ui.PointerDeviceKind.invertedStylus =>
          true,
        _ => false
      };
}

// 只在 InteractiveViewer 写入时过滤。外部设置书签、辅助放大等操作不走触摸限制。
// 手指抬起后惯性动画仍使用上一次判定，直到新手势、指针滚轮或外部控制器接管。
final class _ViewTransform extends TransformationController {
  _ViewTransform(this.source) : super(source.value) {
    source.addListener(_sync);
  }
  final TransformationController source;
  _Contact? contact;
  FlPan? _pan;
  bool _scaling = false;
  bool _publishing = false;
  bool zoom = true;
  bool drag = false;

  void start(_Contact? target) {
    contact = target;
    _pan = null;
    _scaling = false;
    zoom = target == null || !target.direct || target.hit.allowZoom;
    drag = false;
  }

  void _sync() {
    if (_publishing) return;
    start(null);
    super.value = source.value;
  }

  @override
  void dispose() {
    source.removeListener(_sync);
    super.dispose();
  }

  void choosePan(Offset local) {
    final c = contact;
    if (c == null || !c.direct || _pan != null) return;
    final delta = toScene(local) - toScene(c.event.localPosition);
    if (delta != Offset.zero) {
      _pan = c.hit.beginPan(c.origin, delta);
    }
  }

  Matrix4 _filter(Matrix4 next) {
    if (drag) return value;
    final c = contact;
    if (c == null || !c.direct) return next;
    final scale = value.getMaxScaleOnAxis();
    if (next.getMaxScaleOnAxis() != scale) {
      _scaling = true;
    }
    if (_scaling) return zoom ? next : value;
    if (!c.hit.restrictsPan) return next;
    final dx = next.entry(0, 3) - value.entry(0, 3);
    final dy = next.entry(1, 3) - value.entry(1, 3);
    if (dx == 0 && dy == 0) return next;
    final raw = Offset(dx, dy);
    final lock = _pan ??= c.hit.beginPan(c.origin, raw / scale);
    if (!lock.allowed) return value;
    final projected = lock.constrain(raw);
    // 交互控件已将位移限制在可见范围。斜轴投影若越过边界，按相同比例缩短两分量。
    final constrained = _bound(projected, next);
    return Matrix4.copy(next)
      ..setEntry(0, 3, value.entry(0, 3) + constrained.dx)
      ..setEntry(1, 3, value.entry(1, 3) + constrained.dy);
  }

  Size? viewport;
  Size? page;
  Offset _bound(Offset d, Matrix4 next) {
    if (viewport == null || page == null) return d;
    final scale = next.getMaxScaleOnAxis();
    double allowed(double delta, double origin, double view, double content) {
      if (delta == 0) return 1;
      final limit = delta > 0
          ? 0.0
          : (view - content * scale).clamp(double.negativeInfinity, 0.0);
      return ((limit - origin) / delta).clamp(0.0, 1.0);
    }

    final x = allowed(d.dx, value.entry(0, 3), viewport!.width, page!.width);
    final y = allowed(d.dy, value.entry(1, 3), viewport!.height, page!.height);
    return d * (x < y ? x : y);
  }

  @override
  set value(Matrix4 next) {
    final filtered = _filter(next);
    if (filtered == value) return;
    super.value = filtered;
    _publishing = true;
    try {
      source.value = filtered;
    } finally {
      _publishing = false;
    }
    if (source.value != filtered) _sync();
  }
}

class _FlViewState extends State<FlView> {
  final TransformationController _local = TransformationController();
  TransformationController get _controller => widget.controller ?? _local;
  late _ViewTransform _transform;
  final Map<int, _Contact> _contacts = {};
  FlVersion? _owner;
  FlPointerHit? _pressed;
  final _mouse = ValueNotifier<Offset?>(null);

  @override
  void initState() {
    super.initState();
    _transform = _ViewTransform(_controller);
  }

  @override
  void didUpdateWidget(FlView oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.controller != widget.controller) {
      _transform.dispose();
      _transform = _ViewTransform(_controller);
    }
    final old = oldWidget.raster.version;
    final now = widget.raster.version;
    final reset = old.document != now.document ||
        oldWidget.controller != widget.controller;
    if (reset || old != now || widget.onDrag == null) {
      _cancelDrag(oldWidget);
    }
    // Pointer Events §8.2。换帧会使点击和脚本载荷失效，但同一文档已起步的
    // 平移或缩放继续用起点策略，不能因样式更新而改变手势。
    if (reset || old != now) _pressed = null;
    if (reset) {
      _contacts.clear();
      _owner = null;
      _transform.start(null);
    }
    _transform.page = widget.raster.size;
    if (old.document != now.document && widget.controller == null) {
      _local.value = Matrix4.identity();
    }
  }

  void _cancelDrag(FlView view) {
    final callback = view.onDrag;
    if (callback == null) return;
    for (final c in _contacts.values) {
      if (!c.dragging) continue;
      c.dragging = false;
      final version = view.raster.version;
      WidgetsBinding.instance.addPostFrameCallback((_) {
        callback(version, FlDragPhase.cancel, c.last);
      });
    }
  }

  @override
  void dispose() {
    _cancelDrag(widget);
    _transform.dispose();
    _mouse.dispose();
    _local.dispose();
    super.dispose();
  }

  void _point(Offset local, FlTap? callback) {
    if (_owner != widget.raster.version) return;
    final Offset css = _controller.toScene(local);
    if (widget.raster.size.contains(css))
      callback?.call(widget.raster.version, css);
  }

  void _down(PointerDownEvent event) {
    final point = _controller.toScene(event.localPosition);
    final hit = widget.raster.pointerAt(point);
    final contact = _Contact(event, point, hit);
    if (_contacts.isEmpty) {
      _owner = widget.raster.version;
      _transform.start(contact);
      if (contact.direct && hit.highlight != null) {
        setState(() => _pressed = hit);
      }
    } else {
      _release();
      if (contact.direct && !hit.allowZoom) _transform.zoom = false;
    }
    _contacts[event.pointer] = contact;
    _transform.viewport = context.size;
    _transform.page = widget.raster.size;
  }

  void _release() {
    if (_pressed != null) setState(() => _pressed = null);
  }

  void _move(PointerMoveEvent event) {
    final c = _contacts[event.pointer];
    if (c == null || _contacts.length != 1) return;
    final delta = event.localPosition - c.event.localPosition;
    if (!c.dragging &&
        delta.distance <= (c.direct ? kTouchSlop : kPrecisePointerHitSlop))
      return;
    _release();
    _transform.choosePan(event.localPosition);
    final callback = widget.onDrag;
    if (callback == null ||
        _owner != widget.raster.version ||
        !c.hit.draggable ||
        event.kind != ui.PointerDeviceKind.mouse ||
        c.event.buttons & kPrimaryMouseButton == 0) return;
    if (!c.dragging) {
      c.dragging = true;
      _transform.drag = true;
      callback(widget.raster.version, FlDragPhase.start, c.origin);
    }
    c.last = _controller.toScene(event.localPosition);
    callback(widget.raster.version, FlDragPhase.update, c.last);
  }

  void _end(PointerEvent event) {
    final c = _contacts.remove(event.pointer);
    _release();
    if (c == null || !c.dragging) return;
    final phase =
        event is PointerCancelEvent ? FlDragPhase.cancel : FlDragPhase.end;
    widget.onDrag?.call(
        widget.raster.version, phase, _controller.toScene(event.localPosition));
  }

  void _longPress(LongPressStartDetails details) {
    final c = _transform.contact;
    if (c != null && c.direct && !c.hit.allowCallout) return;
    _point(details.localPosition, widget.onLongPress);
  }

  bool get _routesScroll =>
      widget.onScrollAt != null || widget.onScroll != null;

  void _signal(PointerSignalEvent event) {
    if (!_routesScroll || event is! PointerScrollEvent) return;
    final at = widget.onScrollAt;
    final legacy = widget.onScroll;
    final page = widget.raster;
    final point = _controller.toScene(event.localPosition);
    if (at != null && !page.size.contains(point)) return;
    final delta = _controller.toScene(PointerEvent.transformPosition(
            event.transform, event.position + event.scrollDelta)) -
        point;
    if (!point.isFinite || !delta.isFinite) return;
    GestureBinding.instance.pointerSignalResolver.register(event,
        (PointerSignalEvent _) {
      if (!mounted || widget.raster.version != page.version) return;
      if (at != null) {
        at(page.version, point, delta);
      } else {
        legacy?.call(page.version, delta);
      }
    });
  }

  @override
  Widget build(BuildContext context) {
    final page = widget.raster;
    final overlay = widget.overlay;
    if (overlay != null && overlay.version != page.version) {
      throw StateError('高亮与帧的版本不同');
    }
    Widget surface = FlRasterSurface(
        raster: page,
        overlay: overlay,
        onActivateLink: widget.onActivateLink,
        onActivateButton: widget.onActivateButton);
    if (page.hasPointerStyles) {
      surface = CustomPaint(
          foregroundPainter:
              _pressed == null ? null : _PressedPainter(_pressed!),
          child: surface);
    }
    final viewer = InteractiveViewer(
        // 滚轮信号先到达子控件，外层 Listener 收到时第一次缩放已经结束。
        // 无在按触点的交互开始时，在写入变换矩阵之前解除上次触摸留下的惯性限制。
        onInteractionStart: (d) {
          if (d.pointerCount == 0 && _contacts.isEmpty) _transform.start(null);
        },
        scaleFactor:
            !_routesScroll ? kDefaultMouseScrollToScaleFactor : double.infinity,
        trackpadScrollCausesScale: _routesScroll,
        constrained: false,
        alignment: Alignment.topLeft,
        transformationController: _transform,
        minScale: 1,
        maxScale: 5,
        child: surface);
    final listener = Listener(
      onPointerSignal: _signal,
      onPointerDown: _down,
      onPointerMove: _move,
      onPointerUp: _end,
      onPointerCancel: _end,
      onPointerPanZoomStart: (_) => _transform.start(null),
      child: viewer,
    );
    final input = ListenableBuilder(
        listenable: Listenable.merge([_controller, _mouse]),
        child: listener,
        builder: (context, child) => MouseRegion(
            cursor: _mouse.value == null
                ? MouseCursor.defer
                : page.pointerAt(_controller.toScene(_mouse.value!)).cursor,
            onEnter: (e) => _mouse.value = e.localPosition,
            onHover: (e) => _mouse.value = e.localPosition,
            onExit: (_) => _mouse.value = null,
            child: child));
    return GestureDetector(
      key: ValueKey((page.version.document, _controller)),
      excludeFromSemantics: true,
      onTapUp: widget.onTap == null
          ? null
          : (d) => _point(d.localPosition, widget.onTap),
      onLongPressStart: widget.onLongPress == null ? null : _longPress,
      child: input,
    );
  }
}

/// 不安装手势或缩放的位图、语义与选区表面，供连续跨章视口和单章视图共用。
class FlRasterSurface extends StatelessWidget {
  const FlRasterSurface(
      {super.key,
      required this.raster,
      this.overlay,
      this.onActivateLink,
      this.onActivateButton,
      this.readingNodes,
      this.readingOrder});
  final List<FlReadingNode>? readingNodes;
  final int? readingOrder;
  final FlRaster raster;
  final FlOverlay? overlay;
  final void Function(FlVersion version, String path)? onActivateLink;
  final void Function(FlVersion version, String path)? onActivateButton;
  @override
  Widget build(BuildContext context) {
    final page = raster;
    final overlay = this.overlay;
    if (overlay != null && overlay.version != page.version)
      throw StateError('高亮与帧的版本不同');
    return SizedBox.fromSize(
        size: page.size,
        child: ClipRect(
            child: Stack(fit: StackFit.expand, children: [
          RepaintBoundary(
              child: RawImage(
                  image: page.image,
                  scale: page.dpr,
                  fit: BoxFit.none,
                  alignment: Alignment.topLeft,
                  filterQuality: FilterQuality.low)),
          if (overlay != null)
            IgnorePointer(
                child: CustomPaint(painter: _HighlightPainter(overlay))),
          FlReadingLayer(
              nodes: readingNodes ?? page.semantics,
              order: readingOrder,
              onActivateButton: onActivateButton == null
                  ? null
                  : (path) => onActivateButton!(page.version, path),
              onActivateLink: onActivateLink == null
                  ? null
                  : (path) => onActivateLink!(page.version, path)),
        ])));
  }
}

class _HighlightPainter extends CustomPainter {
  _HighlightPainter(this.overlay);
  final FlOverlay overlay;
  @override
  void paint(Canvas canvas, Size size) {
    for (final layer in overlay._layers) {
      canvas.drawPath(layer.path, Paint()..color = layer.color);
    }
  }

  @override
  bool shouldRepaint(_HighlightPainter oldDelegate) =>
      overlay != oldDelegate.overlay;
}

/// 页面之间按阅读序号排列，页面内部按 DOM 顺序。原始 URL 不进入语义树。
class FlReadingLayer extends StatelessWidget {
  const FlReadingLayer(
      {super.key,
      required this.nodes,
      this.order,
      this.onActivateLink,
      this.onActivateButton});
  final List<FlReadingNode> nodes;
  final int? order;
  final ValueChanged<String>? onActivateLink;
  final ValueChanged<String>? onActivateButton;

  VoidCallback? _activation(FlReadingNode node) {
    final callback = node.buttonEnabled == true
        ? onActivateButton
        : node.role == 'link'
            ? onActivateLink
            : null;
    return callback == null ? null : () => callback(node.path);
  }

  @override
  Widget build(BuildContext context) {
    if (nodes.isEmpty) return const SizedBox.shrink();
    final children = Stack(fit: StackFit.expand, children: [
      for (final (i, node) in nodes.indexed)
        Positioned.fromRect(
            rect: node.bounds,
            child: _ReadingTarget(
                key: ValueKey((order, node.path, i)),
                node: node,
                index: i,
                focusOrder:
                    order == null ? null : order! + i / (nodes.length + 1),
                activate: _activation(node)))
    ]);
    if (order == null) return children;
    return Semantics(
        container: true,
        explicitChildNodes: true,
        sortKey: OrdinalSortKey(order!.toDouble()),
        child: children);
  }
}

class _ReadingTarget extends StatelessWidget {
  const _ReadingTarget(
      {super.key,
      required this.node,
      required this.index,
      required this.focusOrder,
      required this.activate});
  final FlReadingNode node;
  final int index;
  final double? focusOrder;
  final VoidCallback? activate;

  Widget _semantics(bool? focused) => Semantics(
      container: true,
      sortKey: OrdinalSortKey(index.toDouble()),
      label: node.label,
      headingLevel: node.role == 'heading' ? node.level : null,
      link: node.role == 'link',
      button: node.buttonEnabled != null,
      enabled: node.buttonEnabled,
      image: node.role == 'image',
      onTap: activate,
      focusable: focused == null ? null : true,
      focused: focused,
      child: focused == true
          ? DecoratedBox(
              decoration: BoxDecoration(
                  border: Border.all(color: const Color(0xff008477), width: 2)))
          : const SizedBox.expand());

  @override
  Widget build(BuildContext context) {
    // 单页也允许键盘激活按钮。禁用项可被朗读，但不能接收键盘事件。
    if (node.buttonEnabled == false ||
        (focusOrder == null && activate == null)) {
      return _semantics(null);
    }
    final target = Focus(
        includeSemantics: false,
        onKeyEvent: (_, event) {
          if (activate != null &&
              event is KeyDownEvent &&
              (event.logicalKey == LogicalKeyboardKey.enter ||
                  event.logicalKey == LogicalKeyboardKey.space)) {
            activate!();
            return KeyEventResult.handled;
          }
          return KeyEventResult.ignored;
        },
        child: Builder(
            builder: (context) =>
                _semantics(Focus.of(context).hasPrimaryFocus)));
    if (focusOrder == null) return target;
    return FocusTraversalOrder(
        order: NumericFocusOrder(focusOrder!), child: target);
  }
}
