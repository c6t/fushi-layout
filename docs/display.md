# 绘制帧 fl-display/2

`fl_engine::pipeline::render_frame` 一次返回旧版布局输出、这一帧使用的字体注册表和版本化的 `Frame`。调用方传入解析后的 DOM、基准目录、原有 `RenderOptions` 和书写方向、主题、缩放参数 `Axes`。无须绘制资源时可以用 `pipeline::render` 或旧版 `render_html` / `render_file`。帧与对照用的 `fl-tree/2` 相互独立，`fl-tree` 升版本不影响帧格式，反之亦然。

```sh
cargo run -p fl_engine -- conformance/corpus/smoke/japanese/neutral.html --viewport 390x844 --dpr 3 --font-size 20 --line-height 1.5 --theme dark --writing-mode vertical-rl --out target/page.json --frame-out target/frame.json --png-out target/page.png
```

## 资源与坐标

- `schema` 必须为 `fl-display/2`（绘制端同时接受 `fl-display/1` 的旧帧：第 2 版对第 1 版只做加法）。视口 `viewport` 是 CSS 像素宽高。用 `dpr` 把视口、字形原点和尺寸映射为设备像素，画面裁剪到视口。所有颜色为直通 RGBA8。CSS Color 4 / 5 的颜色（`oklch()`、`lab()`、`color()`、`color-mix()`、相对颜色、`contrast-color()` 等）在引擎内按 Blink 与 skcms 的单精度运算转到 sRGB，不做色域映射，再按 Skia `Sk4f_toL32` 截到 [0, 255]，绘制端不需要再做颜色空间转换。颜色路径里 Blink 调 C 库的 `powf` / `cosf` / `sinf` / `atan2f` 按参考端 glibc 2.43 的实现逐位移植（`crates/fl_blur/src/glibc_mathf.rs`）。
- 纯色的预乘见下节「半透明颜色的预乘」：`box`、`stroke`、`glyph_run` 与 `glyph_stroke` 可带可选的 `source`。
- `fonts` 的数组下标是帧内编号。`sha256` 对加载到整形器的字体字节计算，WOFF 容器已解码。`face_index` 是文件内的字体索引，`family` 用于在本次注册表内查找。外部绘制端应以摘要与索引校验实际字体。帧只携带字体标识，跨进程时宿主仍需提供相同的文件。
- 字体条目可带 `variations`（`[{tag, value}]`，可变字体实例的设计坐标，已按轴去重）与 `synthetic_bold`。两者都是 fl-display/2 新增的可选字段，省略时分别为空和 `false`。`variations` 非空时按其中的坐标实例化字体并忽略 `glyph_run.font_weight`，为空时按字重设置 `wght`（fl-display/1 行为）。`synthetic_bold` 为真时与 Skia `SkFont::setEmbolden` 一致：在只施加字号的字形空间里对轮廓描边并填充，描边宽度为字号乘以按字号在 9px 与 36px 之间线性插值的 1/24 至 1/32，前进量不变。字号指 CSS px，不乘 DPR。
- `images` 是内嵌图像资源表。相同内容复用同一编号。绘制端仅解码支持的内嵌格式，不能因资源引用而主动访问外网或文件系统。
- 帧与引擎的字素矩形来自同一次布局。最终位置已包含匿名块平移、边距折叠、元素定位和变换。无需再根据 DOM 重新排版。

## 半透明颜色的预乘（`source`）

Chrome 把 CSS 颜色以单精度直通色（`SkColor4f`，扩展 sRGB）交给 Skia，CPU 栅格化按 `SkBlitter::Choose` 走两条路（Skia `70d936b6`，见 `crates/fl_engine/src/paint_color.rs`）：

| 条件 | 绘制器 | 源色 | src-over 与覆盖率 |
|---|---|---|---|
| 四个分量都在 [0, 1]（`fitsInBytes`），src-over、不抖动 | 旧式 `SkARGB32_Blitter` | 先 `Sk4f_toL32` 量化直通色，再 `SkPreMultiplyColor` 预乘 | 旧式整数混合 |
| 某分量越出 [0, 1] | `SkRasterPipelineBlitter` | 先单精度预乘 `c*a`，常量折叠只 `clamp_01`；三个分量都在 [0, a] 时进低精度（`(p*255+0.5)` 截断），否则进高精度保持浮点 | 低精度：`s + div255_accurate(d*(255-sa))`，覆盖率 `div255(d*(255-c) + v*c)`，`div255 = (v+255)>>8`；高精度：`fma(d, 1-sa, s)`、`fma(v-d, c, d)`，目标按 `u8*(1/255.0f)` 读入，写回 `cvtps` 就近舍入到偶数；不透明时 src-over 降为 src |

色域内的颜色只用 `color`，与 /1 相同。越界的颜色（`lab()` / `oklch()` / `color(display-p3 …)` / `color-mix()` 常见）在 `box`、`stroke`、`glyph_run` 与 `glyph_stroke` 上额外带 `source: [r, g, b, a]`：交给 Skia 的直通浮点色，引擎已预先做掉 `clamp_01`（负分量取 0；`c*a > 1` 的分量取一个使 `s*a` 舍入为 1 的值；不透明时截到 1），所以 Skia 自己的 `premul()` 恰好得到 Chrome 折叠后的预乘值。`color` 仍是 `Sk4f_toL32` 的直通值，不认识 `source` 的读取方按 /1 绘制，只差预乘的舍入。

- Windows 原生端把 `source` 交给 `SkPaint::setColor4f`，并压入不透明白色的着色器裁剪强制走光栅流水线（本端画布没有色彩空间，否则 Skia 会因 `cs == nullptr` 跳过越界检查而用旧式绘制器）；白色裁剪的覆盖率在低精度 `div255(x*255)` 与高精度 `x*1.0` 下都原样返回。
- tiny-skia 端只接受 [0, 1] 的颜色、低精度混合用近似 `div255`，因此先用不透明白色把同一图元画到透明画布取覆盖率，再按上表逐像素混合（`paint_color::Source::blend`）。
- 带 `source` 的图元：背景色（`background-color`）、文字填色、`-webkit-text-stroke`、实线与双线的文字装饰线（横排与竖排），以及边框——各可见边同色时（Blink `BoxBorderPainter` 的快速路径以带透明度的浮点色直接 `FillDRRect`）整条边框展开出的盒与描边都带；各边不同色时 Blink 走 `PaintOpacityGroup`（半透明的边在透明图层里用不透明颜色画，图层再乘透明度），只有不透明的边带。立体线型（inset / outset / groove / ridge）的明暗在 8 位分量上计算，不带。
- 仍只有 `color`：点线 / 虚线 / 波浪线的装饰线（矢量图样或栅格图块）、`box-shadow` 与 `text-shadow`（引擎栅格化的投影图块与投影图层合成），以及列表标记以外的生成图像。

/2 只在 /1 上做了加法：去掉 `source` 字段、把 `schema` 改回 `fl-display/1` 即得到等价的 /1 帧。

## 顺序与嵌套

按 `commands` 顺序绘制。下标越界、非法资源、协议版本不符、图层栈不平衡都属于错误。

| 操作 | 语义 |
|---|---|
| `push` | 新透明图层，可带裁剪矩形、圆角与整体透明度。嵌套图层按后进先出合并。裁剪可带可选的 `transform=[a,b,c,d,e,f]`（与 CSS `matrix()` 同序，CSS px）：此时裁剪圆角矩形位于局部坐标，经 `(a*x+c*y+e,b*x+d*y+f)` 映射到当前坐标系（旋转、斜切祖先下的子框架内容盒）。缺省即当前坐标系，不带该字段的帧与旧版逐字节相同。可选布尔字段 `fold` 与 `transformed`（缺省 `false`、为 `false` 时不写出），见「绘制判断字段」。 |
| `pop` | 结束最近一次 `push` / `push_shadow` / `push_path` / `push_outside` / `push_effect` 打开的图层，按该图层的方式合成，再覆盖到父层。`push` 层应用裁剪与透明度。结束 `push_transform` 分组时恢复进入分组前的坐标系。 |
| `push_transform` | 变换分组，`matrix` 为 3×3 射影矩阵（行主序，作用于 CSS px 列向量 `(x, y, 1)`，结果点为 `(X/W, Y/W)`）。分组内全部命令（含 `push` / `push_outside` / `push_effect` 的裁剪矩形、`push_path` 的路径、`stroke` 的轮廓）使用分组的局部坐标；嵌套分组的矩阵依次相乘。末行为 `(0, 0, 1)` 时是 2D 仿射，与裁剪的仿射 `[a, b, c, d, e, f]` 对应 `[a, c, e, b, d, f, 0, 0, 1]`；3D 变换已按 Blink 的展平规则投影到 z = 0 平面，带透视时末行非零。分组本身不建立透明图层，用 `pop` 结束。可选布尔字段 `layer`（缺省 `false`、为 `false` 时不写出）表示 Blink 为该元素建立了独立合成层，见「变换」。 |
| `push_shadow` | 新透明图层，带 `shadows` 投影列表。每个投影有 `offset=[dx,dy]`、`blur` 与直通 RGBA8 `color`，偏移与模糊半径为 CSS px。出栈时按 Blink 文字投影滤镜合成，详见下文。 |
| `push_path` | 新透明图层，带 `fill_rule`（`nonzero` / `evenodd`）与 `path` 路径。出栈时用路径蒙版裁剪图层，再覆盖到父层。可选 `antialias`，缺省为 `true`（抗锯齿蒙版）；为 `false` 时蒙版按像素中心取舍。 |
| `push_outside` | 新透明图层，带 `clip`（`rect` 与 `radii`，同 `push`）。出栈时只保留圆角矩形之外的部分（抗锯齿），即 Skia 的 `ClipOp::kDifference`。圆角矩形为空时不裁剪。 |
| `push_effect` | 新透明图层，带 `opacity`、混合模式 `blend`、滤镜链 `filter`、背景滤镜链 `backdrop` 与可选的圆角矩形 `clip`（同 `push` 的裁剪，可带 `transform`）。入栈时若 `backdrop` 非空，读取父层当前像素，对 `clip` 的整数外包区域运行背景滤镜，再按 `clip` 裁剪画入本层底部。出栈时对整层运行 `filter`，乘 `opacity`，按 `blend` 合成到父层。详见「效果图层」。 |
| `stroke` | 沿圆角矩形 `rect` / `radii` 的轮廓描边，线宽 `width`，颜色 `color`。可选 `dash=[实段, 空段]` 与 `round_cap`，详见下文。 |
| `box` | 绘制背景、装饰线或四边边框。`widths` 为空时填充，非空时依次表示上、右、下、左。半径按左上、右上、右下、左下排列，每角为水平、垂直半径。背景可带可选字段 `bleed`，盒可带可选布尔字段 `transformed`（缺省时不写出），见「绘制判断字段」。 |
| `glyph_run` | 使用给定 `font`、`font_size`、`font_weight` 和字形编号。每个字形原点是绝对坐标。将字体轮廓换算为 y 向下的 CSS 坐标，再按 `linear=[a,b,c,d]` 计算相对原点的 `(a*x+c*y,b*x+d*y)`。前进量仅供检查，不能二次累加。 |
| `image` | 将 `resource` 对应图像绘制在内容矩形，按内嵌格式解析固有比例。 |
| `glyph_stroke` | `-webkit-text-stroke`。字段与 `glyph_run` 相同，另有 `width`（CSS px 笔宽）。沿字形轮廓描边，轮廓两侧各占一半笔宽；尖角连接、斜接上限 4、平头端点；笔画与轮廓一起按 `linear` 变换。紧跟在同一组字形的 `glyph_run` 之后，先填充后描边。 |
| `image_rect` | 第 2 版。把图像的 `source` 部分（图像自然坐标；缺省为整幅）画到 `rect`，按 `interpolation` 采样。不做抗锯齿，填充范围按 Skia `SkRect::round` 取整，对应 Skia 的 `drawImageRect` 快速源矩形约束。`url()` / `image-set()` 背景层与渐变层共用同一套层几何（`BackgroundImageGeometry`）：整幅一块（no-repeat 且图块盖住绘制区）时输出 `image_rect`，否则输出 `image_pattern`。 |
| `image_pattern` | 第 2 版。以 `tile` 为一块（其位置决定平铺相位）向两个方向重复，块之间留 `gap`（缺省为 0），结果裁剪到 `area`。给出 `source` 时先截出该部分的整数像素子图，再整块平铺，块边缘只在子图内回绕。 |

## 绘制判断字段

Blink 在录制显示项时就做出的几项绘制选择由 frame 端按 Blink 规则求出、写进命令，两个绘制端只读字段，不从命令序列反推。字段都是加法字段：取缺省值时不写出，不含这些情形的帧与之前逐字节相同。

- `box.bleed`（只出现在 `widths` 为空的背景盒上）：`BoxDecorationData::ComputeBleedAvoidance` 的结果。frame 端用到的依据是绘制端看不到的样式：各边 `border-style`（`hidden`、点线、虚线不遮住背景边缘；设备宽度不足 3 的双线、不超过 1 的 groove / ridge 按实线）、宽度为 0 的边的颜色、是否文档根元素、边框是否由盒自己画（合并边框不算）。取值：
  - `{"shrink_background":{"widths":[上,右,下,左],"fraction":f}}`：四边都遮住背景边缘时，背景圆角矩形按边框各边 `UsedWidth`（`widths` 为同一盒边框命令的 CSS 宽度，绘制端按 `ClampLineWidth` 换算）乘 `fraction` 内缩后再画；`fraction` 为 f32 的 1/2，有（按有效线型）双线边时为 1/6（`BackgroundContouredRectAdjustedForBleedAvoidance`）。内缩后的圆角矩形不可渲染时按 `RoundedInnerRectClipper` 逐角裁剪后填充直角矩形。
  - `{"clip_layer":{"commands":n}}`：有边不遮住背景边缘时，按背景外框（圆角、抗锯齿）裁剪并开透明图层，背景改画直角矩形，紧随其后的 `n` 条命令（背景图、内阴影与边框）画在图层里，之后按同一裁剪以透明度 1 回写。同色实线边框的快速路径改画内框的反向填充，复杂路径不再裁外框。绘制端目前只在这 `n` 条命令全是同一外框的边框（`box` 或分色条带 `push` / `box` / `pop`）时建这个图层；含背景图、内阴影时按不做渗色规避绘制（已知差异）。Windows Skia 端只对四边齐全的同色边框改画反向填充，缺边与分色边框照常绘制。
- `push.fold`：cc `PlaybackFoldingIterator` 的单次绘制折叠。无裁剪的 `push` 后恰好一条在 Blink 里录成单个绘制 op 的 `box`（背景色、边框快速路径的 `StrokeRect` / `FillDRRect` / 单条路径 / 只有一条可见边的 `FillRect`），随即 `pop`。绘制端不建图层，把 `opacity` 并进这条盒的颜色（`setAlphaf(getAlphaf()·opacity)`，再按 `SkColor4f::toSkColor` 取整）；透明度低于 0.0004 时整组不画。frame 端在最终命令表（子帧嵌入、栅格资源插入之后）上标注。
- `box.transformed` / `push.transformed`：盒或裁剪矩形经过了 frame 端的变换映射（局部缩放平移直接改写坐标，或子帧的非平移仿射），不在 Blink 的局部像素网格上。通用 CPU 端据此不做 `ToPixelSnappedRect` 吸附；未标注的盒仍只在四边落在 CSS 整数网格上时吸附。吸附、半径约束与边宽取整（`ClampLineWidth`）都在 zoom 1 的 CSS px 里进行，`dpr` 只作为光栅化时的 CTM 缩放：参考端的设备像素比来自设备模拟，Chrome 158 实测 DPR 1.5 下 1px 边框占 1.5 设备像素、1.5px 边框取整为 1 CSS px。Windows Skia 端不做吸附，不读这个字段。

## 投影图层与路径裁剪

`push_shadow` 用于 `text-shadow`。引擎为每个带投影的字形段和装饰线各开一个图层，与 Blink 逐个文字片段开滤镜层的做法相同。出栈时按 Skia 投影滤镜图合成：

1. 取图层的 A 通道，以 σ = `blur` / 2 × `dpr` 做高斯模糊。σ 的换算即 Blink `BlurRadiusToStdDev`。模糊核按 SkBlurEngine 的 CPU 实现（`crates/fl_blur` 的 `image` 模块）：窗口按 f32 计算 `floor(σ·3·√(2π)/4 + 0.5)`，小于 255 时用三次盒式合成的 ThreeBoxApproxPass，否则用两次盒式的 TentPass；Chromium 定义了 `SK_AVOID_SLOW_RASTER_PIPELINE_BLURS`，σ < 2 也不走浮点高斯核。先横向后纵向，中间结果量化为 8 位，窗口为 1 时不模糊。`box-shadow` 不走这里，而是 `fl_blur::mask` 的 SkMaskBlurFilter / SkBlurMask::BlurRect（阈值与取整都不同）。
2. 用投影色做 SrcIn 着色，即预乘颜色乘以覆盖率。
3. 平移 `offset` × `dpr` 设备像素。整数部分直接移位，小数部分按双线性重采样。
4. 从列表末尾开始依次 source-over 合成各投影，所以第一个投影在最上层。最后覆盖图层本身。

两个绘制端共用 `fl_engine::frame::drop_shadow` 的整数实现，不经平台 SIMD 或平台超越函数，逐字节一致。Windows 端的投影图层是没有 LCD 像素排列的透明表面，层内文字使用灰阶抗锯齿。

`push_path` 用于 `clip-path` 的 `polygon()` 和 `path()`。路径坐标是视口中的绝对 CSS px，动词有 `move`、`line`、`quad`、`cubic` 和 `close`。SVG 圆弧和相对命令已经由引擎展开。`inset()`、`circle()`、`ellipse()` 和只写参照盒的写法都用普通 `push` 的圆角矩形裁剪表示。椭圆就是四角半径等于两个半轴的圆角矩形。

## 边框的裁剪与描边

点线、虚线、双线、groove、ridge 边框按 Blink `BoxBorderPainter` 在设备像素整数网格上展开。直边的段、条带和两半落成 `box` 填充。下面三种情况用到 fl-display/2 的命令：

- **斜接**：相邻边颜色不同，或线型要求斜接（点线 / 虚线与实线混排、双线、groove / ridge 相邻）时，每条边先压入一到两个四边形 `push_path`（`ClipBorderSidePolygon`）。颜色在角上变化的软斜接用抗锯齿蒙版。同色但线型要求斜接的硬斜接用 `"antialias": false`，与 Blink `ClipQuad` 的非抗锯齿裁剪一致。两端软硬不同时压两层，每层沿斜接方向外延 0.1 设备像素。直边实线段的梯形（`DrawSolidBoxSide` 的 `FillPolygon`）同样写成一个 `push_path` 层里的矩形填充。
- **圆角环**：圆角边框整体先压入外轮廓 `push`，再压入内轮廓 `push_outside`。双线圆角边的内条裁到按 `round(2w/3)` 内缩的圆角矩形之内（`push`），外条裁到按 `round(w/3)` 内缩的圆角矩形之外（`push_outside`）。groove / ridge 的内半裁到按半边宽内缩的圆角矩形之内。
- **圆角点线、虚线**：沿中线圆角矩形一条 `stroke`（`DrawDashedDottedBoxSideFromPath`），再由边多边形与圆角环裁出每条边。

`stroke` 的路径与 Skia `SkPath::addRRect(rrect, kCW, 0)` 相同：从左上角圆弧之后的上沿起点出发，顺时针一周后闭合，每个角是权重 √2/2 的圆锥。`dash` 从路径起点按相位 0 展开。`round_cap` 为 true 时用圆头端点，零长度实段画成直径等于线宽的圆点；否则用平头。缺少 `dash` 时画整条线。实段与空段已由引擎按 Blink `DashEffectFromStrokeStyle` 和 Skia `SkPathMeasure` 测得的路径长度选好，绘制端不再调整。

groove / ridge / inset / outset 的明暗由引擎按 Blink `CalculateBorderStyleColor` 算好写入颜色。帧里没有线型字段。
## 效果图层

`push_effect` 用于 CSS `filter`、`backdrop-filter`、`mix-blend-mode` 与 `isolation`。Blink 把这些属性放在同一个效果节点里，顺序是滤镜、`clip-path`、透明度、混合模式。引擎因此最多开两层：外层带 `opacity`、`blend`、`backdrop` 与边框盒 `clip`，位于 `push_path` 之外；内层只带 `filter`，位于 `push_path` 之内。

`filter` 和 `backdrop` 都是滤镜函数数组，每项用 `fn` 区分：

| `fn` | 字段 | 语义 |
|---|---|---|
| `matrix` | `values`：20 个数 | 行主序 4×5 颜色矩阵，作用于 sRGB 非预乘分量，第五列单位为 0..1。按 SkColorFilters::Matrix 去预乘、乘矩阵、钳到 [0, 1]、预乘，再乘 255 取最近整数（平局取偶）。CSS 的 `brightness()`、`contrast()`、`grayscale()`、`hue-rotate()`、`invert()`、`opacity()`、`saturate()`、`sepia()` 都转成矩阵。 |
| `blur` | `std_dev=[sx,sy]` | 两轴标准差，CSS px，乘 `dpr` 后用与 `push_shadow` 相同的 SkBlurEngine 整数滑窗模糊四个预乘通道。`filter` 中区域外按透明处理，`backdrop` 中按镜像延拓边缘。 |
| `drop_shadow` | `shadow`：同 `push_shadow` 的单个投影 | `drop-shadow()`。σ = `blur` / 2，按投影图层的步骤合成到原图之下。 |
| `svg` | `resource`、`origin=[x,y]` | `url(#id)` 引用的 SVG `<filter>`。`resource` 指向 `images` 里只含该滤镜的 SVG 文档，滤镜作用在原点处、大小等于边框盒的矩形上。绘制端用变换 `scale(dpr)` 加平移 `origin × dpr` 对整幅图层运行 resvg 的滤镜图。 |

`blend` 取 Compositing 1 的关键字，如 `normal`、`multiply`、`color-dodge`、`plus-lighter`。tiny-skia 端用同名 `BlendMode` 合成，它移植自 Skia 光栅流水线。Windows 端直接用 SkBlendMode。滤镜运算在两端共用 `fl_engine::frame::effect`。Windows 端读回图层像素后计算，再画回画布。

`url()` 指向不存在的对象或非 `<filter>` 元素时，整条滤镜链为空，但元素仍建立层叠上下文。

`push_transform` 分组与子框架内的效果图层同其他图层命令：`clip` 位于局部坐标并随矩阵变换，背景滤镜的作用区域取变换后裁剪的设备外包矩形；滤镜长度换到画布坐标——`blur()` 在轴对齐矩阵下按两轴缩放，旋转、斜切下按线性部分行列式绝对值的平方根缩放，`drop-shadow()` 同 `push_shadow`，`svg` 只映射 `origin`。层内像素在设备空间运算与合成。

### 从 fl-display/1 迁移

- `schema` 从 `fl-display/1` 改为 `fl-display/2`，旧版绘制端看到新版本号就应报错，不能忽略未知命令。
- 新增 `push_shadow`、`push_path`、`push_outside` 和 `push_effect` 四种入栈命令。它们和 `push` 共用同一个图层栈，都由 `pop` 结束。绘制端需要记录每层的种类，才能在出栈时选择合成方式。
- `push_path` 有可选字段 `antialias`。缺省为 `true`，序列化时省略。边框的硬斜接会写 `false`，绘制端必须据此关闭蒙版抗锯齿。
- 新增绘制命令 `stroke`。绘制端要按上文的起点、方向和相位构造路径，再套虚线效果描边。通用 CPU 端用移植的 Skia `SkStroke` / `SkDashPathEffect`（`styled_stroke::stroke_rrect`），Windows Skia 端用 `SkDashPathEffect`。
- `box` 新增可选字段 `bleed`、`transformed`，`push` 新增可选字段 `fold`、`transformed`（见「绘制判断字段」）。取缺省值时不写出，旧帧按缺省值读入。fl-display/1 帧没有 `transformed`，一律按 `false` 读入：引擎当时已把轴对齐缩放改写进盒与裁剪坐标而不作标注，通用 CPU 端会把这些盒和裁剪当作未变换的几何，四边落在 CSS 整数网格时照常吸附、按 `ClampLineWidth` 收缩边宽，与 /1 时代的绘制结果可能相差一次吸附。绘制端不按协议版本另设分支；需要与参考端一致时重新导出 /2 帧。
- 新增绘制命令 `glyph_stroke`（`-webkit-text-stroke`），紧跟同一组字形的 `glyph_run`。笔宽在字形线性变换之前给出，与轮廓一起按 `linear` 及所在变换分组的矩阵变换。tiny-skia 端用 `Stroke`，Windows Skia 端用描边画笔绘制字形。
- 新增变换分组 `push_transform`，同样由 `pop` 结束，但不建立透明图层，只改变分组内命令的坐标系，详见「变换」。
- 原有命令的字段与语义没有变化。不含投影、路径裁剪、效果属性、变换、文字描边和非实线边框的页面，除版本号外与 fl-display/1 帧逐字节相同。实线边框的命令不变。含点线、虚线、双线、groove、ridge 边框的页面会改用上述命令。
- 新增绘制命令 `image_rect`（按源矩形与插值质量绘制）与 `image_pattern`（平铺），见上表与「图像格式与采样」。
- 旧版 `--display-list-out` 不输出投影、路径裁剪、圆角外裁剪、效果图层、描边、字形描边和变换分组。

## 图像格式与采样

- 内嵌位图按文件签名识别：PNG、GIF（第一帧）、基线 / 扩展顺序 / 渐进式 JPEG 与 WebP（有损 VP8、无损 VP8L、alpha、动画取第一帧），与 MIME 无关；SVG 按 `image/svg+xml` 识别。JPEG 的整数 IDCT、2:1 三角形上采样、YCbCr 定点转换与渐进式的块平滑（`do_block_smoothing`）逐位对应 libjpeg-turbo 默认路径；WebP 对应 Chromium 所用 libwebp 的默认解码（fancy upsampling）。图像的自然坐标：位图为像素，SVG 为根元素的 `width` / `height`（缺失时依次取 `viewBox` 与 300×150）。
- `interpolation` 取 `default`（缺省，对应 `image-rendering: auto`）、`low`（`-webkit-optimize-contrast`）或 `none`（`pixelated` 与 `crisp-edges`）。两个绘制端用同一规则换算实际采样（`images::sampling::plan`），对应 Chromium 软件光栅的 cc `SoftwareImageDecodeCache`：`none` 用原图最近邻；自然尺寸绘制（整数平移）退化为最近邻；其余（含放大与 `low`）一律双线性——缩小时先按 `MipMapUtil::GetLevelForSize` 选层（目标尺寸四舍五入、层尺寸向上取整），把整数源子图以 kMedium（双线性 + 最近 Skia mip 层）`scalePixels` 到该层尺寸，再双线性绘制。
- 预缩放两端共用一份实现（`images::sampling::scale_pixels`）：按 Chromium 的 Skia 配置（定义 `SK_ENABLE_LEGACY_SHADERCONTEXT`）逐位移植 `scalePixels`——最近 mip 层（`SkMipmapHQDownSampler`）加 `SkBitmapProcState` 定点双线性，与位图字形缩放共用 `images::skia_bitmap`。Windows Skia 端把预缩放图交给 Skia 采样，采样选项与 Chromium 软件光栅相同。可移植端无平铺的双线性绘制同样逐位移植 `SkBitmapDevice::drawImageRect`（精灵 / drawBitmap / 子图着色器三条路径与旧式 source-over）；平铺与最近邻按像素中心映射取样，是确定性近似。skia-safe 预编译包未定义上述宏、位图着色走光栅管线 lowp，单测（windows-skia）以同一份代码的光栅管线档位与它逐位对比。SVG 先按目标倍率栅格化，再以接近 1:1 的比例采样。

## 字形与生成资源

字形原点已包含字距、字重选择、合成倾斜所依赖的基线以及字形偏移。合成斜体与纵中横的横向压缩进入每个字形的线性变换，合成斜体的切变固定为 Skia 的 1/4，与请求的倾斜角无关。显式禁用样式合成时保留原有字体轮廓。

字体样式匹配按 CSS Fonts 4 §5.2 与 Blink `FontSelectionAlgorithm` 进行：同一族的 `@font-face` 按 `font-stretch`、`font-style`、`font-weight` 描述符范围分组，依次比较宽度、倾斜、字重选出一组，组内仍按 `unicode-range` 逆序分片。整组的字重上限低于 600 而请求达到 600 时请求合成粗体，倾斜上限低于 14 度而请求达到 14 度时请求合成斜体，再由 `font-synthesis` 控制。可变字体按请求和描述符映射 `wght`、`wdth`、`slnt` 与 `ital`（只有 `italic` 关键字取 1），描述符为 `auto` 或省略时改用字体自身的轴范围，此时轴能覆盖请求就不再合成。随后依次追加 `font-variation-settings`，未显式给出 `opsz` 时由 `font-optical-sizing: auto` 取 CSS 字号。文件本身已是粗体或斜体时不再合成。实现见 `crates/fl_engine/src/font_match.rs`。行尾断字使用测量时选中的字体和字符，只有实际断行时才生成可见字形。

阴影和渐变复用图片资源表。Windows 原生端可直接处理受限的圆角线性渐变和装饰线图案，避免透明边缘经过两次预乘和舍入。渐变背景（linear / radial / conic 及 repeating，含颜色提示、双位置色标与 `in <色彩空间>` 插值）按层栅格化，不新增命令：每个背景层按 background-size / position / repeat / origin / clip 求出图块与绘制区后生成一张图片资源。取色按 Skia 渐变着色器的流程（单精度 `t * F + B`、插值空间换算、8×8 有序抖动、就近偶数舍入），通用端在引擎内逐像素实现，Windows 原生端把同一组色标、几何与插值方式交给 Skia 着色器；两端产物都以图片资源进入帧。其他渐变与模糊阴影在需要帧时才栅格化。先在设备坐标中计算位置与覆盖，再沿整数设备像素切片，以免接缝重置颜色停止点、抖动相位或阴影模糊。单资源和整帧预算仍单独检查。装饰线的位置、粗细取整、双线间距、波浪参数和虚线间隔按 Chromium 158 的 `TextDecorationInfo`、`DecorationGeometry` 计算：实线是 `box`，虚线、圆点和波浪线是内嵌 SVG 图片。装饰以字形轮廓和装饰带的交点判断避让。竖排文字的装饰线沿 y 方向延伸，同样输出为 `box` 或 SVG 图片，不需要新的操作。Windows 原生端在一帧内复用波浪线蒙版，通用绘制端保留独立的静态图元。

横排文字在行内保留整形精度，按实际行框与基线分量完成定位。双向文字以视觉段确定起点和绘制顺序，注释和脱流元素不会打断连续文字的笔尖。层叠顺序按 CSS 2.2 附录 E 生成命令：上下文根的背景与边框 → 负层级 → 全部流内块级后代的背景（树序，跨层级）→ 非定位浮动（逐个原子绘制）→ 行内内容与行内块 → 0 层与 `z-index: auto` 定位盒 → 正层级，同一层级保持树序。建立层叠上下文的条件对照 Blink `ComputedStyle`：根元素、`fixed` / `sticky`、定位盒或弹性 / 网格项目的非 `auto` 层级、`opacity < 1`、`filter`、`backdrop-filter`、`clip-path`、遮罩、`mix-blend-mode`、`isolation: isolate`、`will-change` 中会建立上下文的属性、`transform` 与独立变换属性、`perspective`、`transform-style: preserve-3d`、`offset-path`、`contain: layout | paint | strict | content`、`content-visibility: auto | hidden`、尺寸容器、`view-transition-name`。后三组变换与包含条件对非原子行内盒无效。溢出裁剪本身不是层叠上下文：层级子项在所属上下文中排序，绘制时按包含块链重放祖先的溢出裁剪，包含块在裁剪盒之外的绝对、固定定位后代不受其裁剪。这些规则只改变命令顺序与 `push` 的嵌套，协议本身不变。

## 变换

CSS Transforms 1/2 的全部变换函数（含 `skew`、`matrix`、`matrix3d`、3D 旋转与 `perspective()`）、独立属性 `translate` / `rotate` / `scale`、`transform-origin`（含 z）、`transform-box`、`perspective`、`perspective-origin`、`transform-style` 与 `backface-visibility` 都由引擎求出 4×4 矩阵。只含 2D 平移与缩放的变换直接改写命令坐标；其余变换把元素的整棵子树放进 `push_transform` 分组，子树在变换前的局部坐标中绘制，溢出裁剪随分组一起变换，祖先裁剪作用在变换后的内容上。

累积矩阵遵循 Blink 的展平规则：父元素的 `transform-style` 用值不是 `preserve-3d`（含被 `overflow`、`opacity`、滤镜强制为 `flat` 的情形）时，继承的矩阵在进入子元素前展平到 z = 0 平面；容器的 `perspective` 围绕 `perspective-origin` 作用于子元素。`backface-visibility: hidden` 按 3D 上下文中的累积矩阵判断背面，背面朝向观察者或矩阵不可逆时整组不绘制。同一 3D 上下文中的平面按树序绘制，不做 cc 的深度排序与平面切分。

L1（getBoundingClientRect）记录变换后四边形的包围盒；跨过投影中心的平面先在齐次空间裁到 w > 0 一侧再求包围盒。命中测试使用 `LayoutOutput::hit_map`，按绘制顺序取最上层、并按变换后的实际形状与各级祖先裁剪判断，而不是 L1 的轴对齐包围盒。

绘制方式按 Blink / cc 的分层决定，两个绘制端一致：

- 没有合成层的仿射分组（2D 旋转、斜切、`matrix()`、独立属性，以及外面套 `opacity`、裁剪的情形）与 Blink 一样把矩阵并入所属图层的画布，路径、边框、字形轮廓与图片按变换后的几何直接光栅化，不经重采样。通用 CPU 端在只含正缩放与平移时改写命令坐标，沿用无变换时的精确面积路径；含旋转、斜切、翻转时把矩阵交给 AAA 光栅器（矩形不再保持矩形时 `drawRect` 改走路径，与 Skia 相同），图片交给 tiny-skia 的图案填充。分组内的 `push` / `push_shadow` / `push_path` / `push_outside` 仍是设备空间图层：裁剪圆角矩形、路径蒙版与外裁剪轮廓随矩阵变换，`stroke` 在局部坐标描边后整体变换；投影偏移经矩阵线性部分映射，模糊半径按线性部分行列式绝对值的平方根缩放（非等比缩放与斜切下按面积等效的各向同性半径近似）。Windows Skia 端的 Fontations 字形蒙版按设备整数平移贴图，分组矩阵非单位时改由 Skia 在画布矩阵下绘制字形。
- 字形在旋转、斜切矩阵下按 Skia 的规则栅格化：不做 hinting（`SkScalerContext_FreeType` 对非轴对齐矩阵关闭 hinting），设备原点在两个轴上都量化到四分之一像素相位（`computeAxisAlignmentForHText` 为 `kNone`）；字形在设备上任一方向超过 256 px 时 Skia 改画路径，不量化相位。
- 图片在变换下用双线性采样、开启边缘抗锯齿：原尺寸绘制时 Blink 的 `ComputeInterpolationQuality` 给出 `kInterpolationNone`，随后提升为 `kInterpolationLow`。缩放的图片先按设备缩放栅格化到目标尺寸再映射。
- `layer` 为真（Blink 的直接合成原因：`k3DTransform`、`k3DTranslate`、`k3DRotate`、`k3DScale`、`kTransform3DSceneLeaf`、`kPerspectiveWith3DDescendants`、`kPreserve3DWith3DDescendants`）或矩阵带透视时，内容先在局部坐标按 cc 的理想栅格比例（屏幕矩阵 2D 部分两列长度的较大者，带透视时取 DPR）栅格化到透明层，再按屏幕矩阵逆映射：纹理双线性采样并夹取到边缘，层四边形的边缘按像素中心到各边的距离做解析抗锯齿。Windows Skia 端的层内容由 Skia 栅格化（像素排列未知，文字退回灰阶），采样与合成共用同一实现。
- 2D 变换、`opacity` 都不是直接合成原因。`will-change` 与动画、`translateZ(0)` 这类「平凡 3D」函数（计算值与 2D 写法无法区分）尚未建模。

滚动合成层可独立使用灰阶抗锯齿。

## 与对照格式解耦（Issue #58）

布局只产出引擎自己的片段树 `fl_engine::fragments::FragmentTree`：元素 border box、被分段元素的逐段矩形与字素簇矩形，全部用 DOM 节点编号索引、用引擎自己的 `fragments::Rect`。由它分两条路导出：

- 对照导出 `export.rs`：路径、文本下标、转储元数据都只在这里算，是 fl_engine 里唯一依赖 `fl_tree` 的模块；
- 绘制导出 `frame.rs`（本格式）与旧版 `display_list.rs`：都不引用 `fl_tree` 的类型。旧版显示列表的矩形改用 `fragments::Rect` 后 JSON 字段不变，`--display-list-out` 输出逐字节相同。

容器查询与脚本读取也直接使用原生结果。连续排版和分页先交付 `NativeLayout`，只在最终需要转储时由 `export.rs` 转换。脚本按源 DOM 编号取样式、布局盒和变换后的片段，沿树自下而上合并溢出，跳过矩阵注入标记。每个子树只处理一次。

[CSS Conditional Rules 5 的尺寸查询](https://www.w3.org/TR/css-conditional-5/#width)取容器的内容盒。[视觉变换](https://www.w3.org/TR/css-transforms-1/#transform-rendering)改变客户区包围盒，不改变查询尺寸。流内盒在分栏和分页前扣除边框、按包含块解析的内边距与滚动槽，脱流盒在定位后补测。级联依次稳定祖先依赖，按实际 DOM 高度校验收敛，遇到不收敛的布局报告错误。可见性观察只在解锁新节点时重排，解锁集合单调增长。

[容器相对长度](https://www.w3.org/TR/css-contain-3/#container-lengths)在元素自身书写方向确定后求值。每个物理轴独立查找最近能提供该尺寸的祖先，缺少合格容器时才取小视口的对应尺寸。这样 `font-size:5cqi` 与 `writing-mode` 的声明顺序不影响结果。字号中的 `ch` 和 `ex` 用父级字体，其余长度用当前字体。[条件规则](https://www.w3.org/TR/css-conditional-3/#support-definition)和不支持项诊断与级联共用 [CSS 尺寸记号](https://www.w3.org/TR/css-syntax-3/#consume-a-numeric-token)的识别逻辑，只检验语法时不依赖当前容器或字体。字符串、图片地址、注释和标识符中的同形文字保持原样。

Issue #58 的三个开放问题按最小且完整的方案定下，理由如下：

| 问题 | 结论 | 理由 |
|---|---|---|
| 片段树还是复用盒树 | 不另建一棵带子节点的片段树，沿用按 DOM 节点编号索引的扁平表（`FragmentTree`） | 两种输出都只需要「某节点的最终矩形 / 逐段矩形 / 字素簇矩形」，层级关系由 DOM 给出；另建一棵树只会多一次整树复制，且平移、变换、分栏都要同步两份 |
| 扁平列表 push/pop 还是图层树 | 扁平 `commands`，`push` / `pop` 成对 | 宿主（Impeller、tiny-skia、Skia）的保存 / 恢复图层 API 都是栈式的，扁平列表可以流式绘制、按下标定位差异；栈不平衡判为错误 |
| 图片跨 FFI 怎么引用 | 帧内资源表 `images`（内嵌 data URL），命令按下标引用，同内容复用同一编号 | 帧自包含，绘制端不需要再访问文件系统或网络；宿主若要零拷贝，可在 FFI 层把资源表换成句柄表，命令格式不变 |

变换在 fl-display/1 不单设命令：引擎把轴对齐的缩放与平移直接作用到所有坐标（盒、字形原点、装饰线），字形自身的倾斜 / 竖排旋转进入 `glyph_run.linear`，无子内容的纯色盒旋转（`rotated_surface.rs`）在引擎内转成矢量图片资源。fl-display/2 的任意非轴对齐变换（含无子内容的纯色盒与 iframe）都用 `push_transform` 分组表示（见上「变换」），旋转矢量表面只在一般变换表示不了时退回；轴对齐的缩放与平移仍直接改写坐标。参考绘制端是 `fl-engine` 命令行里的 `painter.rs`（tiny-skia，标量实现、超越函数走 libm），只按帧绘制、不再排版，CI 的引擎核心矩阵用它出 L2 帧。

## 验证边界

命令行默认使用 tiny-skia 和整形时的字形轮廓。可选的 Windows Skia 端通过本机字体栅格器绘制相同字形，两者均独立于浏览器。与 Chromium 的图片对照按 [L2](conformance.md) 执行。L3 始终用同一绘制端对 WPT 的两页作直接比较。CPU 结果不能代替 Flutter / Impeller 的最终截图。

`clip-path` 的 `url()` 引用与行内框的 clip-path 尚未覆盖。效果图层尚未覆盖：`backdrop-filter` 的 Backdrop Root 只取最近一层父图层、`filter` 对视口外内容的取样；变换分组与子框架内 `url()` 滤镜只映射用户空间原点，滤镜图不随旋转、缩放变形；`blur()` 在旋转、斜切下按面积等效的各向同性标准差近似。也尚未覆盖 `background-clip: text`、3D 上下文内的深度排序、彩色字体图层、复杂 SVG 和所有渐变语法。字体样式匹配尚未覆盖 `@font-face` 的 `font-variation-settings` 描述符、`local()` 源与 `font` 简写。变换分组内投影的各向异性模糊只按面积等效半径近似。旧版 `--display-list-out`（已废弃，见下节）里子框架的条目按与帧相同的轴对齐映射并入，并按内容盒矩形在几何上裁剪（字形按原点取舍，旋转、斜切下不输出）。

## 旧版显示列表的废弃

旧版 `--display-list-out`（`LayoutOutput::display_list` 的 JSON）只有矩形、边框、字形和图片引用，没有图层栈、裁剪、透明度和资源表，也不带版本号。它和帧描述同一份绘制结果，补齐图层与资源就等于重做一遍 fl-display，所以不再扩展，按下面的流程废弃。宿主绘制一律使用 fl-display 帧（`--frame-out` / `pipeline::render_frame`），协议版本以集成后的 fl-display 为准。

1. **标记**（本阶段）：命令行用法不再列出该参数，使用时向标准错误输出一次警告，输出内容不变；本文、[引擎说明](../crates/fl_engine/README.md)与[确定性检查](conformance.md#跨平台确定性)同步改写。
2. **迁移**：仓库内调用方改用帧。跨平台确定性检查（`determinism.mjs`）已不再生成和比较 `.dl.json`，只比较 L1 转储、帧与 PNG。仓库外调用方在下一次 fl-display 协议升版前完成迁移。
3. **移除**：下一次 fl-display 协议升版时删除命令行参数与 JSON 输出。`LayoutOutput::display_list` 仍作为引擎内部的测试数据保留，不属于对外协议。

## H0 离屏上屏方案试验

2026-12-15 在 Windows 的 Flutter 测试进程，用同一份横排日文冒烟页（含 ruby，81 个字形实例、64 个字形与尺寸组合），视口 360 × 640 CSS px、DPR 3，输出 1080 × 1920。先由引擎生成帧和 CPU 位图，按帧中锁定字体的 SHA-256 核对轮廓。每种方案先画一帧，再向上平移 30 次，每次 2 物理像素。计时覆盖录制到 `Picture.toImage` 返回。下表是一次本机运行，分位数按排序后的第 15、29 项取值。

| 已备好资源后的绘制 | 首帧 ms | 滚动 P50 / P95 ms | 同 CPU 位图不同的灰度像素数 |
|---|---:|---:|---:|
| 贴 CPU 位图 | 5.670 | 1.617 / 1.790 | 0 |
| drawAtlas | 6.632 | 6.029 / 8.028 | 26,762 |
| drawPath | 2.812 | 2.973 / 4.328 | 23,390 |

图集构造另用 14.805 ms，RGBA 存储 1,638,400 字节，整帧位图 8,294,400 字节。这些是资源字节数，未测进程峰值。位图以自身为参考，零差异只能证明贴图保真。像素数不代表阅读清晰度或 Q3。未包含 HTML 排版、跨端传输、解码、路径提取、屏幕合成及呈现等待。

下一轮优先验证按可视范围缓存 CPU 分块位图，保留路径与图集作为对照。当前原型只支持这张横排单色页，遇到未支持的命令直接失败。移动端 Impeller、竖排、长文、冷启动、内存峰值、真机清晰度仍需实测，尚未选定生产方案。

从仓库根运行，需 Flutter SDK、Python 和 fontTools（本次 4.67.0）。生成物只在本机 build 目录。

```powershell
node conformance/fonts/fetch_fonts.mjs
cargo build -p fl_engine --bin fl-engine
python bindings/flutter/spike/prepare.py target/debug/fl-engine.exe
Set-Location bindings/flutter/spike
flutter pub get
flutter test
Get-Content build/probe/report.json
```
