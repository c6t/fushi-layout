import 'dart:async';

import 'package:flutter/widgets.dart';
import 'package:fushi_layout/fushi_layout.dart';
import 'package:fushi_layout/spread.dart';

import 'bridge.dart';

final class Book extends DeviceBenchmark {
  Book(super.config);

  late FlVersion version;
  int lastPage = 0;
  Offset previousOffset = Offset.zero;
  void Function()? disposeLast;

  @override
  Future<void Function()?> renderNative(String operation, int value) async {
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
    return old;
  }

  @override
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

void main() => launch((config) => Book(config).run());
