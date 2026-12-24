import 'dart:io';
import 'dart:ui' as ui;
import 'package:flutter_test/flutter_test.dart';
import 'package:fushi_layout/preview_transport.dart';
import 'package:fushi_layout/session.dart';

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  final root = Directory.current.parent.parent.parent.path;
  final exe = Platform.environment['FL_TEST_EXE'] ??
      '$root/target/release/examples/fl_view_host${Platform.isWindows ? ".exe" : ""}';
  const view = FlSettings(size: ui.Size(240, 220), dpr: 2);
  Future<FlSession> start() async => FlSession(await PreviewTransport.start(
      executable: exe,
      resourceRoot: '$root/crates/fl_engine/tests/corpus/assets'));
  String document(String css, String body) =>
      '''<!doctype html><html data-fl-flow="neutral">
  <style>@font-face{font-family:T;src:url(ahem.woff)}body{margin:0;font:40px/1 T}$css</style><body>$body''';

  test('行外光标限定于当前页与当前版本，精确点击不吸附', () async {
    final session = await start();
    addTearDown(session.close);
    final html = document(
        'p{margin:0;padding-left:40px;width:180px}p+p{break-before:page}',
        '<p><a href="#next">XX</a></p><p id="next">XXX</p>');
    final first =
        await session.loadChapter(html, view, chapter: 'test', units: 2);
    addTearDown(first.image.dispose);
    final point = (await session.chapterPoints(first.version, [0])).single;
    final gap = ui.Offset(202, point.rect.center.dy);
    expect((await session.hit(first.version, gap)).offset, isNull);
    expect(await session.caretAt(first.version, gap),
        (path: point.path, nodeIndex: point.nodeIndex, offset: 2));
    expect(
        await session.caretAt(first.version, const ui.Offset(-1, 20)), isNull);
    await expectLater(
        session.caretAt(first.version, const ui.Offset(double.nan, 20)),
        throwsArgumentError);
    final pages = await Future.wait(
        [for (int i = 0; i < 2; i++) session.pageAt(first.version, i)]);
    for (final p in pages) {
      addTearDown(p.image.dispose);
      final head = p.first!;
      final at = ui.Offset(202, head.rect.center.dy);
      expect((await session.pickPage(p, at)).caret, isNull);
      expect(await session.pageCaret(p, at),
          (path: head.path, nodeIndex: head.nodeIndex, offset: p.index + 2));
    }
    final next =
        await session.reflow(first.version, view.copyWith(fontSize: 22));
    addTearDown(next.image.dispose);
    await expectLater(session.pageCaret(pages.first, gap), throwsStateError);
  });

  test('分页与连续选区只覆盖实际旋转并裁剪后的文字', () async {
    final session = await start();
    addTearDown(session.close);
    final html = document(
        'div{width:40px;height:40px;margin:80px;transform:rotate(90deg);'
            'clip-path:polygon(0 0,50% 0,50% 100%,0 100%)}section{overflow:hidden;border-radius:50%}',
        '<div><section>X</section></div>');
    final frame =
        await session.loadChapter(html, view, chapter: 'test', units: 1);
    addTearDown(frame.image.dispose);
    final native = await session.pageAt(frame.version, 0);
    addTearDown(native.image.dispose);
    final origin =
        (await session.chapterPoints(frame.version, [0])).single.rect.center;
    const delta = ui.Offset(0, -12);
    final selected = await session.selectChapter(frame,
        origin: origin + delta, focus: origin + delta);
    final pick =
        await session.pickPage(native, native.first!.rect.center + delta);
    for (final selection in [selected!, pick.selection!]) {
      expect(selection.text, 'X');
      final center = selection.rects.single.center;
      expect(selection.path.contains(center + delta), isTrue);
      expect(selection.path.contains(center - delta), isFalse);
      expect(
          selection.path.contains(center - const ui.Offset(17, 17)), isFalse);
    }
    expect((await session.hit(frame.version, origin + delta)).matches, 1);
    expect((await session.hit(frame.version, origin - delta)).matches, 0);
  });
}
