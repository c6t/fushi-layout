part of '../session.dart';

// 只有双方都保留的整图能按交付修订号复用。其他完整回复仍核对 PNG 字节。
// 文档、命中、动作、页号和几何都来自本轮回复。朗读节点还需双方另行确认。
final class _DecodedImage {
  _DecodedImage(this.png, ui.Image from, this.revision) : image = from.clone();
  final int? revision;
  _Reading? reading;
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
  Map<String, Object>? offer(Map<String, dynamic> request) {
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
    return Map<String, Object>.unmodifiable({
      'document': document,
      'latest': latest,
      if (earlier != null && earlier < latest) 'earlier': earlier,
      if (_recent.every((frame) => frame.reading != null)) 'reading': true,
    });
  }

  _DecodedImage? restored(
      Map<String, dynamic> data, Map<String, Object>? offered) {
    final reading = data.containsKey('reuse_reading');
    if (!data.containsKey('reuse_view') && !reading) return null;
    final revision = data['reuse_view'];
    if (revision is int &&
        offered != null &&
        data['document'] == offered['document'] &&
        data['revision'] == (offered['latest']! as int) + 1 &&
        (revision == offered['latest'] || revision == offered['earlier']) &&
        data['retain_view'] == true &&
        !data.containsKey('png') &&
        !data.containsKey('reuse') &&
        !data.containsKey('origin_patch')) {
      if (reading &&
          (offered['reading'] != true ||
              data['retain_reading'] != true ||
              data['reuse_reading'] is! int ||
              data['reuse_reading'] != revision ||
              data.containsKey('semantics'))) {
        throw const FormatException('朗读节点未协商、版本不符或重复指定');
      }
      for (final frame in _recent) {
        if (frame.revision == revision && (!reading || frame.reading != null)) {
          return frame;
        }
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

  void keep(Uint8List? png, ui.Image image, int document, int room,
      int? revision, FlRaster? page) {
    if (png == null || png.length + image.width * image.height * 4 > room) {
      clear();
      return;
    }
    if (_document != document) clear();
    _document = document;
    final current = _DecodedImage(png, image, revision);
    var left = room - current.cost;
    // 只留当前和上一次不同的完整画面。滚动与原生页始终优先使用保留预算。
    _DecodedImage? other;
    for (final old in _recent) {
      if (other == null && !old.image.isCloneOf(image) && old.cost <= left) {
        other = old;
        left -= old.cost;
      } else {
        old.image.dispose();
      }
    }
    // 两张完整图优先。在剩余预算中保留朗读节点，预算缩小时不挤走图像。
    current.reading = _Reading.keep(page, left);
    left -= current.reading?.cost ?? 0;
    if (other != null && (other.reading?.cost ?? 0) > left) {
      other.reading = null;
    }
    _recent
      ..clear()
      ..add(current);
    if (other != null) _recent.add(other);
  }
}

// 一份已通过 FlRaster 校验的只读列表。保留几何值以核对回复，不持有页面或图像。
final class _Reading {
  _Reading(FlRaster page, this.cost)
      : nodes = page.semantics,
        size = page.size,
        offset = page.offset,
        limits = page.limits,
        dpr = page.dpr;

  final List<FlReadingNode> nodes;
  final ui.Size size;
  final ui.Offset offset;
  final ui.Rect limits;
  final double dpr;
  final int cost;

  static _Reading? keep(FlRaster? page, int room) {
    if (page == null || room < 256) return null;
    // 计入容器、节点、矩形及三个字符串的开销，字符串一律按 UTF-16 计费。
    var cost = 256;
    for (final node in page.semantics) {
      cost +=
          384 + 2 * (node.label.length + node.path.length + node.role.length);
      if (cost > room) return null;
    }
    return _Reading(page, cost);
  }

  void check(FlRaster page) {
    if (page.size != size ||
        page.offset != offset ||
        page.limits != limits ||
        page.dpr != dpr) {
      throw const FormatException('朗读节点与当前视口不匹配');
    }
  }
}
