# 查词、歌词、卡片、漫画与小工具的同机测量

[采样入口](../conformance/hosts/corpus/device.mjs) 在同一台 Apple Silicon Mac 上分别启动 Flutter 原生宿主和带 WKWebView 的 Flutter 宿主。两端使用相同的 440 × 620 逻辑视口、同一份 HTML 和锁定的 Noto Sans JP。每轮交换两端的启动顺序。使用原创内容，避免在样本和性能报告里留下个人数据。[应用模板](../conformance/hosts/corpus/README.md) 另测实际生成器，[阅读器](reader-device.md) 另测章节和原生分页。

## 复测

需要 macOS 14 或以上、Apple Silicon、Xcode 命令行工具、Rust 1.95、Node 24.2 或以上、Flutter 桌面工具链和缓存的依赖。先设置 `FLUTTER_ROOT` 为 Flutter SDK 的绝对路径。在干净工作树运行可以把报告直接对应到某个提交。测试期间保持显示倍率不变，避免并发编译或设备模拟器占用 CPU。

```sh
node conformance/fonts/fetch_fonts.mjs
flutter precache --macos
(cd bindings/flutter && flutter pub get)
node --test conformance/hosts/corpus/device.test.mjs
mkdir -p conformance/out
node conformance/hosts/corpus/device.mjs run conformance/out/host-mac-01 8
node conformance/hosts/corpus/device.mjs report conformance/out/host-mac-01
```

每次选未使用过的 `host-mac-NN` 编号。采样进程只读取受控目录的普通文件，拒绝符号链接、硬链接、错误编号、缺失和超长记录。临时目录组装发布模式的 Flutter AOT、Swift 宿主和 Rust 动态库，仅签名临时副本。报告记录系统、芯片、工具版本、提交、工作树状态及字体摘要。复算会按固定顺序重查全部 JSONL，已有的报告必须逐字节一致。失败目录留作诊断，不能继续追加样本。

## 操作矩阵

横排与竖排分别测明、暗、纸色三种主题。每组进程先冷载一次，再重复四段各 30 次的操作。8 轮共有 5 × 2 × 3 × 2 × 8 个进程，58,080 帧。每项由独立进程运行，首次加载包含宿主文档工作，计时起点位于采样程序启动之后。

| 类别 | `action` 操作 | 结果检查 |
|---|---|---|
| 查词 | 点击展开和收起 | 查询脚本实际显示的文本 |
| 歌词 | 相邻两句切换高亮 | 只返回标记层，底图不重传 |
| SRS | 正反面翻转 | 检查切换后的有效文本 |
| 漫画 | 两个文字区之间切换 | 验证位移后的命中与标记层 |
| 工具 | 字号在 20 和 16 之间切换 | 重排后复原像素 |

`warm` 每次完整加载文档。`scroll` 沿块轴每次前进 16 个逻辑像素，`turn` 按第 1、2、1、0 屏循环。按屏跳转与阅读器原生分页分开统计。每帧核对尺寸、纸色、正文墨色及操作顺序。同一端的不同进程和回到同一状态后的 RGBA 摘要必须一致。两端的排版和光栅化可以不同，不能把跨进程稳定性当作与 WebKit 逐像素相等。

## 整图交付和回读证据

一个采样进程内，冷启动和每次重载都要送达完整 PNG。保留整图时记录新文档号与从零开始的修订号。新文档不能沿用旧文档的交付历史。同一文档中的后续画面按修订顺序递增。可核验的整图复用只允许发生在弹窗的译文切换、卡片翻面或小工具重排。滚动补片、分页和标记层仍按各自的传输规则检查。

零字节回复必须同时留下请求中的文档号、申报的最新和可选的前一版、引擎返回的来源版本。报告从真实交付起逐帧重建最多两幅不同画面的历史，要求来源属于申报集合，且这次与来源帧的 RGBA 回读摘要一致。缺图、漏记、跨文档、过期引用、复用时又携带 PNG 都算失败。旧版完整传输记录可以独立检查，不能作为后续零字节回复的来源。

## 读数

- `readyUs` 从操作开始计至 Flutter 的边界图像或 WebKit 的快照就绪，`rgbaUs` 继续计至 RGBA 读回。两条路径都包含宿主调用开销。报告分别保留样本数、P50、P95 和最大值。
- Flutter 另记请求、解码、绘制、前台传输字节和无须重传底图的次数。弹窗、卡片在操作后多一次正文查询。阅读器的后台预取单列。
- 宿主与 WebKit 内容进程用 `proc_pid_rusage` 读取物理占用。`sampledBytes.max` 取每次读回附近两进程当前值之和的峰值。每个进程自身的历史峰值另列，不相加。未独立计入 WindowServer 和系统共享 GPU 服务。
- 每组 `slower` 列出任一就绪时间分位或采样内存峰值超过 WebKit 的项目。`failures: 0` 只表示操作与记录检查通过。性能退步仍逐项保留，`production` 不由此命令开启。

这是 macOS 离屏测量。移动端合成、触控、辅助技术、书签迁移、真实语料及一个完整发布周期的整类回退分别验收。
