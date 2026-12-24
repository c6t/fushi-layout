import 'package:flutter/widgets.dart';
import 'package:fushi_layout/fushi_layout.dart';

import 'bridge.dart';

final class Surface extends DeviceBenchmark {
  Surface(Map<String, Object?> config)
    : item = config['item'] as String,
      super(config);

  final String item;
  FlRaster? raster;

  bool get vertical => view.mode == 'vertical-rl';
  bool get interactive => item == 'popup' || item == 'srs';

  Future<FlRaster> activate(FlRaster current, int value) async {
    final point = Offset(vertical ? view.size.width - 24 : 24, 24);
    final action = await session.activate(current.version, point);
    if (action.action != null) throw StateError('页面试图触发外部动作');
    final expected = item == 'popup'
        ? const ['星明かり【名詞】', '星の光で辺りが明るいこと']
        : const ['裏返して読みを確認', 'ほしあかり'];
    final found = await session.search(action.page.version, expected[value]);
    if (found.matches != 1) throw StateError('翻面或展开后正文不符');
    return action.page;
  }

  Future<FlOverlay> mark(FlRaster current, int value) async {
    final v = current.version;
    final hit = item == 'lyrics'
        ? await session.search(v, const ['遠い光をたどる', '朝の海へ向かう'][value])
        : await session.hit(
            v,
            Offset(
              vertical ? view.size.width - 20 - value * 152 : 22,
              vertical ? 22 : 28.0 + value * 156,
            ),
          );
    if (hit.matches != 1 || (item == 'manga' && hit.offset == null)) {
      throw StateError('未命中目标正文');
    }
    return hit.overlay;
  }

  @override
  Future<void Function()?> renderNative(String operation, int value) async {
    final old = raster;
    final FlRaster next;
    FlOverlay? overlay;
    switch (operation) {
      case 'load':
        next = interactive
            ? await session.loadInteractive(html, view)
            : await session.load(html, view);
      case 'action':
        if (interactive) {
          next = await activate(old!, value);
        } else if (item == 'tools') {
          next = await session.reflow(
            old!.version,
            view.copyWith(fontSize: value == 1 ? 20 : 16),
          );
        } else {
          next = old!;
          overlay = await mark(next, value);
        }
      case 'turn':
      case 'scroll':
        final step = vertical ? view.size.width : view.size.height;
        final distance = operation == 'scroll'
            ? value.toDouble()
            : step * value;
        final offset = vertical ? Offset(-distance, 0) : Offset(0, distance);
        next = await session.scrollTo(old!.version, offset);
        if (next.offset != offset) throw StateError('滚动未到达目标位置');
      default:
        throw StateError('未知操作');
    }
    raster = next;
    content.value = FlRasterSurface(raster: next, overlay: overlay);
    return identical(next, old) ? null : old?.image.dispose;
  }

  @override
  Future<void> run() async {
    await waitForView(view);
    await sample('cold', 0, 'load', 0);
    for (int i = 0; i < count; i++) {
      await sample('warm', i, 'load', 0);
    }
    for (int i = 0; i < count; i++) {
      await sample('action', i, 'action', i.isEven ? 1 : 0);
    }
    for (int i = 0; i < count; i++) {
      await sample('scroll', i, 'scroll', (i + 1) * 16);
    }
    for (int i = 0; i < count; i++) {
      await sample('turn', i, 'turn', const [1, 2, 1, 0][i % 4]);
    }
    if (!web) {
      content.value = const SizedBox.expand();
      await nextFrame();
      raster?.image.dispose();
      await session.close();
    }
  }
}

void main() => launch((config) => Surface(config).run());
