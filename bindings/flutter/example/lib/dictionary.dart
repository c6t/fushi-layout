import 'dart:async';
import 'dart:io';
import 'dart:convert';
import 'dart:typed_data';

import 'package:flutter/material.dart';
import 'package:fushi_layout/fushi_layout.dart';
import 'package:fushi_layout/session.dart';

import 'preview_transport.dart';
import 'practice.dart';
import 'wheel.dart';

/// 仅用于随包的原创 MDX 词条和练习卡。脚本拿不到主机路径或文件句柄。
class DictionaryPage extends StatefulWidget {
  const DictionaryPage(
      {super.key,
      this.executable,
      this.fonts,
      this.source,
      this.onAction,
      this.practice = false});
  final bool practice;
  final String? executable, fonts, source;
  final ValueChanged<FlAction>? onAction;
  @override
  State<DictionaryPage> createState() => _DictionaryPageState();
}

class _DictionaryPageState extends State<DictionaryPage> {
  FlSession? session;
  FlRaster? page;
  FlDiagnostics? diagnostics;
  String status = '正在加载词条…';
  bool busy = true;
  String answer = '';
  final _mouse = WidgetsBinding.instance.mouseTracker;
  bool _connected = false;
  FlSettings _view(bool mouse) => FlSettings(
      size: const Size(410, 580),
      dpr: 2,
      pointers: mouse ? const [FlPointer.fineHover] : const []);

  void _inputChanged() {
    if (!mounted ||
        busy ||
        page == null ||
        _connected == _mouse.mouseIsConnected) return;
    unawaited(_updateInput());
  }

  // 连接状态可能在首帧、翻面或滚动期间改变，始终以最后一次成功发布的版本重排。
  Future<void> _updateInput() async {
    busy = true;
    try {
      while (mounted && _connected != _mouse.mouseIsConnected) {
        final next = _mouse.mouseIsConnected;
        final result = await session!.reflow(page!.version, _view(next));
        _connected = next;
        _replace(result, status);
      }
    } catch (_) {
      if (mounted)
        setState(() {
          status = '输入设备变化后重排失败';
        });
    } finally {
      busy = false;
    }
  }

  final editor = TextEditingController();
  final _wheelQueue = WheelQueue();
  final _outer = ScrollController();
  bool _scrolling = false;
  @override
  void initState() {
    super.initState();
    _mouse.addListener(_inputChanged);
    unawaited(_load());
  }

  Future<void> _load() async {
    final base = File(Platform.resolvedExecutable).parent.path;
    final fontDir = widget.fonts ?? '$base/fonts';
    final entries = <String, Uint8List>{};
    Future<Uint8List?> read(String kind, String key, int limit) async {
      const faces = {'files/NotoSerif.ttf', 'files/NotoSansSC.ttf'};
      if (!(kind == 'stylesheet' && key == 'fonts.css') &&
          !(kind == 'font' && faces.contains(key))) return null;
      final file = File('$fontDir/$key');
      try {
        if (await file.length() > limit) return null;
        if (kind == 'stylesheet') {
          // 锁定字体表每行声明一个字族。只声明这个示例包允许读取的字体。
          final lines = await file.readAsLines();
          final css = lines
              .where((line) =>
                  !line.startsWith('@font-face') || faces.any(line.contains))
              .join('\n');
          final bytes = utf8.encode(css);
          return bytes.length <= limit ? bytes : null;
        }
        return entries[key] ??= await file.readAsBytes();
      } on FileSystemException {
        return null;
      }
    }

    try {
      final source = widget.practice
          ? practiceFront
          : await File(widget.source ?? '$base/styled-entry.html')
              .readAsString();
      if (!mounted) return;
      final host = FlSession(await PreviewTransport.start(
          executable: widget.executable,
          read: read,
          interactive: true,
          cardDemo: widget.practice));
      if (!mounted) {
        await host.close();
        return;
      }
      session = host;
      _connected = _mouse.mouseIsConnected;
      final view = _view(_connected);
      final loaded = await host.loadResilient(
          source.replaceFirst('../../../fonts/fonts.css', 'fonts.css'), view,
          scripts: true);
      final next = loaded.page;
      if (!mounted) {
        next.image.dispose();
        return;
      }
      setState(() {
        diagnostics = loaded.diagnostics;
        page = next;
        busy = false;
        status = loaded.diagnostics.staticFallback
            ? '脚本加载失败，已显示静态正文'
            : widget.practice
                ? '点按输入框，提交读音后显示答案'
                : '点按 CN 切换译文，或点按词条和发音链接';
      });
      _inputChanged();
    } catch (_) {
      if (mounted)
        setState(() {
          status = '加载失败，请检查示例文件、字体和预览进程';
          busy = false;
        });
    }
  }

  void _replace(FlRaster next, String message) {
    if (!mounted) {
      next.image.dispose();
      return;
    }
    final old = page;
    setState(() {
      page = next;
      status = message;
    });
    if (old != null)
      WidgetsBinding.instance.addPostFrameCallback((_) {
        old.image.dispose();
      });
  }

  void _wheel(FlVersion version, Offset point, Offset delta) {
    if (page?.version != version || session == null || (busy && !_scrolling))
      return;
    _wheelQueue.add(version, point, delta);
    if (!_scrolling) unawaited(_drain());
  }

  Future<void> _drain() async {
    busy = true;
    _scrolling = true;
    try {
      while (mounted && page != null && session != null) {
        final input = _wheelQueue.take(page!.version);
        if (input == null) break;
        final next =
            await session!.scrollAt(input.version, input.point, input.delta);
        final remaining = next.overscroll!.remaining.dy;
        if (mounted && _outer.hasClients && remaining != 0) {
          _outer.position.pointerScroll(remaining);
        }
        _replace(next, '已滚动 ${next.offset.dy.round()} px');
      }
    } catch (_) {
      if (mounted)
        setState(() {
          status = '滚动未完成';
        });
    } finally {
      _wheelQueue.clear();
      _scrolling = false;
      busy = false;
      _inputChanged();
    }
  }

  Future<String?> _readAnswer() async {
    editor.text = answer;
    return showDialog<String>(
        context: context,
        builder: (context) => AlertDialog(
              title: const Text('输入读音'),
              content: TextField(
                  controller: editor,
                  autofocus: true,
                  onSubmitted: (v) => Navigator.pop(context, v)),
              actions: [
                TextButton(
                    onPressed: () => Navigator.pop(context),
                    child: const Text('取消')),
                FilledButton(
                    onPressed: () => Navigator.pop(context, editor.text),
                    child: const Text('提交')),
              ],
            ));
  }

  Future<void> _tap(FlVersion version, Offset point) =>
      _activate(version, point: point);

  Future<void> _pressButton(FlVersion version, String path) =>
      _activate(version, button: path);

  Future<void> _activate(FlVersion version,
      {Offset? point, String? button}) async {
    final host = session, previous = page;
    if (busy || host == null || previous == null || previous.version != version)
      return;
    setState(() {
      busy = true;
    });
    try {
      if (widget.practice && point != null) {
        final hit = await host.hit(version, point);
        if (!mounted) return;
        if (hit.field == 'text') {
          final value = await _readAnswer();
          if (!mounted || value == null) return;
          final edited = await host.setValue(version, point, value);
          answer = value;
          _replace(edited, '读音已提交');
          return;
        }
      }
      final next = button == null
          ? await host.activate(version, point!)
          : await host.activateButton(version, button);
      if (!mounted) {
        next.page.image.dispose();
        return;
      }
      final action = next.action;
      if (widget.practice &&
          action?.kind == FlActionKind.pycmd &&
          action?.target == 'showAnswer') {
        next.page.image.dispose();
        final back = await host.loadResilient(practiceBack, _view(_connected),
            scripts: true);
        diagnostics = back.diagnostics;
        _replace(
            back.page,
            back.diagnostics.staticFallback
                ? '脚本加载失败，已显示静态正文'
                : answer.trim().isEmpty
                    ? '已显示答案'
                    : answer.trim() == 'はる'
                        ? '回答正确'
                        : '再试一次，读音是 はる');
        if (mounted) widget.onAction?.call(action!);
        return;
      }
      final message = switch (action) {
        (kind: FlActionKind.entry, target: 'lamp') => '宿主收到跳转请求 · lamp',
        (kind: FlActionKind.sound, target: 'lantern_uk.mp3') =>
          '宿主收到发音请求 · 示例未附录音',
        null => '已更新词条',
        _ => '已拒绝未知目标',
      };
      _replace(next.page, message);
      if (action != null &&
          ((action.kind == FlActionKind.entry && action.target == 'lamp') ||
              (action.kind == FlActionKind.sound &&
                  action.target == 'lantern_uk.mp3')))
        widget.onAction?.call(action);
    } catch (_) {
      if (mounted)
        setState(() {
          status = '未能激活此位置';
        });
    } finally {
      if (mounted)
        setState(() {
          busy = false;
        });
      _inputChanged();
    }
  }

  @override
  void dispose() {
    _mouse.removeListener(_inputChanged);
    _outer.dispose();
    editor.dispose();
    page?.image.dispose();
    final host = session;
    if (host != null) unawaited(host.close().catchError((Object _) {}));
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final current = page;
    final d = diagnostics;
    return Scaffold(
      appBar: AppBar(title: Text(widget.practice ? '练习卡' : '词典交互预览'), actions: [
        if (d != null)
          IconButton(
              tooltip: '加载诊断',
              icon: const Icon(Icons.info_outline),
              onPressed: () => showDialog<void>(
                  context: context,
                  builder: (context) => AlertDialog(
                          title: const Text('加载诊断'),
                          content: Text(
                              '未知属性 ${d.unknownProperties} · 不支持的值 ${d.unsupportedValues}\n'
                              '未知规则 ${d.unknownAtRules} · 无效选择器 ${d.rejectedSelectors}\n'
                              '资源失败 ${d.resourceErrors} · 权限拒绝 ${d.permissionDenied}\n'
                              '脚本错误 ${d.scriptErrors ?? "未运行"}${d.staticFallback ? " · 已回退静态正文" : ""}'),
                          actions: [
                            TextButton(
                                onPressed: () => Navigator.pop(context),
                                child: const Text('关闭'))
                          ])))
      ]),
      body: SafeArea(
          child: SingleChildScrollView(
        controller: _outer,
        padding: const EdgeInsets.all(16),
        child: Center(
            child: Column(children: [
          Text(status, style: Theme.of(context).textTheme.bodyMedium),
          const SizedBox(height: 12),
          if (current != null)
            SizedBox(
                width: 410,
                height: 580,
                child: FlView(
                    raster: current,
                    onTap: d?.staticFallback == true ? null : _tap,
                    onActivateButton:
                        d?.staticFallback == true ? null : _pressButton,
                    onScrollAt: _wheel))
          else if (busy)
            const CircularProgressIndicator(),
        ])),
      )),
    );
  }
}
