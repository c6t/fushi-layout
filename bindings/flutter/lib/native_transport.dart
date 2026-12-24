/// 进程内的 Flutter 原生排版通道。只在支持 dart:ffi 的平台显式导入。
library;

import 'dart:async';
import 'dart:collection';
import 'dart:convert';
import 'dart:ffi';
import 'dart:io';
import 'dart:isolate';
import 'dart:typed_data';

import 'session.dart' show FlTransport;

part 'src/native/binding.dart';

/// 与 fushi_layout_ffi.h 的 FL_RESOURCE_* 对应，序号不能重排。
enum FlAssetKind { stylesheet, font, image, frame, audio, script }

/// 宿主按包和用途明确授权的资源。调用 start 时复制快照，之后的修改不会影响该会话。
final class FlNativeAsset {
  const FlNativeAsset(this.kind, this.key, this.bytes);
  final FlAssetKind kind;
  final String key;
  final Uint8List bytes;
}

final class _Asset {
  _Asset(FlNativeAsset asset)
      : kind = asset.kind.index,
        key = utf8.encode(asset.key),
        content = TransferableTypedData.fromList([asset.bytes]) {
    if (utf8.decode(key, allowMalformed: false) != asset.key ||
        asset.key.contains(RegExp(r'[\\:\x00?#]')) ||
        asset.key.split('/').any((s) => s.isEmpty || s == '.' || s == '..')) {
      throw ArgumentError('资源需要规范的包内相对键');
    }
  }

  final int kind;
  final Uint8List key;
  final TransferableTypedData content;

  // 与原生二分查找使用相同的无符号 UTF-8 顺序，不按设备语言排序。
  static int compare(_Asset a, _Asset b) {
    if (a.kind != b.kind) return a.kind.compareTo(b.kind);
    for (var i = 0; i < a.key.length && i < b.key.length; i++) {
      if (a.key[i] != b.key[i]) return a.key[i].compareTo(b.key[i]);
    }
    return a.key.length.compareTo(b.key.length);
  }
}

typedef _Options = ({
  int table,
  bool interactive,
  List<_Asset> assets,
});

final class _Answer {
  _Answer(this.metadata, this.png);
  final Map<String, dynamic> metadata;
  final TransferableTypedData? png;
}

final class _Stopped {
  _Stopped(this.error);
  final String? error;
}

/// 只有工作 isolate 持有可变会话的原生句柄和指针。收到关闭标记时，前面的结果均已释放。
Future<void> _run((_Options, SendPort) setup) async {
  final (options, reply) = setup;
  final requests = ReceivePort();
  _Connection? session;
  String? failure;
  try {
    session = _Connection.open(options);
    reply.send(requests.sendPort);
    await for (final request in requests) {
      if (request == null) break;
      final bytes =
          (request as TransferableTypedData).materialize().asUint8List();
      reply.send(session.send(bytes));
    }
  } catch (e) {
    failure = e is StateError ? e.message : '原生库加载或消息处理失败';
  } finally {
    requests.close();
    try {
      session?.close();
    } catch (_) {
      failure ??= '原生会话销毁失败';
    }
    reply.send(_Stopped(failure));
  }
}

/// 原生端点的异步有界通道。一次只处理一个结果，多个会话之间没有共享的包权限。
final class FlNativeTransport implements FlTransport {
  FlNativeTransport._(this._limit);

  final int _limit;
  final _ready = Completer<void>();
  final _inbox = ReceivePort();
  final _pending = Queue<Completer<Map<String, dynamic>>>();
  late final SendPort _worker;
  Completer<void>? _closing;
  bool _ended = false;

  /// 默认加载随应用打包的库。桌面测试可由可信宿主提供绝对路径，不能从页面读取。
  /// 只有显式启用 interactive 的会话才允许请求脚本操作。
  static Future<FlNativeTransport> start({
    String? libraryPath,
    bool interactive = false,
    Iterable<FlNativeAsset> assets = const [],
    int maxPending = 8,
  }) async {
    if (libraryPath != null && !File(libraryPath).isAbsolute) {
      throw ArgumentError('原生库需要绝对路径');
    }
    if (maxPending < 1) throw ArgumentError('队列容量必须为正');
    final ordered = assets.map(_Asset.new).toList()..sort(_Asset.compare);
    for (var i = 1; i < ordered.length; i++) {
      if (_Asset.compare(ordered[i - 1], ordered[i]) == 0) {
        throw ArgumentError('同一用途不能重复授权同一资源');
      }
    }
    final options = (
      table: await _openLibrary(libraryPath),
      interactive: interactive,
      assets: ordered
    );
    final transport = FlNativeTransport._(maxPending);
    final port = transport._inbox.sendPort;
    transport._inbox.listen(transport._receive);
    try {
      // 打开失败可能先于 spawn 的 Future 返回，必须同时监听两种失败。
      await Future.wait<void>([
        transport._ready.future,
        Isolate.spawn(_run, (options, port),
                onExit: port, onError: port, debugName: 'fushi-layout')
            .then<void>((_) {}),
      ], eagerError: true);
      return transport;
    } catch (_) {
      transport._inbox.close();
      rethrow;
    }
  }

  void _receive(dynamic message) {
    if (_ended) return;
    if (message is SendPort) {
      _worker = message;
      // 上层 isolate 被销毁时，通知工作线程按与显式关闭相同的次序回收资源。
      Isolate.current.addOnExitListener(_worker);
      _ready.complete();
      return;
    }
    if (message is _Answer && _pending.isNotEmpty) {
      final png = message.png;
      if (png != null)
        message.metadata['png'] = png.materialize().asUint8List();
      _pending.removeFirst().complete(message.metadata);
      return;
    }
    _ended = true;
    if (_ready.isCompleted) Isolate.current.removeOnExitListener(_worker);
    _inbox.close();
    final normal = message is _Stopped &&
        message.error == null &&
        _closing != null &&
        _pending.isEmpty;
    if (normal) {
      _closing!.complete();
      return;
    }
    final error = StateError(message is _Stopped && message.error != null
        ? message.error!
        : '原生排版工作线程提前退出');
    if (!_ready.isCompleted) _ready.completeError(error);
    while (_pending.isNotEmpty) {
      _pending.removeFirst().completeError(error);
    }
    _closing?.completeError(error);
  }

  @override
  Future<Map<String, dynamic>> send(Map<String, dynamic> message) async {
    if (_ended || _closing != null) throw StateError('排版会话已关闭');
    if (message['protocol'] != 1 || message['request'] is! Map) {
      throw const FormatException('消息协议不兼容');
    }
    if (_pending.length >= _limit)
      return {'protocol': 1, 'error': 'queue_full'};
    final bytes = utf8.encode(jsonEncode(message['request']));
    if (bytes.length > 1048576) throw const FormatException('请求超过 1 MiB');
    final packet = TransferableTypedData.fromList([bytes]);
    final result = Completer<Map<String, dynamic>>();
    _worker.send(packet);
    _pending.add(result);
    return result.future;
  }

  @override
  Future<void> close() {
    if (_ended) return _closing?.future ?? Future.value();
    if (_closing == null) {
      _closing = Completer<void>();
      _worker.send(null);
    }
    return _closing!.future;
  }
}
