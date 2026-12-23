// fushi-layout 阅读器宿主还原：直接调用 Fushi（codehibiki/fushi）自己的生成函数，
// 把阅读器对章节文档做的事落盘，供 conformance/hosts/reader/host.mjs 在 Chromium 里原样复现。
//
// 不手抄任何 CSS / JS：
// - EPUB 解包与章节表：`EpubParser.parseSyncFromPath`（阅读器打开书时用的同一个解析器）；
// - 章节 HTML：`ReaderResourceSanitizer.buildChapterHtml`（原生 sanitize 链），
//   headStart = FOUC cloak、headEnd = viewport meta + `<style id="fushi-reader-style">`，
//   与 `webview.part.dart` 的 `_buildSanitizedChapterHtmlBytes` 同参；
// - 正文 CSS：`ReaderContentStyles.css`，参数按 `reader_fushi_page.dart` `_currentReaderCss`；
// - 样式表：`ReaderResourceSanitizer.sanitizeCssBytes`；书自带字体：竖排基线标志修正；
// - 引擎：`ReaderEngineBundle.source`（从阅读器清单加载），
//   boot = `ReaderEngineBundle.boot(ReaderEngineConfig)`，config 按 `_buildReaderEngineConfig`。
//
// 本文件由 host.mjs 在 Fushi 包下按绝对路径运行（依赖其包配置与原生库）。
// 下面 import 的 `package:fushi/src/...` 是 Fushi 的内部 API，本仓库 CI 编译不到：codehibiki 改名或
// 改签名后这里会在 prepare 时编译失败，按报错同步即可（manifest 记有 codehibiki 提交号）。
// 任务描述从环境变量 FL_READER_JOB（JSON 文件路径）读入。
import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

import 'package:drift/native.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter/widgets.dart' show Size;
import 'package:flutter_test/flutter_test.dart';
import 'package:fushi/src/epub/epub_spread_map.dart';
import 'package:fushi/src/reader/reader_engine_bundle.dart';
import 'package:fushi/src/reader/font_vertical_baseline_flag.dart';
import 'package:fushi/src/reader/reader_content_styles.dart';
import 'package:fushi/src/reader/reader_engine_config.dart';
import 'package:fushi/src/reader/reader_page_spread.dart';
import 'package:fushi/src/reader/reader_pagination_scripts.dart';
import 'package:fushi/src/reader/reader_resource_sanitizer.dart';
import 'package:fushi/src/reader/reader_view_mode.dart';
import 'package:fushi/src/reader/reader_settings.dart';
import 'package:fushi/src/webview/webview_event_bridge.dart';
import 'package:fushi_core/fushi_core.dart';
import 'package:fushi_engine/epub/epub_book.dart';
import 'package:fushi_engine/epub/epub_parser.dart';
import 'package:fushi_engine/models/content_language.dart'
    show resolveContentLanguage;
import 'package:fushi_engine/stats/study_char_count.dart'
    show studyCharClassOf, StudyCharClass;
import 'package:html/parser.dart' as html_parser;
import 'package:path/path.dart' as p;

/// 与 webview.part.dart `_buildSanitizedChapterHtmlBytes` 的 hideUntilReady 逐字相同。
const String _kCloak =
    '<style id="fushi-cloak">body{visibility:hidden!important}</style>';

/// 一组阅读器设置 + 视口（宿主还原的「矩阵组合」）。
class _Profile {
  _Profile.fromJson(Map<String, Object?> j)
    : id = j['id']! as String,
      platform = j['platform']! as String,
      width = (j['width']! as num).toDouble(),
      height = (j['height']! as num).toDouble(),
      theme = j['theme'] as String?,
      writingMode = j['writingMode'] as String?,
      followBookLayout = j['followBookLayout'] as bool?,
      viewMode = j['viewMode'] as String?,
      topInset = ((j['topInset'] as num?) ?? 0).toDouble(),
      bottomInset = ((j['bottomInset'] as num?) ?? 0).toDouble(),
      staticPage = (j['staticPage'] as bool?) ?? false;

  final String id;
  final String platform;
  final double width;
  final double height;
  final String? theme;
  final String? writingMode;
  final bool? followBookLayout;
  final String? viewMode;
  final double topInset;
  final double bottomInset;

  /// 主对照的静态页：不跑阅读器脚本，所以也不带靠脚本移除的 FOUC cloak。
  final bool staticPage;

  TargetPlatform get targetPlatform => switch (platform) {
    'windows' => TargetPlatform.windows,
    'android' => TargetPlatform.android,
    'macos' => TargetPlatform.macOS,
    'ios' => TargetPlatform.iOS,
    'linux' => TargetPlatform.linux,
    _ => throw ArgumentError('未知平台 $platform'),
  };
}

/// 确定性抽样：在 [count] 章里等距取 [samples] 个下标（不足则全取）。
List<int> _sampleIndices(int count, int samples) {
  if (count <= samples) return List<int>.generate(count, (int i) => i);
  final Set<int> out = <int>{};
  for (int i = 0; i < samples; i++) {
    out.add(((i + 0.5) * count / samples).floor());
  }
  return out.toList()..sort();
}

Future<ReaderSettings> _settingsFor(
  _Profile prof,
  EpubBook book,
  FushiDatabase db,
) async {
  final ReaderSettings s = ReaderSettings(db);
  await s.refreshFromDb();
  if (prof.followBookLayout != null) {
    await s.setFollowBookLayout(prof.followBookLayout!);
  }
  if (prof.writingMode != null) await s.setWritingMode(prof.writingMode!);
  if (prof.theme != null) await s.setTheme(prof.theme!);
  if (prof.viewMode != null)
    await s.setViewMode(ReaderViewMode.fromStored(prof.viewMode!));
  s.enterBookLayout(book, book.originalLayout);
  return s;
}

// 连续模式主对照不执行安装脚本。按 install.js 中 __fushiApplyReaderMargins
// 的同一套设置和逻辑视口结算四边；否则静态页面会误用回退的 vw/vh 小数。
// 在已有样式表写入，避免插入额外节点、改变书签路径。
String _viewportCss(ReaderSettings s, _Profile prof) {
  if (!prof.staticPage) return '';
  int pixels(double size, double value) =>
      value.isFinite ? (size * value.clamp(0, 50) / 100).round() : 0;
  return ':root{'
      '--reader-margin-top:${pixels(prof.height, s.marginTop)}px;'
      '--reader-margin-bottom:${pixels(prof.height, s.marginBottom)}px;'
      '--reader-margin-left:${pixels(prof.width, s.marginLeft)}px;'
      '--reader-margin-right:${pixels(prof.width, s.marginRight)}px;'
      '--chrome-top-inset:${prof.topInset}px;'
      '--chrome-bottom-inset:${prof.bottomInset}px;'
      '--chrome-left-inset:0px;--chrome-right-inset:0px;'
      '--fushi-continuous-height:${prof.height}px;}';
}

String _engineConfigBoot(ReaderSettings s, _Profile prof) {
  final ({int dist, int fastDist, int fastVelocity}) swipe =
      ReaderSettings.swipePageTurnDistThresholds(s.swipePageTurnSensitivity);
  final ReaderEngineConfig config = ReaderEngineConfig(
    navigationGeneration: 1,
    viewMode: s.viewMode,
    vnClickAdvance: false,
    scanNonJapaneseText: false,
    hoverAutoLookup: false,
    highlightOnTap: false,
    showChrome: false,
    debugLogging: false,
    swipeDistThreshold: swipe.dist,
    swipeFastDistThreshold: swipe.fastDist,
    swipeFastVelocity: swipe.fastVelocity,
    wheelGestureQuietMs: s.wheelPageTurnInterval.clamp(150, 800),
    continuousTurnPullPx: s.continuousChapterTurnResistance.pullPx,
    continuousTurnPinMidGesture:
        s.continuousChapterTurnResistance.pinMidGesture,
    // 定格对照不需要翻页动效：取「减弱动态效果」降级后的 none。
    pageTurnAnimation: 'none',
    pageTurnDurationMs: 0,
    pageTurnFollowDrag: s.pageTurnFollowDrag,
    furiganaMode: s.furiganaMode,
    caretColor: 'rgba(0, 0, 0, 0.98)',
    caretInsetTop: prof.topInset,
    caretInsetBottom: prof.bottomInset,
    initialProgress: 0,
    initialCharOffset: -1,
    initialCharOffsetEnd: -1,
    initialFragment: null,
    chromeTopInset: prof.topInset,
    chromeBottomInset: prof.bottomInset,
    dartPageWidth: prof.width,
    dartPageHeight: prof.height,
    marginTop: s.marginTop,
    marginBottom: s.marginBottom,
    marginLeft: s.marginLeft,
    marginRight: s.marginRight,
    blurImages: s.blurImages,
    revealedKeys: const <String>[],
    perfTraceEnabled: false,
    vnRevealSpeed: 0,
    vnScreenMode: s.visualNovelScreenMode,
    vnSentencesPerScreen: s.visualNovelSentencesPerScreen,
    vnPreserveDialogue: s.visualNovelPreserveDialogueBubbles,
    vnMergeCrossScreenSentenceAudioCues:
        s.visualNovelMergeCrossScreenSentenceAudioCues,
  );
  return ReaderEngineBundle.boot(config);
}

/// 按阅读器的资源拦截改写书内资源：样式表走原生 CSS 净化，字体做竖排基线标志修正。
Future<void> _rewriteResources(String extractDir) async {
  final List<FileSystemEntity> files = Directory(extractDir)
      .listSync(recursive: true);
  for (final FileSystemEntity e in files) {
    if (e is! File) continue;
    final String ext = p.extension(e.path).toLowerCase();
    if (ext == '.css') {
      e.writeAsBytesSync(
        ReaderResourceSanitizer.sanitizeCssBytes(e.readAsBytesSync()),
      );
    } else if (<String>{
      '.otf',
      '.ttf',
      '.woff',
      '.woff2',
      '.ttc',
    }.contains(ext)) {
      final VerticalBaselineFontResult fixed =
          await readerVerticalBaselineFontCache.resolve(
            key: VerticalBaselineFontCache.keyFor(e.path, e.statSync()),
            data: e.readAsBytesSync(),
          );
      e.writeAsBytesSync(fixed.data);
    }
  }
}

// 真实阅读器通过包 URL 加载跨目录插图。本地副本从插图原章节解析一次，
// 校验解包边界后再按吸收它的正文页生成相对 URL。保留内嵌图片，禁用远程来源。
String? _imageSource(EpubBook book, int owner, int target, String src) {
  final uri = Uri.tryParse(src.trim());
  if (uri == null || src.trim().isEmpty || uri.hasAuthority) return null;
  if (uri.hasScheme) {
    return uri.scheme == 'data' &&
            src.trim().toLowerCase().startsWith('data:image/')
        ? src.trim()
        : null;
  }
  final root = book.extractRoot;
  if (root == null) return null;
  final href = resolveImageHref(book.chapters[owner].href, src);
  final image = root.resolve(href);
  final page = book.rootFilePath(book.chapters[target].href);
  if (image == null || page == null) return null;
  final relative = p.posix.relative(
    root.relativeHref(image),
    from: p.posix.dirname(root.relativeHref(page)),
  );
  return Uri(pathSegments: relative.split('/')).toString();
}

String _mergedImages(EpubBook book, int target, EpubSpreadMap map) {
  final figures = StringBuffer();
  for (final owner in map.mergedImagesForChapter(target)) {
    for (final src in book.chapterImageSrcs(owner)) {
      final url = _imageSource(book, owner, target, src);
      if (url == null) continue;
      figures.write(
        '<div class="fushi-merged-image">'
        '<img src="${htmlEscape.convert(url)}" class="block-img"/>'
        '</div>',
      );
    }
  }
  return figures.toString();
}

// 原生章节计数与脚本存档位置必须使用同一把尺。只将抽样单位的首码点写到本地批次。
Map<String, Object> _studyProbe(EpubBook book, int index, int limit) {
  final int total = book.chapterCharacterCount(index);
  final int samples = total.clamp(0, limit);
  final Set<int> wanted = {
    for (int i = 0; i < samples; i++)
      samples == 1 ? 0 : i * (total - 1) ~/ (samples - 1),
  };
  final List<List<int>> anchors = [];
  int offset = 0;
  bool inWord = false;
  for (final int rune in book.chapterPlainText(index).runes) {
    final StudyCharClass kind = studyCharClassOf(rune);
    if (kind == StudyCharClass.transparent) continue;
    if (kind == StudyCharClass.perCodePoint ||
        (kind == StudyCharClass.word && !inWord)) {
      if (wanted.contains(offset)) anchors.add([offset, rune]);
      offset++;
    }
    inWord = kind == StudyCharClass.word;
  }
  if (offset != total || anchors.length != samples) fail('学习单位数量与原生章节计数不一致');
  return {'total': total, 'anchors': anchors};
}

void main() {
  test('fushi-layout reader host dump', () async {
    final String manifestJson = File(ReaderEngineAssets.manifestPath)
        .readAsStringSync();
    ReaderEngineAssets.install(manifestJson, <String, String>{
      for (final String name in ReaderEngineManifest.parse(
        manifestJson,
      ).allFiles)
        name: File('${ReaderEngineAssets.directory}/$name.js')
            .readAsStringSync(),
    });
    final String? jobPath = Platform.environment['FL_READER_JOB'];
    if (jobPath == null) {
      fail('缺环境变量 FL_READER_JOB');
    }
    final Map<String, Object?> job =
        jsonDecode(File(jobPath).readAsStringSync()) as Map<String, Object?>;
    final int samples = (job['samples']! as num).toInt();
    final int studySamples = (job['studySamples'] as int?) ?? 0;
    final List<_Profile> profiles = (job['profiles']! as List<Object?>)
        .map((Object? e) => _Profile.fromJson(e! as Map<String, Object?>))
        .toList();
    final List<Map<String, Object?>> booksOut = <Map<String, Object?>>[];
    final Map<String, String> engineFiles = <String, String>{};
    final String outDir = job['out']! as String;
    Directory(outDir).createSync(recursive: true);

    for (final Object? rawBook in job['books']! as List<Object?>) {
      final Map<String, Object?> jb = rawBook! as Map<String, Object?>;
      final String bookId = jb['id']! as String;
      final String extractDir = jb['extractDir']! as String;
      final Directory ed = Directory(extractDir);
      if (ed.existsSync()) fail('解包目录已存在');
      final EpubBook book = EpubParser.parseSyncFromPath(
        jb['epub']! as String,
        extractDir,
      );
      // 测试库使用空白用户设置，未知语言保持未指定。
      final language = resolveContentLanguage(metadata: book.language);
      await _rewriteResources(extractDir);
      if (book.chapters.isEmpty) fail('未提取到任何章节');
      final spreads = <(String, String, bool), EpubSpreadMap>{};
      final List<int> picks = _sampleIndices(book.chapters.length, samples);
      final List<Map<String, Object?>> chaptersOut = <Map<String, Object?>>[];
      for (final int index in picks) {
        final EpubChapter ch = book.chapters[index];
        final String chapterPath = p.normalize(
          p.join(extractDir, normalizeHref(ch.href)),
        );
        if (!p.isWithin(extractDir, chapterPath)) fail('章节路径超出解包目录');
        final Uint8List raw = File(chapterPath).readAsBytesSync();
        final Map<String, Object?> served = <String, Object?>{};
        // 只读取浏览器会继承的语言，不重新序列化，保留原始节点路径和字节。
        String? rootLang;
        final langs = <String>{};
        for (final _Profile prof in profiles) {
          final FushiDatabase db = FushiDatabase.forTesting(
            NativeDatabase.memory(),
          );
          debugDefaultTargetPlatformOverride = prof.targetPlatform;
          try {
            final ReaderSettings s = await _settingsFor(prof, book, db);
            final ReaderSpreadLayout spread = resolveReaderSpreadLayout(
              preference: s.pageSpread,
              viewMode: s.viewMode,
              writingMode: s.writingMode,
              hasFoldSpine: false,
              window: Size(prof.width, prof.height),
            );
            final String css = ReaderContentStyles.css(
              settings: s,
              themeOverride: prof.theme ?? s.theme,
              contentLanguage: language,
              spreadLayout: spread,
            );
            final map = spreads.putIfAbsent(
              (s.spreadMode, s.spreadDirection, s.mergeImagePages),
              () => EpubSpreadMap.build(
                book: book,
                spreadMode: s.spreadMode,
                spreadDirection: s.spreadDirection,
                mergeImagePages: s.mergeImagePages,
              ),
            );
            final Uint8List html = ReaderResourceSanitizer.buildChapterHtml(
              raw,
              contentLanguage: language,
              mergedImagesHtml: _mergedImages(book, index, map),
              headStart: prof.staticPage ? '' : _kCloak,
              headEnd:
                  '${ReaderPaginationScripts.readerViewportMetaTag}\n'
                  '<style id="fushi-reader-style">\n$css\n${_viewportCss(s, prof)}\n</style>',
            ).bytes;
            if (served.isEmpty) {
              final doc = html_parser.parse(utf8.decode(html));
              rootLang = doc.documentElement?.attributes['lang'];
              for (final element in doc.querySelectorAll(
                'body [lang], body[lang]',
              )) {
                langs.add(element.attributes['lang']!);
              }
            }
            final String servedPath = p.join(
              p.dirname(chapterPath),
              '${p.basenameWithoutExtension(chapterPath)}.fl-$index-${prof.id}.html',
            );
            File(servedPath).writeAsBytesSync(html);
            final String engineKey =
                '${prof.platform}-${s.isContinuousMode ? 'continuous' : (s.isVnMode ? 'vn' : 'paged')}';
            if (!engineFiles.containsKey(engineKey)) {
              // 安装真实宿主事件桥，仅最后一跳 callHandler 由本机工具记录。
              final String src =
                  webViewEventBridgeScript(envelope: (doc: 1, gen: 1)) +
                  '\n' +
                  ReaderEngineBundle.source(s.viewMode);
              final String f = p.join(outDir, 'engine-$engineKey.js');
              File(f).writeAsStringSync(src);
              engineFiles[engineKey] = f;
            }
            served[prof.id] = <String, Object?>{
              'file': servedPath,
              'engine': engineFiles[engineKey],
              'boot': _engineConfigBoot(s, prof),
              'writingMode': s.writingMode,
              'viewMode': s.viewMode.storedName,
              'spreadColumns': spread.columns,
              'verticalSpread': spread.verticalSpread,
              'mergedImageChapters': map.mergedImagesForChapter(index),
            };
          } finally {
            debugDefaultTargetPlatformOverride = null;
            await db.close();
          }
        }
        chaptersOut.add(<String, Object?>{
          'index': index,
          'linear': ch.linear,
          'imageOnly': book.isImageOnlyChapter(index),
          'rootLang': rootLang,
          'contentLangs': langs.toList(),
          if (studySamples > 0) 'study': _studyProbe(book, index, studySamples),
          'path': chapterPath,
          'served': served,
        });
      }
      booksOut.add(<String, Object?>{
        'id': bookId,
        'language': book.language,
        'chapterCount': book.chapters.length,
        'originalWritingMode': book.originalLayout.writingMode,
        'pageProgressionDirection': book.pageProgressionDirection,
        'chapters': chaptersOut,
      });
    }
    File(p.join(outDir, 'manifest.json')).writeAsStringSync(
      const JsonEncoder.withIndent(
        '  ',
      ).convert(<String, Object?>{'books': booksOut, 'engines': engineFiles}),
    );
  }, timeout: const Timeout(Duration(minutes: 30)));
}
