import 'dart:async';
import 'package:fushi_layout/device_fonts.dart';
import 'font_picker.dart';
import 'package:flutter/material.dart';
import 'package:fushi_layout/spine.dart';
import 'package:fushi_layout/flow.dart';
import 'package:fushi_layout/session.dart';
import 'package:fushi_layout/spread.dart';

typedef FontConnection = Future<FlTransport> Function(List<FlDeviceFont> fonts);

// 试读文字仅含汉字与下列标点。真实 EPUB 的单位数由宿主提供。
const _titles = ['河岸小站', '旧线笔记', '沿河的钟声'];
const _texts = [
  [
    '夜里的小站只亮着一盏灯。候车室的玻璃上映着河岸的树影。风穿过半开的窗子，翻动桌上的旧时刻表。',
    '木门后传来轻轻的脚步声。值班员捧着一只青色茶杯，把一把忘在长椅上的雨伞收进失物柜。',
    '隔着两条铁轨，山脚的屋顶浮在雾里。远处有人推着自行车过桥，车灯在水面画了一道短短的弧线。',
    '雨停了。第一班车还在山的那一边。她低头写完最后一行地址，把信折好，放进外套的口袋。',
    '她在这里等了将近一夜。每当沿河的公路上有车开过，车灯就从候车室的一头扫到另一头，照亮墙上一张发黄的线路图。',
    '那条细细的红线从东边的海港出发，沿着河谷到了这里，又拐过山脚，消失在一排密密的地名中间。',
    '小时候，她和姐姐常在图前玩猜地名的游戏。姐姐说出一座桥的名字，她就得在姐姐数到五之前找到离桥最近的一站。',
    '今天她找了很久，才发现图上少了一座桥。有人在两处旧站名之间贴了一条白纸，新画的线路从纸上笔直地穿了过去。',
    '值班员递来一杯热水。她问起那座桥，他拉开抽屉，拿出一本比墙上的图还要旧的蓝皮册子。',
    '册子的每一页都写着开车的时间，字迹从浓黑变成淡蓝。最后一页夹了一张照片，两个小女孩站在桥头，手里各举着一面纸做的小旗。',
    '她一眼认出姐姐那顶歪向一边的草帽。照片背面写着日期，下面还有一行小字。等桥上的灯亮了，我们就一起回去。',
    '信封里的纸很薄。她把它取出来放在照片旁边，两个回字的最后一笔都向右翘着，像是还要接着写下去。',
    '窗外的雾渐渐散了。值班员把蓝皮册子合上，指了指河对岸。旧桥早就不能通车了，不过早晨卖菜的人还从那边走。',
    '她向他借了一支铅笔，在车票背面画下过桥的路。走出站门时，有一滴雨水从屋檐落下来，正好落在那条线的末端。',
    '河水涨得很高，石阶只剩最上面的两级。沿岸的小路被昨天的雨冲得干干净净，路旁一串脚印一直通到桥下。',
    '第一班车终于从山里钻了出来。她停在桥头，看着一格一格亮着灯的车窗缓缓经过小站。',
  ],
  [
    '旧线沿河弯行，桥头原有一座小钟楼。站里的蓝皮册子记下了每年涨水时临时改道的日期。',
    '两座车站都留着旧图。点按返回原文，可以回到刚才的阅读位置。',
  ],
  [
    '太阳从河面升起来的时候，第一声钟响越过了水面。她摸了摸衣袋里的信，沿着木桥往前走。',
    '桥面上新换了几块木板，颜色比旁边浅得多。每走过一块，脚底就传来一声低低的回响。',
    '过桥的人都带着篮子。一个穿灰外套的女人在桥中央停下，侧身让她过去。篮子里露出几枝刚剪下来的白花。',
    '旧钟楼还在。木门敞开着，门前摆了一张窄桌，桌上的玻璃瓶里也插着同样的白花。',
    '桌边有人正在修钟。她听见细小的金属声，看见一只手从围裙的口袋里取出一枚铜螺丝。',
    '第二声钟响时，那个人抬起头来。草帽还是歪向一边，帽檐下的笑容和照片上一模一样。',
    '她把信递了过去。姐姐没有拆开，只把信封翻过来，在空白的一面画了两面小旗。',
    '两个人在钟楼的台阶上坐到水雾散尽。回程的车从对岸开过，这一次她没有去看表。',
  ],
];
final _spine = FlSpine(const [
  FlSpineItem('station/1', 'station.xhtml'),
  FlSpineItem('station/note', 'notes.xhtml', linear: false),
  FlSpineItem('station/2', 'clock.xhtml'),
]);
Future<FlChapterSource> _source(FlSpineItem item, FlSettings settings,
    {bool continuous = false, bool device = false}) async {
  final sheet = device ? '' : '<link rel="stylesheet" href="fonts.css">';
  final family = device ? '' : 'font-family:var(--fl-font-han-simplified);';
  final i = _spine.section(item.key);
  final title = _titles[i];
  final paragraphs = _texts[i];
  final units =
      title.length + paragraphs.join().replaceAll(RegExp('[，。]'), '').length;
  final heading = i == 0 && !continuous
      ? '<a href="notes.xhtml#history">$title</a>'
      : title;
  final html =
      '''<!doctype html><html lang="zh-CN" data-fl-flow="neutral"><meta charset="utf-8">
$sheet<style>
@page{margin:28px}body{margin:0;${continuous ? 'box-sizing:border-box;padding:18px;' : ''}color:#25302c;background:#fffdf5;${family}line-height:1.8}
h1{font-size:1.4em;color:#276650}a{color:inherit}p{margin:0 0 .75em;text-indent:2em}
</style><body><h1 id="history">$heading</h1>${paragraphs.map((p) => '<p>$p</p>').join()}</body></html>''';
  return (html: html, units: units, entry: null);
}

/// 两种移动端入口共用单页起始布局，包内可用的能力由连接函数决定。
void runPageDemo(Future<FlTransport> Function() connect,
    {FontConnection? connectDevice}) {
  WidgetsFlutterBinding.ensureInitialized();
  runApp(MaterialApp(
      debugShowCheckedModeBanner: false,
      home: PageDemo(
          connect: connect,
          connectDevice: connectDevice,
          initialPaired: false)));
}

class PageDemo extends StatefulWidget {
  const PageDemo(
      {super.key,
      required this.connect,
      this.connectDevice,
      this.initialPaired = true});
  final bool initialPaired;
  final Future<FlTransport> Function() connect;
  final FontConnection? connectDevice;
  @override
  State<PageDemo> createState() => _PageDemoState();
}

typedef _Drag = ({FlPageLocation start, FlPageLocation? end});

class _PageDemoState extends State<PageDemo> {
  late final FlSpineReader reader;
  List<FlDeviceFont> fonts = const [];

  Future<void> choose() async {
    final choice = await chooseDeviceFont(context, fonts, japaneseFirst: false);
    if (!mounted || choice == null || busy) return;
    await showPage(0, change: choice);
  }

  FlSession? get session => reader.current?.session;
  FlSpread? get spread => reader.current?.spread;
  List<FlPagePick> picks = const [];
  bool vertical = false, paired = true, busy = false;
  String message = '';
  int epoch = 0;
  _Drag? pending;
  bool picking = false;
  FlChapterAnchor? bookmark;
  FlChapterAnchor? get current =>
      (picks.isEmpty ? null : picks.first.anchor) ?? reader.current?.anchor;

  FlSettings settings(bool v) => FlSettings(
      size: const Size(342, 476),
      fontSize: 18,
      dpr: 1.5,
      mode: v ? 'vertical-rl' : 'horizontal-tb');

  @override
  void initState() {
    super.initState();
    paired = widget.initialPaired;
    reader = FlSpineReader(
        spine: _spine,
        connect: (_) => widget.connect(),
        load: _source,
        settings: settings(false),
        paired: paired);
    unawaited(showPage(0));
  }

  @override
  void dispose() {
    epoch++;
    pending = null;
    unawaited(reader.close());
    super.dispose();
  }

  Future<void> showPage(int index,
      {bool? direction,
      bool? pair,
      FlChapterAnchor? anchor,
      int? section,
      bool? turn,
      String? link,
      List<FlDeviceFont>? change,
      bool back = false}) async {
    if (busy) return;
    epoch++;
    pending = null;
    setState(() {
      busy = true;
      message = '';
    });
    try {
      if (change != null) {
        await reader.replaceSource((
          connect: (_) =>
              change.isEmpty ? widget.connect() : widget.connectDevice!(change),
          load: (item, settings) =>
              _source(item, settings, device: change.isNotEmpty)
        ), anchor: current);
        fonts = change;
      } else if (back) {
        await reader.back();
      } else if (link != null) {
        await reader.follow(link);
      } else if (turn != null) {
        await reader.turn(turn);
      } else {
        await reader.show(
            section: section,
            page: index,
            settings: direction == null ? null : settings(direction),
            paired: pair,
            anchor: anchor);
      }
      if (!mounted) return;
      setState(() {
        if (change != null)
          message = fonts.isEmpty ? '已恢复随包字体' : fonts.first.label;
        vertical = reader.current!.settings.mode == 'vertical-rl';
        paired = spread!.paired;
        picks = const [];
      });
      final forward = turn ?? true;
      unawaited(reader.prepareBoundary(forward).catchError((Object e) {
        if (mounted) debugPrint('相邻章准备失败，保留当前画面');
      }));
    } catch (e) {
      if (mounted)
        setState(() {
          message = spread == null ? '排版失败，请重新加载' : '目标不可用，保留当前页';
        });
    } finally {
      if (mounted)
        setState(() {
          busy = false;
        });
    }
  }

  Future<void> activateReadingLink(FlNativePage page, String path) async {
    final token = epoch;
    if (busy ||
        spread == null ||
        (page != spread!.first && page != spread!.second)) return;
    try {
      final href = await session!.pageLink(page, path);
      if (mounted && token == epoch && !busy) await showPage(0, link: href);
    } catch (_) {
      if (mounted && token == epoch)
        setState(() {
          message = '链接已失效';
        });
    }
  }

  void pick(FlPageLocation start, FlPageLocation? end) {
    pending = (start: start, end: end);
    if (!picking) unawaited(drain());
  }

  // 只保留最新拖动端点。翻页或重排后丢弃旧页的异步回复。
  Future<void> drain() async {
    picking = true;
    try {
      while (mounted && pending != null) {
        final job = pending!;
        pending = null;
        final token = epoch;
        final s = session!, book = spread!;
        final from = job.start, to = job.end;
        final results = <FlPagePick>[];
        try {
          final a = await s.pickPage(book.page(from.page), from.point);
          if (to == null &&
              a.href != null &&
              mounted &&
              token == epoch &&
              pending == null) {
            await showPage(0, link: a.href);
            continue;
          }
          if (to == null || a.selection == null) {
            results.add(a);
            if (a.selection != null && book.second != null) {
              final other =
                  book.first.index == a.page ? book.second! : book.first;
              final projected = await s.projectPagePick(other, a);
              if (projected.selection!.rects.isNotEmpty) results.add(projected);
            }
          } else {
            final b =
                from == to ? a : await s.pickPage(book.page(to.page), to.point);
            if (b.selection == null || a.selection!.ruby != b.selection!.ruby)
              continue;
            for (final page in [
              book.first,
              if (book.second != null) book.second!
            ]) {
              results.add(await s.selectPages(page, a, b));
            }
          }
          if (mounted && token == epoch && pending == null) {
            setState(() {
              picks = results;
              message = results.first.selection?.text ?? '';
            });
          }
        } catch (e) {
          if (mounted && token == epoch && pending == null)
            setState(() {
              picks = const [];
              message = '当前选区不可用';
            });
        }
      }
    } finally {
      picking = false;
    }
  }

  @override
  Widget build(BuildContext context) {
    final book = spread;
    final locked = busy || book == null;
    final section = reader.current?.section;
    return Scaffold(
        backgroundColor: const Color(0xffe2e7e2),
        appBar: AppBar(
            title: Text(section == null ? '原生分页' : _titles[section]),
            actions: [
              IconButton(
                  tooltip: '连续阅读',
                  icon: const Icon(Icons.unfold_more),
                  onPressed: locked
                      ? null
                      : () => Navigator.of(context).push(
                          MaterialPageRoute<void>(
                              builder: (_) => FlowDemo(
                                  connect: widget.connect,
                                  connectDevice: widget.connectDevice,
                                  initialFonts: fonts)))),
              if (reader.canGoBack)
                TextButton(
                    onPressed: locked ? null : () => showPage(0, back: true),
                    child: const Text('返回原文')),
              if (section != null)
                PopupMenuButton<int>(
                    tooltip: '目录',
                    enabled: !locked,
                    onSelected: (n) => showPage(0, section: n),
                    itemBuilder: (_) => [
                          for (final (i, title) in _titles.indexed)
                            PopupMenuItem(value: i, child: Text(title))
                        ]),
            ]),
        body: SafeArea(
            child: Column(children: [
          Wrap(alignment: WrapAlignment.center, children: [
            if (widget.connectDevice != null)
              IconButton(
                  tooltip: '选择排版字体',
                  icon: Icon(fonts.isEmpty
                      ? Icons.font_download_outlined
                      : Icons.font_download),
                  onPressed: locked ? null : choose),
            TextButton(
                onPressed: locked
                    ? null
                    : () => showPage(0, direction: !vertical, anchor: current),
                child: Text(vertical ? '切到横排' : '切到竖排')),
            TextButton(
                onPressed: locked
                    ? null
                    : () => showPage(book.first.index,
                        pair: !paired, anchor: current),
                child: Text(paired ? '单页' : '对开')),
            TextButton(
                onPressed: locked || current == null
                    ? null
                    : () => setState(() {
                          bookmark = current;
                          message = '已保存本次会话书签';
                        }),
                child: const Text('存书签')),
            TextButton(
                onPressed: locked || bookmark == null
                    ? null
                    : () => showPage(0, anchor: bookmark),
                child: const Text('回书签')),
          ]),
          Expanded(
              child: Padding(
                  padding: const EdgeInsets.symmetric(horizontal: 16),
                  child: book == null
                      ? Center(
                          child: busy
                              ? const CircularProgressIndicator()
                              : TextButton(
                                  onPressed: () => showPage(0),
                                  child: const Text('重新加载')))
                      : IgnorePointer(
                          ignoring: busy,
                          child: FlSpreadView(
                              spread: book,
                              picks: picks,
                              onPick: pick,
                              onActivateLink: activateReadingLink,
                              onTurn: (n) =>
                                  showPage(0, turn: n > book.first.index),
                              onBoundary: (forward) {
                                if (reader.canTurn(forward))
                                  showPage(0, turn: forward);
                              })))),
          Padding(
              padding: const EdgeInsets.fromLTRB(16, 10, 16, 0),
              child: Text(
                  message.isEmpty ? '点按选句 · 长按拖选 · 滑动翻页 · 点击首章标题读注记' : message,
                  maxLines: 2,
                  overflow: TextOverflow.ellipsis)),
          Row(mainAxisAlignment: MainAxisAlignment.center, children: [
            TextButton(
                onPressed: busy || !reader.canTurn(false)
                    ? null
                    : () => showPage(0, turn: false),
                child: const Text('上一屏')),
            if (book != null)
              Text(
                  '${book.first.index + 1}${book.second == null ? "" : "–${book.second!.index + 1}"} / ${book.first.pages}'),
            TextButton(
                onPressed: busy || !reader.canTurn(true)
                    ? null
                    : () => showPage(0, turn: true),
                child: const Text('下一屏')),
          ])
        ])));
  }
}

/// 连续阅读试验使用独立会话，关闭后返回未改变的分页视图。
class FlowDemo extends StatefulWidget {
  const FlowDemo(
      {super.key,
      required this.connect,
      this.connectDevice,
      this.initialFonts = const []});
  final List<FlDeviceFont> initialFonts;
  final Future<FlTransport> Function() connect;
  final FontConnection? connectDevice;
  @override
  State<FlowDemo> createState() => _FlowDemoState();
}

class _FlowDemoState extends State<FlowDemo> {
  FlFlowReader? reader;
  late List<FlDeviceFont> fonts = widget.initialFonts;
  Future<void> choose() async {
    final choice = await chooseDeviceFont(context, fonts, japaneseFirst: false);
    if (!mounted || choice == null || busy || moving || reader == null) return;
    await open(reader!.vertical, change: choice);
  }

  FlFlowViewport? view;
  FlFlowHit? hit;
  FlFlowSelection? selection;
  (Offset, Offset)? wanted;
  bool selecting = false;

  void select(Offset from, Offset to) {
    if (busy || moving || view == null) return;
    wanted = (from, to);
    if (!selecting) unawaited(updateSelection());
  }

  Future<void> updateSelection() async {
    selecting = true;
    try {
      while (mounted && wanted != null) {
        final job = wanted!;
        wanted = null;
        final shown = view!;
        try {
          final result = await reader!.select(shown, job.$1, job.$2);
          if (mounted && shown == view && wanted == null && !moving && !busy) {
            setState(() {
              selection = result;
              hit = null;
              status = '已选择 ${result.parts.length} 章';
            });
          }
        } on FlInvalidSelection {
          // 手指经过空白或不可选的字素时保留最近一次有效选区。
        } on ArgumentError {
          // 手指离开视口，不能把屏外位置当作章节边界。
        } catch (_) {
          if (mounted && shown == view && wanted == null && !moving && !busy) {
            setState(() {
              status = '选区读取失败';
              selection = null;
            });
          }
        }
      }
    } finally {
      selecting = false;
    }
  }

  FlFlowBookmark? saved;
  bool busy = false;
  double pending = 0;
  String status = '';

  @override
  void initState() {
    super.initState();
    unawaited(open(false));
  }

  @override
  void dispose() {
    pending = 0;
    unawaited(reader?.close());
    super.dispose();
  }

  Future<void> open(bool vertical, {List<FlDeviceFont>? change}) async {
    final chain = change ?? fonts;
    if (busy) return;
    setState(() {
      busy = true;
      status = '';
    });
    final old = reader;
    selection = null;
    wanted = null;
    final candidate = FlFlowReader(
        spine: _spine,
        settings: FlSettings(
            size: const Size(390, 510),
            dpr: 1.5,
            fontSize: 18,
            mode: vertical ? 'vertical-rl' : 'horizontal-tb'),
        connect: (_) =>
            chain.isEmpty ? widget.connect() : widget.connectDevice!(chain),
        load: (item, settings) => _source(item, settings,
            continuous: true, device: chain.isNotEmpty));
    try {
      final place = old == null ? null : await old.bookmark(view!);
      final next =
          await candidate.open(section: view?.section, bookmark: place);
      if (!mounted) {
        await candidate.close();
        return;
      }
      setState(() {
        reader = candidate;
        fonts = chain;
        if (change != null)
          status = fonts.isEmpty ? '已恢复随包字体' : fonts.first.label;
        view = next;
        hit = null;
      });
      unawaited(old?.close());
      unawaited(candidate.prepareNeighbor(true).catchError((Object e) {
        if (mounted) debugPrint('连续邻章预取失败');
      }));
    } catch (e) {
      await candidate.close();
      if (mounted)
        setState(() {
          status = old == null ? '打开失败，请重新加载' : '目标不可用，保留当前位置';
        });
    } finally {
      if (mounted)
        setState(() {
          busy = false;
        });
    }
  }

  bool moving = false;
  void scroll(double delta) {
    if (busy || delta == 0 || reader == null) return;
    pending += delta;
    if (!moving) unawaited(drain());
  }

  Future<void> drain() async {
    setState(() {
      moving = true;
      selection = null;
      wanted = null;
      status = '';
    });
    final r = reader!;
    try {
      while (mounted && pending != 0) {
        final delta = pending.clamp(-r.extent, r.extent).toDouble();
        pending -= delta;
        final next = await r.scrollBy(delta);
        if (!mounted) return;
        if (identical(next, view)) {
          pending = 0;
          break;
        }
        setState(() {
          view = next;
          hit = null;
        });
      }
    } catch (e) {
      pending = 0;
      if (mounted)
        setState(() {
          view = r.current;
          status = '滚动失败，保留原位';
        });
    } finally {
      if (mounted)
        setState(() {
          moving = false;
        });
    }
  }

  Future<void> act({Offset? tap, bool restore = false}) async {
    if (busy || moving || view == null) return;
    setState(() {
      busy = true;
      status = '';
    });
    final r = reader!;
    try {
      if (tap != null) {
        selection = null;
        final pick = await r.tap(view!, tap);
        if (mounted)
          setState(() {
            view = r.current;
            hit = pick;
          });
      } else if (restore) {
        selection = null;
        final next = await r.open(bookmark: saved!);
        if (mounted)
          setState(() {
            view = next;
            hit = null;
          });
      } else {
        final mark = await r.bookmark(view!);
        if (mounted)
          setState(() {
            if (mark != null) saved = mark;
            status = mark == null ? '当前没有文字锚点' : '已保存本次会话书签';
          });
      }
    } catch (e) {
      if (mounted)
        setState(() {
          view = r.current;
          status = '当前位置不可用';
        });
    } finally {
      if (mounted)
        setState(() {
          busy = false;
        });
    }
  }

  @override
  Widget build(BuildContext context) {
    final r = reader;
    final v = view;
    final locked = busy || moving || r == null || v == null;
    return Scaffold(
        backgroundColor: const Color(0xffe2e7e2),
        appBar: AppBar(title: Text(v == null ? '连续阅读' : _titles[v.section])),
        body: SafeArea(
            child: Column(children: [
          Wrap(alignment: WrapAlignment.center, children: [
            if (widget.connectDevice != null)
              IconButton(
                  tooltip: '选择排版字体',
                  icon: Icon(fonts.isEmpty
                      ? Icons.font_download_outlined
                      : Icons.font_download),
                  onPressed: locked ? null : choose),
            TextButton(
                onPressed: locked ? null : () => open(!r.vertical),
                child: Text(r?.vertical == true ? '切到横排' : '切到竖排')),
            TextButton(
                onPressed: locked ? null : () => act(),
                child: const Text('存书签')),
            TextButton(
                onPressed:
                    locked || saved == null ? null : () => act(restore: true),
                child: const Text('回书签')),
          ]),
          Expanded(
              child: Padding(
                  padding: const EdgeInsets.symmetric(horizontal: 12),
                  child: r == null || v == null
                      ? Center(
                          child: busy
                              ? const CircularProgressIndicator()
                              : TextButton(
                                  onPressed: () => open(false),
                                  child: const Text('重新加载')))
                      : FlFlowView(
                          reader: r,
                          viewport: v,
                          onScroll: scroll,
                          onTap: (p) => act(tap: p),
                          selection: selection,
                          onSelect: select,
                          hit: hit))),
          SizedBox(
              height: 28,
              child: Center(
                  child: Padding(
                      padding: const EdgeInsets.symmetric(horizontal: 16),
                      child: Text(
                          status.isEmpty
                              ? (v?.slices.length == 2
                                  ? '两章同屏 · 长按跨章拖选'
                                  : '拖动或滚轮阅读 · 点按选句')
                              : selection != null &&
                                      identical(selection!.view, v)
                                  ? '$status · ${selection!.text.replaceAll("\n", " / ")}'
                                  : status,
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis)))),
          Row(mainAxisAlignment: MainAxisAlignment.center, children: [
            TextButton(
                onPressed:
                    locked || v.atStart ? null : () => scroll(-r.extent * .8),
                child: const Text('上一屏')),
            TextButton(
                onPressed:
                    locked || v.atEnd ? null : () => scroll(r.extent * .8),
                child: const Text('下一屏')),
          ])
        ])));
  }
}
