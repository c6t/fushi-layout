part of '../session.dart';

typedef _ScrollViewport = ({
  FlVersion version,
  ui.Offset at,
  double dpr,
  ui.Rect limits,
  ui.Size size
});
typedef _SourcePosition = ({ui.Offset at, ui.Offset shift});

// 只有相对于同一版面、同一轴的整数平移才允许逐像素复制。
// CSS 像素和设备像素都要对齐，条件与 ScrollPlan.project_frame 相同。
bool _aligned(double value, double dpr) =>
    value.isFinite &&
    value == value.roundToDouble() &&
    (value * dpr).isFinite &&
    value * dpr == (value * dpr).roundToDouble();

final class _ScrollCoverage {
  const _ScrollCoverage(this.before, this.after);
  final _SourcePosition before, after;

  static _ScrollCoverage? find(
          List<ui.Offset> points, ui.Offset at, double dpr, ui.Image size) =>
      _along(points, at, dpr, size.height, true) ??
      _along(points, at, dpr, size.width, false);

  static _ScrollCoverage? _along(List<ui.Offset> points, ui.Offset at,
      double dpr, int pixels, bool vertical) {
    ui.Offset? first, last;
    double before = double.infinity, after = double.infinity;
    for (final point in points) {
      final delta = point - at;
      if ((vertical ? delta.dx : delta.dy) != 0) continue;
      final gap = vertical ? delta.dy : delta.dx;
      if (!_aligned(gap, dpr)) continue;
      final shift = gap * dpr;
      if (shift < 0 && -shift < before) {
        before = -shift;
        first = point;
      } else if (shift > 0 && shift < after) {
        after = shift;
        last = point;
      }
    }
    if (first == null || last == null || before + after > pixels) return null;
    return _ScrollCoverage((at: first, shift: (first - at) * dpr),
        (at: last, shift: (last - at) * dpr));
  }

  Future<ui.Image> draw(Map<Object, ui.Image> images) async {
    final a = images[before.at]!, b = images[after.at]!;
    final recorder = ui.PictureRecorder();
    final canvas = ui.Canvas(recorder);
    final copy = ui.Paint()
      ..blendMode = ui.BlendMode.src
      ..isAntiAlias = false
      ..filterQuality = ui.FilterQuality.none;
    canvas.drawImage(a, before.shift, copy);
    canvas.drawImage(b, after.shift, copy);
    final picture = recorder.endRecording();
    try {
      return await picture.toImage(a.width, a.height);
    } finally {
      picture.dispose();
    }
  }
}

// 只依据已完成的位移和实际余量选择预取位置。前方尚有四分之一屏时不再请求。
// 以这一步的整数倍确定距离，在分数 DPR 上也不换像素相位。
ui.Offset? _advanceTarget(
    FlRaster page, ui.Offset prior, Iterable<ui.Offset> held) {
  final current = page.offset;
  final change = current - prior;
  if ((change.dx == 0) == (change.dy == 0)) return null;
  final y = change.dx == 0;
  final step = y ? change.dy : change.dx;
  if (!_aligned(step, page.dpr)) return null;
  final extent = y ? page.size.height : page.size.width;
  final start = y ? current.dy : current.dx;
  final low = y ? page.limits.top : page.limits.left;
  final high = y ? page.limits.bottom : page.limits.right;
  final distance =
      (step < 0 ? start - low : high - start).clamp(0.0, extent / 2);
  if (distance < step.abs()) return null;
  for (final point in held) {
    final delta = point - current;
    if ((y ? delta.dx : delta.dy) != 0) continue;
    final ahead = (y ? delta.dy : delta.dx) * step.sign;
    if (ahead >= distance / 2 &&
        ahead >= step.abs() &&
        ahead <= extent &&
        _aligned(ahead, page.dpr)) return null;
  }
  return current + change * (distance / step.abs()).floorToDouble();
}

extension on FlSession {
  // 先拼成实际持有的图像再申报。若脚本、资源或版面改变，宿主不接受
  // 旧代号，正常交付完整的新画面。预取和中间图都在原位图预算内淘汰。
  Future<void> _cover(Map<String, dynamic> request) async {
    final current = _scrollable;
    if (request['op'] != 'scroll' ||
        current == null ||
        FlSession._readVersion(request['version']) != current.version) return;
    final at = ui.Offset(request['x'], request['y']);
    final limits = current.limits;
    if (_frames.containsKey(at) ||
        !at.isFinite ||
        at.dx < limits.left ||
        at.dx > limits.right ||
        at.dy < limits.top ||
        at.dy > limits.bottom) return;
    final base = _frames[current.at];
    if (base == null ||
        base.width * base.height * 12 > retainedBytes ||
        base.width != current.size.width * current.dpr ||
        base.height != current.size.height * current.dpr) return;
    final points = <ui.Offset>[];
    for (final entry in _frames.entries) {
      final key = entry.key;
      if (key is ui.Offset &&
          entry.value.width == base.width &&
          entry.value.height == base.height) points.add(key);
    }
    final pair = _ScrollCoverage.find(points, at, current.dpr, base);
    if (pair == null) return;
    final image = await pair.draw(_frames);
    try {
      // 拼图已独立持有这一区域。只需保留前进方向的来源图，
      // 另一侧可由新图接替，避免仅有三个视口的预算挤掉原点。
      final step = at - current.at;
      final forward = pair.before.at.dx == at.dx ? step.dy : step.dx;
      final next = forward < 0 ? pair.before.at : pair.after.at;
      _remember(at, image, current.version.document, _generation,
          visible: {next}, dpr: current.dpr);
    } finally {
      image.dispose();
    }
  }
}
