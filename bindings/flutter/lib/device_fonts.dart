import 'dart:io';
import 'dart:isolate';
import 'dart:typed_data';
import 'package:unorm_dart/unorm_dart.dart' as unicode;

/// 应用选中的本机字体。文件路径只留在宿主，不能来自 HTML、CSS 或脚本。
final class FlDeviceFont {
  const FlDeviceFont(this.file, {this.index = 0});
  final File file;
  final int index;
  String get name => file.uri.pathSegments.last;
  // APFS 可返回分解形式的浊音或重音。只规范化显示和检索键，不把它们用作路径。
  String get label => '${unicode.nfc(name)}  #$index';
  static String searchKey(String text) => unicode.nfc(text.toLowerCase());

  static const maxBytes = 48 << 20;
  static const maxTotal = 96 << 20;
  static const maxCount = 12;

  /// 只枚举应用可读目录，跳过链接。系统目录不含应用私有书库。
  static List<Directory> _roots() {
    if (Platform.isWindows) {
      final windows = Platform.environment['WINDIR'] ?? r'C:\Windows';
      final local = Platform.environment['LOCALAPPDATA'];
      return [
        Directory('$windows/Fonts'),
        if (local != null) Directory('$local/Microsoft/Windows/Fonts')
      ];
    }
    if (Platform.isAndroid) {
      return [Directory('/system/fonts'), Directory('/product/fonts')];
    }
    if (Platform.isMacOS) {
      final home = Platform.environment['HOME'];
      return [
        Directory('/System/Library/Fonts'),
        Directory('/Library/Fonts'),
        if (home != null) Directory('$home/Library/Fonts')
      ];
    }
    if (Platform.isIOS) {
      return [
        Directory('/System/Library/Fonts'),
        Directory('/System/Library/Fonts/Core'),
        Directory('/System/Library/Fonts/CoreAddition'),
      ];
    }
    if (Platform.isLinux) {
      final home = Platform.environment['HOME'];
      return [
        Directory('/usr/share/fonts'),
        Directory('/usr/local/share/fonts'),
        if (home != null) Directory('$home/.local/share/fonts')
      ];
    }
    return [];
  }

  static int _count(Uint8List header) {
    if (header.length < 12) return 0;
    final data = ByteData.sublistView(header);
    switch (data.getUint32(0)) {
      case 0x74746366: // ttcf
        final n = data.getUint32(8);
        return n <= 256 ? n : 0;
      case 0x00010000:
      case 0x4f54544f: // OTTO
      case 0x74727565: // true
        return 1;
    }
    return 0;
  }

  /// 仅读 12 字节头，延后到用户选择后再加载文件。最终由 Rust 校验字体表。
  static Future<List<FlDeviceFont>> enumerate({List<Directory>? roots}) =>
      Isolate.run(() => _scan(roots));

  static Future<List<FlDeviceFont>> _scan(List<Directory>? roots) async {
    final result = <FlDeviceFont>[];
    final seen = <String>{};
    for (final dir in roots ?? _roots()) {
      if (!dir.isAbsolute) throw ArgumentError('字体目录须为绝对路径');
      try {
        await for (final entry
            in dir.list(recursive: true, followLinks: false)) {
          if (entry is! File ||
              !RegExp(r'\.(ttf|otf|ttc|otc)$', caseSensitive: false)
                  .hasMatch(entry.path) ||
              !seen.add(entry.path)) continue;
          try {
            final file = await entry.open();
            try {
              if (await file.length() > maxBytes) continue;
              final count = _count(await file.read(12));
              for (var i = 0; i < count; i++) {
                result.add(FlDeviceFont(entry, index: i));
              }
            } finally {
              await file.close();
            }
          } on FileSystemException {
            // 目录与字体可读权限可能不同，继续枚举同目录的其他文件。
          }
        }
      } on FileSystemException {
        // 部分平台没有可读的补充目录。
      }
    }
    final names = <String, String>{};
    String key(FlDeviceFont face) =>
        names.putIfAbsent(face.file.path, () => searchKey(face.name));
    result.sort((a, b) {
      final name = key(a).compareTo(key(b));
      if (name != 0) return name;
      final path = a.file.path.compareTo(b.file.path);
      return path == 0 ? a.index.compareTo(b.index) : path;
    });
    return List.unmodifiable(result);
  }

  /// 用户选中的字面优先；其余按阅读语言与常用文字系统补齐回退字体，避免多语种/符号/表情缺字。
  static List<FlDeviceFont> fallback(
    List<FlDeviceFont> catalog, {
    FlDeviceFont? selected,
    bool japaneseFirst = false,
  }) {
    final result = <FlDeviceFont>[if (selected != null) selected];
    final byName = <String, FlDeviceFont>{};
    for (final face in catalog) {
      byName.putIfAbsent('${searchKey(face.name)}#${face.index}', () => face);
    }
    void choose(List<String> names) {
      if (result.length >= maxCount) return;
      for (final name in names) {
        final candidate = byName[searchKey(name)];
        if (candidate == null) continue;
        if (result.any((f) => f.file.path == candidate.file.path)) {
          if (result.any((f) =>
              f.file.path == candidate.file.path && f.index == candidate.index))
            return;
          continue;
        }
        result.add(candidate);
        return;
      }
    }

    const jp = [
      'meiryo.ttc#0',
      'yugothm.ttc#0',
      'ヒラギノ角ゴシック w3.ttc#0',
      'notosanscjk-regular.ttc#0',
      'notosansjp-regular.ttf#0',
      'ipag.ttf#0',
    ];
    const zh = [
      'msyh.ttc#0',
      'pingfang.ttc#0',
      'notosanscjk-regular.ttc#2',
      'notosanssc-regular.ttf#0',
      'simsun.ttc#0',
      'wqy-zenhei.ttc#0',
    ];
    const ko = [
      'malgun.ttf#0',
      'applesdgothicneo.ttc#0',
      'notosanskr-regular.ttf#0',
      'notosanscjk-regular.ttc#1',
      'unbatang.ttf#0',
    ];
    const latin = [
      'segoeui.ttf#0',
      'arial.ttf#0',
      'roboto-regular.ttf#0',
      'sfns.ttf#0',
      'helvetica.ttc#0',
      'dejavusans.ttf#0',
      'notosans-regular.ttf#0',
    ];
    const arabic = [
      'notonaskharabic-regular.ttf#0',
      'notosansarabic-regular.ttf#0',
      'notonaskharabic-variablefont_wght.ttf#0',
      'geeza pro.ttc#0',
      'tahoma.ttf#0',
    ];
    const hebrew = [
      'notosanshebrew-regular.ttf#0',
      'arialhb.ttc#0',
    ];
    const indic = [
      'nirmala.ttc#0',
      'nirmala.ttf#0',
      'notosansdevanagari-regular.ttf#0',
      'kohinoor.ttc#0',
      'lohit-devanagari.ttf#0',
    ];
    const seAsian = [
      'leelawui.ttf#0',
      'thonburi.ttc#0',
      'notosansthai-regular.ttf#0',
      'notosansmyanmar-regular.ttf#0',
    ];
    const tibetanMongolian = [
      'himalaya.ttf#0',
      'monbaiti.ttf#0',
      'notosanstibetan-regular.ttf#0',
      'kailasa.ttc#0',
    ];
    const symbols = [
      'seguisym.ttf#0',
      'cambria.ttc#0',
      'notosanssymbols2-regular.ttf#0',
      'notosanssymbols-regular-subsetted.ttf#0',
      'notosansmath-regular.ttf#0',
      'apple symbols.ttf#0',
    ];
    const emoji = [
      'seguiemj.ttf#0',
      'notocoloremoji.ttf#0',
      'apple color emoji.ttc#0',
    ];
    const cjkExtB = [
      'simsunb.ttf#0',
      'simsung.ttf#0',
      'hanaminb.ttf#0',
    ];

    choose(japaneseFirst ? jp : zh);
    choose(japaneseFirst ? zh : jp);
    choose(ko);
    choose(latin);
    choose(arabic);
    choose(hebrew);
    choose(indic);
    choose(seAsian);
    choose(tibetanMongolian);
    choose(symbols);
    choose(emoji);
    choose(cjkExtB);
    return List.unmodifiable(result);
  }

  Future<Uint8List> load(int remaining) async {
    if (!file.isAbsolute ||
        index < 0 ||
        await FileSystemEntity.type(file.path, followLinks: false) !=
            FileSystemEntityType.file) {
      throw ArgumentError('无效设备字体');
    }
    final input = await file.open();
    try {
      final size = await input.length();
      if (size < 12 || size > maxBytes || size > remaining)
        throw const FormatException('设备字体大小超限');
      final bytes = await input.read(size);
      if (bytes.length != size || index >= _count(bytes))
        throw const FormatException('无效字体或字面索引');
      return bytes;
    } finally {
      await input.close();
    }
  }
}
