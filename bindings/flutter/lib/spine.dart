import 'dart:async';
import 'dart:convert';
import 'fushi_layout.dart';
import 'session.dart';
import 'spread.dart';

part 'package_cfi.dart';

/// key 按书籍、内容版本与书脊中的出现位置区分。resource 是已解码的包内路径。
final class FlSpineItem {
  const FlSpineItem(this.key, this.resource,
      {this.linear = true, this.itemrefId, this.freezeScripts = false});
  final String key, resource;
  final bool linear;

  /// 包文档中 itemref 自身的 id。重复引用同一 manifest 条目时 idref 不能区分它们。
  final String? itemrefId;

  /// 只由可信宿主显式指定，并且要求连接本身支持包内脚本。书内标记不能开启此选项。
  final bool freezeScripts;

  /// 同一章节的连续流与分页使用相同的加载策略。当前会话中的翻页不再执行脚本。
  Future<FlRaster> loadInto(
      FlSession session, FlChapterSource source, FlSettings view) async {
    if (!freezeScripts) {
      return session.loadChapter(source.html, view,
          chapter: key, units: source.units, entry: source.entry);
    }
    final live = await session.loadInteractive(source.html, view,
        frameDocument: source.entry);
    try {
      return (await session.freezeChapter(live,
              chapter: key, units: source.units))
          .page;
    } finally {
      live.image.dispose();
    }
  }
}

/// 宿主提供净化后的章节与可信字数。entry 仅供包内资源回调定位相对路径。
typedef FlChapterSource = ({String html, int units, String? entry});
typedef FlChapterTarget = ({int section, String? fragment});

/// 只解析到登记的书脊条目，不访问文件系统或网络。
final class FlSpine {
  FlSpine(Iterable<FlSpineItem> source,
      {this.packageDocument, this.spineId, this.spineStep = 6})
      : items = List.unmodifiable(source) {
    if (spineStep <= 0 ||
        spineStep.isOdd ||
        spineId == '' ||
        (packageDocument != null &&
            packageDocument!.split('/').any((part) => !_component(part)))) {
      throw ArgumentError('包文档路径或书脊元数据无效');
    }
    for (final (i, item) in items.indexed) {
      if (item.key.trim().isEmpty ||
          utf8.encode(item.key).length > 256 ||
          _keys.containsKey(item.key) ||
          item.resource.split('/').any((part) => !_component(part))) {
        throw ArgumentError('书脊引用键重复、无效或资源路径不规范');
      }
      final ref = item.itemrefId;
      if (ref != null) {
        if (ref.isEmpty || ref == spineId || _references.containsKey(ref)) {
          throw ArgumentError('书脊 itemref 标识为空或重复');
        }
        _references[ref] = i;
      }
      if (item.resource == packageDocument) {
        throw ArgumentError('包文档不能作为书脊内容');
      }
      _keys[item.key] = i;
      _paths.putIfAbsent(item.resource, () => i);
    }
    if (!items.any((item) => item.linear)) throw ArgumentError('书脊缺少线性章节');
  }
  final List<FlSpineItem> items;

  /// 已解码的包内 OPF 路径、spine 元素的 id 及其在 package 下的偶数步号。
  /// 宿主解包时提供；没有登记包路径时仍允许仅带片段的本书 CFI。
  final String? packageDocument, spineId;
  final int spineStep;
  final Map<String, int> _references = {};
  final Map<String, int> _keys = {}, _paths = {};
  static bool _component(String part) =>
      part.isNotEmpty &&
      part != '.' &&
      part != '..' &&
      !RegExp(r'[\\/:\x00-\x1f\x7f]').hasMatch(part);
  int section(String key) =>
      _keys[key] ?? (throw StateError('书签不属于本书或内容版本已变更'));
  int? adjacent(int from, bool forward) {
    final step = forward ? 1 : -1;
    for (int i = from + step; i >= 0 && i < items.length; i += step) {
      if (items[i].linear) return i;
    }
    return null;
  }

  // 书内链接可混用原生 Unicode 与百分号编码。先保护原生字符，再统一解码一次。
  static String _decode(String raw) {
    if (!raw.contains('%')) return raw;
    try {
      return Uri.decodeComponent(raw.replaceAllMapped(
          RegExp(r'[^\x00-\x7f]+'), (m) => Uri.encodeComponent(m[0]!)));
    } on ArgumentError {
      throw const FormatException('书内链接编码无效');
    }
  }

  FlChapterTarget resolve(int current, String href) {
    const error = FormatException('链接不是可用的书内目标');
    if (href.isEmpty ||
        href.trim() != href ||
        href.startsWith('/') ||
        href.contains('\\')) throw error;
    final hash = href.indexOf('#');
    final path = hash < 0 ? href : href.substring(0, hash);
    if (path.contains('?')) throw error;
    final fragment = hash < 0 || hash == href.length - 1
        ? null
        : _decode(href.substring(hash + 1));
    if (path.isEmpty) {
      if (fragment != null &&
          fragment.startsWith('epubcfi(') &&
          fragment.endsWith(')') &&
          fragment.contains('!')) {
        final inner = fragment.substring(8, fragment.length - 1);
        if (inner.startsWith('/$spineStep/') ||
            inner.startsWith('/$spineStep[') ||
            spineId != null &&
                RegExp(r'^/[1-9][0-9]*\[').hasMatch(inner) &&
                _PackageCfi(inner)._element().id == spineId) {
          return _PackageCfi(inner).resolve(this);
        }
      }
      return (section: current, fragment: fragment);
    }
    final parts = items[current].resource.split('/')..removeLast();
    for (final raw in path.split('/')) {
      if (raw == '.') continue;
      if (raw == '..') {
        if (parts.isEmpty) throw error;
        parts.removeLast();
      } else {
        final part = _decode(raw);
        if (!_component(part)) throw error;
        parts.add(part);
      }
    }
    final resource = parts.join('/');
    if (resource == packageDocument) {
      if (fragment == null ||
          !fragment.startsWith('epubcfi(') ||
          !fragment.endsWith(')')) throw error;
      return _PackageCfi(fragment.substring(8, fragment.length - 1))
          .resolve(this);
    }
    final index = _paths[resource];
    if (index == null) throw error;
    return (section: index, fragment: fragment);
  }
}

final class FlSpineScreen {
  const FlSpineScreen._(
      this.section, this.session, this.spread, this.settings, this.focus,
      {this.fragment, this.media});
  final int section;
  final FlSession session;
  final FlSpread spread;
  final FlSettings settings;
  final FlChapterAnchor? focus;

  /// 历史回退和异步资源刷新时重新解析目标，不能用原页的首字替代指定的落点。
  final String? fragment;
  final FlMediaPosition? media;
  FlChapterAnchor? get anchor =>
      focus ?? spread.first.first?.anchor ?? spread.second?.first?.anchor;
  FlVersion get version => spread.first.version;
}

typedef _Warm = ({int section, bool end, Future<FlSpineScreen> result});
typedef _Place = ({
  int section,
  int page,
  FlChapterAnchor? anchor,
  String? fragment
});

/// 同一份资源配置同时决定章节内容和宿主连接，不能混用旧字体的预取页。
typedef FlSpineSource = ({
  Future<FlTransport> Function(FlSpineItem item) connect,
  Future<FlChapterSource> Function(FlSpineItem item, FlSettings settings) load,
});

/// 单一导航所有者。每次跨章或重排先准备独立会话，成功后才替换旧画面。
/// 宿主须为每次 connect 返回独立的传输。当前画面和至多一个预备画面由本对象释放。
final class FlSpineReader {
  FlSpineReader(
      {required this.spine,
      required Future<FlTransport> Function(FlSpineItem item) connect,
      required Future<FlChapterSource> Function(
              FlSpineItem item, FlSettings settings)
          load,
      required FlSettings settings,
      bool paired = false,
      this.leadingBlank = false,
      this.reverse})
      : _source = (connect: connect, load: load),
        _initial = settings,
        _paired = paired;
  final FlSpine spine;
  FlSpineSource _source;
  Future<FlTransport> Function(FlSpineItem) get connect => _source.connect;
  Future<FlChapterSource> Function(FlSpineItem, FlSettings) get load =>
      _source.load;
  final bool? reverse;
  final bool leadingBlank;
  final FlSettings _initial;
  bool _paired;
  FlSpineScreen? _current;
  FlSpineScreen? get current => _current;
  final List<_Place> _history = [];
  bool get canGoBack => _history.isNotEmpty;
  _Warm? _warm;
  Completer<void>? _moving;
  bool _closed = false;
  Future<void>? _retired;
  Future<void>? _closing;
  bool canTurn(bool forward) {
    final c = _current;
    return !_closed &&
        c != null &&
        ((forward ? c.spread.next : c.spread.previous) != null ||
            spine.adjacent(c.section, forward) != null);
  }

  Future<FlSpineScreen> _build(int section, FlSettings settings, bool paired,
      {int page = 0,
      bool end = false,
      FlChapterAnchor? anchor,
      String? fragment,
      FlSpineSource? replacement,
      bool reuse = false}) async {
    final item = spine.items[section];
    final old = _current;
    final provider = replacement ?? _source;
    final share = replacement == null &&
        reuse &&
        old != null &&
        old.section == section &&
        old.settings == settings;
    FlSession? session;
    try {
      final FlVersion version;
      if (share) {
        session = old.session;
        version = old.version;
      } else {
        final source = await provider.load(item, settings);
        if (_closed) throw StateError('阅读会话已关闭');
        session = FlSession(await provider.connect(item));
        if (_closed) throw StateError('阅读会话已关闭');
        final raster = await item.loadInto(session, source, settings);
        version = raster.version;
        raster.image.dispose();
      }
      FlNativePage? target;
      if (anchor != null) {
        target = await session.pageForAnchor(version, anchor);
      } else if (fragment != null) {
        target = await session.pageForFragment(version,
            chapter: item.key, fragment: fragment);
      } else if (end) {
        target = await session.pageForBookmark(version,
            chapter: item.key, charOffset: -1, normCharOffset: 10000);
      }
      if (target != null) {
        page = target.index;
        target.image.dispose();
      }
      if (_closed) throw StateError('阅读会话已关闭');
      final spread = await FlSpread.open(session, version, page,
          paired: paired,
          leadingBlank: leadingBlank,
          prefetchForward: share ? page >= old.spread.first.index : !end,
          reverse: reverse ?? (settings.mode == 'vertical-rl' ? true : null));
      return FlSpineScreen._(section, session, spread, settings,
          anchor ?? target?.fragmentPoint?.anchor ?? target?.first?.anchor,
          fragment: fragment, media: target?.media);
    } catch (_) {
      if (!share) await session?.close();
      rethrow;
    }
  }

  /// 仅在相邻的一屏属于另一章时预取。失败向调用方报告，不替换当前页。
  Future<void> prepareBoundary(bool forward) async {
    final c = _current;
    if (_closed ||
        _moving != null ||
        c == null ||
        (forward ? c.spread.next : c.spread.previous) != null) return;
    final section = spine.adjacent(c.section, forward);
    if (section == null) return;
    final prior = _warm;
    if (prior != null) {
      if (prior.section == section && prior.end == !forward) {
        await prior.result;
        return;
      }
      await _dropWarm();
      if (_closed || _moving != null || c != _current || _warm != null) return;
    }
    final pending = (
      section: section,
      end: !forward,
      result: _build(section, c.settings, _paired, end: !forward)
    );
    _warm = pending;
    try {
      await pending.result;
    } catch (_) {
      if (_warm == pending) _warm = null;
      rethrow;
    }
  }

  Future<void> _dropWarm() async {
    final pending = _warm;
    _warm = null;
    if (pending == null) return;
    final FlSpineScreen unused;
    try {
      unused = await pending.result;
    } catch (_) {
      // prepareBoundary 已将加载失败交给调用方，此处只回收成功创建的画面。
      return;
    }
    unused.spread.dispose();
    await unused.session.close();
  }

  Future<void> show(
          {int? section,
          int page = 0,
          bool end = false,
          FlSettings? settings,
          bool? paired,
          FlChapterAnchor? anchor}) =>
      _go(
          anchor == null
              ? section ?? _current?.section ?? spine.adjacent(-1, true)!
              : spine.section(anchor.chapter),
          page: page,
          end: end,
          settings: settings,
          paired: paired,
          anchor: anchor);

  /// 重新打开当前位置，保留导航历史。候选加载失败时仍使用原来的资源与画面。
  Future<void> replaceSource(FlSpineSource source, {FlChapterAnchor? anchor}) {
    final c = _current;
    if (c == null) throw StateError('未打开章节');
    if (anchor != null && anchor.chapter != spine.items[c.section].key)
      throw ArgumentError('锚点不属于当前章');
    return _go(c.section,
        page: c.spread.first.index,
        anchor: anchor ?? (c.fragment == null ? c.anchor : null),
        fragment: anchor == null ? c.fragment : null,
        replacement: source);
  }

  /// 重新读取包内图片和字体，保持当前书脊引用、锚点、对开设置及返回历史。
  Future<void> refreshResources(FlSpineScreen screen) {
    if (_closed || !identical(screen, _current)) {
      return Future.error(StateError('章节资源通知已过期'));
    }
    return replaceSource(_source);
  }

  Future<void> turn(bool forward) async {
    final c = _current;
    if (c == null) throw StateError('未打开章节');
    final page = forward ? c.spread.next : c.spread.previous;
    if (page != null) return _go(c.section, page: page);
    final next = spine.adjacent(c.section, forward);
    if (next != null) await _go(next, end: !forward, crossing: true);
  }

  Future<void> follow(String href) async {
    final c = _current;
    if (c == null) throw StateError('未打开章节');
    final t = spine.resolve(c.section, href);
    await _go(t.section, fragment: t.fragment, remember: true);
  }

  Future<void> back() async {
    if (_history.isEmpty) return;
    final pos = _history.last;
    await _go(pos.section,
        page: pos.page, anchor: pos.anchor, fragment: pos.fragment, back: true);
  }

  Future<void> _go(int section,
      {int page = 0,
      bool end = false,
      FlSettings? settings,
      bool? paired,
      FlChapterAnchor? anchor,
      String? fragment,
      FlSpineSource? replacement,
      bool crossing = false,
      bool remember = false,
      bool back = false}) async {
    if (_closed || _moving != null) throw StateError('阅读会话已关闭或正在换页');
    final lock = Completer<void>();
    _moving = lock;
    try {
      await _retired;
      _retired = null;
      if (_closed) throw StateError('阅读会话已关闭');
      final old = _current;
      final view = settings ?? old?.settings ?? _initial;
      final pair = paired ?? _paired;
      final warm = _warm;
      final FlSpineScreen next;
      if (replacement == null &&
          warm != null &&
          warm.section == section &&
          warm.end == end &&
          page == 0 &&
          (settings == null || old?.settings == settings) &&
          paired == null &&
          anchor == null &&
          fragment == null) {
        _warm = null;
        next = await warm.result;
      } else {
        if (replacement != null ||
            section != old?.section ||
            (settings != null && old?.settings != settings) ||
            pair != _paired) await _dropWarm();
        next = await _build(section, view, pair,
            page: page,
            end: end,
            anchor: anchor,
            fragment: fragment,
            replacement: replacement,
            reuse: true);
      }
      if (_closed) {
        next.spread.dispose();
        if (next.session != old?.session) await next.session.close();
        throw StateError('阅读会话已关闭');
      }
      if (remember && old != null)
        _history.add((
          section: old.section,
          page: old.spread.first.index,
          anchor: old.fragment == null ? old.anchor : null,
          fragment: old.fragment
        ));
      if (back) _history.removeLast();
      if (replacement != null) _source = replacement;
      _current = next;
      _paired = pair;
      // 刚跨章时，原来的边界屏就是回翻目标。复用其进程和图像，
      // 不把非线性条目塞回顺读路径。新方向的预取会回收这个槽位。
      if (crossing &&
          old != null &&
          spine.adjacent(section, end) == old.section) {
        final oldFocus = (!end ? old.spread.second : null)?.first?.anchor ??
            old.spread.first.first?.anchor;
        final prior = FlSpineScreen._(
            old.section, old.session, old.spread, old.settings, oldFocus);
        _warm = (section: old.section, end: !end, result: Future.value(prior));
        return;
      }
      old?.spread.dispose();
      if (old != null && old.session != next.session) {
        // 新页可以立即显示。清理旧进程的异常交由调用方所在区域报告。
        _retired = old.session.close().catchError((Object e, StackTrace st) {
          Zone.current.handleUncaughtError(e, st);
        });
      }
    } finally {
      _moving = null;
      lock.complete();
    }
  }

  Future<void> close() => _closing ??= _shutdown();
  Future<void> _shutdown() async {
    _closed = true;
    await _moving?.future;
    await _retired;
    final current = _current;
    _current = null;
    try {
      current?.spread.dispose();
      await current?.session.close();
    } finally {
      await _dropWarm();
    }
  }
}
