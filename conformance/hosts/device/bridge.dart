import 'dart:async';
import 'dart:convert';
import 'dart:ui' as ui;

import 'package:flutter/services.dart';
import 'package:flutter/rendering.dart';
import 'package:flutter/widgets.dart';
import 'package:fushi_layout/session.dart';

const channel = MethodChannel('measure');
final root = GlobalKey();
final timer = Stopwatch();
final phases = <String, int>{};
int requests = 0;
int backgroundBytes = 0;
final content = ValueNotifier<Widget>(const SizedBox.expand());

/// 会话仅加载内置的测试文档。原生工作线程只提供锁定字体。
final class NativeSession implements FlTransport {
  NativeSession(this.ordinary);
  final bool ordinary;
  int completed = 0;
  int previewUs = 0;

  void _sent(Map<String, dynamic> request, bool foreground) {
    if (!ordinary || request['op'] != 'preview_scroll') return;
    if (foreground || phases.containsKey('previewX')) {
      throw StateError('预取未跟随前台滚动');
    }
    final x = request['x'] as num;
    final y = request['y'] as num;
    if (x != x.round() || y != y.round()) throw StateError('预取坐标未对齐');
    phases['previewX'] = x.round();
    phases['previewY'] = y.round();
  }

  void _received(Map<String, dynamic> request, Map<String, dynamic> data) {
    if (!ordinary || request['op'] != 'preview_scroll') return;
    final v = request['version'] as Map;
    if (data['preview'] != true ||
        data['document'] != v['document'] ||
        data['revision'] != v['revision'] ||
        data['scroll']?[0] != request['x'] ||
        data['scroll']?[1] != request['y'] ||
        data['reuse'] == null ||
        data['png'] is! Uint8List)
      throw StateError('预取结果与请求不符');
    completed++;
  }

  @override
  Future<Map<String, dynamic>> send(Map<String, dynamic> message) async {
    if (message['protocol'] != 1) throw StateError('协议不一致');
    final foreground = requests++ == 0;
    final request = message['request'] as Map<String, dynamic>;
    _sent(request, foreground);
    final pending = ordinary && request['op'] == 'preview_scroll'
        ? (Stopwatch()..start())
        : null;
    final response = (await channel.invokeListMethod<Uint8List>(
      'send',
      Uint8List.fromList(utf8.encode(jsonEncode(message['request']))),
    ))!;
    final data =
        jsonDecode(utf8.decode(response.first)) as Map<String, dynamic>;
    data['protocol'] = 1;
    if (response.last.isNotEmpty) data['png'] = response.last;
    if (foreground) {
      phases['transport'] = timer.elapsedMicroseconds;
      phases['bytes'] = response.last.length;
      // 保留本轮的交付凭据。画面交回后，报告还会用实际像素追溯到送图的那一版。
      if (data['retain_view'] == true) {
        phases['viewDocument'] = data['document'] as int;
        phases['viewRevision'] = data['revision'] as int;
      }
      if (data.containsKey('reuse_view')) {
        final held = message['request']['retained_views'] as Map<String, int>;
        phases['sourceView'] = data['reuse_view'] as int;
        phases['offeredDocument'] = held['document']!;
        phases['offeredLatest'] = held['latest']!;
        if (held.containsKey('earlier')) {
          phases['offeredEarlier'] = held['earlier']!;
        }
      }
    } else {
      _received(request, data);
      if (pending != null) previewUs += pending.elapsedMicroseconds;
      backgroundBytes += response.last.length;
    }
    return data;
  }

  @override
  Future<void> close() => channel.invokeMethod<void>('close');
}

Future<void> nextFrame() async {
  final binding = WidgetsBinding.instance;
  binding.scheduleFrame();
  await binding.endOfFrame;
}

Future<void> waitForView(FlSettings view) async {
  for (int i = 0; i < 30; i++) {
    await nextFrame();
    final window = ui.PlatformDispatcher.instance.views.single;
    if (window.devicePixelRatio == view.dpr &&
        window.physicalSize == view.size * view.dpr &&
        root.currentContext?.size == view.size)
      return;
  }
  final window = ui.PlatformDispatcher.instance.views.single;
  final size = window.physicalSize, dpr = window.devicePixelRatio;
  throw StateError('视口未就绪 $size @$dpr');
}

Future<void> start(Future<void> Function(Map<String, Object?>) run) async {
  try {
    final config = (await channel.invokeMapMethod<String, Object?>('config'))!;
    await run(config);
    await channel.invokeMethod<void>('done');
  } catch (error, trace) {
    await channel.invokeMethod<void>('failed', '$error\n$trace');
  }
}

void launch(Future<void> Function(Map<String, Object?>) run) {
  WidgetsFlutterBinding.ensureInitialized();
  FlutterError.onError = (details) {
    channel.invokeMethod<void>('failed', details.exceptionAsString());
  };
  runApp(
    Directionality(
      textDirection: TextDirection.ltr,
      child: RepaintBoundary(
        key: root,
        child: ValueListenableBuilder<Widget>(
          valueListenable: content,
          builder: (context, child, previous) => child,
        ),
      ),
    ),
  );
  start(run);
}

/// 统一两路就绪、读回与采样时点。具体操作由各内容宿主驱动。
abstract base class DeviceBenchmark {
  DeviceBenchmark(Map<String, Object?> config)
    : web = config['web'] as bool,
      html = config['html'] as String,
      units = config['units'] as int,
      count = config['count'] as int,
      transport = NativeSession(config.containsKey('item')),
      view = FlSettings(
        size: Size(
          (config['width'] as num).toDouble(),
          (config['height'] as num).toDouble(),
        ),
        dpr: (config['dpr'] as num).toDouble(),
        mode: config['mode'] as String,
        theme: config['theme'] as String,
      );

  final bool web;
  final String html;
  final int units, count;
  final FlSettings view;
  final NativeSession transport;
  late final session = FlSession(transport, prefetchScroll: transport.ordinary);

  Future<void> run();
  Future<void Function()?> renderNative(String operation, int value);

  Future<Uint8List> capture(String operation, int value) async {
    final old = await renderNative(operation, value);
    phases['decoded'] = timer.elapsedMicroseconds;
    await nextFrame();
    phases['paint'] = timer.elapsedMicroseconds;
    final boundary =
        root.currentContext!.findRenderObject()! as RenderRepaintBoundary;
    final image = await boundary.toImage(pixelRatio: view.dpr);
    phases['ready'] = timer.elapsedMicroseconds;
    try {
      if (image.width != view.size.width * view.dpr ||
          image.height != view.size.height * view.dpr) {
        throw StateError('图像尺寸不一致');
      }
      return (await image.toByteData(format: ui.ImageByteFormat.rawRgba))!
          .buffer
          .asUint8List();
    } finally {
      image.dispose();
      old?.call();
    }
  }

  Future<void> sample(
    String stage,
    int index,
    String operation,
    int value,
  ) async {
    phases.clear();
    requests = 0;
    timer
      ..reset()
      ..start();
    final Uint8List pixels;
    if (web) {
      await channel.invokeMethod<void>('web', {
        'operation': operation,
        'value': value,
      });
      phases['ready'] = timer.elapsedMicroseconds;
      pixels = (await channel.invokeMethod<Uint8List>('readback'))!;
    } else {
      pixels = await capture(operation, value);
    }
    timer.stop();
    phases['backgroundBytes'] = backgroundBytes;
    phases['requests'] = requests;
    if (!web && transport.ordinary) {
      phases['previewResponses'] = transport.completed;
      phases['previewTransportUs'] = transport.previewUs;
    }
    await channel.invokeMethod<void>('sample', {
      'stage': stage,
      'index': index,
      'value': value,
      'us': timer.elapsedMicroseconds,
      'phases': phases,
      'rgba': pixels,
    });
  }
}
