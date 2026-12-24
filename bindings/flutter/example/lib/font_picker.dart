import 'package:flutter/material.dart';
import 'package:fushi_layout/device_fonts.dart';

/// 空列表表示恢复随包字体，取消对话框不更改当前设置。
Future<List<FlDeviceFont>?> chooseDeviceFont(
    BuildContext context, List<FlDeviceFont> current,
    {bool japaneseFirst = true}) {
  final catalog = FlDeviceFont.enumerate();
  final keys = <FlDeviceFont, String>{};
  String key(FlDeviceFont font) =>
      keys.putIfAbsent(font, () => FlDeviceFont.searchKey(font.label));
  var query = '';
  return showDialog<List<FlDeviceFont>>(
      context: context,
      builder: (context) => AlertDialog(
              title: const Text('选择排版字体'),
              content: SizedBox(
                  width: 420,
                  height: 440,
                  child: StatefulBuilder(
                      builder: (context, update) => Column(children: [
                            TextField(
                                decoration: const InputDecoration(
                                    labelText: '搜索字体文件或字面编号',
                                    prefixIcon: Icon(Icons.search)),
                                onChanged: (value) => update(() => query =
                                    FlDeviceFont.searchKey(value.trim()))),
                            Expanded(
                                child: FutureBuilder<List<FlDeviceFont>>(
                                    future: catalog,
                                    builder: (context, snapshot) {
                                      if (snapshot.hasError)
                                        return const Center(
                                            child: Text('无法枚举本机字体'));
                                      if (!snapshot.hasData)
                                        return const Center(
                                            child: CircularProgressIndicator());
                                      final all = snapshot.data!;
                                      final entries = all
                                          .where((f) => key(f).contains(query))
                                          .toList();
                                      if (entries.isEmpty)
                                        return const Center(
                                            child: Text('没有匹配的本机字体'));
                                      return ListView.builder(
                                          itemCount: entries.length,
                                          itemBuilder: (context, i) {
                                            final font = entries[i];
                                            final selected =
                                                current.isNotEmpty &&
                                                    current.first.file.path ==
                                                        font.file.path &&
                                                    current.first.index ==
                                                        font.index;
                                            return ListTile(
                                                title: Text(font.label),
                                                selected: selected,
                                                trailing: selected
                                                    ? const Icon(Icons.check)
                                                    : null,
                                                onTap: () => Navigator.pop(
                                                    context,
                                                    FlDeviceFont.fallback(all,
                                                        selected: font,
                                                        japaneseFirst:
                                                            japaneseFirst)));
                                          });
                                    })),
                            const Text('所选字面优先，缺字时按本机字体回退。设置只对当前预览生效。'),
                          ]))),
              actions: [
                TextButton(
                    onPressed: () => Navigator.pop(context, <FlDeviceFont>[]),
                    child: const Text('恢复随包字体')),
                TextButton(
                    onPressed: () => Navigator.pop(context),
                    child: const Text('取消')),
              ]));
}
