part of 'spine.dart';

/// EPUB CFI 1.1 §3.1.2–3、§3.3。只消费已登记包的 spine 与 itemref 两步。
/// 断言内也可以有 !、/ 和转义字符，不能用 split('!') 切分。
final class _PackageCfi {
  _PackageCfi(this.value);
  final String value;
  int at = 0;
  static const _error = FormatException('书脊位置或 CFI 断言无效');

  bool _eat(String symbol) {
    if (!value.startsWith(symbol, at)) return false;
    at += symbol.length;
    return true;
  }

  String _value() {
    const special = '^[](),;=';
    final result = StringBuffer();
    while (at < value.length) {
      if (_eat('^')) {
        if (at == value.length || !special.contains(value[at])) throw _error;
      } else if (special.contains(value[at])) {
        break;
      } else {
        final n = value.codeUnitAt(at);
        if (n < 32 && n != 9 && n != 10 && n != 13 ||
            n == 0xfffe ||
            n == 0xffff) {
          throw _error;
        }
      }
      result.write(value[at++]);
    }
    return result.toString();
  }

  String? _assertion() {
    if (!_eat('[')) return null;
    final id = _value();
    if (id.isEmpty && !value.startsWith(';', at)) throw _error;
    while (_eat(';')) {
      final key = _value();
      if (key.isEmpty || key.contains(' ') || key == 's' || !_eat('=')) {
        throw _error;
      }
      do {
        if (_value().isEmpty) throw _error;
      } while (_eat(','));
    }
    if (!_eat(']')) throw _error;
    return id.isEmpty ? null : id;
  }

  ({int step, String? id}) _element() {
    if (!_eat('/') || value.startsWith('0', at)) throw _error;
    final begin = at;
    while (at < value.length) {
      final n = value.codeUnitAt(at);
      if (n < 48 || n > 57) break;
      at++;
    }
    final step = int.tryParse(value.substring(begin, at));
    if (step == null || step <= 0 || step.isOdd) throw _error;
    return (step: step, id: _assertion());
  }

  FlChapterTarget resolve(FlSpine spine) {
    final root = _element();
    if (root.id == null
        ? root.step != spine.spineStep
        : root.id != spine.spineId) throw _error;
    final item = _element();
    // §3.5 文件修订后序号可能已漂移。有 ID 时只按唯一匹配纠正。
    final index =
        item.id == null ? item.step ~/ 2 - 1 : spine._references[item.id];
    if (index == null || index >= spine.items.length) throw _error;
    if (at == value.length) return (section: index, fragment: null);
    if (!_eat('!') || !value.startsWith('/', at)) throw _error;
    return (section: index, fragment: 'epubcfi(' + value.substring(at) + ')');
  }
}
