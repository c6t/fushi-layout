import 'dart:ui' as ui;
import 'package:flutter/gestures.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter/rendering.dart' show RenderRepaintBoundary;
import 'package:flutter_test/flutter_test.dart';
import 'package:fushi_layout/fushi_layout.dart';

typedef RowData = Map<String, dynamic>;

const pageRect = [0, 0, 240, 240];
const turn = [0, 1, 0, -1, 0, 240, 0, 0, 1];
const full = {'rect': pageRect};
const frameV = (document: 1, revision: 1);
FlRaster raster(ui.Image image, List<RowData> areas,
        {List<RowData> axes = const [], FlVersion version = frameV}) =>
    FlRaster.fromFrame(version, image, {
      'schema': 'fl-display/2',
      'viewport': [240, 240],
      'dpr': 1,
      'pointer': {'areas': areas, 'axes': axes}
    });

ui.Image blank() {
  final recorder = ui.PictureRecorder();
  Canvas(recorder).drawColor(const Color(0xffffffff), BlendMode.src);
  final pic = recorder.endRecording();
  final result = pic.toImageSync(240, 240);
  pic.dispose();
  addTearDown(result.dispose);
  return result;
}

Widget host(Widget child) => Directionality(
    textDirection: TextDirection.ltr,
    child: Align(
        alignment: Alignment.topLeft,
        child: SizedBox(width: 120, height: 120, child: child)));

TransformationController zoomed() {
  final c = TransformationController(
      Matrix4.diagonal3Values(2, 2, 1)..setTranslationRaw(-50, -50, 0));
  addTearDown(c.dispose);
  return c;
}

void main() {
  testWidgets('最上层普通元素、局部裁剪、投影背面和旋转坐标', (tester) async {
    final image = blank();
    final page = raster(image, [
      {
        ...full,
        'cursor': 'pointer',
        'highlight': [255, 0, 0, 80]
      },
      {
        'rect': [0, 0, 50, 40],
        'inverse': turn,
        'cursor': 'move',
        'clips': [
          {
            'rect': [210, 0, 10, 40]
          }
        ]
      },
      {
        'rect': [210, 0, 8, 10]
      },
      {
        ...full,
        'cursor': 'wait',
        'inverse': [1, 0, 0, 0, 1, 0, 0, 0, -1]
      },
    ]);
    expect(page.pointerAt(const Offset(215, 5)).cursor, MouseCursor.defer);
    expect(
        page.pointerAt(const Offset(215, 35)).cursor, SystemMouseCursors.move);
    expect(
        page.pointerAt(const Offset(225, 35)).cursor, SystemMouseCursors.click);
    expect(page.pointerAt(const Offset(225, 35)).highlight,
        const Color(0x50ff0000));
    expect(page.pointerAt(const Offset(240, 5)).highlight, isNull);
  });

  testWidgets('嵌入窗口在内容圆角内覆盖父页的手势，局部轴换算到父视口', (tester) async {
    final image = blank();
    final page = raster(image, [
      {
        ...full,
        'zoom': false,
        'cursor': 'help',
        'inverse': turn,
        'frame': {
          'viewport': [100, 100],
          'radii': List.filled(4, [20, 20]),
          'inverse': [1, 0, -10, 0, 1, -10, 0, 0, 1],
          'layer': {
            'axes': [
              {'action': 'pan-y pinch-zoom'}
            ],
            'areas': [
              {...full, 'pan': 0, 'cursor': 'copy'}
            ]
          }
        }
      }
    ]);
    const center = Offset(190, 60);
    final hit = page.pointerAt(center);
    expect(hit.allowZoom, isTrue);
    expect(hit.cursor, SystemMouseCursors.copy);
    expect(
        hit
            .beginPan(center, const Offset(10, 1))
            .constrain(const Offset(-10, -4)),
        const Offset(-10, 0));
    expect(hit.beginPan(center, const Offset(1, 8)).allowed, isFalse);
    for (final p in [const Offset(229, 11), const Offset(235, 5)]) {
      expect(page.pointerAt(p).cursor, SystemMouseCursors.help);
      expect(page.pointerAt(p).allowZoom, isFalse);
    }
  });

  testWidgets('起始方向可反转，互不相交的局部单轴不能合并，透视使用局部切线', (tester) async {
    final image = blank();
    FlPointerHit policy(List<RowData> rules) => raster(
            image,
            [
              {...full, 'pan': rules.length - 1}
            ],
            axes: rules)
        .pointerAt(const Offset(50, 50));
    const origin = Offset(50, 50);
    final left = policy([
      {'action': 'pan-left'}
    ]);
    final active = left.beginPan(origin, const Offset(20, 1));
    expect(active.constrain(const Offset(-30, 20)), const Offset(-30, 0));
    expect(left.beginPan(origin, const Offset(-30, 0)).allowed, isFalse);
    final cross = policy([
      {'action': 'pan-x'},
      {
        'action': 'pan-x',
        'parent': 0,
        'inverse': [1, 0, 0, -0.1, 1, 0, 0, 0, 1]
      }
    ]);
    expect(cross.beginPan(origin, const Offset(10, 0)).allowed, isFalse);
    final diagonal = policy([
      {
        'action': 'pan-x',
        'inverse': [1, 0, 0, 0, 1, 0, 0.01, 0, 1]
      }
    ]);
    final moved = diagonal
        .beginPan(origin, const Offset(12, 4))
        .constrain(const Offset(20, 0));
    expect(moved.dx, closeTo(18, 1e-7));
    expect(moved.dy, closeTo(6, 1e-7));
  });

  testWidgets('损坏矩阵、循环规则、非法颜色与越界框架在绑定图片时拒绝', (tester) async {
    final image = blank();
    for (final field in <RowData>[
      {
        'rect': [0, 0, 3, -3]
      },
      {
        'rect': [0, 0, double.nan, 4]
      },
      {'pan': 2},
      {'inverse': List.filled(9, 0)},
      {
        'inverse': [0, 1, 0]
      },
      {
        'highlight': [1, -1, 0, 255]
      },
      {
        'highlight': [1, 3, 4, 256]
      },
      {'cursor': 'bad'},
      {'drag': 1},
      {'callout': null},
      {
        'clips': [false]
      },
      {
        'frame': {
          'viewport': [30, 20],
          'radii': []
        }
      },
    ]) {
      expect(
          () => raster(image, [
                {...full, ...field}
              ]),
          throwsFormatException,
          reason: field.keys.first);
    }
    for (final bad in <RowData>[
      {'action': 'pan-x', 'parent': 0},
      {'action': 'pan-y pan-up'},
      {'action': 'pinch-zoom none'}
    ]) {
      expect(() => raster(image, [full], axes: [bad]), throwsFormatException);
    }
  });

  testWidgets('触摸拖动锁定到声明元素的轴，松手后惯性不能穿过限制', (tester) async {
    final image = blank();
    final c = zoomed();
    final page = raster(image, [
      {...full, 'pan': 0, 'zoom': false}
    ], axes: [
      {'action': 'pan-x', 'inverse': turn}
    ]);
    await tester.pumpWidget(host(FlView(raster: page, controller: c)));
    final drag = await tester.startGesture(const Offset(60, 90));
    await drag.moveBy(const Offset(2, -33));
    await tester.pump();
    await drag.moveBy(const Offset(17, -31));
    await tester.pump();
    expect(c.value.entry(0, 3), -50);
    expect(c.value.entry(1, 3), lessThan(-65));
    await drag.up();
    await tester.pumpAndSettle();
    expect(c.value.entry(0, 3), -50);
    final after = c.value;
    await tester.dragFrom(const Offset(95, 60), const Offset(-80, -2));
    await tester.pumpAndSettle();
    expect(c.value, after);
  });

  testWidgets('禁止手势不妨碍点击、滚轮和宿主主动改变缩放', (tester) async {
    final image = blank();
    final c = zoomed();
    final page = raster(image, [
      {...full, 'pan': 0, 'zoom': false, 'callout': false}
    ], axes: [
      {'action': 'none'}
    ]);
    final events = <Offset>[];
    await tester.pumpWidget(host(FlView(
        raster: page,
        controller: c,
        onTap: (_, p) => events.add(p),
        onLongPress: (_, p) => events.add(p),
        onScroll: (_, p) => events.add(p))));
    await tester.tapAt(const Offset(50, 50));
    await tester.longPressAt(const Offset(50, 50));
    final before = c.value;
    await tester.dragFrom(const Offset(90, 90), const Offset(-70, -70));
    await tester.pumpAndSettle();
    expect(c.value, before);
    await tester.sendEventToBinding(const PointerScrollEvent(
        position: Offset(50, 50), scrollDelta: Offset(0, 20)));
    await tester.pumpAndSettle();
    expect(events, [const Offset(50, 50), const Offset(0, 10)]);
    c.value = Matrix4.diagonal3Values(3, 3, 1);
    await tester.pump();
    expect(
        tester
            .widget<InteractiveViewer>(find.byType(InteractiveViewer))
            .transformationController!
            .value,
        c.value);
  });

  testWidgets('双指缩放和单指平移分别授权，第二个触点也参与缩放判定', (tester) async {
    final image = blank();
    for (final blocked in [true, false]) {
      final controller = TransformationController();
      addTearDown(controller.dispose);
      final page = raster(image, [
        {...full, 'pan': 0},
        if (blocked)
          {
            'rect': [60, 0, 180, 240],
            'zoom': false,
            'pan': 0
          }
      ], axes: [
        {'action': 'pinch-zoom'}
      ], version: (
        document: blocked ? 1 : 2,
        revision: 1
      ));
      await tester
          .pumpWidget(host(FlView(raster: page, controller: controller)));
      final a = await tester.startGesture(const Offset(45, 60));
      final b = await tester.startGesture(const Offset(75, 60));
      await a.moveTo(const Offset(30, 60));
      await b.moveTo(const Offset(90, 60));
      await tester.pump();
      await a.moveTo(const Offset(10, 60));
      await b.moveTo(const Offset(110, 60));
      await tester.pump();
      if (blocked) {
        expect(controller.value, Matrix4.identity());
      } else {
        expect(controller.value.getMaxScaleOnAxis(), greaterThan(1.1));
      }
      await a.up();
      await b.up();
      await tester.pumpAndSettle();
    }
  });

  testWidgets('触摸反馈按裁剪绘制，取消、滚动意图和替换帧都清除按压', (tester) async {
    final image = blank();
    FlRaster page(int revision) => raster(image, [
          {
            ...full,
            'highlight': [20, 40, 60, 255],
            'clips': [
              {
                'rect': [0, 0, 80, 60]
              }
            ]
          }
        ], version: (
          document: 1,
          revision: revision
        ));
    final key = GlobalKey();
    Widget scene(int rev) =>
        host(RepaintBoundary(key: key, child: FlView(raster: page(rev))));
    Future<List<int>> pixels() async {
      final boundary =
          key.currentContext!.findRenderObject()! as RenderRepaintBoundary;
      return (await tester.runAsync(() async {
        final shot = await boundary.toImage();
        try {
          final data = await shot.toByteData();
          return [
            data!.getUint32((20 * 120 + 30) * 4),
            data.getUint32((80 * 120 + 30) * 4)
          ];
        } finally {
          shot.dispose();
        }
      }))!;
    }

    await tester.pumpWidget(scene(1));
    expect(await pixels(), [0xffffffff, 0xffffffff]);
    for (final action in ['cancel', 'move', 'revision']) {
      final finger = await tester.startGesture(const Offset(30, 20));
      await tester.pump();
      expect(await pixels(), [0x14283cff, 0xffffffff]);
      if (action == 'move') await finger.moveTo(const Offset(40, 85));
      if (action == 'revision') await tester.pumpWidget(scene(2));
      if (action == 'cancel') await finger.cancel();
      await tester.pump();
      expect(await pixels(), [0xffffffff, 0xffffffff]);
      if (action != 'cancel') await finger.up();
      await tester.pumpAndSettle();
    }
  });

  testWidgets('悬停按缩放后的位置选光标，禁用拖动的命中不发送拖放事件', (tester) async {
    final image = blank();
    final c = zoomed();
    final events = <(FlDragPhase, Offset)>[];
    final page = raster(image, [
      {...full, 'cursor': 'text'},
      {
        'rect': [35, 40, 20, 20],
        'cursor': 'grab',
        'drag': true
      }
    ]);
    await tester.pumpWidget(host(FlView(
        raster: page,
        controller: c,
        onDrag: (_, phase, pos) => events.add((phase, pos)))));
    final mouse = await tester.createGesture(kind: PointerDeviceKind.mouse);
    await mouse.addPointer(location: const Offset(90, 40));
    await tester.pumpAndSettle();
    MouseCursor active() =>
        tester.widget<MouseRegion>(find.byType(MouseRegion).first).cursor;
    expect(active(), SystemMouseCursors.text);
    await mouse.moveTo(const Offset(40, 40));
    await tester.pumpAndSettle();
    expect(active(), SystemMouseCursors.grab);
    final before = c.value;
    await mouse.down(const Offset(40, 40));
    await mouse.moveTo(const Offset(70, 45));
    await tester.pump();
    await mouse.moveTo(const Offset(80, 45));
    await tester.pump();
    await mouse.up();
    await tester.pumpAndSettle();
    expect(events.first, (FlDragPhase.start, const Offset(45, 45)));
    expect(events.last, (FlDragPhase.end, const Offset(65, 47.5)));
    expect(events.where((e) => e.$1 == FlDragPhase.update), isNotEmpty);
    expect(c.value, before);
    events.clear();
    await mouse.down(const Offset(90, 45));
    await mouse.moveTo(const Offset(40, 45));
    await mouse.up();
    await mouse.removePointer();
    await tester.pumpAndSettle();
    expect(events, isEmpty);
  });

  testWidgets('触摸结束后的第一次滚轮缩放不能继承触摸缩放限制', (tester) async {
    final c = zoomed();
    final page = raster(blank(), [
      {...full, 'pan': 0, 'zoom': false}
    ], axes: [
      {'action': 'none'}
    ]);
    await tester.pumpWidget(host(FlView(raster: page, controller: c)));
    await tester.dragFrom(const Offset(70, 70), const Offset(-45, 0));
    await tester.pumpAndSettle();
    final before = c.value.getMaxScaleOnAxis();
    await tester.sendEventToBinding(const PointerScrollEvent(
        position: Offset(55, 55), scrollDelta: Offset(0, -20)));
    await tester.pumpAndSettle();
    expect(c.value.getMaxScaleOnAxis(), greaterThan(before));
  });

  testWidgets('新帧取消旧的鼠标拖动，抬起不能落到新文档', (tester) async {
    final c = zoomed();
    final image = blank();
    final events = <(FlVersion, FlDragPhase)>[];
    Widget frame(FlVersion version) => host(FlView(
        raster: raster(
            image,
            [
              {...full, 'drag': true}
            ],
            version: version),
        controller: c,
        onDrag: (v, k, p) => events.add((v, k))));
    await tester.pumpWidget(frame(frameV));
    final m = await tester.createGesture(kind: PointerDeviceKind.mouse);
    await m.addPointer(location: const Offset(20, 20));
    await m.down(const Offset(20, 20));
    await m.moveTo(const Offset(65, 65));
    await tester.pump();
    await tester.pumpWidget(frame((document: 2, revision: 2)));
    await m.moveTo(const Offset(75, 20));
    await m.up();
    await m.removePointer();
    await tester.pumpAndSettle();
    expect(events, [
      (frameV, FlDragPhase.start),
      (frameV, FlDragPhase.update),
      (frameV, FlDragPhase.cancel)
    ]);
  });

  testWidgets('矢量区域只接受已解析的子项、有限坐标和可逆平面', (tester) async {
    final image = blank();
    FlRaster vector(Object? index, Object? rows) =>
        FlRaster.fromFrame(frameV, image, {
          'schema': 'fl-display/2',
          'viewport': [240, 240],
          'dpr': 1,
          'pointer': {
            'areas': [
              {
                ...full,
                'cursor': 'move',
                'vector': index,
                'highlight': [20, 40, 60, 255]
              }
            ],
            'axes': [],
            'vectors': rows
          }
        });
    const matrix = [1, 0, -20, 0, 1, -10, 0, 0, 1];
    const box = {
      'bounds': [0, 0, 50, 50],
      'inverse': matrix
    };
    const curve = {
      'fill_rule': 'nonzero',
      'path': [
        {
          'verb': 'move',
          'to': [0, 0]
        },
        {
          'verb': 'line',
          'to': [100, 0]
        },
        {
          'verb': 'line',
          'to': [0, 100]
        },
        {'verb': 'close'}
      ]
    };
    for (final row in [
      null,
      {},
      {
        'union': [0]
      },
      {
        'intersection': [-1, 0]
      },
      {
        'union': ['1']
      },
      {'fill_rule': 'bad', 'path': []},
      {
        'fill_rule': 'nonzero',
        'path': [
          {'verb': 'close'}
        ]
      },
      {
        'bounds': [10, 0, 0, 10],
        'inverse': matrix
      },
      {
        'bounds': [0, 0, double.infinity, 10],
        'inverse': matrix
      },
      {
        'bounds': [0, 0, 10, 10],
        'inverse': List.filled(9, 0)
      },
      {'union': [], 'intersection': []}
    ]) {
      expect(() => vector(0, [row]), throwsFormatException);
    }
    for (final index in [-1, 1, 1.0, '0', null]) {
      expect(() => vector(index, [box]), throwsFormatException);
    }
    for (final rows in [null, 5, '']) {
      expect(() => vector(0, rows), throwsFormatException);
    }
    final layer = vector(3, [
      box,
      curve,
      {
        'union': [0, 1]
      },
      {
        'intersection': [0, 2]
      }
    ]);
    final hit = layer.pointerAt(const Offset(30, 20));
    expect(hit.cursor, SystemMouseCursors.move);
    expect(layer.pointerAt(const Offset(15, 15)).cursor, MouseCursor.defer);
    expect(
        layer.pointerAt(const Offset(70, 60)).cursor, SystemMouseCursors.move);
    final values = await tester.runAsync(() async {
      final recorder = ui.PictureRecorder();
      hit.paintHighlight(Canvas(recorder));
      final picture = recorder.endRecording();
      final shot = await picture.toImage(100, 100);
      try {
        final bytes = await shot.toByteData();
        return [
          for (final i in [2030, 1515, 5565]) bytes!.getUint32(i * 4)
        ];
      } finally {
        shot.dispose();
        picture.dispose();
      }
    });
    expect(values, [0x14283cff, 0, 0x14283cff]);
    // 下标无环但多次引用同一项时，工作量仍随表长线性增长。
    final deep = vector(2048, [
      box,
      for (int i = 0; i < 2048; i++)
        {
          'intersection': [i, i]
        }
    ]);
    expect(
        deep.pointerAt(const Offset(30, 20)).cursor, SystemMouseCursors.move);
  });

  testWidgets('路径索引、可逆性和路径指令在绑定本帧时检查', (tester) async {
    final image = blank();
    FlRaster withMask(Object? index, Object? masks) =>
        FlRaster.fromFrame(frameV, image, {
          'schema': 'fl-display/2',
          'viewport': [240, 240],
          'dpr': 1,
          'pointer': {
            'areas': [
              {...full, 'cursor': 'move', 'mask': index}
            ],
            'axes': [],
            'masks': masks
          }
        });
    for (final malformed in [
      null,
      1,
      [[]],
      [
        [
          {'op': 'box'}
        ]
      ],
      [
        [
          {'op': 'push_transform', 'matrix': List.filled(9, 0)}
        ]
      ],
      [
        [
          {'op': 'push_path', 'fill_rule': 'bad', 'path': []}
        ]
      ]
    ]) {
      expect(() => withMask(0, malformed), throwsFormatException);
    }
    for (final index in [-1, null, 0, 1.5, '1']) {
      expect(() => withMask(index, []), throwsFormatException);
    }
  });

  testWidgets('同一文档中途改样式，当前触摸的允许轴继续有效，新触摸重新命中', (tester) async {
    final image = blank();
    final c = zoomed();
    final taps = <FlVersion>[];
    Widget view(int revision) => host(FlView(
        raster: raster(image, [
          {...full, 'pan': 0, 'zoom': false}
        ], version: (
          document: 1,
          revision: revision
        ), axes: [
          {'action': revision == 1 ? 'pan-y' : 'pan-x'}
        ]),
        controller: c,
        onTap: (v, _) => taps.add(v),
        onLongPress: (v, _) => taps.add(v)));
    await tester.pumpWidget(view(1));
    final finger = await tester.startGesture(const Offset(60, 100));
    await finger.moveBy(const Offset(0, -30));
    await tester.pump();
    await tester.pumpWidget(view(2));
    final last = c.value.entry(1, 3);
    await finger.moveBy(const Offset(-14, -27));
    await tester.pump();
    expect(c.value.entry(1, 3), lessThan(last - 10));
    expect(c.value.entry(0, 3), -50);
    await finger.up();
    await tester.pumpAndSettle();
    final after = c.value;
    await tester.dragFrom(const Offset(80, 100), const Offset(0, -60));
    await tester.pumpAndSettle();
    expect(c.value, after);
    final pending = await tester.startGesture(const Offset(20, 20));
    await tester.pumpWidget(view(3));
    await tester.pump(const Duration(seconds: 1));
    await pending.up();
    await tester.pumpAndSettle();
    expect(taps, isEmpty);
    await tester.tapAt(const Offset(40, 40));
    expect(taps, [(document: 1, revision: 3)]);
  });

  testWidgets('外层缩放后的滚轮位移按两重坐标变换传给宿主', (tester) async {
    final image = blank();
    final c = zoomed();
    final events = <Offset>[];
    await tester.pumpWidget(host(Transform.scale(
        alignment: Alignment.topLeft,
        scale: 2,
        child: FlView(
            raster: raster(image, [
              {...full, 'cursor': 'help'}
            ]),
            controller: c,
            onScroll: (_, delta) => events.add(delta)))));
    await tester.sendEventToBinding(const PointerScrollEvent(
        position: Offset(45, 45), scrollDelta: Offset(4, 20)));
    await tester.pumpAndSettle();
    expect(events, [const Offset(1, 5)]);
  });
}
