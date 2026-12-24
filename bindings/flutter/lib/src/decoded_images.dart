part of '../session.dart';

// 只有双方都保留的整图能按交付修订号复用。其他完整回复仍核对 PNG 字节。
// 文档、命中、动作、页号和几何都来自本轮回复。
final class _DecodedImage {
  _DecodedImage(this.png, ui.Image from, this.revision) : image = from.clone();
  final int? revision;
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

  // 老宿主严格拒绝未知请求字段，故只有在该文档的上一帧明确允许时才协商。
  Map<String, int>? offer(Map<String, dynamic> request) {
    const allowed = {'activate', 'set_value', 'reflow', 'tick'};
    if (!allowed.contains(request['op']) || _recent.isEmpty) return null;
    final latest = _recent.first.revision;
    final document = _document;
    if (document == null ||
        latest == null ||
        request['version']['document'] != document ||
        request['version']['revision'] != latest) {
      return null;
    }
    final earlier = _recent.length > 1 ? _recent.last.revision : null;
    return Map<String, int>.unmodifiable({
      'document': document,
      'latest': latest,
      if (earlier != null && earlier < latest) 'earlier': earlier,
    });
  }

  _DecodedImage? restored(
      Map<String, dynamic> data, Map<String, int>? offered) {
    if (!data.containsKey('reuse_view')) return null;
    final revision = data['reuse_view'];
    if (revision is int &&
        offered != null &&
        data['document'] == offered['document'] &&
        data['revision'] == offered['latest']! + 1 &&
        (revision == offered['latest'] || revision == offered['earlier']) &&
        data['retain_view'] == true &&
        !data.containsKey('png') &&
        !data.containsKey('reuse') &&
        !data.containsKey('origin_patch')) {
      for (final frame in _recent) {
        if (frame.revision == revision) return frame;
      }
    }
    throw const FormatException('宿主引用了未持有的版面或同时指定了多幅图像');
  }

  void clear() {
    for (final frame in _recent) {
      frame.image.dispose();
    }
    _recent.clear();
    _document = null;
  }

  void keep(
      Uint8List? png, ui.Image image, int document, int room, int? revision) {
    if (png == null || png.length + image.width * image.height * 4 > room) {
      clear();
      return;
    }
    if (_document != document) clear();
    _document = document;
    final current = _DecodedImage(png, image, revision);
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
