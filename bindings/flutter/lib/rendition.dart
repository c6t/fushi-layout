import 'dart:async';
import 'package:flutter/widgets.dart';
import 'flow.dart';
import 'fushi_layout.dart';
import 'session.dart';
import 'spine.dart';
import 'spread.dart';

/// EPUB Reading Systems 3.3 §8.2。固定版式的每个文档有独立的内容视口。
enum FlEpubFlow { paginated, scrolledDoc, scrolledContinuous, fixed }

enum FlEpubSpread { auto, both, none, landscape }

enum FlEpubSide { auto, left, right, center }

enum FlEpubOrientation { auto, portrait, landscape }

/// 按书脊出现位置解析，不按资源路径去重。宿主传入 OPF 全局元数据和当前
/// itemref 的 properties，已将词汇表前缀解析为标准 rendition: 名称。
final class FlRendition {
  const FlRendition._(this.flow, this.viewport, this.center, this.writingMode,
      this.orientation, this.spread, this.side);

  factory FlRendition.resolve({
    Map<String, String> metadata = const {},
    String properties = '',
    String? viewport,
    String? writingMode,
    FlEpubFlow fallback = FlEpubFlow.paginated,
  }) {
    if (fallback == FlEpubFlow.fixed) {
      throw ArgumentError('可重排章节不能用固定版式作为默认流向');
    }
    if (writingMode != null &&
        !const {'horizontal-tb', 'vertical-lr', 'vertical-rl'}
            .contains(writingMode)) {
      throw ArgumentError.value(writingMode, 'writingMode');
    }
    final tokens = properties.trim().split(RegExp(r'\s+')).toSet();
    String value(String key, Set<String> allowed) {
      final prefix = 'rendition:$key-';
      final local = tokens
          .where((t) => t.startsWith(prefix))
          .map((t) => t.substring(prefix.length))
          .where(allowed.contains)
          .toList();
      if (local.length > 1) throw FormatException('重复指定章节的 $key');
      if (local.isNotEmpty) return local.single;
      final global = metadata['rendition:$key']?.trim();
      return global != null && allowed.contains(global) ? global : 'auto';
    }

    final fixed =
        value('layout', {'reflowable', 'pre-paginated'}) == 'pre-paginated';
    // 固定版式连局部的 flow 覆盖也要忽略，内容超出其固有视口时裁剪。
    final flow = fixed
        ? FlEpubFlow.fixed
        : switch (value('flow',
            {'paginated', 'scrolled-continuous', 'scrolled-doc', 'auto'})) {
            'paginated' => FlEpubFlow.paginated,
            'scrolled-continuous' => FlEpubFlow.scrolledContinuous,
            'scrolled-doc' => FlEpubFlow.scrolledDoc,
            _ => fallback,
          };
    final spread = switch (
        value('spread', {'none', 'landscape', 'portrait', 'both', 'auto'})) {
      'none' => FlEpubSpread.none,
      'landscape' => FlEpubSpread.landscape,
      'portrait' || 'both' => FlEpubSpread.both,
      _ => FlEpubSpread.auto,
    };
    final orientation =
        switch (value('orientation', {'auto', 'portrait', 'landscape'})) {
      'landscape' => FlEpubOrientation.landscape,
      'portrait' => FlEpubOrientation.portrait,
      _ => FlEpubOrientation.auto,
    };
    return FlRendition._(
        flow,
        fixed ? _size(viewport) : null,
        tokens.contains('rendition:align-x-center'),
        writingMode,
        orientation,
        spread,
        _side(tokens));
  }

  final FlEpubFlow flow;
  final Size? viewport;
  final bool center;
  final String? writingMode;
  final FlEpubOrientation orientation;
  final FlEpubSpread spread;
  final FlEpubSide side;

  static FlEpubSide _side(Set<String> tokens) {
    final sides = <FlEpubSide>{
      if (tokens.contains('page-spread-left') ||
          tokens.contains('rendition:page-spread-left'))
        FlEpubSide.left,
      if (tokens.contains('page-spread-right') ||
          tokens.contains('rendition:page-spread-right'))
        FlEpubSide.right,
      if (tokens.contains('rendition:page-spread-center')) FlEpubSide.center,
    };
    if (sides.length > 1) throw const FormatException('同一章节指定了多个跨页位置');
    return sides.isEmpty ? FlEpubSide.auto : sides.single;
  }

  bool _startsSecond(bool rtl) =>
      side == (rtl ? FlEpubSide.left : FlEpubSide.right);
  bool get _centered =>
      center || side == FlEpubSide.center || spread == FlEpubSpread.none;

  // EPUB RS 3.3 §8.1.2。首次声明优先，允许取 900px 等值开头的数字。
  static Size _size(String? viewport) {
    final size = <String, double>{};
    final property = RegExp(r'(?:^|[,;\s])\s*(width|height)\s*=\s*([^,;\s]*)',
        caseSensitive: false);
    final leading = RegExp(r'^(?:[0-9]+(?:\.[0-9]*)?|\.[0-9]+)');
    for (final part in property.allMatches(viewport ?? '')) {
      final key = part[1]!.toLowerCase();
      if (size.containsKey(key)) continue;
      final number = double.tryParse(leading.stringMatch(part[2]!) ?? '');
      if (number == null || !number.isFinite || number <= 0) {
        throw const FormatException('固定版式视口尺寸无效');
      }
      size[key] = number;
    }
    if (size.length != 2) throw const FormatException('固定版式缺少视口宽高');
    return Size(size['width']!, size['height']!);
  }

  /// 设备方向由应用控制。视口变化后用新尺寸重新决定能否对开。
  bool paired(Size screen, {bool fallback = false}) =>
      !_centered &&
      switch (spread) {
        FlEpubSpread.auto => fallback,
        FlEpubSpread.landscape => screen.width > screen.height,
        FlEpubSpread.none => false,
        FlEpubSpread.both => true,
      };

  FlSettings settings(FlSettings base) =>
      base.copyWith(size: viewport, mode: writingMode);
}

final class _FixedPage {
  _FixedPage(this.section, this.page, this.session);
  final int section;
  final FlRaster page;
  final FlSession session;

  Future<void> close() async {
    page.image.dispose();
    await session.close();
  }
}

/// 使用书脊位置而非文件名配对。跨过非线性附录，但不跨连续流、单页和方向改变的边界。
typedef _Slots = ({int first, int? second});

/// 一个已打开的阅读视口只持有当前模式所需的原生会话。
final class FlRenditionScreen {
  FlRenditionScreen._(this._rules, this._section, this.reverse,
      {this.pages,
      this.scroll,
      List<_FixedPage> fixed = const [],
      this.fixedPaired = false})
      : _fixed = fixed;
  final List<FlRendition> _rules;
  final int _section;
  final FlSpineReader? pages;
  final FlFlowReader? scroll;
  final bool reverse, fixedPaired;
  final List<_FixedPage> _fixed;
  int get section => scroll?.current?.section ?? _section;
  FlRendition get rendition => _rules[section];
  FlRaster? get fixed => _fixed.isEmpty
      ? null
      : _fixed.firstWhere((p) => p.section == section).page;

  FlRaster? _slot(bool right) {
    if (_fixed.isEmpty || (!fixedPaired && right)) return null;
    if (!fixedPaired) return _fixed.first.page;
    final blank = _rules[_fixed.first.section]._startsSecond(reverse);
    if (right == (reverse != blank)) return _fixed.first.page;
    return _fixed.length == 2 ? _fixed.last.page : null;
  }

  FlRaster? get left => _slot(false);
  FlRaster? get right => _slot(true);

  Future<void> _close() => Future.wait([
        for (final frame in _fixed) frame.close(),
        if (pages != null) pages!.close(),
        if (scroll != null) scroll!.close(),
      ]);
}

/// 在同一条书脊上切换原生分页、连续滚动、分章滚动与固定视口。
/// 阅读顺序始终按书脊，段内滚动沿根元素的块轴。
final class FlRenditionReader {
  FlRenditionReader({
    required this.spine,
    required this.source,
    required this.settings,
    required List<FlRendition> renditions,
    this.reverse,
    this.paired = false,
    Size? screen,
  })  : screen = screen ?? settings.size,
        renditions = List.unmodifiable(renditions) {
    if (spine.items.length != renditions.length) {
      throw ArgumentError('每个书脊位置都需要一份呈现策略');
    }
  }
  final FlSpine spine;
  final FlSpineSource source;
  final List<FlRendition> renditions;
  final FlSettings settings;
  final Size screen;
  final bool? reverse;
  final bool paired;
  FlRenditionScreen? _current;
  FlRenditionScreen? get current => _current;
  Future<void>? _closing;
  Future<void> _tail = Future.value();
  bool _closed = false;

  Future<FlRenditionScreen> _serial(Future<FlRenditionScreen> Function() run) {
    if (_closed) throw StateError('阅读会话已关闭');
    final next = _tail.then((_) async {
      if (_closed) throw StateError('阅读会话已关闭');
      return run();
    });
    _tail = next.then<void>((_) {}, onError: (Object _) {});
    return next;
  }

  bool _join(int from, int to) {
    final a = renditions[from], b = renditions[to];
    return a.flow == FlEpubFlow.scrolledContinuous &&
        a.flow == b.flow &&
        a.orientation == b.orientation &&
        (a.writingMode ?? settings.mode) == (b.writingMode ?? settings.mode);
  }

  bool _rtl(int n) =>
      reverse ?? (renditions[n].writingMode ?? settings.mode) == 'vertical-rl';
  bool _paired(int n) => renditions[n].paired(screen, fallback: paired);
  late final Map<int, _Slots> _slots = _plan();

  Map<int, _Slots> _plan() {
    final slots = <int, _Slots>{};
    int? pending;
    for (final (n, item) in spine.items.indexed) {
      if (!item.linear) continue;
      final rule = renditions[n];
      if (rule.flow != FlEpubFlow.fixed || !_paired(n)) {
        pending = null;
        continue;
      }
      final rtl = _rtl(n);
      final second = rule._startsSecond(rtl);
      if (pending != null &&
          _rtl(pending) == rtl &&
          renditions[pending].orientation == rule.orientation &&
          (rule.side == FlEpubSide.auto || second)) {
        slots[n] = slots[pending] = (first: pending, second: n);
        pending = null;
      } else {
        pending = second ? null : n;
      }
    }
    return slots;
  }

  Future<_FixedPage> _loadPage(int n) async {
    final item = spine.items[n];
    final view = renditions[n].settings(settings);
    final input = await source.load(item, view);
    if (_closed) throw StateError('阅读会话已关闭');
    final session = FlSession(await source.connect(item));
    try {
      final page = await item.loadInto(session, input, view);
      return _FixedPage(n, page, session);
    } catch (_) {
      await session.close();
      rethrow;
    }
  }

  Future<FlRenditionScreen> _fixed(int n) async {
    final slots = _slots[n] ?? (first: n, second: null);
    final frames = <_FixedPage>[];
    try {
      frames.add(await _loadPage(slots.first));
      if (slots.second case final int next) {
        if (_closed) throw StateError('阅读会话已关闭');
        frames.add(await _loadPage(next));
      }
      return FlRenditionScreen._(renditions, n, _rtl(n),
          fixed: frames, fixedPaired: _paired(n));
    } catch (_) {
      await Future.wait(frames.map((p) => p.close()));
      rethrow;
    }
  }

  Future<FlRenditionScreen> _build(int n, bool end) async {
    final rule = renditions[n];
    final view = rule.settings(settings);
    switch (rule.flow) {
      case FlEpubFlow.fixed:
        return _fixed(n);
      case FlEpubFlow.paginated:
        final pages = FlSpineReader(
            spine: spine,
            connect: source.connect,
            load: source.load,
            settings: view,
            reverse: reverse,
            leadingBlank: rule._startsSecond(_rtl(n)),
            paired: _paired(n));
        try {
          await pages.show(section: n, end: end);
          return FlRenditionScreen._(
              renditions, n, pages.current!.spread.reverse,
              pages: pages);
        } catch (_) {
          await pages.close();
          rethrow;
        }
      case FlEpubFlow.scrolledDoc:
      case FlEpubFlow.scrolledContinuous:
        final scroll = FlFlowReader(
            spine: spine,
            connect: source.connect,
            load: source.load,
            settings: view,
            canJoin: _join);
        try {
          await scroll.open(section: n, end: end);
          return FlRenditionScreen._(renditions, n, _rtl(n), scroll: scroll);
        } catch (_) {
          await scroll.close();
          rethrow;
        }
    }
  }

  Future<FlRenditionScreen> _switchTo(int n, {bool end = false}) async {
    final next = await _build(n, end);
    if (_closed) {
      await next._close();
      throw StateError('阅读会话已关闭');
    }
    final old = _current;
    _current = next;
    await old?._close();
    return next;
  }

  Future<FlRenditionScreen> open({int? section}) =>
      _serial(() => _switchTo(section ?? spine.adjacent(-1, true)!));

  Future<FlRenditionScreen> scrollBy(double delta) => _serial(() async {
        final page = current;
        final reader = page?.scroll;
        if (page == null || reader == null) throw StateError('当前条目不可滚动');
        await reader.scrollBy(delta);
        return page;
      });

  /// 分章滚动时，滚轮停在章末，显式翻页才换章。连续滚动在固定版式前停下。
  Future<FlRenditionScreen> turn(bool forward) => _serial(() async {
        final current = _current;
        if (current == null) throw StateError('尚未打开章节');
        final pages = current.pages, scroll = current.scroll;
        var n = current.section;
        if (pages != null) {
          final spread = pages.current!.spread;
          if ((forward ? spread.next : spread.previous) != null) {
            await pages.turn(forward);
            return current;
          }
        } else if (scroll != null &&
            current.rendition.flow == FlEpubFlow.scrolledContinuous) {
          final view = scroll.current!;
          if (!(forward ? view.atEnd : view.atStart)) {
            await scroll.scrollBy(forward ? scroll.extent : -scroll.extent);
            return current;
          }
          n = (forward ? view.slices.last : view.slices.first).section;
        }
        if (current._fixed.isNotEmpty) {
          n = (forward ? current._fixed.last : current._fixed.first).section;
        }
        final target = spine.adjacent(n, forward);
        if (target == null) return current;
        return _switchTo(target, end: !forward);
      });

  Future<void> close() => _closing ??= _shutdown();

  Future<void> _shutdown() async {
    _closed = true;
    await _tail;
    final old = _current;
    _current = null;
    await old?._close();
  }
}

/// 只移动最终页面，不更改字宽、页宽或分页断点。坐标转换由同一个组件树承担。
final class FlRenditionView extends StatelessWidget {
  const FlRenditionView(
      {super.key,
      required this.screen,
      required this.onTurn,
      required this.onScroll,
      this.gap = 16});
  final FlRenditionScreen screen;
  final ValueChanged<bool> onTurn;
  final ValueChanged<double> onScroll;
  final double gap;

  Widget _fixed() {
    final first = screen.fixed!;
    Widget panel(FlRaster? page) => page == null
        ? SizedBox.fromSize(size: first.size)
        : FlRasterSurface(
            raster: page,
            readingOrder:
                screen._fixed.indexWhere((e) => identical(e.page, page)));
    return _TurnArea(
        reverse: screen.reverse,
        onTurn: onTurn,
        child: FittedBox(
            fit: BoxFit.contain,
            child: FocusTraversalGroup(
                policy: OrderedTraversalPolicy(),
                child: Row(
                    mainAxisSize: MainAxisSize.min,
                    textDirection: TextDirection.ltr,
                    children: [
                      panel(screen.left),
                      if (screen.fixedPaired) panel(screen.right)
                    ]))));
  }

  Widget _content() {
    final scroll = screen.scroll;
    if (screen.fixed != null) return _fixed();
    if (scroll != null) {
      return _TurnArea(
          reverse: screen.reverse,
          vertical: scroll.vertical,
          onTurn: onTurn,
          child: FlFlowView(
              reader: scroll,
              viewport: scroll.current!,
              lockAxis: true,
              onScroll: onScroll));
    }
    final spread = screen.pages!.current!.spread;
    final width = spread.paired ? 2 * spread.width + gap : spread.width;
    final child = FlSpreadView(
        spread: spread,
        gap: gap,
        onBoundary: onTurn,
        onTurn: (index) => onTurn(index > spread.first.index));
    return Align(
        alignment: screen.rendition._centered
            ? Alignment.center
            : AlignmentDirectional.centerStart,
        child: SizedBox(width: width, height: spread.height, child: child));
  }

  @override
  Widget build(BuildContext context) {
    final orientation = screen.rendition.orientation;
    if (orientation == FlEpubOrientation.auto) return _content();
    // 仅在当前视口内旋转。无需改动应用或设备的全局方向。
    return LayoutBuilder(builder: (_, bounds) {
      final landscape = bounds.maxWidth > bounds.maxHeight;
      final rotate = bounds.hasBoundedWidth &&
          bounds.hasBoundedHeight &&
          bounds.maxWidth != bounds.maxHeight &&
          landscape != (orientation == FlEpubOrientation.landscape);
      return RotatedBox(quarterTurns: rotate ? 1 : 0, child: _content());
    });
  }
}

class _TurnArea extends StatefulWidget {
  const _TurnArea(
      {required this.reverse,
      this.vertical = false,
      required this.onTurn,
      required this.child});
  final bool reverse, vertical;
  final ValueChanged<bool> onTurn;
  final Widget child;

  @override
  State<_TurnArea> createState() => _TurnAreaState();
}

class _TurnAreaState extends State<_TurnArea> {
  double drag = 0;

  void _start(DragStartDetails _) => drag = 0;
  void _move(DragUpdateDetails d) => drag += d.primaryDelta ?? 0;
  void _finish(DragEndDetails d) {
    final area = context.size!;
    final length = widget.vertical ? area.height : area.width;
    final speed = d.primaryVelocity ?? 0;
    final delta = drag.abs() >= length * 0.1
        ? drag
        : speed.abs() >= 400
            ? speed
            : 0;
    drag = 0;
    if (delta != 0)
      widget.onTurn((delta < 0) != (widget.reverse && !widget.vertical));
  }

  @override
  Widget build(BuildContext context) => GestureDetector(
        behavior: HitTestBehavior.opaque,
        onHorizontalDragStart: widget.vertical ? null : _start,
        onHorizontalDragUpdate: widget.vertical ? null : _move,
        onHorizontalDragEnd: widget.vertical ? null : _finish,
        onVerticalDragStart: widget.vertical ? _start : null,
        onVerticalDragUpdate: widget.vertical ? _move : null,
        onVerticalDragEnd: widget.vertical ? _finish : null,
        child: widget.child,
      );
}
