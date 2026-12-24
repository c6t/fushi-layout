import 'dart:convert';
import 'dart:typed_data';
import 'dart:ui' as ui;

import 'package:flutter_test/flutter_test.dart';
import 'package:fushi_layout/fushi_layout.dart' show FlVersion;
import 'package:fushi_layout/session.dart';
import 'package:fushi_layout/spread.dart';

Future<Uint8List> pixels({int size = 2, int color = 0xff0044aa}) async {
  final recorder = ui.PictureRecorder();
  ui.Canvas(recorder).drawColor(ui.Color(color), ui.BlendMode.src);
  final picture = recorder.endRecording();
  final image = await picture.toImage(size, size);
  picture.dispose();
  try {
    return (await image.toByteData(format: ui.ImageByteFormat.png))!
        .buffer
        .asUint8List();
  } finally {
    image.dispose();
  }
}

class Book implements FlTransport {
  Book(this.png, {this.legacy = false, this.origin = false});
  final bool origin;
  final Uint8List png;
  final bool legacy;
  final history = <Map<String, dynamic>>[];
  int document = 0;
  int revision = 0;
  Map<String, Object?> modify = {};

  @override
  Future<Map<String, dynamic>> send(Map<String, dynamic> message) async {
    final request = message['request'] as Map<String, dynamic>;
    history.add(request);
    final op = request['op'];
    if (op == 'load_chapter') {
      document++;
      revision = 0;
    } else if (op == 'reflow') {
      revision++;
    }
    final common = <String, dynamic>{
      'protocol': 1,
      'document': document,
      'revision': revision,
      'viewport': [2, 2],
      'dpr': 1,
      'semantics': [],
    };
    if (op == 'close') return {...common, 'closed': true};
    if (op != 'native_page') {
      return {
        ...common,
        'schema': 'fl-display/2',
        'generation': revision,
        if (origin) 'page_origin': true,
        if (op == 'scroll') ...{
          'scroll': [request['x'], request['y']],
          'limits': [
            [-32, 32],
            [-32, 32]
          ]
        },
        'units': 0,
        'png': base64Encode(png)
      };
    }
    final n = request['target']['index'] as int;
    final held = request['retained'];
    final reused = held != null && (held['pages'] as List).contains(n);
    return {
      ...common,
      'total': 0,
      'chapter': 'c',
      'page': n,
      'pages': 10,
      'count': 0,
      'unplaced': 0,
      'side': 'right',
      'reverse': false,
      'ordered': true,
      'first': null,
      'last': null,
      'selected': null,
      'landing': 'page',
      'area': {'x': 0, 'y': 0, 'width': 2, 'height': 2},
      if (!legacy) 'page_generation': revision,
      if (reused) 'reused_page': n else 'png': legacy ? base64Encode(png) : png,
      ...modify,
    };
  }

  @override
  Future<void> close() async {}
}

const view = FlSettings(size: ui.Size(2, 2));

Future<FlVersion> load(FlSession session) async {
  final frame =
      await session.loadChapter('<p></p>', view, chapter: 'c', units: 0);
  frame.image.dispose();
  return frame.version;
}

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  test('原生页与连续画面共用字节上限，命中后刷新顺序，外部句柄独立释放', () async {
    final book = Book(await pixels());
    final session = FlSession(book, retainedBytes: 32);
    addTearDown(session.close);
    final v = await load(session);
    final first = await session.pageAt(v, 0);
    expect(book.history.last, isNot(contains('retained')));
    (await session.pageAt(v, 1)).image.dispose();
    final again = await session.pageAt(v, 0);
    expect(first.image.isCloneOf(again.image), isTrue);
    expect(book.history.last['retained'], {
      'document': 1,
      'generation': 0,
      'pages': [0, 1]
    });
    first.image.dispose();
    (await session.pageAt(v, 2)).image.dispose();
    (await session.pageAt(v, 1)).image.dispose();
    expect(book.history.last['retained']['pages'], [0, 2]);
    expect(await again.image.toByteData(), isNotNull);
    again.image.dispose();
    final moved = await session.scrollTo(v, ui.Offset.zero);
    moved.image.dispose();
    expect(book.history.last['retained']['offsets'], isEmpty);
    (await session.pageAt(v, 1)).image.dispose();
    expect(book.history.last['retained']['pages'], [1]);
  });

  test('重排、换章和超出八张后不再请求旧页像素', () async {
    final book = Book(await pixels());
    final session = FlSession(book);
    addTearDown(session.close);
    final v = await load(session);
    for (int i = 0; i < 10; i++) {
      (await session.pageAt(v, i)).image.dispose();
    }
    expect(book.history.last['retained']['pages'], [1, 2, 3, 4, 5, 6, 7, 8]);
    final next = await session.reflow(v, view.copyWith(fontSize: 20));
    next.image.dispose();
    (await session.pageAt(next.version, 1)).image.dispose();
    expect(book.history.last, isNot(contains('retained')));
    final reopened = await load(session);
    (await session.pageAt(reopened, 1)).image.dispose();
    expect(book.history.last, isNot(contains('retained')));
  });

  test('旧端点、关闭缓存以及单帧超预算时不携带分页提示', () async {
    for (final pair in [(true, 32), (false, 0), (false, 15)]) {
      final book = Book(await pixels(), legacy: pair.$1);
      final session = FlSession(book, retainedBytes: pair.$2);
      addTearDown(session.close);
      final v = await load(session);
      for (int i = 0; i < 2; i++) {
        (await session.pageAt(v, 0)).image.dispose();
        expect(book.history.last, isNot(contains('retained')));
      }
    }
  });

  test('拒绝错页、跨代和矛盾回复，失败后仍能正确复用', () async {
    final book = Book(await pixels());
    final session = FlSession(book);
    addTearDown(session.close);
    final v = await load(session);
    final first = await session.pageAt(v, 0);
    for (final bad in <Map<String, Object?>>[
      {'page_generation': 1},
      {'reused_page': 1},
      {'revision': 9},
      {'document': 12},
      {'chapter': 'other'},
      {'total': 2},
      {'png': book.png},
      {'page_generation': null},
      {'page': 1},
      {'count': 1},
      {'page_generation': -1},
    ]) {
      book.modify = bad;
      await expectLater(session.pageAt(v, 0), throwsFormatException);
    }
    book.modify = {};
    final again = await session.pageAt(v, 0);
    expect(first.image.isCloneOf(again.image), isTrue);
    again.image.dispose();
    first.image.dispose();
  });

  test('相邻页在后台解码，翻页仍核对页号并更新落点，反向同样可用', () async {
    final book = Book(await pixels());
    final session = FlSession(book);
    addTearDown(session.close);
    final v = await load(session);
    final first = await FlSpread.open(session, v, 0,
        paired: false, prefetchForward: true);
    first.dispose();
    final next = await session.pageAt(v, 1);
    expect(book.history.map((r) => r['target']?['index']), [null, 0, 1, 1]);
    expect(book.history.last['retained']['pages'], [0, 1]);
    expect(await session.preparePage(next, 1), isTrue);
    expect(book.history.length, 4);
    next.image.dispose();
    final pair = await FlSpread.open(session, v, 6,
        paired: true, prefetchForward: false);
    final earlier = await session.pageAt(v, 4);
    expect(book.history.last['retained']['pages'], containsAll([6, 7, 4]));
    expect(
        book.history.skip(4).map((r) => r['target']?['index']), [6, 7, 4, 4]);
    pair.dispose();
    earlier.image.dispose();
  });

  test('预取受显示页、排队请求、代次、会话和内存限制，错误不替换显示页', () async {
    final book = Book(await pixels());
    final session = FlSession(book, retainedBytes: 32);
    addTearDown(session.close);
    final v = await load(session);
    final first = await session.pageAt(v, 0);
    final other = FlSession(Book(book.png));
    addTearDown(other.close);
    final foreign = await other.pageAt(await load(other), 0);
    expect(await session.preparePage(foreign, 1), isFalse);
    foreign.image.dispose();
    expect(await session.preparePage(first, -1), isFalse);
    expect(await session.preparePage(first, 10), isFalse);
    expect(book.history.length, 2);
    final future = session.pageAt(v, 1);
    expect(await session.preparePage(first, 2), isFalse);
    final second = await future;
    expect(await session.preparePage(first, 2, companion: second), isFalse);
    expect(book.history.length, 3);
    book.modify = {'error': 'invalid_range'};
    expect(await session.preparePage(second, 2), isFalse);
    await expectLater(session.pageAt(v, 2), throwsStateError);
    book.modify = {};
    final again = await session.pageAt(v, 1);
    expect(again.image.isCloneOf(second.image), isTrue);
    again.image.dispose();
    (await session.reflow(v, view)).image.dispose();
    expect(await session.preparePage(second, 2), isFalse);
    expect(book.history.last['op'], 'reflow');
    first.image.dispose();
    second.image.dispose();
  });

  test('未读的预取页先淘汰，反复往返不重复请求它，真正前进后可正常取页', () async {
    final book = Book(await pixels());
    final session = FlSession(book, retainedBytes: 48);
    addTearDown(session.close);
    final v = await load(session);
    int last = 0;
    for (final i in [0, 1, 2, 1, 0, 1, 2, 1, 0, 1, 2, 1, 0]) {
      final page = await FlSpread.open(session, v, i,
          paired: false, prefetchForward: i >= last);
      last = i;
      page.dispose();
    }
    final reads = book.history.where((r) => r['target']?['index'] == 3);
    expect(reads.length, 1);
    final hit = await session.pageAt(v, 3);
    expect(hit.index, 3);
    expect(reads.length, 2);
    hit.image.dispose();
    final current = await session.pageAt(v, 4);
    expect(await session.preparePage(current, 5), isTrue);
    current.image.dispose();
  });
  test('只在端点声明能力后引用完整原点，支持二进制和 Base64，透明像素原样替换', () async {
    final clear = await pixels(size: 1, color: 0);
    for (final encoded in [clear, base64Encode(clear)]) {
      final book = Book(await pixels(), origin: true);
      final session = FlSession(book);
      addTearDown(session.close);
      final v = await load(session);
      book.modify = {
        'origin_patch': [1, 0, 1, 1],
        'png': encoded
      };
      final page = await session.pageAt(v, 0);
      expect(book.history.last['retained'],
          {'document': 1, 'generation': 0, 'pages': [], 'origin': true});
      final data = (await page.image.toByteData())!.buffer.asUint8List();
      expect(data,
          [0, 68, 170, 255, 0, 0, 0, 0, 0, 68, 170, 255, 0, 68, 170, 255]);
      book.modify = {};
      final repeat = await session.pageAt(v, 0);
      expect(repeat.image.isCloneOf(page.image), isTrue);
      expect(book.history.last['retained'], isNot(contains('origin')));
      page.image.dispose();
      repeat.image.dispose();
    }
  });

  test('同图免传输，拒绝错误代号、补片越界、错尺寸和冲突指令，失败保留原图', () async {
    final book = Book(await pixels(), origin: true);
    final session = FlSession(book);
    addTearDown(session.close);
    final frame =
        await session.loadChapter('<p></p>', view, chapter: 'c', units: 0);
    final v = frame.version;
    final same = <String, Object?>{
      'origin_patch': [0, 0, 0, 0],
      'png': null
    };
    for (final bad in <Map<String, Object?>>[
      {'page_generation': 1},
      {'page_generation': null},
      {'document': 9},
      {'revision': 3},
      {'chapter': 'x'},
      {'total': 2},
      {'dpr': 2},
      {'page': 2},
      {'reused_page': 0},
      {'reuse': {}},
      {
        'origin_patch': [0.5, 0, 1, 1]
      },
      {
        'origin_patch': [1, 0, 0, 0]
      },
      {
        'origin_patch': [-1, 1, 1, 1]
      },
      {
        'origin_patch': [2, 1, 1, 1]
      },
      {
        'origin_patch': [0, 1, 2, 2]
      },
      {
        'origin_patch': [1, 0, 1, 0]
      },
      {
        'origin_patch': [0, 1, 1, 1],
        'png': book.png
      },
      {'png': book.png},
      {'origin_patch': {}},
      {
        'origin_patch': [0, 1, 1, 1]
      },
    ]) {
      book.modify = {...same, ...bad};
      await expectLater(session.pageAt(v, 0), throwsFormatException,
          reason: bad.keys.join(','));
    }
    book.modify = same;
    final exact = await session.pageAt(v, 0);
    expect(frame.image.isCloneOf(exact.image), isTrue);
    frame.image.dispose();
    exact.image.dispose();
    book.modify = {};
    final moved = await session.reflow(v, view.copyWith(fontSize: 20));
    final fresh = await session.pageAt(moved.version, 1);
    expect(book.history.last['retained'],
        {'document': 1, 'generation': 1, 'pages': [], 'origin': true});
    fresh.image.dispose();
    moved.image.dispose();
  });

  test('跨屏后仅在容得下三帧时为首次分页保留原点，最近画面仍可用于滚动', () async {
    for (final budget in [16, 31, 32, 47, 48, 64, 160]) {
      final book = Book(await pixels(), origin: true);
      final session = FlSession(book, retainedBytes: budget);
      addTearDown(session.close);
      var version = await load(session);
      for (final step in [4, 8, 12, 16, 20, 24, 28, 32]) {
        final page =
            await session.scrollTo(version, ui.Offset(0, step.toDouble()));
        page.image.dispose();
        version = page.version;
        final sources = book.history.last['retained']['offsets'] as List;
        expect(sources.length, lessThanOrEqualTo(budget ~/ 16));
        expect(sources.first, [0, step - 4]);
      }
      final first = await session.pageAt(version, 0);
      first.image.dispose();
      expect(book.history.last['retained']?['origin'] == true, budget >= 48,
          reason: 'budget=$budget');
      final next = await session.pageAt(version, 1);
      next.image.dispose();
      expect(book.history.last['retained']?['origin'], isNull);
    }
  });

  test('缺少原点或超出缓存预算时不能接受分页补片', () async {
    for (final settings in [(false, 32), (true, 0), (true, 15)]) {
      final book = Book(await pixels(), origin: settings.$1);
      final session = FlSession(book, retainedBytes: settings.$2);
      addTearDown(session.close);
      final v = await load(session);
      book.modify = {
        'origin_patch': [0, 0, 0, 0],
        'png': null
      };
      await expectLater(session.pageAt(v, 0), throwsFormatException);
      expect(book.history.last, isNot(contains('retained')));
    }
  });
}
