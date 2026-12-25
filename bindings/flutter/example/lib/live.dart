import 'dart:async';
import 'dart:convert';
import 'package:flutter/material.dart';
import 'package:fushi_layout/fushi_layout.dart';
import 'package:fushi_layout/session.dart';
import 'preview_transport.dart';
import 'font_picker.dart';
import 'package:fushi_layout/device_fonts.dart';
import 'dictionary.dart';
import 'time_demo.dart';
import 'page_demo.dart';

const String sample =
    '朝の｜東京《とうきょう》は、まだ静かだった。\n窓を開けると、遠くで電車の音がした。\n\n雨停了。河岸的灯光落在水面上。\n\n｜東京《とうきょう》の空に、雲が流れていく。';

String buildDocument(String text, {bool device = false}) {
  final sheet = device ? '' : '<link rel="stylesheet" href="fonts.css">';
  final family = device
      ? ''
      : 'font-family:var(--fl-font-japanese),var(--fl-font-han-simplified);';
  const HtmlEscape escape = HtmlEscape(HtmlEscapeMode.element);
  final String body = escape.convert(text).replaceAllMapped(
      RegExp(r'｜([^｜《》\n]+)《([^｜《》\n]+)》'),
      (Match m) => '<ruby>${m[1]}<rt>${m[2]}</rt></ruby>');
  return '<!doctype html><html lang="ja" data-fl-flow="neutral"><meta charset="utf-8">'
      '$sheet<style>'
      'body{margin:20px;$family'
      'line-height:1.85;white-space:pre-wrap;overflow-wrap:anywhere}'
      'rt{font-size:0.55em}</style><body>$body</body></html>';
}

class LivePage extends StatefulWidget {
  const LivePage({super.key, required this.connect, this.connectDevice});
  final Future<FlTransport> Function(List<FlDeviceFont>)? connectDevice;
  final Future<FlTransport> Function() connect;
  @override
  State<LivePage> createState() => _LivePageState();
}

class _LivePageState extends State<LivePage> {
  FlSession? session;
  List<FlDeviceFont> _fonts = const [];

  Future<FlSession> _open(List<FlDeviceFont> chain) async {
    final transport = chain.isEmpty
        ? await widget.connect()
        : await widget.connectDevice!(chain);
    return FlSession(transport, prefetchScroll: true);
  }

  Future<void> _chooseFont() async {
    final choice = await chooseDeviceFont(context, _fonts);
    if (!mounted || choice == null || busy) return;
    await _render(change: choice);
  }

  FlRaster? page;
  FlOverlay? overlay;
  final TextEditingController text = TextEditingController(text: sample);
  final TextEditingController query = TextEditingController(text: '東京');
  double size = 18;
  bool vertical = false;
  bool dark = false;
  bool busy = false;
  String status = '';
  String? loaded;
  FlSettings get settings => FlSettings(
      size: const Size(440, 620),
      dpr: 2,
      fontSize: size,
      mode: vertical ? 'vertical-rl' : 'horizontal-tb',
      theme: dark ? 'dark' : 'light');

  @override
  void initState() {
    super.initState();
    unawaited(_render());
  }

  @override
  void dispose() {
    text.dispose();
    query.dispose();
    page?.image.dispose();
    final FlSession? old = session;
    if (old != null) unawaited(_end(old));
    super.dispose();
  }

  Future<void> _end(FlSession old) async {
    try {
      await old.close();
    } catch (e) {
      debugPrint('关闭预览会话失败：$e');
    }
  }

  Offset? _desired;
  bool _scrolling = false;

  // 在途时只更新目标位置，不为积压的每一格滚轮重画一帧。
  void _wheel(FlVersion version, Offset delta) {
    final FlRaster? current = page;
    if (current == null ||
        current.version != version ||
        loaded != text.text ||
        (busy && !_scrolling)) return;
    final Offset base = _desired ?? current.offset;
    final double distance = delta.dy == 0 ? delta.dx : delta.dy;
    final Rect bounds = current.limits;
    _desired = vertical
        ? Offset(
            (base.dx - distance).clamp(bounds.left, bounds.right).toDouble(),
            base.dy)
        : Offset(base.dx,
            (base.dy + distance).clamp(bounds.top, bounds.bottom).toDouble());
    if (!_scrolling) unawaited(_drainScroll());
  }

  Future<void> _drainScroll() async {
    _scrolling = true;
    try {
      while (mounted && session != null && _desired != null) {
        final Offset target = _desired!;
        if (page?.offset == target) break;
        await _render(scroll: target);
        if (_desired == target) break;
      }
    } finally {
      _desired = null;
      _scrolling = false;
    }
  }

  Future<void> _turn(bool forward) async {
    final FlRaster? current = page;
    if (current == null || loaded != text.text || busy) return;
    final double step = forward ? 0.85 : -0.85;
    final Offset target = vertical
        ? current.offset - Offset(step * current.size.width, 0)
        : current.offset + Offset(0, step * current.size.height);
    await _render(scroll: target);
  }

  Future<void> _render({Offset? scroll, List<FlDeviceFont>? change}) async {
    FlSession? candidate;
    if (busy) return;
    setState(() {
      busy = true;
      if (scroll == null) status = '排版中…';
    });
    try {
      final String input = text.text;
      final FlSettings view = settings;
      final chain = change ?? _fonts;
      if (change != null) candidate = await _open(chain);
      final FlSession host = candidate ?? (session ??= await _open(chain));
      if (!mounted) {
        await _end(host);
        return;
      }
      final FlRaster? previous = page;
      final FlRaster next =
          change != null || previous == null || loaded != input
              ? await host.load(
                  buildDocument(input, device: chain.isNotEmpty), view)
              : scroll != null
                  ? await host.scrollTo(previous.version, scroll)
                  : await host.reflow(previous.version, view);
      if (!mounted) {
        next.image.dispose();
        if (candidate != null) await _end(candidate);
        return;
      }
      if (candidate != null) {
        final old = session;
        session = candidate;
        _fonts = chain;
        if (old != null) unawaited(_end(old));
      }
      setState(() {
        page = next;
        overlay = null;
        loaded = input;
        status = '已排版 · ${size.toInt()} px · 点按正文高亮整句';
      });
      if (previous != null)
        WidgetsBinding.instance.addPostFrameCallback((_) {
          previous.image.dispose();
        });
    } catch (e) {
      if (change != null) {
        if (candidate != null) await _end(candidate);
        if (mounted) setState(() => status = '所选字体无法加载，已保留原排版');
        return;
      }
      final FlSession? old = session;
      session = null;
      loaded = null;
      if (old != null) unawaited(_end(old));
      if (mounted) setState(() => status = '排版失败，请检查预览进程和字体后重试');
    } finally {
      if (mounted) setState(() => busy = false);
    }
  }

  Future<void> _mark(Offset? pos) async {
    final FlRaster? current = page;
    final FlSession? host = session;
    if (current == null || host == null || busy) return;
    try {
      final FlMark mark = pos == null
          ? await host.search(current.version, query.text)
          : await host.hit(current.version, pos);
      if (!mounted || current != page || busy) return;
      setState(() {
        overlay = mark.overlay;
        status = pos == null
            ? '找到 ${mark.matches} 处'
            : mark.matches == 0
                ? '未命中文字'
                : '已选中一句 · 文本偏移 ${mark.offset}';
      });
    } catch (e) {
      if (mounted && current == page) setState(() => status = '标记失败，请重新排版');
    }
  }

  Widget _controls() {
    final FlRaster? current = page;
    final bool locked = busy || loaded != text.text;
    final bool canBack = !locked &&
        current != null &&
        (vertical
            ? current.offset.dx < current.limits.right
            : current.offset.dy > current.limits.top);
    final bool canForward = !locked &&
        current != null &&
        (vertical
            ? current.offset.dx > current.limits.left
            : current.offset.dy < current.limits.bottom);
    return Column(crossAxisAlignment: CrossAxisAlignment.stretch, children: [
      TextField(
          controller: text,
          onChanged: (_) => setState(() {
                status = "正文已修改，重新排版后生效";
              }),
          enabled: !busy,
          minLines: 5,
          maxLines: 9,
          maxLength: 4096,
          decoration: const InputDecoration(
              labelText: '正文',
              helperText: '注音写法  ｜東京《とうきょう》',
              border: OutlineInputBorder())),
      if (widget.connectDevice != null)
        TextButton.icon(
            onPressed: busy ? null : _chooseFont,
            icon: const Icon(Icons.font_download_outlined),
            label: Text(_fonts.isEmpty ? '选择本机字体' : _fonts.first.label,
                overflow: TextOverflow.ellipsis)),
      const SizedBox(height: 12),
      FilledButton(onPressed: busy ? null : _render, child: const Text('重新排版')),
      Row(children: [
        Expanded(
            child: TextButton(
                onPressed: busy
                    ? null
                    : () {
                        vertical = !vertical;
                        _render();
                      },
                child: Text(vertical ? '切到横排' : '切到竖排'))),
        Expanded(
            child: TextButton(
                onPressed: busy
                    ? null
                    : () {
                        dark = !dark;
                        _render();
                      },
                child: Text(dark ? '浅色' : '深色'))),
        IconButton(
            tooltip: '减小字号',
            icon: const Icon(Icons.text_decrease),
            onPressed: busy || size <= 12
                ? null
                : () {
                    size -= 2;
                    _render();
                  }),
        IconButton(
            tooltip: '增大字号',
            icon: const Icon(Icons.text_increase),
            onPressed: busy || size >= 36
                ? null
                : () {
                    size += 2;
                    _render();
                  }),
      ]),
      Row(children: [
        Expanded(
            child: OutlinedButton(
                onPressed: canBack ? () => _turn(false) : null,
                child: const Text('上一屏'))),
        const SizedBox(width: 10),
        Expanded(
            child: OutlinedButton(
                onPressed: canForward ? () => _turn(true) : null,
                child: const Text('下一屏'))),
      ]),
      const SizedBox(height: 8),
      TextField(
          controller: query,
          enabled: !locked,
          onSubmitted: (_) => _mark(null),
          decoration: InputDecoration(
              labelText: '查找',
              border: const OutlineInputBorder(),
              suffixIcon: IconButton(
                  tooltip: '查找全部',
                  onPressed: busy ? null : () => _mark(null),
                  icon: const Icon(Icons.search)))),
      const SizedBox(height: 12),
      Text(status, style: Theme.of(context).textTheme.bodySmall),
    ]);
  }

  @override
  Widget build(BuildContext context) {
    final FlRaster? current = page;
    final Widget preview = ColoredBox(
        color: Colors.white,
        child: SizedBox(
            width: 440,
            height: 620,
            child: current == null
                ? Center(
                    child: busy
                        ? const CircularProgressIndicator()
                        : const Text('等待排版'))
                : FlView(
                    raster: current,
                    onScroll: _wheel,
                    overlay: overlay,
                    onTap: (FlVersion v, Offset pos) => _mark(pos))));
    return Scaffold(
        appBar: AppBar(title: const Text('Fushi 实时排版'), actions: [
          IconButton(
              tooltip: '原生分页',
              icon: const Icon(Icons.auto_stories_outlined),
              onPressed: () => Navigator.of(context).push(
                  MaterialPageRoute<void>(
                      builder: (_) => PageDemo(connect: widget.connect)))),
          IconButton(
              tooltip: '实时时钟',
              icon: const Icon(Icons.timelapse_outlined),
              onPressed: () => Navigator.of(context).push(
                  MaterialPageRoute<void>(builder: (_) => const TimeDemo()))),
          IconButton(
              tooltip: '练习卡',
              icon: const Icon(Icons.style_outlined),
              onPressed: () => Navigator.of(context).push(
                  MaterialPageRoute<void>(
                      builder: (_) => const DictionaryPage(practice: true)))),
          TextButton.icon(
              icon: const Icon(Icons.menu_book_outlined),
              label: const Text('词典交互'),
              onPressed: () => Navigator.of(context).push(
                  MaterialPageRoute<void>(
                      builder: (_) => const DictionaryPage()))),
        ]),
        body: SafeArea(child:
            LayoutBuilder(builder: (BuildContext context, BoxConstraints box) {
          final bool narrow = box.maxWidth < 850;
          return SingleChildScrollView(
              padding: const EdgeInsets.all(20),
              child: Center(
                  child: narrow
                      ? Column(children: [
                          _controls(),
                          const SizedBox(height: 16),
                          preview
                        ])
                      : Row(
                          mainAxisSize: MainAxisSize.min,
                          crossAxisAlignment: CrossAxisAlignment.start,
                          children: [
                              SizedBox(width: 340, child: _controls()),
                              const SizedBox(width: 24),
                              preview,
                            ])));
        })));
  }
}

Future<FlTransport> connectPreview() => PreviewTransport.start();

Future<FlTransport> connectDevicePreview(List<FlDeviceFont> fonts) =>
    PreviewTransport.start(
        deviceFonts: fonts, read: (_, __, ___) async => null);
