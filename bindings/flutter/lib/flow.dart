import 'dart:async';
import 'dart:math' as math;
import 'dart:ui' as ui;
import 'package:flutter/widgets.dart';
import 'package:flutter/gestures.dart';
import 'fushi_layout.dart';
import 'session.dart';
import 'spine.dart';

/// 同一视口内的一段。clip 和 shift 为视口 CSS 坐标，visible 是章内位图的逻辑区间。
final class FlFlowSlice {
  const FlFlowSlice._(this.section, this.raster, this.clip, this.shift,
      this.visible, this.start, this.end, this.semantics);
  final List<FlReadingNode> semantics;
  final int section;
  final FlRaster raster;
  final ui.Rect clip;
  final ui.Offset shift;
  final ({double start, double end}) visible;
  final double start, end;
}

final class FlFlowViewport {
  const FlFlowViewport._(this.slices, this.section, this.sequence, this.atStart,
      this.atEnd, this.offset,
      {this.fragment, this.target});
  final String? fragment;
  final FlFragmentPoint? target;
  final List<FlFlowSlice> slices;
  final int section, sequence;
  final bool atStart, atEnd;

  /// 屏幕首边在首个可见章节内的逻辑偏移。
  final double offset;
  FlFlowSlice get active => slices.firstWhere((s) => s.section == section);
  FlFlowSlice? at(ui.Offset point) {
    for (final s in slices) {
      if (s.clip.contains(point)) return s;
    }
    return null;
  }
}

typedef FlFlowBookmark = ({FlChapterAnchor anchor, double inset});
typedef FlFlowHit = ({int section, FlMark mark, FlFlowViewport view});

typedef FlFlowPart = ({
  int section,
  String chapter,
  FlTextSelection selection,
  FlOverlay overlay,
  List<ui.Rect> rects
});

final class FlFlowSelection {
  const FlFlowSelection._(this.view, this.parts, this.backward);
  final FlFlowViewport view;
  final List<FlFlowPart> parts;
  final bool backward;
  String get text => parts.map((p) => p.selection.text).join('\n');
  FlOverlay? overlayFor(int section) {
    for (final p in parts) {
      if (p.section == section) return p.overlay;
    }
    return null;
  }
}

final class _Leaf {
  _Leaf(this.session, this.page, this.length);
  final FlSession session;
  FlRaster page;
  double length;
  Future<void> close() async {
    page.image.dispose();
    await session.close();
  }
}

/// 预取任务和它创建的会话属于同一批资源。换批后，迟到的应答只能写入旧缓存。
final class _ChapterCache {
  final leaves = <int, _Leaf>{};
  final loading = <int, Future<_Leaf>>{};

  Future<void> close() async {
    final ready = leaves.values.toList();
    leaves.clear();
    // 先释放已用完的画面，不能被尚未完成的邻章预取占住。
    await Future.wait<void>([
      for (final leaf in ready) leaf.close(),
      for (final entry in loading.entries.toList())
        entry.value.then<void>((leaf) async {
          if (leaves.remove(entry.key) != null) await leaf.close();
        }, onError: (Object _, StackTrace __) {})
    ]);
  }
}

typedef _Part = ({int section, double start, double end, double local});

/// 连续流的章节之间只共享视口坐标。每章有独立 DOM、资源根和学习单位索引。
final class FlFlowReader {
  FlFlowReader(
      {required this.spine,
      required this.connect,
      required this.load,
      required this.settings,
      this.canJoin,
      this.hysteresis = 24}) {
    if (!hysteresis.isFinite ||
        hysteresis < 0 ||
        !extent.isFinite ||
        extent <= 0) throw ArgumentError('连续阅读视口无效');
  }
  final FlSpine spine;
  final Future<FlTransport> Function(FlSpineItem item) connect;
  final Future<FlChapterSource> Function(FlSpineItem item, FlSettings settings)
      load;
  final FlSettings settings;

  /// 相邻章节能否共享连续滚动视口。分页、独立滚动或块轴改变时应在边界停下。
  final bool Function(int from, int to)? canJoin;
  final double hysteresis;
  bool get vertical => settings.mode != 'horizontal-tb';
  bool get reverse => settings.mode == 'vertical-rl';
  double get extent => vertical ? settings.size.width : settings.size.height;
  double _position(ui.Offset p) => vertical ? (reverse ? -p.dx : p.dx) : p.dy;
  ui.Offset _shift(double n) =>
      vertical ? ui.Offset(reverse ? -n : n, 0) : ui.Offset(0, n);
  ui.Rect _clip(double start, double end) => !vertical
      ? ui.Rect.fromLTRB(0, start, settings.size.width, end)
      : ui.Rect.fromLTRB(reverse ? extent - end : start, 0,
          reverse ? extent - start : end, settings.size.height);
  double _leading(ui.Rect r) => !vertical
      ? r.top
      : reverse
          ? extent - r.right
          : r.left;

  // 直接打开非线性条目时把本次引用暂时加入阅读序列，直到下一次显式跳转。
  int? _included;
  int? _neighbor(int section, bool forward) {
    final target = _orderedNeighbor(section, forward);
    if (target == null || canJoin?.call(section, target) == false) return null;
    return target;
  }

  int? _orderedNeighbor(int section, bool forward) {
    final linear = spine.adjacent(section, forward);
    final n = _included;
    if (n != null &&
        (forward
            ? n > section && (linear == null || n < linear)
            : n < section && (linear == null || n > linear))) return n;
    return linear;
  }

  _ChapterCache _chapters = _ChapterCache();
  Map<int, _Leaf> get _cache => _chapters.leaves;
  final _retired = <Future<void>>{};
  FlFlowViewport? _current;
  FlFlowViewport? get current => _current;
  Future<void> _tail = Future.value();
  bool _closed = false;
  Future<void>? _closing;
  Future<T> _serial<T>(Future<T> Function() fn) {
    if (_closed) return Future.error(StateError('连续阅读已关闭'));
    final f = _tail.then((_) async {
      _checkOpen();
      return fn();
    });
    _tail = f.then<void>((_) {}, onError: (Object _, StackTrace __) {});
    return f;
  }

  void _checkOpen() {
    if (_closed) throw StateError('连续阅读已关闭');
  }

  void _checkView(FlFlowViewport view) {
    if (!identical(view, _current)) throw StateError('连续阅读视口已过期');
  }

  Future<_Leaf> _ensure(int section) async {
    final existing = _cache[section];
    if (existing != null) return existing;
    final batch = _chapters;
    return batch.loading.putIfAbsent(
        section,
        () => _load(section, batch).whenComplete(() {
              batch.loading.remove(section);
            }));
  }

  Future<_Leaf> _load(int section, _ChapterCache batch) async {
    final item = spine.items[section];
    final source = await load(item, settings);
    _checkOpen();
    final s = FlSession(await connect(item), retainedBytes: 0);
    FlRaster? raster;
    try {
      _checkOpen();
      raster = await item.loadInto(s, source, settings);
      final length = await s.chapterExtent(raster);
      _checkOpen();
      return batch.leaves[section] = _Leaf(s, raster, length);
    } catch (_) {
      raster?.image.dispose();
      await s.close();
      rethrow;
    }
  }

  Future<void> _trim(Iterable<int> visible) async {
    final keep = visible.toSet();
    if (keep.isNotEmpty) {
      final ordered = keep.toList()..sort();
      final prev = _neighbor(ordered.first, false);
      final next = _neighbor(ordered.last, true);
      if (prev != null) keep.add(prev);
      if (next != null) keep.add(next);
    }
    final unused = _cache.keys.where((i) => !keep.contains(i)).toList();
    await Future.wait([for (final n in unused) _cache.remove(n)!.close()]);
  }

  /// 从一章里的逻辑偏移出发排满视口。先加载相邻章，全部准备好后才移动已显示的位图。
  Future<List<_Part>> _plan(int first, double offset) async {
    while (offset < 0) {
      final prev = _neighbor(first, false);
      if (prev == null) {
        offset = 0;
        break;
      }
      first = prev;
      offset += (await _ensure(first)).length;
    }
    while (true) {
      final leaf = await _ensure(first);
      if (offset < leaf.length) break;
      final next = _neighbor(first, true);
      if (next == null) {
        offset = leaf.length;
        break;
      }
      offset -= leaf.length;
      first = next;
    }
    final parts = <_Part>[];
    int? n = first;
    double cursor = 0;
    while (n != null && cursor < extent) {
      final leaf = await _ensure(n);
      final local = n == first ? offset : 0.0;
      final end = math.min(extent, cursor + (leaf.length - local));
      if (end > cursor)
        parts.add((section: n, start: cursor, end: end, local: local));
      cursor = end;
      n = _neighbor(n, true);
    }
    // 最后一章不足一屏时从前面补足；仍然以当前章节为导航目标。
    if (cursor < extent && (offset > 0 || _neighbor(first, false) != null)) {
      final need = extent - cursor;
      if (need > 1e-7) return _plan(first, offset - need);
    }
    return parts;
  }

  Future<FlFlowViewport> _place(int first, double offset,
      {int? explicit, int direction = 0}) async {
    final old = _current;
    final moved = <_Leaf, FlRaster>{};
    try {
      final parts = await _plan(first, offset);
      if (parts.isEmpty) throw StateError('章节没有可显示的片段');
      final slices = <FlFlowSlice>[];
      for (final p in parts) {
        final leaf = _cache[p.section]!;
        final scroll = math.min(p.local, math.max(0.0, leaf.length - extent));
        if (_position(leaf.page.offset) != scroll) {
          final prior = leaf.page;
          final next =
              await leaf.session.scrollTo(prior.version, _shift(scroll));
          moved[leaf] = prior;
          leaf.page = next;
        }
        final start = (p.local - _position(leaf.page.offset))
            .clamp(0.0, extent)
            .toDouble();
        final end = math.min(extent, start + (p.end - p.start));
        if (end <= start) throw StateError('连续阅读裁切区间无效');
        final visible = (start: start, end: end);
        final semantics = await leaf.session.readingNodes(leaf.page, visible);
        slices.add(FlFlowSlice._(p.section, leaf.page, _clip(p.start, p.end),
            _shift(p.start - start), visible, p.start, p.end, semantics));
      }
      _checkOpen();
      final head = parts.first, last = parts.last;
      final top = head.local == 0 && _neighbor(head.section, false) == null;
      final bottom = _neighbor(last.section, true) == null &&
          last.local + (last.end - last.start) >=
              _cache[last.section]!.length - 1e-7;
      int active = explicit ?? old?.section ?? head.section;
      if (!slices.any((s) => s.section == active))
        active = direction < 0 ? last.section : head.section;
      if (explicit == null && direction != 0) {
        final threshold = math.min(hysteresis, extent / 2);
        final center = extent / 2;
        if (direction > 0) {
          for (final s in slices) {
            if (s.section > active && s.start <= center - threshold)
              active = s.section;
          }
          if (bottom) active = last.section;
        } else {
          for (final s in slices.reversed) {
            if (s.section < active && s.end >= center + threshold)
              active = s.section;
          }
          if (top) active = head.section;
        }
      }
      final sequence =
          old == null ? 0 : old.sequence + (active == old.section ? 0 : 1);
      final view = FlFlowViewport._(
          List.unmodifiable(slices), active, sequence, top, bottom, head.local);
      _current = view;
      for (final move in moved.entries) {
        final leaf = move.key;
        unawaited(leaf.session.prepareScroll(leaf.page, move.value.offset));
        move.value.image.dispose();
      }
      return view;
    } catch (_) {
      // 只回滚已经提交滚动的会话。恢复时版本可能更新，旧视口的点击不能继续使用。
      for (final e in moved.entries) {
        final leaf = e.key;
        final restored =
            await leaf.session.scrollTo(leaf.page.version, e.value.offset);
        leaf.page.image.dispose();
        e.value.image.dispose();
        leaf.page = restored;
      }
      if (moved.isNotEmpty && old != null) {
        _current = FlFlowViewport._(
            List.unmodifiable([
              for (final s in old.slices)
                FlFlowSlice._(s.section, _cache[s.section]!.page, s.clip,
                    s.shift, s.visible, s.start, s.end, s.semantics)
            ]),
            old.section,
            old.sequence,
            old.atStart,
            old.atEnd,
            old.offset);
      }
      rethrow;
    } finally {
      await _trim(_current?.slices.map((s) => s.section) ?? const []);
    }
  }

  Future<FlFlowViewport> open(
          {int? section, FlFlowBookmark? bookmark, bool end = false}) =>
      _serial(() async {
        final n = bookmark == null
            ? section ?? spine.adjacent(-1, true)!
            : spine.section(bookmark.anchor.chapter);
        final previous = _included;
        _included = spine.items[n].linear ? null : n;
        try {
          var offset = 0.0;
          if (bookmark != null) {
            offset = await _bookmarkOffset(n, bookmark);
          } else if (end) {
            offset = math.max(0.0, (await _ensure(n)).length - extent);
          }
          return await _place(n, offset, explicit: n);
        } catch (_) {
          _included = previous;
          await _trim(_current?.slices.map((s) => s.section) ?? const []);
          rethrow;
        }
      });

  Future<double> _bookmarkOffset(int section, FlFlowBookmark bookmark) async {
    if (!bookmark.inset.isFinite) throw ArgumentError('重开位置无效');
    final leaf = await _ensure(section);
    final point = (await leaf.session
            .chapterPoints(leaf.page.version, [bookmark.anchor.unit]))
        .single;
    if (point.anchor.codePoint != bookmark.anchor.codePoint ||
        point.anchor.chapter != bookmark.anchor.chapter)
      throw StateError('书签内容不一致');
    final size = vertical ? point.rect.width : point.rect.height;
    final inset = bookmark.inset.clamp(-size / 2, extent - 0.5);
    return _position(leaf.page.offset) + _leading(point.rect) - inset;
  }

  void _retire(_ChapterCache old) {
    late final Future<void> done;
    done = old.close().catchError((Object e, StackTrace st) {
      Zone.current.handleUncaughtError(e, st);
    }).whenComplete(() => _retired.remove(done));
    _retired.add(done);
  }

  /// 同屏可能有多章。用新会话准备全部切片，任一章失败时仍可使用原视口。
  /// 只接受触发通知时的视口，过期通知不能重置用户后来选择的位置。
  Future<FlFlowViewport> refreshResources(FlFlowViewport view) =>
      _serial(() async {
        _checkView(view);
        if (view.fragment != null) {
          return _navigate(
              view, (section: view.section, fragment: view.fragment));
        }
        final active = view.active;
        final window = await _cache[view.section]!
            .session
            .readingWindow(active.raster, visible: active.visible);
        _checkOpen();
        final draft = _draft(_included);
        try {
          final point = window.point;
          final double offset;
          int section = view.section;
          if (view.atStart) {
            section = view.slices.first.section;
            offset = 0;
          } else if (point != null) {
            final mark = (
              anchor: point.anchor,
              inset: _leading(point.rect.shift(active.shift))
            );
            offset = await draft._bookmarkOffset(section, mark);
          } else {
            // 纯媒体章没有学习单位，尽量保持章内相同的逻辑位置。
            final leaf = await draft._ensure(section);
            offset = math.min(
                leaf.length - math.min(leaf.length, active.end - active.start),
                _position(active.raster.offset) +
                    active.visible.start -
                    active.start);
          }
          final next =
              await draft._place(section, offset, explicit: view.section);
          return _adopt(view, draft, next);
        } finally {
          await draft.close();
        }
      });

  /// 正数沿阅读方向前进，负数后退。一次输入最多推进一屏。
  Future<FlFlowViewport> scrollBy(double delta) => _serial(() async {
        final view = _current;
        if (view == null || !delta.isFinite) throw StateError('连续滚动请求无效');
        if (delta == 0 ||
            (delta > 0 && view.atEnd) ||
            (delta < 0 && view.atStart)) return view;
        return _place(view.slices.first.section,
            view.offset + delta.clamp(-extent, extent),
            direction: delta.sign.toInt());
      });

  /// 只从当前可见切片解释相对路径。独立候选会话先准备目标及相邻切片，
  /// 以免跨章、内层滚动或重排中途失败后改变仍在屏幕上的文档。
  Future<FlFlowViewport> follow(
          FlFlowViewport view, int section, String href) =>
      _serial(() async {
        _checkView(view);
        if (!view.slices.any((slice) => slice.section == section)) {
          throw StateError('来源章节不在当前视口');
        }
        return _navigate(view, spine.resolve(section, href));
      });

  FlFlowReader _draft(int? included) => FlFlowReader(
      spine: spine,
      connect: connect,
      load: load,
      settings: settings,
      canJoin: canJoin,
      hysteresis: hysteresis)
    .._included = included;

  FlFlowViewport _adopt(
      FlFlowViewport view, FlFlowReader draft, FlFlowViewport next,
      {String? fragment, FlFragmentPoint? target}) {
    _checkView(view);
    final updated = FlFlowViewport._(
        next.slices,
        next.section,
        view.sequence + (view.section == next.section ? 0 : 1),
        next.atStart,
        next.atEnd,
        next.offset,
        fragment: fragment,
        target: target);
    final old = _chapters;
    _chapters = draft._chapters;
    _included = draft._included;
    draft._chapters = _ChapterCache();
    _current = updated;
    _retire(old);
    return updated;
  }

  Future<FlFlowViewport> _navigate(
      FlFlowViewport view, FlChapterTarget dest) async {
    final section = dest.section;
    final item = spine.items[section];
    final draft = _draft(item.linear ? null : section);
    try {
      final fragment = dest.fragment;
      final leaf = await draft._ensure(section);
      _checkOpen();
      FlFragmentPoint? target;
      if (fragment != null) {
        final result = await leaf.session.restoreFragment(leaf.page.version,
            chapter: item.key, fragment: fragment);
        final prior = leaf.page;
        leaf.page = result.page;
        prior.image.dispose();
        target = result.point;
        leaf.length = await leaf.session.chapterExtent(leaf.page);
      }
      final scroll = leaf.page.offset;
      final next =
          await draft._place(section, _position(scroll), explicit: section);
      if (target != null) {
        final slice = next.active;
        final rect = target.rect
            .shift(scroll - slice.raster.offset + slice.shift)
            .intersect(slice.clip);
        if (slice.section != section || rect.isEmpty)
          throw StateError('片段在拼接后不可见');
        target = (path: target.path, rect: rect, media: target.media);
      }
      return _adopt(view, draft, next, fragment: fragment, target: target);
    } finally {
      await draft.close();
    }
  }

  /// 预取不占用滚动队列。真正需要该章时共享同一个加载请求。
  Future<void> prepareNeighbor(bool forward) async {
    _checkOpen();
    final view = _current;
    if (view == null) return;
    final next = _neighbor(
        (forward ? view.slices.last : view.slices.first).section, forward);
    if (next == null || _cache.containsKey(next)) return;
    final batch = _chapters;
    await _ensure(next);
    if (!_closed && identical(batch, _chapters))
      await _serial(
          () => _trim(_current?.slices.map((s) => s.section) ?? const []));
  }

  Future<FlReadingWindow> reading(FlFlowViewport view, {int? section}) =>
      _serial(() async {
        _checkView(view);
        final s = view.slices
            .firstWhere((s) => s.section == (section ?? view.section));
        return _cache[s.section]!
            .session
            .readingWindow(s.raster, visible: s.visible);
      });

  Future<FlFlowBookmark?> bookmark(FlFlowViewport view) async {
    final p = (await reading(view)).point;
    return p == null
        ? null
        : (anchor: p.anchor, inset: _leading(p.rect.shift(view.active.shift)));
  }

  /// 选择当前同屏的可见章节。拖动不切换活动章，也不修改阅读进度。
  Future<FlFlowSelection> select(
          FlFlowViewport view, ui.Offset origin, ui.Offset focus) =>
      _serial(() async {
        _checkView(view);
        final from = view.at(origin), to = view.at(focus);
        if (from == null || to == null) throw ArgumentError('拖选端点不在视口内');
        final reverse = from.section > to.section;
        final a = reverse ? to : from, b = reverse ? from : to;
        final start = reverse ? focus : origin,
            finish = reverse ? origin : focus;
        final parts = <FlFlowPart>[];
        for (final slice in view.slices) {
          if (slice.section < a.section || slice.section > b.section) continue;
          final selection = await _cache[slice.section]!.session.selectChapter(
              slice.raster,
              origin: slice == a ? start - slice.shift : null,
              focus: slice == b ? finish - slice.shift : null);
          if (selection == null) continue;
          final clip = slice.clip.shift(-slice.shift);
          final rects = [
            for (final r in selection.rects)
              if (clip.overlaps(r)) clip.intersect(r)
          ];
          final overlay = FlOverlay.fromCommands(slice.raster.version, [
            if (rects.isNotEmpty) ...[
              {'op': 'push', 'opacity': 0.36},
              for (final r in rects)
                {
                  'op': 'box',
                  'color': [241, 177, 37, 255],
                  'rect': {
                    'x': r.left,
                    'y': r.top,
                    'width': r.width,
                    'height': r.height
                  }
                },
              {'op': 'pop'}
            ]
          ]);
          parts.add((
            section: slice.section,
            chapter: spine.items[slice.section].key,
            selection: selection,
            overlay: overlay,
            rects: List<ui.Rect>.unmodifiable(
                rects.map((r) => r.shift(slice.shift)))
          ));
        }
        if (parts.isEmpty) throw StateError('当前没有可选文字');
        return FlFlowSelection._(view, List.unmodifiable(parts),
            reverse || parts.first.selection.backward);
      });

  Future<String> link(FlFlowViewport view, int section, String path) =>
      _serial(() async {
        _checkView(view);
        final slice = view.slices.firstWhere((s) => s.section == section);
        if (!slice.semantics.any((n) => n.role == 'link' && n.path == path))
          throw StateError('链接不在当前切片');
        return _cache[section]!
            .session
            .sliceLink(slice.raster, path, slice.visible);
      });

  Future<FlFlowHit?> tap(FlFlowViewport view, ui.Offset point) =>
      _serial(() async {
        _checkView(view);
        final s = view.at(point);
        if (s == null) return null;
        final mark = await _cache[s.section]!
            .session
            .hit(s.raster.version, point - s.shift);
        if (s.section != view.section) {
          _current = FlFlowViewport._(view.slices, s.section, view.sequence + 1,
              view.atStart, view.atEnd, view.offset);
        }
        return (section: s.section, mark: mark, view: _current!);
      });

  Future<void> close() => _closing ??= _shutdown();
  Future<void> _shutdown() async {
    _closed = true;
    await _tail;
    _current = null;
    await Future.wait([_chapters.close(), ..._retired]);
  }
}

/// 一次只接收一套滚动输入。每个章节只绘制自己的可见交集。
class FlFlowView extends StatelessWidget {
  const FlFlowView(
      {super.key,
      required this.reader,
      required this.viewport,
      required this.onScroll,
      this.lockAxis = false,
      this.onTap,
      this.hit,
      this.selection,
      this.onSelect,
      this.onActivateLink});
  final FlFlowReader reader;
  final FlFlowViewport viewport;
  final ValueChanged<double> onScroll;

  /// 锁定到章节块轴，让外层可在另一轴接收换章手势。
  final bool lockAxis;
  final ValueChanged<Offset>? onTap;
  final FlFlowHit? hit;
  final FlFlowSelection? selection;
  final void Function(Offset, Offset)? onSelect;
  final void Function(int section, FlVersion version, String path)?
      onActivateLink;
  @override
  Widget build(BuildContext context) {
    final size = reader.settings.size;
    return FocusTraversalGroup(
        policy: OrderedTraversalPolicy(),
        child: FittedBox(
            fit: BoxFit.contain,
            child: Listener(
                onPointerSignal: (event) {
                  if (event is! PointerScrollEvent) return;
                  GestureBinding.instance.pointerSignalResolver.register(event,
                      (_) {
                    final d = event.scrollDelta;
                    if (reader.vertical && d.dx.abs() > d.dy.abs()) {
                      onScroll(reader.reverse ? -d.dx : d.dx);
                    } else {
                      onScroll(d.dy);
                    }
                  });
                },
                child: GestureDetector(
                  behavior: HitTestBehavior.opaque,
                  excludeFromSemantics: true,
                  onPanUpdate: lockAxis
                      ? null
                      : (d) => onScroll(-reader._position(d.delta)),
                  onHorizontalDragUpdate: lockAxis && reader.vertical
                      ? (d) => onScroll(-reader._position(d.delta))
                      : null,
                  onVerticalDragUpdate: lockAxis && !reader.vertical
                      ? (d) => onScroll(-d.delta.dy)
                      : null,
                  onTapUp:
                      onTap == null ? null : (d) => onTap!(d.localPosition),
                  onLongPressStart: onSelect == null
                      ? null
                      : (d) => onSelect!(d.localPosition, d.localPosition),
                  onLongPressMoveUpdate: onSelect == null
                      ? null
                      : (d) => onSelect!(
                          d.localPosition - d.localOffsetFromOrigin,
                          d.localPosition),
                  child: SizedBox.fromSize(
                      size: size,
                      child: Stack(children: [
                        for (final s in viewport.slices)
                          Positioned.fromRect(
                              rect: s.clip,
                              child: ClipRect(
                                  child: Stack(children: [
                                Positioned.fromRect(
                                    rect: (s.shift - s.clip.topLeft) & size,
                                    child: FlRasterSurface(
                                        raster: s.raster,
                                        readingNodes: s.semantics,
                                        readingOrder: s.section,
                                        overlay: identical(
                                                selection?.view, viewport)
                                            ? selection!.overlayFor(s.section)
                                            : hit?.section == s.section &&
                                                    identical(
                                                        hit?.view, viewport)
                                                ? hit!.mark.overlay
                                                : null,
                                        onActivateLink: onActivateLink == null
                                            ? null
                                            : (v, path) => onActivateLink!(
                                                s.section, v, path)))
                              ])))
                      ])),
                ))));
  }
}
