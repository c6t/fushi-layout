# 阅读器同机对照

[采样入口](../conformance/hosts/reader/device.mjs) 在同一台 Apple Silicon Mac 上分别启动 Flutter 原生宿主和带有 WKWebView 的 Flutter 宿主。输入为 48 个原创日文段落，含序号、标点与注音，计 1488 个学习单位。每组对应一种主题与书写方向，明、暗、纸色各测横排与从右向左的竖排。两侧使用同一份 HTML 和锁定的 Noto Sans JP 字体。视口 440 × 620 CSS px，DPR 2。

## 复测

需要带 2 倍屏的 Mac、macOS 14 或以上、Xcode 命令行工具、仓库 Rust 工具链、Node、Flutter 的 macOS 发布产物和已缓存的 Dart 依赖。先在仓库根目录执行下列命令，输出目录须是新路径。采样过程中关闭其他跑分任务。

```sh
node conformance/fonts/fetch_fonts.mjs
flutter precache --macos
(cd bindings/flutter && flutter pub get)
mkdir -p conformance/out
node --test conformance/hosts/reader/device.test.mjs
node conformance/hosts/reader/device.mjs run conformance/out/reader-mac-01 4
node conformance/hosts/reader/device.mjs report conformance/out/reader-mac-01
```

临时目录内用发布模式组装 Flutter AOT、Rust 动态库及 Swift 程序，只对临时副本做本机签名。命令记录 Git 提交、工作树是否修改、芯片、操作系统、工具链与字体摘要。每轮 12 个独立进程，奇数轮先 Flutter，偶数轮先 WebKit。每个进程留存一份 JSONL。报告分组列出最近秩 P50、P95、最大值、采样数量及较慢的项目。中止后保留失败标记，不能用同一目录覆盖失败结果。

## 计时和内存

- 两侧均待 Flutter 窗口及字体文件字节就绪后开始冷测。冷测包含首次创建各自的会话或网页视图、加载和出图。窗口、Flutter 引擎启动和文件读取不计时。WebKit 使用非持久数据存储，只允许本地章节及指定字体，核验字体加载和实际视口。
- 冷测后完整重载 30 次，字号在 20 与 16 px 之间交替重排 30 次，沿块轴每次前进 24 px 共 30 次。连续模式之后建立分页并显示第 0 页，再按 1、2、1、0 循环翻页 30 次。前两次首次到达的页单列，后 28 次另列。Flutter 采用原生分页，WebKit 采用多栏。两侧分页结果不互作规范答案。
- `readyUs` 从操作开始计到 Flutter 的 `RenderRepaintBoundary.toImage` 返回图像，或 WKWebView 的 `takeSnapshot` 返回并取得 CGImage。`rgbaUs` 继续计至读取 RGBA 回到 Dart。两项均含桥接与前台等待。逐帧读回、核验和落盘使两次操作之间有空隙。静态内容可按与实际阅读器相同的策略并行准备下一帧。每阶段记录前台 PNG 字节、无 PNG 的请求数和后台请求数，另报每组末次采样时的后台累计 PNG 字节。不能据此换算连续触屏帧率。
- 计时后验证每帧尺寸、纸色与正文墨色像素、操作顺序、跨轮相同位置的 RGBA 摘要。改字号、滚动或翻页后画面必须改变，回到同一状态须恢复相同像素。两端输入摘要相同，排版和抗锯齿可以不同。
- 内存读取 `proc_pid_rusage` 的物理占用。宿主和 WebKit 内容进程分别报告生命周期峰值。合计取每帧读回附近两个进程当前值之和的最大值，不叠加历史峰值。当前值高于内核报告的历史峰值时重读整对计数，仍矛盾则失败。未单独计入 WindowServer、GPU 或网络进程。通过 WebKit 的本机诊断选择器读取该视图的进程号并维持离屏更新。选择器不可用时停止采样，不将其引入应用发布代码。

这是桌面离屏诊断。尚需分别验收移动设备合成与触控、其它五类内容、辅助功能和发布周期回退。
