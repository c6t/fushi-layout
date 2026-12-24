# tiny-skia 内置副本的补丁说明

- 上游：crates.io `tiny-skia` 0.11.4（原包 SHA-256 `83d13394d44dae3207b52a326c0c85a8bf87f1541f23b0d143811088497b09ab`；发布提交 RazrFalcon/tiny-skia@`ce3fe9bab0659fb928d6c22c03b74e009a8a2b77`，见 `.cargo_vcs_info.json`）。
- 许可证：BSD-3-Clause（`LICENSE`），许可证文件随源码原样保留；补丁新增的文件随所在 crate 的许可证发布。
- 与原包的差异全部登记在 `third_party/patches/tiny-skia.patch`（`git diff --no-index` 生成），`node third_party/check_vendor.mjs` 校验「原包 + 补丁 = 内置副本」、补丁里每个文件都在本文点名、编译源码里没有平台 libm 与架构相关调用；CI 的 `rust` job 运行它。改了内置源码后用 `node third_party/check_vendor.mjs --write tiny-skia` 重新生成补丁，并在下面登记。
- 由仓库根 `Cargo.toml` 的 `[patch.crates-io]` 引入，不是工作区成员（`exclude`），不跑本仓的 fmt / clippy。

## P1 超越函数改走 `libm`

`src/det_math.rs`（新增）定义 crate 内部的 `DetMath` trait，给 `f32` / `f64` 提供 `det_sin`、`det_cos`、`det_tan`、`det_asin`、`det_acos`、`det_atan`、`det_atan2`、`det_sin_cos`、`det_sinh` 等双曲函数、`det_exp`、`det_exp2`、`det_exp_m1`、`det_ln`、`det_ln_1p`、`det_log`、`det_log2`、`det_log10`、`det_powf`、`det_cbrt`、`det_hypot`（实现都是纯 Rust 的 `libm` crate 0.2.16）、`det_powi`（与 compiler-rt `__powidf2` / `__powisf2` 相同的二进制幂，只用乘法与一次倒数）和 `det_mul_add`（`libm::fma` / `fmaf`）。`src/lib.rs` 声明 `mod det_math;`，`Cargo.toml` 加必选依赖 `libm = "0.2.16"`。各调用点把标准库方法 `x.sin()` 改写为 `x.det_sin()`，并在文件头 `use crate::det_math::DetMath;`；除此之外不改任何算法与常量。

原因：标准库的这些方法调用平台 C 库（glibc / MSVC CRT / Apple libm / Android bionic），末位结果可能不同；`powi` 由 LLVM 展开或调 compiler-rt，`mul_add` 在没有 FMA 指令的目标上调平台 `fma`。同一输入因此可能在不同平台产出不同的几何或像素（fushi-layout 要求 L1 转储、显示列表与 `fl-display/1` 帧跨平台逐字节相同，见仓库 `docs/conformance.md`「跨平台确定性」）。`sqrt`、`floor`、`round`、`abs`、四则运算由 IEEE 754 规定为正确舍入，保持不变。

影响面：`src/path64/cubic64.rs` 的三次方程三角解法（`acos`、`cos`），用于描边与曲线裁剪。

涉及文件：`Cargo.toml`、`src/lib.rs`、`src/det_math.rs`、`src/path64/cubic64.rs`。

## P2 光栅化只保留标量实现，删除 SSE2 / AVX / AVX2 / NEON / wasm simd128 分支

`src/wide/` 的向量类型原来按 `cfg(all(feature = "simd", target_feature = ...))` 在 x86 SSE2 / AVX / AVX2、aarch64 NEON、wasm simd128 与标量数组之间选实现。各架构的指令语义不同，同一输入的像素结果因此依赖编译目标：

- `recip_fast`：x86 的 `_mm_rcp_ps` 是约 12 位精度的近似倒数，NEON 是 `vrecpeq_f32` 加一步牛顿迭代，标量是精确的 `1.0 / x`（`pipeline/highp.rs` 的 color-dodge / color-burn 等混合模式经它）；`recip_sqrt` 同理（`_mm_rsqrt_ps` / `vrsqrteq_f32`）；
- `min` / `max`：SSE 的 `minps` / `maxps` 遇 NaN 返回第二个操作数，NEON 的 `vminq_f32` / `vmaxq_f32` 返回 NaN，wasm 的 `pmin` / `pmax` 又是另一种；
- `round` / `round_int` / `floor`：SSE4.1 `roundps`、SSE2 `cvtps2dq`、NEON `vrndnq` / `vcvtnq` 与标量的实现路径不同。

补丁对每个 `cfg_if!` 链只保留最后的标量分支（`[f32; 4]` / `[i32; 4]` / `[u32; 4]` / `[u16; 16]` 等数组，逐元素 IEEE 754 运算），删除其余分支与只服务于 NEON 的 `u16x16::split`、`impl_aarch64_call!`、`uint16x8_t` 导入，以及 `u32x4_t.rs` 里因此恒为真的 `cfg(not(all(feature = "simd", target_feature = "avx2")))`。标量分支是上游自带的实现（无 SIMD 目标与关闭 `simd` 特性时使用），逻辑未改。`Cargo.toml` 的 `simd` 特性保留为空操作，只为兼容依赖方（resvg 默认打开它）。代价是光栅化变慢；换来的是 x86_64、i686、aarch64、Android 上逐位相同的像素。

涉及文件：`Cargo.toml`、`src/wide/f32x4_t.rs`、`src/wide/f32x8_t.rs`、`src/wide/i32x4_t.rs`、`src/wide/i32x8_t.rs`、`src/wide/u16x16_t.rs`、`src/wide/u32x4_t.rs`、`src/wide/u32x8_t.rs`。

## P3 抗锯齿路径填充改用 fl_aaa 的 Skia AAA 扫描器

`src/scan/path_aa.rs` 的 `fill_path` 不再走上游的 4×4 超采样扫描器（旧 Skia `SkScan_AntiPath.cpp` 的 `SuperBlitter`，`SUPERSAMPLE_SHIFT = 2`），改调仓库工作区 crate `fl_aaa`（`crates/fl_aaa`）的 `fill_path_with_sink`：设备路径按单位矩阵交给 `skcpu::Draw::drawPath` → `SkScan::AntiFillPath` → `SkScan::AAAFillPath` 的逐位移植（Chrome 158 钉的 Skia `3279352f`），覆盖率经文件内的 `SinkAdapter` 按 Skia 的调用序列转给 tiny-skia 原有的 blitter——`blitH` / `blitAntiH`（相邻同值像素并成游程）/ `blitV` / `blitRect` 原样转发，`blitMask`（A8 掩码）逐像素以高 1 的 `blit_v`（`lerp_u8` 管线，即 `SkRasterPipelineBlitter::blitMask` 的 A8 分支）写出，`blitAntiH2` / `blitAntiV2` / `blitAntiRect` 用 `SkBlitter` 的默认实现。着色器、混合模式与 `Mask` 仍由 tiny-skia 的 `RasterPipelineBlitter` 处理；`Pixmap::fill_path`、`Mask::fill_path`（resvg 的 `mask`、`clipPath`）与 `stroke_path` 的非 hairline 描边（描边轮廓经 `fill_path` 填充）都经过这里。删去不再使用的超采样代码（`SuperBlitter`、`BaseSuperBlitter`、`coverage_to_partial_alpha` 等）、`src/alpha_runs.rs` 里只服务于它的 `AlphaRuns` 字段与方法（保留 hairline 用的 `break_at`）以及 `ScreenIntRect::width_safe`。`Cargo.toml` 加依赖 `fl_aaa`（`path = "../../crates/fl_aaa"`）。

原因：Chromium 在 CPU 上对所有抗锯齿路径（SVG 的 `fill` / `stroke`、`clip-path`、遮罩，以及 `shape-outside` 引用的 SVG 图片）都用解析式抗锯齿（AAA）求覆盖率：按边与像素格的精确交面积（梯形 / 三角形面积的 8 位定点近似），而超采样把每个像素分成 4×4 子像素计数，边缘像素的覆盖率量化方式不同，常差 1 个以上 alpha 级，按 `shape-image-threshold` 求出的浮动避让边界因此可能差 1 px，SVG 图片与 SVG 背景的边缘像素也与 Chrome 不一致。引擎自己的盒、边框、裁剪与字形轮廓早已走 `fl_aaa`（原 `crates/fl_engine/src/aaa*.rs`，为供本补丁调用而拆成独立 crate；`fl_aaa` 只依赖 `tiny-skia-path` 与 `libm`，不依赖 tiny-skia，没有循环依赖），这里让 resvg / tiny-skia 的路径填充共用同一份扫描器。扫描器全部是定点与 IEEE 754 精确运算，跨平台逐字节一致。

涉及文件：`Cargo.toml`、`src/scan/path_aa.rs`、`src/alpha_runs.rs`、`src/geom.rs`。

## P4 纯色 SrcOver 的填充与描边按 Skia 走传统 N32 blitter（fl_aaa）

`src/painter.rs`：新增 `legacy_solid_color`，条件与 Skia `SkBlitter::Choose` 对 N32 目标选传统 blitter（`SkARGB32_Blitter` / `SkARGB32_Opaque_Blitter` / `SkARGB32_Black_Blitter`）的条件一致——抗锯齿、着色器为纯色、混合模式 SrcOver、没有遮罩（`force_hq_pipeline` 为真时不走）。满足时：

- `PixmapMut::fill_path` 直接调用 `fl_aaa::fill_path_rgba`（`skcpu::Draw::drawPath` → AAA → `SkARGB32_*_Blitter` 的整数混合），不再建 `RasterPipelineBlitter`；
- `PixmapMut::stroke_path` 调用 `fl_aaa::draw::draw_path`：虚线按 `SkDashPathEffect`、描边轮廓按 `SkStroke`（Chrome 158 的 Skia）、细于 1 设备像素的描边按 Skia 的 hairline 规则（覆盖率折进透明度后走 `SkScan::AntiHairPath`），再走同一套 blitter。`stroke-linejoin: miter-clip`（Skia 没有这种连接）仍走 tiny-skia 自己的描边器。

颜色按 `Color::to_color_u8`（`c·255 + 0.5` 截断，即 `SkColor4f::toSkColor` 的四舍五入）转成非预乘 RGBA8。`fl_aaa` 的公共绘制入口先检查缓冲长度、返回 `Result<(), PixmapTooSmall>`；这里的缓冲取自 `Pixmap` 本身、与宽高同源，检查恒通过，结果按 `let _` 忽略。其余情形（渐变、图案、非 SrcOver、带遮罩、关闭抗锯齿）照旧走光栅流水线，覆盖率经 P3 也来自 AAA。

原因：Chromium 在 CPU 上画纯色 SrcOver 路径时，Skia 选的是传统 N32 blitter，不是光栅流水线：前者按 `SkAlphaMulQ` / `SkBlendARGB32` 的 8 位整数运算（`SkAlpha255To256` 后右移 8 位）混合，后者（tiny-skia 的 lowp 流水线）按 `div255` 近似插值，半透明边缘像素常差 1 级；描边轮廓上 tiny-skia 的描边器、虚线与 hairline 也与 Chrome 158 的 Skia 有出入（圆头端点、虚线相位、细线覆盖率）。引擎自己的盒、边框与裁剪早已经 fl_aaa 走这套 blitter，这里让 resvg 绘制的 SVG 图片与 SVG 背景的纯色填充、描边与之一致。

涉及文件：`src/painter.rs`。

## P5 全透明像素去预乘时直接返回透明黑

`src/color.rs` 中的 `PremultipliedColorU8::demultiply` 显式处理 alpha 为零的像素，与浮点颜色路径一致。此前透明黑先经过 0 / 0，再把 NaN 转换为字节。在 Android 14 x86_64 软件模拟器上，某些内嵌 PNG 的透明像素被写成透明白，虽然最终可见位图不变，帧序列化却不一致。非零透明度保留原有计算与舍入。单测 `demultiply_transparent_u8` 检查透明黑的四通道。
