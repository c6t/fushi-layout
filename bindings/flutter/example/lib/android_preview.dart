import 'dart:convert';
import 'package:flutter/services.dart';
import 'package:fushi_layout/session.dart';
import 'package:fushi_layout/device_fonts.dart';
import 'page_demo.dart';

const _channel = MethodChannel('dev.fushilayout.preview/host');

Future<FlTransport> connectAndroid() => connectWithFonts(const []);

Future<FlTransport> connectWithFonts(List<FlDeviceFont> fonts) async {
  const roots = ['/system/fonts', '/product/fonts'];
  if (fonts.length > FlDeviceFont.maxCount) throw ArgumentError('设备字体过多');
  final selected = <Map<String, Object>>[];
  for (final font in fonts) {
    final root = roots.indexOf(font.file.parent.path);
    if (root < 0 || font.index < 0 || font.index > 255)
      throw ArgumentError('无效的系统字体');
    selected.add({'root': root, 'name': font.name, 'index': font.index});
  }
  final id = await _channel.invokeMethod<int>('open', selected);
  if (id == null) throw StateError('未找到随包排版宿主');
  return _AndroidHost(id);
}

final class _AndroidHost implements FlTransport {
  _AndroidHost(this.id);
  final int id;
  bool _closed = false;

  @override
  Future<Map<String, dynamic>> send(Map<String, dynamic> message) async {
    if (_closed) throw StateError('预览已结束');
    try {
      final reply = await _channel.invokeMethod<String>('send', {
        'id': id,
        'line': jsonEncode(message),
      }).timeout(const Duration(seconds: 30));
      return jsonDecode(reply!) as Map<String, dynamic>;
    } catch (_) {
      await close();
      rethrow;
    }
  }

  @override
  Future<void> close() async {
    if (_closed) return;
    _closed = true;
    await _channel.invokeMethod<void>('close', id);
  }
}

void main() => runPageDemo(connectAndroid, connectDevice: connectWithFonts);
