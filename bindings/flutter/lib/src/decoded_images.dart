part of '../session.dart';

// 只在端点已经发回整张 PNG 时省去重复解码。图像相同不代表文档、命中、
// 页号或几何相同，这些仍以本次通过校验的回复为准。
final class _DecodedImage {
  _DecodedImage(this.png, ui.Image from) : image = from.clone();
  final Uint8List png;
  final ui.Image image;
  int get cost => png.length + image.width * image.height * 4;

  // 两份输入都持有独立的字节副本。按四个字节分组比较，也核对最后的零到三个字节。
  bool matches(Uint8List other) {
    if (png.length != other.length) return false;
    final a = ByteData.sublistView(png);
    final b = ByteData.sublistView(other);
    int offset = 0;
    for (; offset + 4 <= png.length; offset += 4) {
      if (a.getUint32(offset, Endian.host) !=
          b.getUint32(offset, Endian.host)) {
        return false;
      }
    }
    for (; offset < png.length; offset++) {
      if (png[offset] != other[offset]) return false;
    }
    return true;
  }
}

final class _DecodedImages {
  final List<_DecodedImage> _recent = [];
  int? _document;

  // 传输实现可能在下一次事件循环中重用接收缓冲区。解码前先冻结本次输入。
  static Uint8List? copy(Object? data, int budget) {
    if (budget <= 0) return null;
    if (data is Uint8List && data.length <= budget) {
      return Uint8List.fromList(data);
    }
    if (data is String && data.length <= 4 * ((budget + 2) ~/ 3)) {
      return base64Decode(data);
    }
    return null;
  }

  ui.Image? find(Uint8List png) {
    for (final frame in _recent) {
      if (frame.matches(png)) return frame.image.clone();
    }
    return null;
  }

  void clear() {
    for (final frame in _recent) {
      frame.image.dispose();
    }
    _recent.clear();
    _document = null;
  }

  void keep(Uint8List? png, ui.Image image, int document, int room) {
    if (png == null || png.length + image.width * image.height * 4 > room) {
      clear();
      return;
    }
    if (_document != document) clear();
    _document = document;
    final current = _DecodedImage(png, image);
    final left = room - current.cost;
    // 只留当前和上一次不同的完整画面。滚动与原生页始终优先使用保留预算。
    _DecodedImage? other;
    for (final old in _recent) {
      if (other == null && !old.image.isCloneOf(image) && old.cost <= left) {
        other = old;
      } else {
        old.image.dispose();
      }
    }
    _recent
      ..clear()
      ..add(current);
    if (other != null) _recent.add(other);
  }
}
