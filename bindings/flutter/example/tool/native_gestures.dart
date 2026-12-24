// 在正在运行的示例上发送指针事件。超时、章节错误和丢失书签都必须让巡检失败。
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:fushi_layout/session.dart';
import 'package:fushi_layout/spread.dart';

import 'native_smoke.dart' as smoke;

Future<void> _exercise() async {
  final device = LiveWidgetController(WidgetsBinding.instance);
  final view = find.byType(FlSpreadView);
  FlSpreadView current() => view.evaluate().single.widget as FlSpreadView;
  FlSpread spread() => current().spread;

  Future<void> waitFor(String action, bool Function() done) async {
    final clock = Stopwatch()..start();
    // runApp 在下一次事件循环挂载根节点，首帧之前不能调用查找器。
    while (WidgetsBinding.instance.rootElement == null ||
        view.evaluate().isEmpty ||
        !done()) {
      if (clock.elapsed > const Duration(seconds: 20)) {
        throw StateError('等待操作超时，$action');
      }
      await device.pump(const Duration(milliseconds: 60));
    }
  }

  Future<void> tap(String label, bool Function() done) async {
    await device.tap(find.text(label));
    await waitFor(label, done);
  }

  Offset point(FlNativePage page, FlPagePoint character) {
    final image =
        find.byWidgetPredicate((w) => w is RawImage && w.image == page.image);
    final box = device.getRect(image);
    final center = character.rect.center;
    return box.topLeft +
        Offset(center.dx * box.width / page.size.width,
            center.dy * box.height / page.size.height);
  }

  await waitFor('首章', () => spread().first.index == 0);
  final start = spread().first;
  final chapter = start.first!.anchor.chapter;
  await device.tapAt(point(start, start.first!));
  await waitFor(
      '题注链接',
      () =>
          find.text('旧线笔记').evaluate().isNotEmpty &&
          spread().first.first!.anchor.chapter != chapter);
  await tap(
      '返回原文',
      () =>
          spread().first.first!.anchor.chapter == chapter &&
          spread().first.index == 0);
  await tap('下一屏', () => spread().first.index == 1);
  final saved = spread().first.first!.anchor;
  await tap('存书签', () => find.text('已保存本次会话书签').evaluate().isNotEmpty);
  await device.drag(view, const Offset(-180, 0));
  await waitFor('横排向左翻页', () => spread().first.index == 2);
  await tap(
      '回书签',
      () =>
          spread().first.index == 1 &&
          spread().first.first!.anchor.unit == saved.unit);
  await tap(
      '切到竖排',
      () =>
          spread().reverse &&
          spread().first.first!.anchor.chapter == chapter &&
          spread().first.first!.anchor.unit <= saved.unit &&
          saved.unit <= spread().first.last!.anchor.unit);
  await tap('对开', () => spread().paired && spread().second != null);
  final left = spread().left!, right = spread().right!;
  final a = point(right, right.first!), b = point(left, left.first!);
  if (left.index != right.index + 1 || a.dx <= b.dx) {
    throw StateError('竖排对开顺序错误');
  }
  await device.tapAt(b);
  await waitFor(
      '竖排选字',
      () => current()
          .picks
          .any((pick) => pick.anchor?.unit == left.first!.anchor.unit));
  await device.drag(view, const Offset(180, 0));
  await waitFor('竖排向右翻页',
      () => spread().first.index == right.index + 2 && current().picks.isEmpty);
  await tap('上一屏', () => spread().first.index == right.index);
  debugPrint(
      'FL_GESTURES_OK bookmark=${saved.unit} right=${right.index} left=${left.index}');
}

Future<void> main() async {
  await smoke.main();
  try {
    await _exercise();
  } catch (error, stack) {
    debugPrint('FL_GESTURES_FAIL $error');
    debugPrintStack(stackTrace: stack);
    rethrow;
  }
}
