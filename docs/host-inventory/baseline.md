# C0-6 阅读器、SRS、漫画、歌词、小工具与弹窗的现有宿主基线

Fushi `9cf9cf280b69aa76a0578b0239db6e789557f00f`，2026-12-15，Windows，Flutter 3.50.0。以下路径相对 Fushi 的 `fushi/`。按 [阅读器](reader.md)、[SRS](srs.md)、[漫画与歌词](manga-lyrics.md)、[弹窗](popup.md) 的场景选取 40 个既有测试文件。运行入口为一次调度调用。分布式打包遇到 `services/leaderboard/nul`，调度器自行改为本机执行。

## 执行结果

退出码 0。调度器报告 `DIST TEST VERDICT: PASSED - 40 of 40 suites, 300 tests ran on 1 worker(s) in 415s`。本机分 8 批执行，依次完成 9、1、32、42、71、61、48、36 项。执行后 Fushi 应用目录的 Git 状态为空，基准提交未变。

| 内容 | 通过文件 | 已有断言涉及的范围 |
|---|---:|---|
| 阅读器 | 8/8 | 事件路由、桥接守卫、拖选、ruby 吸附、对开页、书签、来源重定位、进度记录 |
| SRS | 16/16 | 卡面 DOM 与外壳、输入答案、撤销、查词、选区、手势、来源与媒体、视口及平台视图复用 |
| 漫画 | 3/3 | 窗口加载、OCR 脚本、选区分发 |
| 歌词 | 3/3 | 句窗滑动、后台恢复同步、游标接线 |
| 小工具 | 4/4 | 词典样式预览桥接和电子墨水屏守卫、Anki 视频模板页、有声书剪辑运行时 |
| 弹窗 | 6/6 | 弹窗 WebView、共享宿主、查询等待、制卡桥接、全局词条拉取和几何代次 |

## 复跑命令

```powershell
$files = @(
    'test/reader/reader_js_router_test.dart'
    'test/reader/reader_js_bridge_guard_test.dart'
    'test/reader/reader_selection_drag_hit_behavior_test.dart'
    'test/reader/reader_ruby_snap_test.dart'
    'test/reader/reader_page_spread_test.dart'
    'test/reader/reader_bookmark_logic_test.dart'
    'test/reader/reader_source_relocation_test.dart'
    'test/database/reader_positions_test.dart'
    'test/srs/srs_card_face_shell_test.dart'
    'test/srs/srs_card_anki_dom_contract_test.dart'
    'test/srs/srs_card_visible_sounds_entrance_test.dart'
    'test/srs/srs_card_face_type_answer_test.dart'
    'test/srs/srs_review_undo_reentry_test.dart'
    'test/srs/srs_card_lookup_test.dart'
    'test/srs/srs_card_edit_selection_script_test.dart'
    'test/srs/srs_review_card_gestures_test.dart'
    'test/srs/srs_review_source_jump_test.dart'
    'test/srs/srs_card_origin_test.dart'
    'test/srs/srs_card_media_test.dart'
    'test/srs/srs_card_remote_audio_test.dart'
    'test/srs/srs_card_autoplay_gate_test.dart'
    'test/srs/srs_card_visual_viewport_pin_test.dart'
    'test/srs/srs_card_page_offset_probe_test.dart'
    'test/srs/srs_web_card_face_platform_view_reuse_test.dart'
    'test/media/manga/manga_window_load_gate_test.dart'
    'test/media/manga/manga_ocr_window_js_test.dart'
    'test/pages/manga_selection_dispatch_test.dart'
    'test/media/audiobook/lyrics_cue_window_slide_test.dart'
    'test/media/audiobook/lyrics_background_resync_js_test.dart'
    'test/reader/reader_lyrics_caret_wiring_test.dart'
    'test/pages/dict_style_preview_handler_coverage_test.dart'
    'test/dictionary/dict_style_preview_eink_guard_test.dart'
    'test/anki/anki_video_template_page_test.dart'
    'test/media/audiobook/audiobook_clip_webview_runtime_test.dart'
    'test/pages/dictionary_popup_webview_test.dart'
    'test/pages/shared_lookup_popup_host_test.dart'
    'test/pages/dictionary_popup_lookup_pending_test.dart'
    'test/pages/dictionary_popup_mine_bridge_crash_test.dart'
    'test/lookup/global_lookup_entries_fetch_test.dart'
    'test/lookup/global_lookup_geometry_epoch_test.dart'
)
dart tool/heavy.dart -- flutter test @files --no-pub --reporter expanded
```

## 仍需双端实测

这里只验证现有 Flutter 用例覆盖的逻辑和脚本契约。不能据此给 WebView 真机操作、fl_host 路径或 Q3 画面验收计通过。下一步在相同设备、相同设置下回放两端操作，保存脱敏事件序列、锚点、终态和性能数据。

- 阅读器验证跨章、旧存档恢复、查词选区和录音同步，含连续、分页、对开与 VN。
- SRS 验证真实输入法候选确认、换卡媒体回调的隔离、脚本权限和跨卡焦点。
- 漫画验证 OCR 气泡叠加位置、缩放、合成截图，歌词验证拖动后重新跟随。
- 小工具验证真实导出与媒体播放。弹窗验证多词典混排、脚本词条、排序去重与整窗回退。

## 公开应用模板与独立宿主

在 Fushi `cdde696a517cb88933ac9ab876da95ddab850d6d` 上，由 Flutter 测试调用五类页面的正式生成器。两次生成的 10 份 HTML 和 8 份资源逐字节相同。用 Chrome for Testing 158.0.8127.88 与原生进程离线加载，视口为 440 × 620 CSS 像素、DPR 2。原生进程使用控制台报告、容器单位和生成内容修订。重放时核对锁定字体和资源、授权边界、脚本诊断、全文搜索与选区几何。

| 类别 | 页面 | 搜索请求 | 验证重点 |
|---|---:|---:|---|
| 查词弹窗 | 1 | 3 | 预览词条、读音、媒体脚本与查词桥 |
| 歌词 | 2 | 6 | 横竖排句窗、竖排标点字体 |
| 漫画 | 4 | 8 | 横竖排字序、触屏与鼠标的拖选差别 |
| SRS | 2 | 6 | 问面与答面、读音及字段内容 |
| 工具 | 1 | 3 | 静态预览及命中 |

10 个页面均通过上述检查，9 个脚本页均未静态回退。完整复测见[输入锁与独立加载](../../conformance/hosts/corpus/README.md)。表中请求是对同一组预先指定的文字逐一检索，不代表 26 份独立内容。未作整窗替换。阅读器另见[阅读器测试](../../conformance/hosts/reader/README.md)，同设备数据见[五类内容的采样方法](../host-device.md)。
