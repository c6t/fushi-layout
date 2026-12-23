import 'dart:async';
import 'dart:convert';
import 'dart:ui' as ui;

import 'package:flutter/rendering.dart';
import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';
import 'package:fushi_layout/fushi_layout.dart';
import 'package:fushi_layout/session.dart';
import 'package:fushi_layout/spread.dart';

const channel = MethodChannel('measure');
final root = GlobalKey();
final timer = Stopwatch();
final phases = <String, int>{};
int requests = 0;
int backgroundBytes = 0;
final content = ValueNotifier<Widget>(const SizedBox.expand());

/// 只发送版本已知的静态文档请求。包内资源由原生工作线程读取。
final class NativeSession implements FlTransport {
  @override
  Future<Map<String, dynamic>> send(Map<String, dynamic> message) async {
    if (message['protocol'] != 1) throw StateError('协议不一致');
    final foreground = requests++ == 0;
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
    } else {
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

final class Book {
  Book(Map<String, Object?> config)
    : web = config['web'] as bool,
      html = config['html'] as String,
      units = config['units'] as int,
      count = config['count'] as int,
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
  final session = FlSession(NativeSession());
  late FlVersion version;
  int lastPage = 0;
  Offset previousOffset = Offset.zero;
  void Function()? disposeLast;

  Future<Uint8List> flutter(String operation, int value) async {
    final old = disposeLast;
    if (operation == 'page') {
      final spread = await FlSpread.open(
        session,
        version,
        value,
        paired: false,
        prefetchForward: value >= lastPage,
      );
      lastPage = value;
      if (spread.first.index != value || spread.first.pages < 3) {
        throw StateError('分页范围不符合测试条件');
      }
      content.value = FlSpreadView(spread: spread);
      disposeLast = spread.dispose;
    } else {
      final distance = value.toDouble();
      final offset = view.mode == 'vertical-rl'
          ? Offset(-distance, 0)
          : Offset(0, distance);
      final FlRaster image = switch (operation) {
        'load' => await session.loadChapter(
          html,
          view,
          chapter: 'bench',
          units: units,
        ),
        'reflow' => await session.reflow(
          version,
          view.copyWith(fontSize: distance),
        ),
        'scroll' => await session.scrollTo(version, offset),
        _ => throw StateError('未知操作'),
      };
      if (operation == 'scroll' && image.offset != offset) {
        final actual = image.offset, limits = image.limits;
        final dx = actual.dx,
            dy = actual.dy,
            left = limits.left,
            bottom = limits.bottom;
        throw StateError('滚动未到达 $distance，实得 ($dx,$dy)，左界 $left，下界 $bottom');
      }
      if (operation == 'scroll') {
        unawaited(session.prepareScroll(image, previousOffset));
      }
      previousOffset = image.offset;
      version = image.version;
      content.value = FlRasterSurface(raster: image);
      disposeLast = image.image.dispose;
    }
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
      pixels = await flutter(operation, value);
    }
    timer.stop();
    phases['backgroundBytes'] = backgroundBytes;
    phases['requests'] = requests;
    await channel.invokeMethod<void>('sample', {
      'stage': stage,
      'index': index,
      'value': value,
      'us': timer.elapsedMicroseconds,
      'phases': phases,
      'rgba': pixels,
    });
  }

  Future<void> run() async {
    await waitForView(view);
    await sample('cold', 0, 'load', 0);
    for (int i = 0; i < count; i++) {
      await sample('warm', i, 'load', 0);
    }
    for (int i = 0; i < count; i++) {
      await sample('reflow', i, 'reflow', i.isEven ? 20 : 16);
    }
    for (int i = 0; i < count; i++) {
      await sample('scroll', i, 'scroll', (i + 1) * 24);
    }
    await sample('paginate', 0, 'page', 0);
    for (int i = 0; i < count; i++) {
      await sample('turn', i, 'page', const [1, 2, 1, 0][i % 4]);
    }
    if (!web) {
      content.value = const SizedBox.expand();
      await nextFrame();
      disposeLast?.call();
      await session.close();
    }
  }
}

Future<void> start() async {
  try {
    final config = (await channel.invokeMapMethod<String, Object?>('config'))!;
    await Book(config).run();
    await channel.invokeMethod<void>('done');
  } catch (error, trace) {
    await channel.invokeMethod<void>('failed', '$error\n$trace');
  }
}

void main() {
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
  start();
}
