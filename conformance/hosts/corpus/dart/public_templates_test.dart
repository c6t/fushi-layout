// 由公开检出的 Fushi 的 Flutter 测试环境运行。仅使用内置样本和模板，
// 不访问支持目录、词典、数据库或媒体服务。
import 'dart:convert';
import 'dart:io';
import 'dart:ui' show Color;

import 'package:flutter_test/flutter_test.dart';
import 'package:fushi/src/anki/anki_field_value_view.dart';
import 'package:fushi/src/dictionary/dict_style_preview_sample.dart';
import 'package:fushi/src/lookup/popup_bridge_manifest.dart';
import 'package:fushi/src/media/audiobook/lyrics_mode_html.dart';
import 'package:fushi/src/media/manga/manga_overlay_html.dart';
import 'package:fushi/src/media/manga/manga_reading_mode.dart';
import 'package:fushi/src/pages/implementations/dict_style_preview.dart'
    show DictStylePreviewBridgeHost;
import 'package:fushi/src/pages/implementations/srs/srs_card_face.dart';
import 'package:fushi/src/pages/implementations/srs/srs_card_lookup.dart'
    show srsCardLookupInstallScript;
import 'package:fushi/src/reader/reader_engine_bundle.dart';
import 'package:fushi/src/reader/reader_selection_scripts.dart';
import 'package:fushi/src/reader/reader_settings.dart' show ReaderCustomFontCss;
import 'package:fushi/src/reader/reader_vertical_punctuation_font.dart';
import 'package:fushi/src/srs/srs_card_sample.dart';
import 'package:fushi_anki/fushi_anki_core.dart';
import 'package:fushi_audio/fushi_audio.dart';
import 'package:fushi_engine/media/manga/mokuro_payload.dart';

const popupFiles = ['popup.css', 'dict-media.js', 'selection.js', 'popup.js'];

String popup() {
  // 正式页面的脚本与样式仍由包内资源回调按用途提供。JS 注释里的标签不是 HTML。
  final template = File('assets/popup/popup.html').readAsStringSync();
  final paths = RegExp(r'<(?:script|link)\s+[^>]*?(?:src|href)="([^"]+)"')
      .allMatches(template)
      .map((m) => m[1])
      .toList();
  expect(paths, orderedEquals(popupFiles));
  expect(
    File('assets/popup/popup.js')
        .readAsStringSync()
        .contains('window.renderPopup = function('),
    isTrue,
  );
  // 对照 DictStylePreview 的初始载入，不注入其专用的样式拾取工具。
  final init =
      '''
    <script>
    document.documentElement.setAttribute('data-theme','light');
    ${popupBridgeCapsScript(const DictStylePreviewBridgeHost())}
    window.lookupEntries = ${jsonEncode(kDictStylePreviewEntries).replaceAll('</', r'<\/')};
    window.kanjiResults = [];
    window.showExpressionTags = true;
    window.globalDictCSS = '';
    window.customDictCSS = {};
    window.renderPopup();
    </script>''';
  return template.replaceFirst('</body>', init + '</body>');
}

String lyrics(bool vertical) => LyricsModeHtml.generate(
  cues: [
    for (final (index, line) in ['風が静かに吹いた。', '港へ歩いた。', '明かりが見えた。'].indexed)
      AudioCue()
        ..bookKey = 'sample'
        ..chapterHref = 'chapter.xhtml'
        ..sentenceIndex = index
        ..textFragmentId = 'cue-$index'
        ..text = line
        ..startMs = index * 2000
        ..endMs = index * 2000 + 1800
        ..audioFileIndex = 0,
  ],
  currentIndex: 1,
  documentId: 1,
  backgroundColor: '#ffffff',
  textColor: '#111111',
  accentColor: '#325b83',
  fontSize: 18,
  vertical: vertical,
  contentLanguage: 'ja',
);

String manga(bool vertical, {required bool mouse}) {
  final image = Uri.dataFromString(
    '<svg xmlns="http://www.w3.org/2000/svg" width="360" height="540"><rect width="360" height="540" fill="#eeeeee"/></svg>',
    mimeType: 'image/svg+xml',
    encoding: utf8,
    base64: true,
  ).toString();
  final page = MokuroImage(
    url: image,
    size: const MokuroSize(360, 540),
    blocks: [
      for (final (n, line) in ['朝の空', '船が来た'].indexed)
        MokuroBlock(
          rectangle: MokuroRect.fromLTWH(
            28 + n * 136.0,
            44 + n * 128.0,
            112,
            110,
          ),
          isVertical: vertical,
          fontSize: 18,
          zIndex: n,
          lines: [line],
        ),
    ],
  );
  return mangaWindowDocument(
    [page],
    [image],
    mode: MangaReadingMode.spread,
    spreadDirection: 'rtl',
    inlineSelectionJs: ReaderSelectionScripts.source(),
    enableMouseTextSelection: mouse,
    ocrPageIndices: {0},
  );
}

// WebView 将 URL 交给应用内资源拦截器。离线包用有权限的相对键指向同一份字节。
const punctuation = 'vertical-punctuation.woff2';
String packagedLyrics(bool vertical) {
  final html = lyrics(vertical);
  final address = ReaderCustomFontCss.resourceUrl(
    ReaderVerticalPunctuationFont.urlPath,
  );
  expect(address.allMatches(html).length, vertical ? 1 : 0);
  return html.replaceAll(address, punctuation);
}

SrsCardFaceDocument face(String body, String css, bool answer) =>
    SrsCardFaceDocument.of(
      SrsCardFace(
        cardId: 'example-1',
        showingAnswer: answer,
        bodyHtml: body,
        css: css,
        languageCode: 'ja',
        onBridgeKey: (_) {},
        fushiCard: true,
        autoplayMedia: false,
      ),
      dark: false,
      background: const Color(0xffffffff),
      foreground: const Color(0xff111111),
      accent: const Color(0xff325b83),
      onAccent: const Color(0xffffffff),
      mediaUrlPrefix: 'media/',
      themedScrollbar: false,
    );

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  test('公开预览数据通过真实的五类页面生成器', () async {
    final String manifestJson = File(ReaderEngineAssets.manifestPath)
        .readAsStringSync();
    ReaderEngineAssets.install(manifestJson, <String, String>{
      for (final String name in ReaderEngineManifest.parse(
        manifestJson,
      ).allFiles)
        name: File('${ReaderEngineAssets.directory}/$name.js')
            .readAsStringSync(),
    });
    final fields = srsSampleCardFields();
    final tpl = FushiCardNoteType.template;
    final card = renderAnkiCard(
      questionTemplate: tpl.front,
      answerTemplate: tpl.back,
      noteFields: fields,
      cardOrd: 0,
      isCloze: false,
      specials: AnkiCardSpecialFields(
        noteTypeName: tpl.name,
        cardName: tpl.cardName,
      ),
    );
    expect(card.isEmpty, isFalse);
    // 外壳、卡片 CSS 哈希、换卡、桥接及取词都取自应用。用独立脚本保持卡面里的
    // </script> 文本原样，并在解析完 #qa 后执行对应的首次换卡。
    final faces = {
      'srs-question': face(card.question, tpl.css, false),
      'srs-answer': face(card.answer, tpl.css, true),
    };
    String shell(String key, SrsCardFaceDocument card) {
      final js =
          '<script src="$key.js"></script><script src="srs-lookup.js"></script>';
      return card.shellHtml.replaceFirst('</body>', '$js</body>');
    }

    final pages = <String, String>{
      'popup': popup(),
      'lyrics-horizontal': packagedLyrics(false),
      'lyrics-vertical': packagedLyrics(true),
      for (final entry in faces.entries)
        entry.key: shell(entry.key, entry.value),
      'manga-horizontal': manga(false, mouse: true),
      'manga-vertical': manga(true, mouse: true),
      'manga-touch-horizontal': manga(false, mouse: false),
      'manga-touch-vertical': manga(true, mouse: false),
      'tools': buildAnkiFieldPreviewHtml(
        '<p><ruby>港<rt>みなと</rt></ruby>の入口</p><ul><li>船着き場</li><li>灯台</li></ul>',
        foreground: const Color(0xff171717),
      ),
    };
    expect(pages.values.toSet(), hasLength(10));
    expect(pages.values.every((html) => html.contains('</body>')), isTrue);
    final dir = await Directory.systemTemp.createTemp('fl-public-');
    await File(ReaderVerticalPunctuationFont.assetKey)
        .copy('${dir.path}/$punctuation');
    await File('${dir.path}/srs-lookup.js').writeAsString(
      srsCardLookupInstallScript(ReaderSelectionScripts.source()),
      flush: true,
    );
    for (final entry in faces.entries) {
      await File('${dir.path}/${entry.key}.js')
          .writeAsString(entry.value.fullCardScript, flush: true);
    }
    for (final name in popupFiles) {
      await File('assets/popup/$name').copy(dir.path + '/' + name);
    }
    for (final item in pages.entries) {
      await File('${dir.path}/${item.key}.html')
          .writeAsString(item.value, flush: true);
    }
    print('FL_PUBLIC_DIR=${dir.path}');
  });
}
