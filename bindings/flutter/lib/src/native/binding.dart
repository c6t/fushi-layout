part of '../../native_transport.dart';

// 与 native/binding.c 的函数表和 crates/fl_ffi/include/fushi_layout_ffi.h 对应。
// C 的 size_t 跟随目标字长，结果号与分区长度在 32 位进程中也是无符号 64 位。
final class _Entry extends Struct {
  external Pointer<Uint8> key;
  external Pointer<Uint8> data;
  @Size()
  external int keyLength;
  @Size()
  external int dataLength;
  @Uint32()
  external int kind;
}

final class _Package extends Struct {
  external Pointer<_Entry> entries;
  @Size()
  external int count;
}

final class _Output extends Struct {
  @Uint64()
  external int handle;
  @Uint64()
  external int metadata;
  @Uint64()
  external int png;
}

typedef _Allocate = Pointer<Void> Function(Size, Size);
typedef _Free = Void Function(Pointer<Void>);
typedef _Open = Uint32 Function(Uint8, Pointer<_Package>, Pointer<Uint32>);
typedef _Send = Uint32 Function(
    Uint32, Uint32, Pointer<Uint8>, Size, Pointer<_Output>);
typedef _Read = Uint32 Function(
    Uint32, Uint64, Uint32, Uint64, Pointer<Uint8>, Size);
typedef _Release = Uint32 Function(Uint32, Uint64);
typedef _Destroy = Uint32 Function(Uint32);

final class _Table extends Struct {
  external Pointer<NativeFunction<_Allocate>> allocate;
  external Pointer<NativeFunction<_Free>> free;
  external Pointer<NativeFunction<_Open>> open;
  external Pointer<NativeFunction<_Send>> send;
  external Pointer<NativeFunction<_Read>> read;
  external Pointer<NativeFunction<_Release>> release;
  external Pointer<NativeFunction<_Destroy>> destroy;
}

DynamicLibrary _load(String? path) {
  if (path != null) return DynamicLibrary.open(path);
  if (Platform.isIOS) return DynamicLibrary.process();
  if (Platform.isAndroid) return DynamicLibrary.open('libfl_dart.so');
  final root = File(Platform.resolvedExecutable).parent.path;
  if (Platform.isWindows) return DynamicLibrary.open('$root\\fl_dart.dll');
  if (Platform.isMacOS) {
    return DynamicLibrary.open('$root/../Frameworks/libfl_dart.dylib');
  }
  if (Platform.isLinux) return DynamicLibrary.open('$root/lib/libfl_dart.so');
  throw UnsupportedError('当前平台没有原生排版绑定');
}

// 文档代号在进程内唯一。借用同一张进程级只读表，不能在相邻会话间
// 卸载模块并重置计数器。成功加载每种宿主路径一次，失败不进入缓存。
final _libraries = <String?, Future<int>>{};

int _loadTable(String? path) {
  final library = _load(path);
  try {
    final get = library.lookupFunction<Pointer<_Table> Function(),
        Pointer<_Table> Function()>('fl_dart_api_v1');
    final address = get();
    if (address == nullptr) throw StateError('排版库版本不兼容');
    return address.address;
  } catch (_) {
    if (path != null || !Platform.isIOS) library.close();
    rethrow;
  }
}

Future<int> _openLibrary(String? path) async {
  // 单独打开只读模块，避免在界面线程加载动态库。
  final pending = _libraries.putIfAbsent(path,
      () => Isolate.run(() => _loadTable(path), debugName: 'fushi-library'));
  try {
    return await pending;
  } catch (_) {
    if (identical(_libraries[path], pending)) _libraries.remove(path);
    throw StateError('原生排版库加载失败或版本不兼容');
  }
}

final class _Api {
  _Api(int address) : table = Pointer<_Table>.fromAddress(address).ref;
  final _Table table;

  late final allocate =
      table.allocate.asFunction<Pointer<Void> Function(int, int)>();
  late final free = table.free.asFunction<void Function(Pointer<Void>)>();
  late final open = table.open
      .asFunction<int Function(int, Pointer<_Package>, Pointer<Uint32>)>();
  late final send = table.send.asFunction<
      int Function(int, int, Pointer<Uint8>, int, Pointer<_Output>)>();
  late final read = table.read
      .asFunction<int Function(int, int, int, int, Pointer<Uint8>, int)>();
  late final release = table.release.asFunction<int Function(int, int)>();
  late final destroy = table.destroy.asFunction<int Function(int)>();
}

/// 会话与单次请求各用一个分配区。只归还本分配区从相同 C 运行库借出的地址。
final class _Memory {
  _Memory(this.api);
  final _Api api;
  final _allocations = <Pointer<Void>>[];

  Pointer<T> reserve<T extends NativeType>(int size, [int count = 1]) {
    final max = sizeOf<Size>() == 4 ? 0xffffffff : 0x7fffffffffffffff;
    if (size <= 0 || count <= 0 || count > max ~/ size) {
      throw StateError('原生缓冲长度无效');
    }
    final address = api.allocate(count, size);
    if (address == nullptr) throw StateError('无法分配原生缓冲');
    _allocations.add(address);
    return address.cast<T>();
  }

  Pointer<Uint8> copy(Uint8List bytes) {
    final out = reserve<Uint8>(bytes.isEmpty ? 1 : bytes.length);
    if (bytes.isNotEmpty) out.asTypedList(bytes.length).setAll(0, bytes);
    return out;
  }

  Pointer<_Package> package(List<_Asset> assets) {
    if (assets.isEmpty) return nullptr;
    final entries = reserve<_Entry>(sizeOf<_Entry>(), assets.length);
    for (var i = 0; i < assets.length; i++) {
      final asset = assets[i];
      final bytes = asset.content.materialize().asUint8List();
      entries[i]
        ..key = copy(asset.key)
        ..keyLength = asset.key.length
        ..data = copy(bytes)
        ..dataLength = bytes.length
        ..kind = asset.kind;
    }
    final table = reserve<_Package>(sizeOf<_Package>());
    table.ref
      ..entries = entries
      ..count = assets.length;
    return table;
  }

  // 唯一可转交的分配区是完整资源包，成功打开后由 C 的 drop_package 回收。
  void transferPackage() => _allocations.clear();

  void clear() {
    for (final address in _allocations.reversed) {
      api.free(address);
    }
    _allocations.clear();
  }
}

// 业务错误沿用预览宿主的协议，允许会话在拒绝过期请求后继续使用。
const _errors = {
  11: 'closed',
  12: 'empty',
  13: 'stale',
  14: 'invalid_root',
  15: 'invalid_point',
  16: 'invalid_range',
  17: 'queue_full',
  18: 'invalid_view',
  19: 'invalid_request',
  20: 'render_failed',
};

void _check(int status) {
  if (status != 0) throw StateError('排版 ABI 错误 $status');
}

final class _Connection {
  _Connection(this.api, this.id);
  final _Api api;
  final int id;

  factory _Connection.open(_Options options) {
    final api = _Api(options.table);
    final package = _Memory(api);
    final temporary = _Memory(api);
    try {
      final resources = package.package(options.assets);
      final id = temporary.reserve<Uint32>(sizeOf<Uint32>());
      _check(api.open(options.interactive ? 1 : 0, resources, id));
      package.transferPackage();
      if (id.value == 0) throw StateError('排版会话没有有效句柄');
      return _Connection(api, id.value);
    } finally {
      package.clear();
      temporary.clear();
    }
  }

  Uint8List _part(_Memory pool, int handle, int part, int length) {
    final buffer = pool.reserve<Uint8>(length);
    _check(api.read(id, handle, part, 0, buffer, length));
    return buffer.asTypedList(length);
  }

  _Answer send(Uint8List request) {
    final pool = _Memory(api);
    try {
      final output = pool.reserve<_Output>(sizeOf<_Output>());
      final status =
          api.send(id, 1, pool.copy(request), request.length, output);
      final error = _errors[status];
      if (error != null) return _Answer({'protocol': 1, 'error': error}, null);
      _check(status);
      final result = output.ref;
      try {
        final bytes = _part(pool, result.handle, 0, result.metadata);
        final data = jsonDecode(utf8.decode(bytes)) as Map<String, dynamic>;
        // ABI 版本在打开时核验，结果元数据不重复承载信封。
        data['protocol'] = 1;
        final pixels = result.png == 0
            ? null
            : TransferableTypedData.fromList([
                _part(pool, result.handle, 1, result.png),
              ]);
        return _Answer(data, pixels);
      } finally {
        _check(api.release(id, result.handle));
      }
    } finally {
      pool.clear();
    }
  }

  // 销毁前必须归还所有结果并等待原生线程释放包资源。
  void close() => _check(api.destroy(id));
}
