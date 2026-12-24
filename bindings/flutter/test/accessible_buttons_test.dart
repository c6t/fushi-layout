import 'dart:ui' show SemanticsAction, Tristate;

import 'package:flutter/services.dart' show LogicalKeyboardKey;
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:fushi_layout/fushi_layout.dart';

Map<String, Object> item(String label, String path, num x) => {
      'role': 'text',
      'level': 0,
      'label': label,
      'path': path,
      'rect': {'x': x, 'y': 8, 'width': 90, 'height': 48},
    };

void main() {
  test('旧文字节点不携带按钮状态，不完整或矛盾的按钮声明拒绝解析', () {
    final text = item('Plain', '1/0', 0);
    expect(FlReadingNode.fromJson(text).buttonEnabled, isNull);
    for (final invalid in <Object?>[
      null,
      {},
      {'kind': 'button'},
      {'kind': 'button', 'enabled': 1},
      {'kind': 'link', 'enabled': true},
    ]) {
      expect(() => FlReadingNode.fromJson({...text, 'control': invalid}),
          throwsFormatException);
    }
    for (final extra in [
      {'role': 'link'},
      {'path': ''}
    ]) {
      expect(
          () => FlReadingNode.fromJson({
                ...text,
                ...extra,
                'control': {'kind': 'button', 'enabled': true}
              }),
          throwsFormatException);
    }
  });

  testWidgets('单页和有序阅读层用同一按钮路径，禁用项不能执行动作', (tester) async {
    final handle = tester.ensureSemantics();
    try {
      final nodes = [
        FlReadingNode.fromJson({
          ...item('Off', '1/1', 0),
          'control': {'kind': 'button', 'enabled': false}
        }),
        FlReadingNode.fromJson({
          ...item('On', '1/2', 100),
          'control': {'kind': 'button', 'enabled': true}
        }),
      ];
      for (final order in [null, 5]) {
        final actions = <String>[];
        await tester.pumpWidget(WidgetsApp(
            color: const Color(0xffeeeeee),
            builder: (_, child) => FocusTraversalGroup(
                child: FocusScope(
                    autofocus: true,
                    child: FlReadingLayer(
                        key: ValueKey(order),
                        nodes: nodes,
                        order: order,
                        onActivateLink: (_) => fail('按钮不能按链接派发'),
                        onActivateButton: actions.add)))));
        await tester.pumpAndSettle();
        final entries =
            tester.semantics.simulatedAccessibilityTraversal().toList();
        final enabled = entries.singleWhere((n) => n.label == 'On');
        final disabled = entries.singleWhere((n) => n.label == 'Off');
        expect(enabled.flagsCollection.isButton, true);
        expect(enabled.flagsCollection.isEnabled, Tristate.isTrue);
        expect(disabled.flagsCollection.isButton, true);
        expect(disabled.flagsCollection.isEnabled, Tristate.isFalse);
        expect(disabled.getSemanticsData().hasAction(SemanticsAction.tap),
            isFalse);
        enabled.owner!.performAction(enabled.id, SemanticsAction.tap);
        expect(actions, ['1/2']);
        await tester.sendKeyEvent(LogicalKeyboardKey.tab);
        await tester.pumpAndSettle();
        final focused = tester.semantics
            .simulatedAccessibilityTraversal()
            .where((n) => n.flagsCollection.isFocused == Tristate.isTrue);
        expect(focused.map((n) => n.label), ['On']);
        for (final key in [
          LogicalKeyboardKey.enter,
          LogicalKeyboardKey.space
        ]) {
          await tester.sendKeyEvent(key);
          await tester.pump();
        }
        expect(actions, ['1/2', '1/2', '1/2']);
        await tester.pumpWidget(const SizedBox.shrink());
        await tester.pumpAndSettle();
      }
    } finally {
      handle.dispose();
    }
  });
}
