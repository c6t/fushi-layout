// 与进程预览共用书脊、书签、读屏节点和翻页组件，使用应用随包的原生库。
// 临时项目的打包方式见 ../../native/README.md。
import 'package:flutter/services.dart';
import 'package:fushi_layout/native_transport.dart';

import 'page_demo.dart';

Future<List<FlNativeAsset>> readerAssets() async {
  Future<FlNativeAsset> asset(FlAssetKind kind, String key, String path) async {
    final data = await rootBundle.load('assets/$path');
    return FlNativeAsset(kind, key,
        data.buffer.asUint8List(data.offsetInBytes, data.lengthInBytes));
  }

  // 书页只能访问这里授予的样式和字体。宿主文件名与 CSS 的包内路径分开。
  return [
    await asset(FlAssetKind.stylesheet, 'fonts.css', 'fonts.css'),
    await asset(FlAssetKind.font, 'files/NotoSansSC.ttf', 'NotoSansSC.ttf'),
  ];
}

Future<FlNativeTransport> connectNative() async =>
    FlNativeTransport.start(assets: await readerAssets());

void main() => runPageDemo(connectNative);
