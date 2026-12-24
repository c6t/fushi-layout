import 'dart:io';
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:fl_view_example/live.dart';
import 'package:fushi_layout/fushi_layout.dart';
import 'package:fushi_layout/preview_transport.dart';
import 'package:fushi_layout/session.dart';

// 控件销毁只能发起异步关闭。记录实际桥接层的退出，不能按固定延时推测进程已经结束。
final class _Tracked implements FlTransport {
  _Tracked(this.transport);
  final FlTransport transport;
  int closes = 0;
  bool done = false;
  Object? failure;
  @override
  Future<Map<String, dynamic>> send(Map<String, dynamic> request) =>
      transport.send(request);

  @override
  Future<void> close() async {
    closes++;
    try {
      await transport.close();
    } catch (e) {
      failure = e;
      rethrow;
    } finally {
      done = true;
    }
  }
}

void main() {
  collection('Windows', 'meiryo.ttc', Platform.isWindows);
  collection('macOS', 'ヒラギノ角ゴシック W3.ttc', Platform.isMacOS);
}

void collection(String platform, String file, bool available) {
  testWidgets('$platform 选择集合第二个字面、失败保留当前帧、恢复随包字体', (tester) async {
    final processes = <_Tracked>[];
    Future<FlTransport> watch(Future<FlTransport> process) async {
      final tracked = _Tracked(await process);
      processes.add(tracked);
      return tracked;
    }

    final root = Directory.current.parent.parent.parent.path;
    final exe = Platform.environment['FL_TEST_EXE'] ??
        '$root/target/release/examples/fl_view_host${Platform.isWindows ? ".exe" : ""}';
    final fonts =
        Platform.environment['FL_TEST_FONTS'] ?? '$root/conformance/fonts';
    await tester.binding.setSurfaceSize(const Size(1100, 900));
    addTearDown(() => tester.binding.setSurfaceSize(null));
    var reject = false;
    await tester.pumpWidget(MaterialApp(
        home: LivePage(
            connect: () => watch(
                PreviewTransport.start(executable: exe, resourceRoot: fonts)),
            connectDevice: (chain) {
              if (reject) throw const FormatException('拒绝候选');
              return watch(PreviewTransport.start(
                  executable: exe,
                  deviceFonts: chain,
                  read: (_, __, ___) async => null));
            })));
    final view = find.byType(FlView);
    FlRaster frame() => tester.widget<FlView>(view).raster;
    Future<void> until(bool Function() done) async {
      final clock = Stopwatch()..start();
      while (!done()) {
        if (clock.elapsed > const Duration(seconds: 40))
          fail(
              '等待字体或页面超时 ${tester.widgetList<Text>(find.byType(Text)).map((t) => t.data).take(18).join(" ")}');
        await tester.runAsync(
            () => Future<void>.delayed(const Duration(milliseconds: 15)));
        await tester.pump(const Duration(milliseconds: 16));
      }
    }

    Future<List<int>> pixels() async {
      final data = await tester.runAsync(() => frame().image.toByteData());
      return data!.buffer.asUint8List().toList();
    }

    await until(() => view.evaluate().isNotEmpty);
    final original = await pixels();
    final before = frame();
    await tester.tap(find.text('选择本机字体'));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 400));
    await tester.enterText(find.byType(TextField).last, file);
    final item = find.text('$file  #1');
    await until(() => item.evaluate().isNotEmpty);
    await tester.tap(item);
    await until(() => frame() != before);
    final selected = frame();
    final after = await pixels();
    expect(after, isNot(equals(original)));
    reject = true;
    await tester.pump(const Duration(milliseconds: 400));
    await tester.tap(item);
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 400));
    await tester.enterText(find.byType(TextField).last, file);
    await until(() => find.text('$file  #0').evaluate().isNotEmpty);
    await tester.tap(find.text('$file  #0'));
    await until(() => find.textContaining('已保留原排版').evaluate().isNotEmpty);
    expect(frame(), same(selected));
    await tester.pump(const Duration(milliseconds: 400));
    await tester.tap(item);
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 400));
    await tester.tap(find.text('恢复随包字体'));
    await until(() => frame() != selected);
    expect(await pixels(), equals(original));
    await tester.pumpWidget(const SizedBox.shrink());
    await until(() => processes.every((p) => p.done));
    expect(processes, hasLength(3));
    for (final p in processes) {
      expect(p.closes, 1);
      expect(p.failure, isNull);
    }
  }, skip: !available, timeout: const Timeout(Duration(minutes: 3)));
}
