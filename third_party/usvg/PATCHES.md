# usvg 内置副本的补丁说明

- 上游：crates.io `usvg` 0.45.1（原包 SHA-256 `80be9b06fbae3b8b303400ab20778c80bbaf338f563afe567cf3c9eea17b47ef`；发布提交 linebender/resvg@`1b6c2fddbcbeffa8135df4323b02aaae84890907`，见 `.cargo_vcs_info.json`）。
- 许可证：Apache-2.0 OR MIT（`LICENSE-APACHE`、`LICENSE-MIT`），许可证文件随源码原样保留；补丁新增的文件随所在 crate 的许可证发布。
- 与原包的差异全部登记在 `third_party/patches/usvg.patch`（`git diff --no-index` 生成），`node third_party/check_vendor.mjs` 校验「原包 + 补丁 = 内置副本」、补丁里每个文件都在本文点名、编译源码里没有平台 libm 与架构相关调用；CI 的 `rust` job 运行它。改了内置源码后用 `node third_party/check_vendor.mjs --write usvg` 重新生成补丁，并在下面登记。
- 由仓库根 `Cargo.toml` 的 `[patch.crates-io]` 引入，不是工作区成员（`exclude`），不跑本仓的 fmt / clippy。

## P1 超越函数与整数次幂改走 `libm`

`src/det_math.rs`（新增）定义 crate 内部的 `DetMath` trait，给 `f32` / `f64` 提供 `det_sin`、`det_cos`、`det_tan`、`det_asin`、`det_acos`、`det_atan`、`det_atan2`、`det_sin_cos`、`det_sinh` 等双曲函数、`det_exp`、`det_exp2`、`det_exp_m1`、`det_ln`、`det_ln_1p`、`det_log`、`det_log2`、`det_log10`、`det_powf`、`det_cbrt`、`det_hypot`（实现都是纯 Rust 的 `libm` crate 0.2.16）、`det_powi`（与 compiler-rt `__powidf2` / `__powisf2` 相同的二进制幂，只用乘法与一次倒数）和 `det_mul_add`（`libm::fma` / `fmaf`）。`src/lib.rs` 声明 `mod det_math;`，`Cargo.toml` 加必选依赖 `libm = "0.2.16"`。各调用点把标准库方法 `x.sin()` 改写为 `x.det_sin()`，并在文件头 `use crate::det_math::DetMath;`；除此之外不改任何算法与常量。

原因：标准库的这些方法调用平台 C 库（glibc / MSVC CRT / Apple libm / Android bionic），末位结果可能不同；`powi` 由 LLVM 展开或调 compiler-rt，`mul_add` 在没有 FMA 指令的目标上调平台 `fma`。同一输入因此可能在不同平台产出不同的几何或像素（fushi-layout 要求 L1 转储、显示列表与 `fl-display/1` 帧跨平台逐字节相同，见仓库 `docs/conformance.md`「跨平台确定性」）。`sqrt`、`floor`、`round`、`abs`、四则运算由 IEEE 754 规定为正确舍入，保持不变。

影响面：`src/parser/marker.rs` 的 `orient="auto"` 方向角（`atan2`）、`src/parser/units.rs` 的百分比长度对角线归一（`powi`）与 `font-size` 关键字缩放（`powi`）。`src/text/` 只在 `text` 特性下编译（本仓库不开），其中 `d.atan2()` 是 kurbo `Vec2` 的无参方法，不是浮点超越函数，未改。

涉及文件：`Cargo.toml`、`src/lib.rs`、`src/det_math.rs`、`src/parser/marker.rs`、`src/parser/units.rs`。

## P2 记下圆与椭圆的几何（供绘制端按 Skia `addOval` 填充）

`src/tree/mod.rs` 的 `Path` 新增 `oval: Option<[f32; 4]>` 字段与公开方法 `oval()`：路径来自 `<circle>` / `<ellipse>` 时为用户坐标的 `(cx, cy, rx, ry)`，其余为 `None`。`src/parser/shapes.rs` 新增 `oval(node, state)` 按与 `convert_circle` / `convert_ellipse` 相同的规则求出这四个值，`src/parser/converter.rs` 的 `convert_path` 在建好 `Path` 后写入。路径数据本身（上游 `arc_to` 生成的三次曲线）不变，描边、包围盒、裁剪等其余用途照旧。

原因与依据：Blink 的 SVG 圆 / 椭圆经 `Path::AddEllipse` → Skia `SkPath::addOval`（四段权重 √2/2 的圆锥曲线），Skia 在设备坐标里按 `SkAutoConicToQuads`（容差 0.25）把圆锥曲线拆成二次曲线再做 AAA 填充；三次曲线近似的轮廓与之不同。绘制端的使用见 `third_party/resvg/PATCHES.md` P5。回归用例 `shape-outside-gradient-image.html`。

涉及文件：`src/tree/mod.rs`、`src/parser/shapes.rs`、`src/parser/converter.rs`。

## P3 保留 SVG 2 §15.6 命中几何并统一嵌套视口

- `src/parser/svgtree/names.rs` 和 `src/parser/svgtree/mod.rs` 识别可继承的 `pointer-events`。样式从展开后的实例树读取，引用的原始编号不进入影子树。
- `src/tree/hit.rs`（新增）与 `src/tree/mod.rs` 提供关键字、图形填充规则、笔画几何和容器框的只读访问。`src/parser/style.rs` 让没有颜料的笔画也能按相同的单位、虚线、接合和端帽算法参与命中，不生成额外的绘制命令。
- `src/parser/converter.rs` 在按 marker 拆开路径前保留命中信息。拆分时只保留一份编号和输入几何。`src/parser/image.rs` 保留 image 的完整视口矩形。
- `src/parser/use_node.rs` 在外层组已处理元素变换和透明度时，内层只建立嵌套 svg 的视口裁剪与 viewBox 平面。以前会对同一元素重复建立效果组。
- 规范见 [SVG 2 §15.6](https://www.w3.org/TR/SVG2/interact.html#PointerEventsProperty) 和 [§8.8](https://www.w3.org/TR/SVG2/coords.html#EstablishingANewSVGViewport)。回归测试在 `crates/fl_engine/tests/script/svg_input.rs`、`crates/fl_engine/src/inline_svg.rs` 和 `crates/fl_host/tests/pointer.rs`。
