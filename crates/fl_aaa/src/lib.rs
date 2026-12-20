//! Skia 解析式抗锯齿路径填充（AAA，`SkScan::AAAFillPath`）的纯 Rust 逐位移植。
//!
//! 对照源码：Chrome 158 DEPS 钉的 Skia 提交 `3279352fdf1fbbd01a6dd024a52d3f178a6d5f07`，
//! 其中 `SK_RASTERIZE_EVEN_ROUNDING` 与 `SK_LEGACY_ALPHA_RUNS` 均未定义（Chromium 的 skia 配置）。
//!
//! 覆盖的调用链：
//! - `skcpu::Draw::drawPath`（`SkPathData::MakeTransform`：`SkMatrix::mapPoints` 的仿射映射
//!   `x·sx + y·kx + tx`、保持矩形的矩阵用 `mapRect` 求包围盒，否则取映射后点的 `TrimmedBounds`；
//!   凸性 `SkPathPriv::ComputeConvexity`）→ `drawDevPath` → `SkScan::AntiFillPath`；
//! - `SkScan::AntiFillPath`：`safeRoundOut`、反向填充的整块上下补齐（`sk_blit_above` /
//!   `sk_blit_below` / `blitRegion`）、32767 裁剪上限、`SkScanClipper`（必要时包一层
//!   `SkRectClipBlitter`）；
//! - `SkScan::AAAFillPath`：`try_blit_fat_anti_rect`、`MaskAdditiveBlitter` / `RunBasedAdditiveBlitter` /
//!   `SafeRLEAdditiveBlitter` 的选择（含 `forceRLE` 与反向填充）；
//! - `SkAnalyticEdgeBuilder`：无裁剪时直线、二次 / 圆锥（`SkAutoConicToQuads`，容差 0.25）按 y 极值
//!   切分、三次按 y 极值切分；路径越出裁剪矩形时走 `buildPoly` + `SkLineClipper::ClipLine`（纯直线）
//!   或 `SkEdgeClipper::ClipPath`；竖直边合并 `combineVertical`；
//! - `SkAnalyticEdge` / `SkAnalyticQuadraticEdge` / `SkAnalyticCubicEdge` 的定点前向差分；
//! - `aaa_walk_convex_edges` 与 `aaa_walk_edges`（非零 / 奇偶环绕、反向填充、`forceRLE`）；
//! - 真实 blitter：`SkA8_Blitter`（本文件）与 N32 纯色 `SkARGB32_*_Blitter`、`SkRectClipBlitter`、
//!   矩形扫描器 `SkScan::AntiFillRect`（`blit.rs`）。
//!
//! 独立成 crate 是为了让内置的 tiny-skia（`third_party/tiny-skia/PATCHES.md` P3）也能调用同一个
//! 扫描器：本 crate 只依赖 `tiny-skia-path`（路径与矩阵类型）与 `libm`，不依赖 tiny-skia 本体；
//! 位图一律以预乘 RGBA8 字节切片（行优先、无行填充）传入。
//!
//! 定点运算按 Skia 的语义写成显式的 `wrapping_*`（C++ 里溢出即按补码回绕）或饱和（`SkSafe32`）。
//!
//! 裁剪后的包围盒左移 2 位放不进 16 位时 Skia 改走非抗锯齿的 `SkScan::FillPath`，移植在
//! `scan.rs`。未移植：透视矩阵。

mod blit;
mod clip;
pub mod dash;
pub mod draw;
mod geom;
mod hair;
mod measure;
mod scan;
pub mod stroke;
#[cfg(test)]
mod test_pixmap;

pub use blit::{MaskRef, Sink};
use tiny_skia_path::Transform;

/// 传入的像素缓冲放不下设备尺寸：位图要求 `width × height × 4` 字节（预乘 RGBA8、行优先、
/// 无行填充）。公共绘制入口先检查长度，不满足时返回此错误而不是在写像素时越界 panic。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PixmapTooSmall {
    /// 需要的字节数；`width × height × 4` 在 `usize` 上溢出时为 `None`。
    pub required: Option<usize>,
    /// 实际传入的字节数。
    pub actual: usize,
}

impl core::fmt::Display for PixmapTooSmall {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self.required {
            Some(n) => write!(
                f,
                "像素缓冲只有 {} 字节，设备尺寸需要 {n} 字节",
                self.actual
            ),
            None => write!(f, "设备尺寸的字节数溢出 usize（缓冲 {} 字节）", self.actual),
        }
    }
}

impl std::error::Error for PixmapTooSmall {}

/// 检查 `pixmap` 是否放得下 `width × height` 的 RGBA8 位图。
fn check_pixmap(pixmap: &[u8], width: i32, height: i32) -> Result<(), PixmapTooSmall> {
    let required = usize::try_from(width.max(0))
        .ok()
        .zip(usize::try_from(height.max(0)).ok())
        .and_then(|(w, h)| w.checked_mul(h))
        .and_then(|n| n.checked_mul(4));
    match required {
        Some(n) if pixmap.len() >= n => Ok(()),
        _ => Err(PixmapTooSmall {
            required,
            actual: pixmap.len(),
        }),
    }
}

const FIXED1: i32 = 1 << 16;
const FIXED_HALF: i32 = 1 << 15;
/// `SK_MaxS32`。
const MAX_S32: i32 = i32::MAX;
/// `SK_MinS32` 是 `-SK_MaxS32`，不是 `i32::MIN`。
const MIN_S32: i32 = -i32::MAX;
const NIL: usize = usize::MAX;
/// `SkAnalyticEdge::kDefaultAccuracy`。
const ACCURACY: i32 = 2;
const MAX_COEFF_SHIFT: i32 = 6;

// ───────────────────────────── 定点工具（SkFixed.h / SkFDot6.h / SkSafe32.h） ─────────────────────────────

fn pin_s32(x: i64) -> i32 {
    if x < i64::from(MIN_S32) {
        MIN_S32
    } else if x > i64::from(MAX_S32) {
        MAX_S32
    } else {
        x as i32
    }
}

fn sat_add(a: i32, b: i32) -> i32 {
    pin_s32(i64::from(a) + i64::from(b))
}

fn sat_sub(a: i32, b: i32) -> i32 {
    pin_s32(i64::from(a) - i64::from(b))
}

fn fixed_mul(a: i32, b: i32) -> i32 {
    ((i64::from(a) * i64::from(b)) >> 16) as i32
}

fn int_to_fixed(n: i32) -> i32 {
    ((n as u32) << 16) as i32
}

fn fixed_floor_to_int(x: i32) -> i32 {
    x >> 16
}

fn fixed_ceil_to_int(x: i32) -> i32 {
    x.wrapping_add(FIXED1 - 1) >> 16
}

fn fixed_round_to_int(x: i32) -> i32 {
    x.wrapping_add(FIXED_HALF) >> 16
}

fn fixed_round_to_fixed(x: i32) -> i32 {
    (x.wrapping_add(FIXED_HALF) as u32 & 0xFFFF_0000) as i32
}

fn fixed_ceil_to_fixed(x: i32) -> i32 {
    (x.wrapping_add(FIXED1 - 1) as u32 & 0xFFFF_0000) as i32
}

fn fixed_floor_to_fixed(x: i32) -> i32 {
    (x as u32 & 0xFFFF_0000) as i32
}

fn fdot6_to_fixed(x: i32) -> i32 {
    ((x as u32) << 10) as i32
}

fn fixed_to_fdot6(x: i32) -> i32 {
    x >> 10
}

fn fdot6_round(x: i32) -> i32 {
    x.wrapping_add(32) >> 6
}

/// `SkLeftShift`：按无符号左移再转回有符号。
fn left_shift(x: i32, s: i32) -> i32 {
    ((x as u32) << s) as i32
}

fn abs32(x: i32) -> i32 {
    x.wrapping_abs()
}

/// `SkFixedDiv`：64 位相除后钳到 [SK_MinS32, SK_MaxS32]。
fn fixed_div(numer: i32, denom: i32) -> i32 {
    let q = (i64::from(numer) << 16).wrapping_div(i64::from(denom));
    pin_s32(q)
}

/// `SkFDot6Div`。
fn fdot6_div(a: i32, b: i32) -> i32 {
    if i32::from(a as i16) == a {
        left_shift(a, 16).wrapping_div(b)
    } else {
        fixed_div(a, b)
    }
}

/// `SkAlphaRuns::CatchOverflow`：0..=256 → 0..=255，结果按 `SkAlpha` 截断。
fn catch_overflow(alpha: i32) -> u8 {
    (alpha - (alpha >> 8)) as u8
}

fn add_alpha(alpha: &mut u8, delta: u8) {
    *alpha = catch_overflow(i32::from(*alpha) + i32::from(delta));
}

fn safely_add_alpha(alpha: &mut u8, delta: u8) {
    *alpha = (i32::from(*alpha) + i32::from(delta)).min(0xFF) as u8;
}

/// `std::clamp(v, lo, hi)` 的字面实现（`v < lo ? lo : hi < v ? hi : v`）。
fn clamp(v: i32, lo: i32, hi: i32) -> i32 {
    if v < lo {
        lo
    } else if hi < v {
        hi
    } else {
        v
    }
}

// ───────────────────────────── quick_inverse 表（SkAnalyticEdge.cpp） ─────────────────────────────

const INVERSE_TABLE_SIZE: i32 = 1024;

#[rustfmt::skip]
static INVERSE_TABLE: [i32; 1025] = [
    -4096, -4100, -4104, -4108, -4112, -4116, -4120, -4124, -4128, -4132, -4136,
    -4140, -4144, -4148, -4152, -4156, -4161, -4165, -4169, -4173, -4177, -4181,
    -4185, -4190, -4194, -4198, -4202, -4206, -4211, -4215, -4219, -4223, -4228,
    -4232, -4236, -4240, -4245, -4249, -4253, -4258, -4262, -4266, -4271, -4275,
    -4279, -4284, -4288, -4293, -4297, -4301, -4306, -4310, -4315, -4319, -4324,
    -4328, -4332, -4337, -4341, -4346, -4350, -4355, -4359, -4364, -4369, -4373,
    -4378, -4382, -4387, -4391, -4396, -4401, -4405, -4410, -4415, -4419, -4424,
    -4429, -4433, -4438, -4443, -4447, -4452, -4457, -4462, -4466, -4471, -4476,
    -4481, -4485, -4490, -4495, -4500, -4505, -4510, -4514, -4519, -4524, -4529,
    -4534, -4539, -4544, -4549, -4554, -4559, -4563, -4568, -4573, -4578, -4583,
    -4588, -4593, -4599, -4604, -4609, -4614, -4619, -4624, -4629, -4634, -4639,
    -4644, -4650, -4655, -4660, -4665, -4670, -4675, -4681, -4686, -4691, -4696,
    -4702, -4707, -4712, -4718, -4723, -4728, -4733, -4739, -4744, -4750, -4755,
    -4760, -4766, -4771, -4777, -4782, -4788, -4793, -4798, -4804, -4809, -4815,
    -4821, -4826, -4832, -4837, -4843, -4848, -4854, -4860, -4865, -4871, -4877,
    -4882, -4888, -4894, -4899, -4905, -4911, -4917, -4922, -4928, -4934, -4940,
    -4946, -4951, -4957, -4963, -4969, -4975, -4981, -4987, -4993, -4999, -5005,
    -5011, -5017, -5023, -5029, -5035, -5041, -5047, -5053, -5059, -5065, -5071,
    -5077, -5084, -5090, -5096, -5102, -5108, -5115, -5121, -5127, -5133, -5140,
    -5146, -5152, -5159, -5165, -5171, -5178, -5184, -5190, -5197, -5203, -5210,
    -5216, -5223, -5229, -5236, -5242, -5249, -5256, -5262, -5269, -5275, -5282,
    -5289, -5295, -5302, -5309, -5315, -5322, -5329, -5336, -5343, -5349, -5356,
    -5363, -5370, -5377, -5384, -5391, -5398, -5405, -5412, -5418, -5426, -5433,
    -5440, -5447, -5454, -5461, -5468, -5475, -5482, -5489, -5497, -5504, -5511,
    -5518, -5526, -5533, -5540, -5548, -5555, -5562, -5570, -5577, -5584, -5592,
    -5599, -5607, -5614, -5622, -5629, -5637, -5645, -5652, -5660, -5667, -5675,
    -5683, -5691, -5698, -5706, -5714, -5722, -5729, -5737, -5745, -5753, -5761,
    -5769, -5777, -5785, -5793, -5801, -5809, -5817, -5825, -5833, -5841, -5849,
    -5857, -5866, -5874, -5882, -5890, -5899, -5907, -5915, -5924, -5932, -5940,
    -5949, -5957, -5966, -5974, -5983, -5991, -6000, -6009, -6017, -6026, -6034,
    -6043, -6052, -6061, -6069, -6078, -6087, -6096, -6105, -6114, -6123, -6132,
    -6141, -6150, -6159, -6168, -6177, -6186, -6195, -6204, -6213, -6223, -6232,
    -6241, -6250, -6260, -6269, -6278, -6288, -6297, -6307, -6316, -6326, -6335,
    -6345, -6355, -6364, -6374, -6384, -6393, -6403, -6413, -6423, -6432, -6442,
    -6452, -6462, -6472, -6482, -6492, -6502, -6512, -6523, -6533, -6543, -6553,
    -6563, -6574, -6584, -6594, -6605, -6615, -6626, -6636, -6647, -6657, -6668,
    -6678, -6689, -6700, -6710, -6721, -6732, -6743, -6754, -6765, -6775, -6786,
    -6797, -6808, -6820, -6831, -6842, -6853, -6864, -6875, -6887, -6898, -6909,
    -6921, -6932, -6944, -6955, -6967, -6978, -6990, -7002, -7013, -7025, -7037,
    -7049, -7061, -7073, -7084, -7096, -7108, -7121, -7133, -7145, -7157, -7169,
    -7182, -7194, -7206, -7219, -7231, -7244, -7256, -7269, -7281, -7294, -7307,
    -7319, -7332, -7345, -7358, -7371, -7384, -7397, -7410, -7423, -7436, -7449,
    -7463, -7476, -7489, -7503, -7516, -7530, -7543, -7557, -7570, -7584, -7598,
    -7612, -7626, -7639, -7653, -7667, -7681, -7695, -7710, -7724, -7738, -7752,
    -7767, -7781, -7796, -7810, -7825, -7839, -7854, -7869, -7884, -7898, -7913,
    -7928, -7943, -7958, -7973, -7989, -8004, -8019, -8035, -8050, -8065, -8081,
    -8097, -8112, -8128, -8144, -8160, -8176, -8192, -8208, -8224, -8240, -8256,
    -8272, -8289, -8305, -8322, -8338, -8355, -8371, -8388, -8405, -8422, -8439,
    -8456, -8473, -8490, -8507, -8525, -8542, -8559, -8577, -8594, -8612, -8630,
    -8648, -8665, -8683, -8701, -8719, -8738, -8756, -8774, -8793, -8811, -8830,
    -8848, -8867, -8886, -8905, -8924, -8943, -8962, -8981, -9000, -9020, -9039,
    -9058, -9078, -9098, -9118, -9137, -9157, -9177, -9198, -9218, -9238, -9258,
    -9279, -9300, -9320, -9341, -9362, -9383, -9404, -9425, -9446, -9467, -9489,
    -9510, -9532, -9554, -9576, -9597, -9619, -9642, -9664, -9686, -9709, -9731,
    -9754, -9776, -9799, -9822, -9845, -9868, -9892, -9915, -9939, -9962, -9986,
    -10010, -10034, -10058, -10082, -10106, -10131, -10155, -10180, -10205, -10230,
    -10255, -10280, -10305, -10330, -10356, -10381, -10407, -10433, -10459, -10485,
    -10512, -10538, -10564, -10591, -10618, -10645, -10672, -10699, -10727, -10754,
    -10782, -10810, -10837, -10866, -10894, -10922, -10951, -10979, -11008, -11037,
    -11066, -11096, -11125, -11155, -11184, -11214, -11244, -11275, -11305, -11335,
    -11366, -11397, -11428, -11459, -11491, -11522, -11554, -11586, -11618, -11650,
    -11683, -11715, -11748, -11781, -11814, -11848, -11881, -11915, -11949, -11983,
    -12018, -12052, -12087, -12122, -12157, -12192, -12228, -12264, -12300, -12336,
    -12372, -12409, -12446, -12483, -12520, -12557, -12595, -12633, -12671, -12710,
    -12748, -12787, -12826, -12865, -12905, -12945, -12985, -13025, -13066, -13107,
    -13148, -13189, -13231, -13273, -13315, -13357, -13400, -13443, -13486, -13530,
    -13573, -13617, -13662, -13706, -13751, -13797, -13842, -13888, -13934, -13981,
    -14027, -14074, -14122, -14169, -14217, -14266, -14315, -14364, -14413, -14463,
    -14513, -14563, -14614, -14665, -14716, -14768, -14820, -14873, -14926, -14979,
    -15033, -15087, -15141, -15196, -15252, -15307, -15363, -15420, -15477, -15534,
    -15592, -15650, -15709, -15768, -15827, -15887, -15947, -16008, -16070, -16131,
    -16194, -16256, -16320, -16384, -16448, -16513, -16578, -16644, -16710, -16777,
    -16844, -16912, -16980, -17050, -17119, -17189, -17260, -17331, -17403, -17476,
    -17549, -17623, -17697, -17772, -17848, -17924, -18001, -18078, -18157, -18236,
    -18315, -18396, -18477, -18558, -18641, -18724, -18808, -18893, -18978, -19065,
    -19152, -19239, -19328, -19418, -19508, -19599, -19691, -19784, -19878, -19972,
    -20068, -20164, -20262, -20360, -20460, -20560, -20661, -20763, -20867, -20971,
    -21076, -21183, -21290, -21399, -21509, -21620, -21732, -21845, -21959, -22075,
    -22192, -22310, -22429, -22550, -22671, -22795, -22919, -23045, -23172, -23301,
    -23431, -23563, -23696, -23831, -23967, -24105, -24244, -24385, -24528, -24672,
    -24818, -24966, -25115, -25266, -25420, -25575, -25731, -25890, -26051, -26214,
    -26379, -26546, -26715, -26886, -27060, -27235, -27413, -27594, -27776, -27962,
    -28149, -28339, -28532, -28728, -28926, -29127, -29330, -29537, -29746, -29959,
    -30174, -30393, -30615, -30840, -31068, -31300, -31536, -31775, -32017, -32263,
    -32513, -32768, -33026, -33288, -33554, -33825, -34100, -34379, -34663, -34952,
    -35246, -35544, -35848, -36157, -36472, -36792, -37117, -37449, -37786, -38130,
    -38479, -38836, -39199, -39568, -39945, -40329, -40721, -41120, -41527, -41943,
    -42366, -42799, -43240, -43690, -44150, -44620, -45100, -45590, -46091, -46603,
    -47127, -47662, -48210, -48770, -49344, -49932, -50533, -51150, -51781, -52428,
    -53092, -53773, -54471, -55188, -55924, -56679, -57456, -58254, -59074, -59918,
    -60787, -61680, -62601, -63550, -64527, -65536, -66576, -67650, -68759, -69905,
    -71089, -72315, -73584, -74898, -76260, -77672, -79137, -80659, -82241, -83886,
    -85598, -87381, -89240, -91180, -93206, -95325, -97541, -99864, -102300,
    -104857, -107546, -110376, -113359, -116508, -119837, -123361, -127100, -131072,
    -135300, -139810, -144631, -149796, -155344, -161319, -167772, -174762, -182361,
    -190650, -199728, -209715, -220752, -233016, -246723, -262144, -279620, -299593,
    -322638, -349525, -381300, -419430, -466033, -524288, -599186, -699050, -838860,
    -1048576, -1398101, -2097152, -4194304, 0,
];

fn quick_inverse(x: i32) -> i32 {
    let last = INVERSE_TABLE_SIZE;
    if x > 0 {
        -INVERSE_TABLE[(last - x) as usize]
    } else {
        INVERSE_TABLE[(last + x) as usize]
    }
}

fn quick_div(a: i32, b: i32) -> i32 {
    const MIN_BITS: i32 = 3;
    const MAX_BITS: i32 = 31;
    const MAX_ABS_A: i32 = 1 << (MAX_BITS - (22 - MIN_BITS));
    let abs_a = abs32(a);
    let abs_b = abs32(b);
    if ((1 << MIN_BITS)..INVERSE_TABLE_SIZE).contains(&abs_b) && abs_a < MAX_ABS_A {
        return a.wrapping_mul(quick_inverse(b)) >> 6;
    }
    fdot6_div(a, b)
}

// ───────────────────────────── 几何 ─────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pt {
    x: f32,
    y: f32,
}

/// `SkIRect`：设备像素的整数矩形，左闭右开。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct IRect {
    pub l: i32,
    pub t: i32,
    pub r: i32,
    pub b: i32,
}

impl IRect {
    fn width(&self) -> i32 {
        self.r.wrapping_sub(self.l)
    }
    fn height(&self) -> i32 {
        self.b.wrapping_sub(self.t)
    }
    fn is_empty(&self) -> bool {
        let w = i64::from(self.r) - i64::from(self.l);
        let h = i64::from(self.b) - i64::from(self.t);
        w <= 0 || h <= 0 || w > i64::from(i32::MAX) || h > i64::from(i32::MAX)
    }
    fn intersect(&self, o: &IRect) -> Option<IRect> {
        let r = IRect {
            l: self.l.max(o.l),
            t: self.t.max(o.t),
            r: self.r.min(o.r),
            b: self.b.min(o.b),
        };
        // `SkIRect::intersect`：交集按 `isEmpty`（含宽高溢出）判空。
        if r.is_empty() {
            None
        } else {
            Some(r)
        }
    }
    /// `SkIRect::contains(const SkIRect&)`。
    fn contains(&self, o: &IRect) -> bool {
        !o.is_empty()
            && !self.is_empty()
            && self.l <= o.l
            && self.t <= o.t
            && self.r >= o.r
            && self.b >= o.b
    }
}

/// `sk_float_saturate2int`：先钳到 `±SK_MaxS32FitsInFloat`（NaN 落到上限）再截断。
fn saturate2int(x: f32) -> i32 {
    const MAX_FITS: f32 = 2_147_483_520.0;
    let x = if x < MAX_FITS { x } else { MAX_FITS };
    let x = if x > -MAX_FITS { x } else { -MAX_FITS };
    x as i32
}

/// `sk_float_floor2int` / `sk_float_ceil2int`：取整后饱和到 int。
fn floor2int(x: f32) -> i32 {
    saturate2int(libm::floorf(x))
}

fn ceil2int(x: f32) -> i32 {
    saturate2int(libm::ceilf(x))
}

fn round_out(r: [f32; 4]) -> IRect {
    IRect {
        l: floor2int(r[0]),
        t: floor2int(r[1]),
        r: ceil2int(r[2]),
        b: ceil2int(r[3]),
    }
}

// SkGeometry.cpp 的 y 极值切分。

fn is_not_monotonic(a: f32, b: f32, c: f32) -> bool {
    let ab = a - b;
    let mut bc = b - c;
    if ab < 0. {
        bc = -bc;
    }
    ab == 0. || bc < 0.
}

fn valid_unit_divide(mut numer: f32, mut denom: f32) -> Option<f32> {
    if numer < 0. {
        numer = -numer;
        denom = -denom;
    }
    if denom == 0. || numer == 0. || numer >= denom {
        return None;
    }
    let r = numer / denom;
    if r.is_nan() || r == 0. {
        return None;
    }
    Some(r)
}

/// `SkFindUnitQuadRoots`。
fn find_unit_quad_roots(a: f32, b: f32, c: f32, roots: &mut [f32; 2]) -> usize {
    if a == 0. {
        return match valid_unit_divide(-c, b) {
            Some(r) => {
                roots[0] = r;
                1
            }
            None => 0,
        };
    }
    let dr = f64::from(b) * f64::from(b) - 4. * f64::from(a) * f64::from(c);
    if dr < 0. {
        return 0;
    }
    let r = dr.sqrt() as f32;
    if !r.is_finite() {
        return 0;
    }
    let q = if b < 0. { -(b - r) / 2. } else { -(b + r) / 2. };
    let mut n = 0;
    if let Some(v) = valid_unit_divide(q, a) {
        roots[n] = v;
        n += 1;
    }
    if let Some(v) = valid_unit_divide(c, q) {
        roots[n] = v;
        n += 1;
    }
    if n == 2 {
        if roots[0] > roots[1] {
            roots.swap(0, 1);
        } else if roots[0] == roots[1] {
            n -= 1;
        }
    }
    n
}

fn interp(a: Pt, b: Pt, t: f32) -> Pt {
    Pt {
        x: a.x + (b.x - a.x) * t,
        y: a.y + (b.y - a.y) * t,
    }
}

fn chop_quad_at(src: &[Pt; 3], t: f32) -> [Pt; 5] {
    let p01 = interp(src[0], src[1], t);
    let p12 = interp(src[1], src[2], t);
    [src[0], p01, interp(p01, p12, t), p12, src[2]]
}

/// `SkChopQuadAtYExtrema`：返回切出的段数减一。
fn chop_quad_at_y_extrema(src: &[Pt; 3], dst: &mut [Pt; 5]) -> usize {
    let a = src[0].y;
    let mut b = src[1].y;
    let c = src[2].y;
    if is_not_monotonic(a, b, c) {
        if let Some(t) = valid_unit_divide(a - b, a - b - b + c) {
            *dst = chop_quad_at(src, t);
            // flatten_double_quad_extrema
            dst[1].y = dst[2].y;
            dst[3].y = dst[2].y;
            return 1;
        }
        b = if (a - b).abs() < (b - c).abs() { a } else { c };
    }
    dst[0] = Pt { x: src[0].x, y: a };
    dst[1] = Pt { x: src[1].x, y: b };
    dst[2] = Pt { x: src[2].x, y: c };
    0
}

/// `unchecked_mix`：`(b - a) * t + a`。
fn mix(a: Pt, b: Pt, t: f32) -> Pt {
    Pt {
        x: (b.x - a.x) * t + a.x,
        y: (b.y - a.y) * t + a.y,
    }
}

fn chop_cubic_at(src: &[Pt], dst: &mut [Pt], t: f32) {
    if t == 1. {
        dst[..4].copy_from_slice(&src[..4]);
        dst[4] = src[3];
        dst[5] = src[3];
        dst[6] = src[3];
        return;
    }
    let (p0, p1, p2, p3) = (src[0], src[1], src[2], src[3]);
    let ab = mix(p0, p1, t);
    let bc = mix(p1, p2, t);
    let cd = mix(p2, p3, t);
    let abc = mix(ab, bc, t);
    let bcd = mix(bc, cd, t);
    let abcd = mix(abc, bcd, t);
    dst[0] = p0;
    dst[1] = ab;
    dst[2] = abc;
    dst[3] = abcd;
    dst[4] = bcd;
    dst[5] = cd;
    dst[6] = p3;
}

/// 两个 t 并行切分（四通道 SIMD 版本的逐通道等价）。
fn chop_cubic_at2(src: &[Pt], dst: &mut [Pt], t0: f32, t1: f32) {
    if t1 == 1. {
        chop_cubic_at(src, dst, t0);
        dst[7] = src[3];
        dst[8] = src[3];
        dst[9] = src[3];
        return;
    }
    let (p0, p1, p2, p3) = (src[0], src[1], src[2], src[3]);
    let lane = |t: f32| {
        let ab = mix(p0, p1, t);
        let bc = mix(p1, p2, t);
        let cd = mix(p2, p3, t);
        let abc = mix(ab, bc, t);
        let bcd = mix(bc, cd, t);
        let abcd = mix(abc, bcd, t);
        (ab, bc, cd, abc, bcd, abcd)
    };
    let (ab_lo, _, _, abc_lo, bcd_lo, abcd_lo) = lane(t0);
    let (_, _, cd_hi, abc_hi, bcd_hi, abcd_hi) = lane(t1);
    // middle = unchecked_mix(abc, bcd, shuffle<2,3,0,1>(T))：低通道用 t1，高通道用 t0。
    let middle_lo = mix(abc_lo, bcd_lo, t1);
    let middle_hi = mix(abc_hi, bcd_hi, t0);
    dst[0] = p0;
    dst[1] = ab_lo;
    dst[2] = abc_lo;
    dst[3] = abcd_lo;
    dst[4] = middle_lo;
    dst[5] = middle_hi;
    dst[6] = abcd_hi;
    dst[7] = bcd_hi;
    dst[8] = cd_hi;
    dst[9] = p3;
}

/// `SkChopCubicAtYExtrema`。
fn chop_cubic_at_y_extrema(src: &[Pt; 4], dst: &mut [Pt; 10]) -> usize {
    let (a, b, c, d) = (src[0].y, src[1].y, src[2].y, src[3].y);
    // SkFindCubicExtrema
    let qa = d - a + 3. * (b - c);
    let qb = 2. * (a - b - b + c);
    let qc = b - a;
    let mut t = [0_f32; 2];
    let roots = find_unit_quad_roots(qa, qb, qc, &mut t);
    match roots {
        0 => dst[..4].copy_from_slice(src),
        1 => chop_cubic_at(src, &mut dst[..], t[0]),
        _ => chop_cubic_at2(src, &mut dst[..], t[0], t[1]),
    }
    if roots > 0 {
        // flatten_double_cubic_extrema
        dst[2].y = dst[3].y;
        dst[4].y = dst[3].y;
        if roots == 2 {
            dst[5].y = dst[6].y;
            dst[7].y = dst[6].y;
        }
    }
    roots
}

// ───────────────────────────── 解析边（SkAnalyticEdge） ─────────────────────────────

#[derive(Clone, Copy, PartialEq, Debug)]
enum EdgeType {
    Line,
    Quad,
    Cubic,
}

#[derive(Clone, Copy, Debug)]
struct Edge {
    next: usize,
    prev: usize,
    x: i32,
    dx: i32,
    upper_x: i32,
    y: i32,
    upper_y: i32,
    lower_y: i32,
    dy: i32,
    edge_type: EdgeType,
    curve_count: i8,
    curve_shift: u8,
    winding: i8,
    // SkAnalyticQuadraticEdge
    qx: i32,
    qy: i32,
    qdx: i32,
    qdy: i32,
    qddx: i32,
    qddy: i32,
    q_last_x: i32,
    q_last_y: i32,
    q_snapped_x: i32,
    q_snapped_y: i32,
    // SkAnalyticCubicEdge
    cx: i32,
    cy: i32,
    cdx: i32,
    cdy: i32,
    cddx: i32,
    cddy: i32,
    cdddx: i32,
    cdddy: i32,
    c_last_x: i32,
    c_last_y: i32,
    c_snapped_y: i32,
    to_fixed_shift: u8,
}

impl Edge {
    fn new() -> Edge {
        Edge {
            next: NIL,
            prev: NIL,
            x: 0,
            dx: 0,
            upper_x: 0,
            y: 0,
            upper_y: 0,
            lower_y: 0,
            dy: 0,
            edge_type: EdgeType::Line,
            curve_count: 0,
            curve_shift: 0,
            winding: 1,
            qx: 0,
            qy: 0,
            qdx: 0,
            qdy: 0,
            qddx: 0,
            qddy: 0,
            q_last_x: 0,
            q_last_y: 0,
            q_snapped_x: 0,
            q_snapped_y: 0,
            cx: 0,
            cy: 0,
            cdx: 0,
            cdy: 0,
            cddx: 0,
            cddy: 0,
            cdddx: 0,
            cdddy: 0,
            c_last_x: 0,
            c_last_y: 0,
            c_snapped_y: 0,
            to_fixed_shift: 0,
        }
    }

    /// `SkAnalyticEdge::SnapY`：按 1/4 像素四舍五入。
    fn snap_y(y: i32) -> i32 {
        ((y as u32).wrapping_add((FIXED1 >> (ACCURACY + 1)) as u32) >> (16 - ACCURACY)
            << (16 - ACCURACY)) as i32
    }

    fn go_y(&mut self, y: i32) {
        if y == self.y.wrapping_add(FIXED1) {
            self.x = sat_add(self.x, self.dx);
            self.y = y;
        } else if y != self.y {
            let d = i64::from(self.dx) * i64::from(y.wrapping_sub(self.upper_y));
            self.x = pin_s32(i64::from(self.upper_x) + (d >> 16));
            self.y = y;
        }
    }

    fn go_y_shift(&mut self, y: i32, y_shift: i32) {
        self.y = y;
        self.x = sat_add(self.x, self.dx >> y_shift);
    }

    /// `SkAnalyticEdge::setLine`（非偶数舍入分支：乘 4、乘 64 后截断）。
    fn set_line(&mut self, p0: Pt, p1: Pt) -> bool {
        let to = |v: f32| fdot6_to_fixed(((v * 4.) * 64.) as i32) >> ACCURACY;
        let mut x0 = to(p0.x);
        let mut y0 = Edge::snap_y(to(p0.y));
        let mut x1 = to(p1.x);
        let mut y1 = Edge::snap_y(to(p1.y));
        let mut winding = 1;
        if y0 > y1 {
            std::mem::swap(&mut x0, &mut x1);
            std::mem::swap(&mut y0, &mut y1);
            winding = -1;
        }
        let dy = fixed_to_fdot6(y1.wrapping_sub(y0));
        if dy == 0 {
            return false;
        }
        let dx = fixed_to_fdot6(x1.wrapping_sub(x0));
        let slope = quick_div(dx, dy);
        let abs_slope = abs32(slope);
        self.x = x0;
        self.dx = slope;
        self.upper_x = x0;
        self.y = y0;
        self.upper_y = y0;
        self.lower_y = y1;
        self.dy = if dx == 0 || slope == 0 {
            MAX_S32
        } else if abs_slope < INVERSE_TABLE_SIZE {
            quick_inverse(abs_slope)
        } else {
            abs32(quick_div(dy, dx))
        };
        self.edge_type = EdgeType::Line;
        self.curve_count = 0;
        self.winding = winding;
        self.curve_shift = 0;
        true
    }

    fn update_line(
        &mut self,
        mut x0: i32,
        mut y0: i32,
        mut x1: i32,
        mut y1: i32,
        slope: i32,
    ) -> bool {
        if y0 > y1 {
            std::mem::swap(&mut x0, &mut x1);
            std::mem::swap(&mut y0, &mut y1);
            self.winding = -self.winding;
        }
        let dx = fixed_to_fdot6(x1.wrapping_sub(x0));
        let dy = fixed_to_fdot6(y1.wrapping_sub(y0));
        if dy == 0 {
            return false;
        }
        let abs_slope = abs32(fixed_to_fdot6(slope));
        self.x = x0;
        self.dx = slope;
        self.upper_x = x0;
        self.y = y0;
        self.upper_y = y0;
        self.lower_y = y1;
        self.dy = if dx == 0 || slope == 0 {
            MAX_S32
        } else if abs_slope < INVERSE_TABLE_SIZE {
            quick_inverse(abs_slope)
        } else {
            abs32(quick_div(dy, dx))
        };
        true
    }

    fn update(&mut self) -> bool {
        if self.curve_count < 0 {
            self.update_cubic()
        } else if self.curve_count > 0 {
            self.update_quadratic()
        } else {
            false
        }
    }

    fn set_quadratic_without_update(&mut self, pts: &[Pt], shift_aa: i32) -> bool {
        let scale = (1_i32 << (shift_aa + 6)) as f32;
        let mut x0 = (pts[0].x * scale) as i32;
        let mut y0 = (pts[0].y * scale) as i32;
        let x1 = (pts[1].x * scale) as i32;
        let y1 = (pts[1].y * scale) as i32;
        let mut x2 = (pts[2].x * scale) as i32;
        let mut y2 = (pts[2].y * scale) as i32;
        let mut winding = 1;
        if y0 > y2 {
            std::mem::swap(&mut x0, &mut x2);
            std::mem::swap(&mut y0, &mut y2);
            winding = -1;
        }
        let top = fdot6_round(y0);
        let bot = fdot6_round(y2);
        if top == bot {
            return false;
        }
        let mut shift = {
            let dx = left_shift(x1, 1).wrapping_sub(x0).wrapping_sub(x2) >> 2;
            let dy = left_shift(y1, 1).wrapping_sub(y0).wrapping_sub(y2) >> 2;
            diff_to_shift(dx, dy, shift_aa)
        };
        if shift == 0 {
            shift = 1;
        } else if shift > MAX_COEFF_SHIFT {
            shift = MAX_COEFF_SHIFT;
        }
        self.winding = winding;
        self.edge_type = EdgeType::Quad;
        self.curve_count = (1_i32 << shift) as i8;
        self.curve_shift = (shift - 1) as u8;

        let a = fdot6_to_fixed_div2(x0.wrapping_sub(x1).wrapping_sub(x1).wrapping_add(x2));
        let b = fdot6_to_fixed(x1.wrapping_sub(x0));
        self.qx = fdot6_to_fixed(x0);
        self.qdx = b.wrapping_add(a >> shift);
        self.qddx = a >> (shift - 1);

        let a = fdot6_to_fixed_div2(y0.wrapping_sub(y1).wrapping_sub(y1).wrapping_add(y2));
        let b = fdot6_to_fixed(y1.wrapping_sub(y0));
        self.qy = fdot6_to_fixed(y0);
        self.qdy = b.wrapping_add(a >> shift);
        self.qddy = a >> (shift - 1);

        self.q_last_x = fdot6_to_fixed(x2);
        self.q_last_y = fdot6_to_fixed(y2);
        true
    }

    fn set_quadratic(&mut self, pts: &[Pt]) -> bool {
        if !self.set_quadratic_without_update(pts, ACCURACY) {
            return false;
        }
        self.qx >>= ACCURACY;
        self.qy >>= ACCURACY;
        self.qdx >>= ACCURACY;
        self.qdy >>= ACCURACY;
        self.qddx >>= ACCURACY;
        self.qddy >>= ACCURACY;
        self.q_last_x >>= ACCURACY;
        self.q_last_y >>= ACCURACY;
        self.qy = Edge::snap_y(self.qy);
        self.q_last_y = Edge::snap_y(self.q_last_y);
        self.edge_type = EdgeType::Quad;
        self.q_snapped_x = self.qx;
        self.q_snapped_y = self.qy;
        self.update_quadratic()
    }

    fn update_quadratic(&mut self) -> bool {
        let mut success = false;
        let mut count = i32::from(self.curve_count);
        let mut oldx = self.qx;
        let mut oldy = self.qy;
        let mut dx = self.qdx;
        let mut dy = self.qdy;
        let shift = i32::from(self.curve_shift);
        let (mut newx, mut newy, mut new_snapped_x, mut new_snapped_y);
        loop {
            let slope;
            count -= 1;
            if count > 0 {
                newx = oldx.wrapping_add(dx >> shift);
                newy = oldy.wrapping_add(dy >> shift);
                if abs32(dy >> shift) >= FIXED1 * 2
                    && (i64::from(abs32(dy)) << 6) > i64::from(abs32(dx))
                {
                    let diff_y = fixed_to_fdot6(newy.wrapping_sub(self.q_snapped_y));
                    slope = if diff_y != 0 {
                        quick_div(fixed_to_fdot6(newx.wrapping_sub(self.q_snapped_x)), diff_y)
                    } else {
                        MAX_S32
                    };
                    new_snapped_y = self.q_last_y.min(fixed_round_to_fixed(newy));
                    new_snapped_x =
                        newx.wrapping_sub(fixed_mul(slope, newy.wrapping_sub(new_snapped_y)));
                } else {
                    new_snapped_y = self.q_last_y.min(Edge::snap_y(newy));
                    new_snapped_x = newx;
                    let diff_y = fixed_to_fdot6(new_snapped_y.wrapping_sub(self.q_snapped_y));
                    slope = if diff_y != 0 {
                        quick_div(fixed_to_fdot6(newx.wrapping_sub(self.q_snapped_x)), diff_y)
                    } else {
                        MAX_S32
                    };
                }
                dx = dx.wrapping_add(self.qddx);
                dy = dy.wrapping_add(self.qddy);
            } else {
                newx = self.q_last_x;
                newy = self.q_last_y;
                new_snapped_y = newy;
                new_snapped_x = newx;
                let diff_y = fixed_to_fdot6(newy.wrapping_sub(self.q_snapped_y));
                slope = if diff_y != 0 {
                    quick_div(fixed_to_fdot6(newx.wrapping_sub(self.q_snapped_x)), diff_y)
                } else {
                    MAX_S32
                };
            }
            if slope < MAX_S32 {
                success = self.update_line(
                    self.q_snapped_x,
                    self.q_snapped_y,
                    new_snapped_x,
                    new_snapped_y,
                    slope,
                );
            }
            oldx = newx;
            oldy = newy;
            if count <= 0 || success {
                break;
            }
        }
        self.qx = newx;
        self.qy = newy;
        self.qdx = dx;
        self.qdy = dy;
        self.q_snapped_x = new_snapped_x;
        self.q_snapped_y = new_snapped_y;
        self.curve_count = count as i8;
        success
    }

    fn set_cubic_without_update(&mut self, pts: &[Pt], shift_aa: i32) -> bool {
        let scale = (1_i32 << (shift_aa + 6)) as f32;
        let mut x0 = (pts[0].x * scale) as i32;
        let mut y0 = (pts[0].y * scale) as i32;
        let mut x1 = (pts[1].x * scale) as i32;
        let mut y1 = (pts[1].y * scale) as i32;
        let mut x2 = (pts[2].x * scale) as i32;
        let mut y2 = (pts[2].y * scale) as i32;
        let mut x3 = (pts[3].x * scale) as i32;
        let mut y3 = (pts[3].y * scale) as i32;
        let mut winding = 1;
        if y0 > y3 {
            std::mem::swap(&mut x0, &mut x3);
            std::mem::swap(&mut x1, &mut x2);
            std::mem::swap(&mut y0, &mut y3);
            std::mem::swap(&mut y1, &mut y2);
            winding = -1;
        }
        let top = fdot6_round(y0);
        let bot = fdot6_round(y3);
        if top == bot {
            return false;
        }
        let mut shift = {
            let dx = cubic_delta_from_line(x0, x1, x2, x3);
            let dy = cubic_delta_from_line(y0, y1, y2, y3);
            diff_to_shift(dx, dy, 2) + 1
        };
        if shift > MAX_COEFF_SHIFT {
            shift = MAX_COEFF_SHIFT;
        }
        let mut up_shift = 6;
        let mut down_shift = shift + up_shift - 10;
        if down_shift < 0 {
            down_shift = 0;
            up_shift = 10 - shift;
        }
        self.winding = winding;
        self.edge_type = EdgeType::Cubic;
        self.curve_count = left_shift(-1, shift) as i8;
        self.curve_shift = shift as u8;
        self.to_fixed_shift = down_shift as u8;

        let b = left_shift(3_i32.wrapping_mul(x1.wrapping_sub(x0)), up_shift);
        let c = left_shift(
            3_i32.wrapping_mul(x0.wrapping_sub(x1).wrapping_sub(x1).wrapping_add(x2)),
            up_shift,
        );
        let d = left_shift(
            x3.wrapping_add(3_i32.wrapping_mul(x1.wrapping_sub(x2)))
                .wrapping_sub(x0),
            up_shift,
        );
        self.cx = fdot6_to_fixed(x0);
        self.cdx = b.wrapping_add(c >> shift).wrapping_add(d >> (2 * shift));
        self.cddx = (2_i64 * i64::from(c) + ((3_i64 * i64::from(d)) >> (shift - 1))) as i32;
        self.cdddx = ((3_i64 * i64::from(d)) >> (shift - 1)) as i32;

        let b = left_shift(3_i32.wrapping_mul(y1.wrapping_sub(y0)), up_shift);
        let c = left_shift(
            3_i32.wrapping_mul(y0.wrapping_sub(y1).wrapping_sub(y1).wrapping_add(y2)),
            up_shift,
        );
        let d = left_shift(
            y3.wrapping_add(3_i32.wrapping_mul(y1.wrapping_sub(y2)))
                .wrapping_sub(y0),
            up_shift,
        );
        self.cy = fdot6_to_fixed(y0);
        self.cdy = b.wrapping_add(c >> shift).wrapping_add(d >> (2 * shift));
        self.cddy = (2_i64 * i64::from(c) + ((3_i64 * i64::from(d)) >> (shift - 1))) as i32;
        self.cdddy = ((3_i64 * i64::from(d)) >> (shift - 1)) as i32;

        self.c_last_x = fdot6_to_fixed(x3);
        self.c_last_y = fdot6_to_fixed(y3);
        true
    }

    fn set_cubic(&mut self, pts: &[Pt]) -> bool {
        if !self.set_cubic_without_update(pts, ACCURACY) {
            return false;
        }
        self.cx >>= ACCURACY;
        self.cy >>= ACCURACY;
        self.cdx >>= ACCURACY;
        self.cdy >>= ACCURACY;
        self.cddx >>= ACCURACY;
        self.cddy >>= ACCURACY;
        self.cdddx >>= ACCURACY;
        self.cdddy >>= ACCURACY;
        self.c_last_x >>= ACCURACY;
        self.c_last_y >>= ACCURACY;
        self.cy = Edge::snap_y(self.cy);
        self.c_snapped_y = self.cy;
        self.c_last_y = Edge::snap_y(self.c_last_y);
        self.edge_type = EdgeType::Cubic;
        self.update_cubic()
    }

    fn update_cubic(&mut self) -> bool {
        let mut success;
        let mut count = i32::from(self.curve_count);
        let mut oldx = self.cx;
        let mut oldy = self.cy;
        let (mut newx, mut newy);
        let ddshift = i32::from(self.curve_shift);
        let dshift = i32::from(self.to_fixed_shift);
        loop {
            count += 1;
            if count < 0 {
                newx = oldx.wrapping_add(self.cdx >> dshift);
                self.cdx = self.cdx.wrapping_add(self.cddx >> ddshift);
                self.cddx = self.cddx.wrapping_add(self.cdddx);

                newy = oldy.wrapping_add(self.cdy >> dshift);
                self.cdy = self.cdy.wrapping_add(self.cddy >> ddshift);
                self.cddy = self.cddy.wrapping_add(self.cdddy);
            } else {
                newx = self.c_last_x;
                newy = self.c_last_y;
            }
            if newy < oldy {
                newy = oldy;
            }
            let mut new_snapped_y = Edge::snap_y(newy);
            if self.c_last_y < new_snapped_y {
                new_snapped_y = self.c_last_y;
                count = 0;
            }
            let slope = if fixed_to_fdot6(new_snapped_y.wrapping_sub(self.c_snapped_y)) == 0 {
                MAX_S32
            } else {
                fdot6_div(
                    fixed_to_fdot6(newx.wrapping_sub(oldx)),
                    fixed_to_fdot6(new_snapped_y.wrapping_sub(self.c_snapped_y)),
                )
            };
            success = self.update_line(oldx, self.c_snapped_y, newx, new_snapped_y, slope);
            oldx = newx;
            oldy = newy;
            self.c_snapped_y = new_snapped_y;
            if count >= 0 || success {
                break;
            }
        }
        self.cx = newx;
        self.cy = newy;
        self.curve_count = count as i8;
        success
    }

    fn keep_continuous_quad(&mut self) {
        self.q_snapped_x = self.x;
        self.q_snapped_y = self.y;
    }

    fn keep_continuous_cubic(&mut self) {
        self.cx = self.x;
        self.c_snapped_y = self.y;
    }
}

fn cheap_distance(dx: i32, dy: i32) -> i32 {
    let mut dx = abs32(dx);
    let dy = abs32(dy);
    if dx > dy {
        dx = dx.wrapping_add(dy >> 1);
    } else {
        dx = dy.wrapping_add(dx >> 1);
    }
    dx
}

fn diff_to_shift(dx: i32, dy: i32, shift_aa: i32) -> i32 {
    let mut dist = cheap_distance(dx, dy);
    dist = dist.wrapping_add(1 << (2 + shift_aa)) >> (3 + shift_aa);
    (32 - (dist as u32).leading_zeros() as i32) >> 1
}

fn fdot6_to_fixed_div2(value: i32) -> i32 {
    left_shift(value, 16 - 6 - 1)
}

fn cubic_delta_from_line(a: i32, b: i32, c: i32, d: i32) -> i32 {
    let one_third = a
        .wrapping_mul(8)
        .wrapping_sub(b.wrapping_mul(15))
        .wrapping_add(c.wrapping_mul(6))
        .wrapping_add(d)
        .wrapping_mul(19)
        >> 9;
    let two_third = a
        .wrapping_add(b.wrapping_mul(6))
        .wrapping_sub(c.wrapping_mul(15))
        .wrapping_add(d.wrapping_mul(8))
        .wrapping_mul(19)
        >> 9;
    abs32(one_third).max(abs32(two_third))
}

// ───────────────────────────── 路径（SkPath / SkPathRaw） ─────────────────────────────

/// `SkPathVerb`。
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Verb {
    Move,
    Line,
    Quad,
    Conic,
    Cubic,
    Close,
}

/// `SkPathFillType`：非零 / 奇偶环绕，是否反向。
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct FillType {
    pub even_odd: bool,
    pub inverse: bool,
}

impl FillType {
    pub const WINDING: FillType = FillType {
        even_odd: false,
        inverse: false,
    };
    pub const EVEN_ODD: FillType = FillType {
        even_odd: true,
        inverse: false,
    };
}

/// 带圆锥曲线的路径，构造语义同 `SkPathBuilder`。
#[derive(Clone, Debug, Default)]
pub struct Path {
    verbs: Vec<Verb>,
    pts: Vec<Pt>,
    weights: Vec<f32>,
    /// `fLastMoveIndex`。
    last_move: usize,
    /// 已知为凸（`fConvexity` 为某个凸方向）：只有空路径上 `addRect` / `addOval` / `addRRect`、
    /// 以及 `SkPath::Oval` / `SkPath::RRect`（`setupIsA`）会记下；之后再起新轮廓即回到未知。
    known_convex: bool,
}

impl Path {
    pub fn new() -> Path {
        Path::default()
    }

    /// `is_empty_or_moves`：没有动词，或只有一个 move。
    fn is_empty_or_moves(&self) -> bool {
        self.verbs.is_empty() || (self.verbs.len() == 1 && self.verbs[0] == Verb::Move)
    }

    /// `SkPathBuilder::ensureMove`：空路径补 (0, 0)，紧跟 close 时补回到上一个起点的 move。
    fn ensure_move(&mut self) {
        match self.verbs.last() {
            None => self.move_to(0., 0.),
            Some(Verb::Close) => {
                let p = self.pts[self.last_move];
                self.move_to(p.x, p.y);
            }
            Some(_) => {}
        }
    }

    /// `SkPathBuilder::moveTo`：连续的 move 只保留最后一个。
    pub fn move_to(&mut self, x: f32, y: f32) {
        if self.verbs.last() == Some(&Verb::Move) {
            if let Some(p) = self.pts.last_mut() {
                *p = Pt { x, y };
            }
        } else {
            self.last_move = self.pts.len();
            self.pts.push(Pt { x, y });
            self.verbs.push(Verb::Move);
            // 新轮廓：fConvexity = kUnknown（kOval / kRRect 的 IsA 也随之失效）。
            self.known_convex = false;
        }
    }

    pub fn line_to(&mut self, x: f32, y: f32) {
        self.ensure_move();
        self.pts.push(Pt { x, y });
        self.verbs.push(Verb::Line);
    }

    pub fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        self.ensure_move();
        self.pts.extend([Pt { x: x1, y: y1 }, Pt { x, y }]);
        self.verbs.push(Verb::Quad);
    }

    /// `SkPathBuilder::conicTo`：权重非正时退化为直线，为 1 时为二次曲线，非有限时为两段直线。
    pub fn conic_to(&mut self, x1: f32, y1: f32, x: f32, y: f32, w: f32) {
        self.ensure_move();
        if w <= 0. {
            self.line_to(x, y);
            return;
        }
        self.pts.extend([Pt { x: x1, y: y1 }, Pt { x, y }]);
        if w == 1. {
            self.verbs.push(Verb::Quad);
        } else if w.is_finite() {
            self.verbs.push(Verb::Conic);
            self.weights.push(w);
        } else {
            self.verbs.extend([Verb::Line, Verb::Line]);
        }
    }

    pub fn cubic_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        self.ensure_move();
        self.pts
            .extend([Pt { x: x1, y: y1 }, Pt { x: x2, y: y2 }, Pt { x, y }]);
        self.verbs.push(Verb::Cubic);
    }

    /// `SkPathBuilder::close`：连续的 close 只保留一个。
    pub fn close(&mut self) {
        if let Some(&last) = self.verbs.last() {
            if last != Verb::Close {
                self.ensure_move();
                self.verbs.push(Verb::Close);
            }
        }
    }

    /// 从 tiny-skia 路径逐动词拷贝（tiny-skia 没有圆锥曲线）。tiny-skia 只公开 `PathVerb` 于
    /// `tiny_skia_path`，这里经其公开的逐段迭代器读取：未开启 auto-close 时它与动词一一对应，
    /// 不插入也不合并任何段，点序与 `points()` 相同。
    pub fn from_tiny(path: &tiny_skia_path::Path) -> Path {
        let mut verbs = Vec::with_capacity(path.len());
        let mut pts = Vec::with_capacity(path.points().len());
        let mut last_move = 0;
        let pt = |p: tiny_skia_path::Point| Pt { x: p.x, y: p.y };
        for seg in path.segments() {
            match seg {
                tiny_skia_path::PathSegment::MoveTo(p) => {
                    last_move = pts.len();
                    verbs.push(Verb::Move);
                    pts.push(pt(p));
                }
                tiny_skia_path::PathSegment::LineTo(p) => {
                    verbs.push(Verb::Line);
                    pts.push(pt(p));
                }
                tiny_skia_path::PathSegment::QuadTo(a, b) => {
                    verbs.push(Verb::Quad);
                    pts.extend([pt(a), pt(b)]);
                }
                tiny_skia_path::PathSegment::CubicTo(a, b, c) => {
                    verbs.push(Verb::Cubic);
                    pts.extend([pt(a), pt(b), pt(c)]);
                }
                tiny_skia_path::PathSegment::Close => verbs.push(Verb::Close),
            }
        }
        Path {
            verbs,
            pts,
            weights: Vec::new(),
            last_move,
            known_convex: false,
        }
    }

    /// `SkPathBuilder::addRect(rect, kCW, index)` → `SkPathRawShapes::Rect`：四角依次为
    /// 左上、右上、右下、左下，从 `index` 起顺时针。
    pub fn add_rect(&mut self, r: [f32; 4], index: usize) {
        let was_empty = self.is_empty_or_moves();
        let p = rect_corners(r);
        let i = index % 4;
        self.move_to(p[i].x, p[i].y);
        for k in 1..4 {
            let q = p[(i + k) % 4];
            self.line_to(q.x, q.y);
        }
        self.close();
        if was_empty {
            self.known_convex = true;
        }
    }

    /// `SkPathBuilder::addOval(oval, kCW, index)` → `set_as_oval`：四个端点为上、右、下、左的
    /// 边中点，控制点取矩形角，权重 √2/2。
    pub fn add_oval(&mut self, r: [f32; 4], index: usize) {
        let was_empty = self.is_empty_or_moves();
        self.push_oval(r, index);
        if was_empty {
            self.known_convex = true;
        }
    }

    fn push_oval(&mut self, r: [f32; 4], index: usize) {
        let o = oval_points(r);
        let c = rect_corners(r);
        let i = index % 4;
        self.move_to(o[i].x, o[i].y);
        for k in 0..4 {
            // SkPath_RectPointIterator(r, kCW, index).next()
            let ctrl = c[(index + k + 1) % 4];
            let end = o[(i + k + 1) % 4];
            self.conic_to(ctrl.x, ctrl.y, end.x, end.y, ROOT2_OVER2);
        }
        self.close();
    }

    /// `SkPathBuilder::addRRect(rrect, kCW, index)`：先按 `SimplifyRRect` 退化为矩形 / 椭圆，
    /// 否则 `set_as_rrect`（四个角无论半径是否为零都写成圆锥曲线）。
    pub fn add_rrect(&mut self, rr: &RRect, index: usize) {
        let index = index % 8;
        match rr.kind {
            RRectType::Empty | RRectType::Rect => return self.add_rect(rr.rect, index.div_ceil(2)),
            RRectType::Oval => return self.add_oval(rr.rect, index / 2),
            _ => {}
        }
        let was_empty = self.is_empty_or_moves();
        let p = rrect_points(rr);
        let c = rect_corners(rr.rect);
        // 顺时针时奇数起点先画圆锥曲线；以圆锥曲线开头时最后一条直线由 close 补上。
        let starts_with_conic = index & 1 == 1;
        let mut rr_i = index;
        let mut rect_i = index / 2;
        let mut next_rr = || {
            rr_i = (rr_i + 1) % 8;
            p[rr_i]
        };
        let mut next_rect = || {
            rect_i = (rect_i + 1) % 4;
            c[rect_i]
        };
        self.move_to(p[index].x, p[index].y);
        if starts_with_conic {
            for _ in 0..3 {
                let ctrl = next_rect();
                let end = next_rr();
                self.conic_to(ctrl.x, ctrl.y, end.x, end.y, ROOT2_OVER2);
                let line = next_rr();
                self.line_to(line.x, line.y);
            }
            let ctrl = next_rect();
            let end = next_rr();
            self.conic_to(ctrl.x, ctrl.y, end.x, end.y, ROOT2_OVER2);
        } else {
            for _ in 0..4 {
                let line = next_rr();
                self.line_to(line.x, line.y);
                let ctrl = next_rect();
                let end = next_rr();
                self.conic_to(ctrl.x, ctrl.y, end.x, end.y, ROOT2_OVER2);
            }
        }
        self.close();
        if was_empty {
            self.known_convex = true;
        }
    }

    /// `SkPath::Rect(r)`（默认 kCW、起点 0）。`SkPathData::Rect` 不记凸性，用时再算。
    pub fn rect(r: [f32; 4]) -> Path {
        let mut path = Path::new();
        path.add_rect(r, 0);
        path.known_convex = false;
        path
    }

    /// `SkPath::Oval(r)`（默认 kCW、起点 1）；`setupIsA` 记为凸。
    pub fn oval(r: [f32; 4]) -> Path {
        let mut path = Path::new();
        path.add_oval(r, 1);
        path
    }

    /// `SkPath::RRect(rr)`（默认 kCW、起点 6）：`SimplifyRRect` 退化时分别为 `SkPath::Rect`
    /// （起点 3）与 `SkPath::Oval`（起点 3）。
    pub fn rrect(rr: &RRect) -> Path {
        let mut path = Path::new();
        path.add_rrect(rr, 6);
        if matches!(rr.kind, RRectType::Empty | RRectType::Rect) {
            path.known_convex = false;
        }
        path
    }
}

/// `SK_ScalarRoot2Over2`（0.707106781f，与 `FRAC_1_SQRT_2` 是同一个 f32）。
const ROOT2_OVER2: f32 = std::f32::consts::FRAC_1_SQRT_2;

/// `SkPath_RectPointIterator` 的四个点。
fn rect_corners(r: [f32; 4]) -> [Pt; 4] {
    [
        Pt { x: r[0], y: r[1] },
        Pt { x: r[2], y: r[1] },
        Pt { x: r[2], y: r[3] },
        Pt { x: r[0], y: r[3] },
    ]
}

/// `SkRect::centerX/centerY`：`sk_float_midpoint`（先转 double 求和再乘 0.5）。
fn midpoint(a: f32, b: f32) -> f32 {
    ((f64::from(a) + f64::from(b)) * 0.5) as f32
}

/// `SkPath_OvalPointIterator` 的四个点。
fn oval_points(r: [f32; 4]) -> [Pt; 4] {
    let cx = midpoint(r[0], r[2]);
    let cy = midpoint(r[1], r[3]);
    [
        Pt { x: cx, y: r[1] },
        Pt { x: r[2], y: cy },
        Pt { x: cx, y: r[3] },
        Pt { x: r[0], y: cy },
    ]
}

/// `SkPath_RRectPointIterator` 的八个点。
fn rrect_points(rr: &RRect) -> [Pt; 8] {
    let [l, t, r, b] = rr.rect;
    let [ul, ur, lr, ll] = rr.radii;
    [
        Pt { x: l + ul[0], y: t },
        Pt { x: r - ur[0], y: t },
        Pt { x: r, y: t + ur[1] },
        Pt { x: r, y: b - lr[1] },
        Pt { x: r - lr[0], y: b },
        Pt { x: l + ll[0], y: b },
        Pt { x: l, y: b - ll[1] },
        Pt { x: l, y: t + ul[1] },
    ]
}

// ───────────────────────────── 圆角矩形（SkRRect） ─────────────────────────────

/// `SkRRect::Type`。
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum RRectType {
    Empty,
    Rect,
    Oval,
    Simple,
    NinePatch,
    Complex,
}

/// `SkRRect`：LTRB 与左上、右上、右下、左下四角的 (x, y) 半径。
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct RRect {
    pub rect: [f32; 4],
    pub radii: [[f32; 2]; 4],
    pub kind: RRectType,
}

/// `clamp_to_zero`：任一分量非正的角整体归零；返回是否四角皆直角。
fn clamp_to_zero(radii: &mut [[f32; 2]; 4]) -> bool {
    let mut all_square = true;
    for r in radii.iter_mut() {
        if r[0] <= 0. || r[1] <= 0. {
            *r = [0., 0.];
        } else {
            all_square = false;
        }
    }
    all_square
}

/// `radii_are_nine_patch`。
fn radii_are_nine_patch(r: &[[f32; 2]; 4]) -> bool {
    r[0][0] == r[3][0] && r[0][1] == r[1][1] && r[1][0] == r[2][0] && r[3][1] == r[2][1]
}

/// `compute_min_scale`（double）。
fn compute_min_scale(rad1: f32, rad2: f32, limit: f64, cur_min: f64) -> f64 {
    let sum = f64::from(rad1) + f64::from(rad2);
    if sum > limit {
        cur_min.min(limit / sum)
    } else {
        cur_min
    }
}

/// `flush_to_zero`：相对另一个半径小到加不上去时清零。
fn flush_to_zero(a: &mut f32, b: &mut f32) {
    if *a + *b == *a {
        *b = 0.;
    } else if *a + *b == *b {
        *a = 0.;
    }
}

/// `nextafterf(x, 0.0f)`。
fn next_toward_zero(x: f32) -> f32 {
    if x == 0. || x.is_nan() {
        x
    } else {
        f32::from_bits(x.to_bits() - 1)
    }
}

/// `SkScaleToSides::AdjustRadii`。
fn adjust_radii(limit: f64, scale: f64, a: &mut f32, b: &mut f32) {
    *a = (f64::from(*a) * scale) as f32;
    *b = (f64::from(*b) * scale) as f32;
    if f64::from(*a + *b) > limit {
        // 较小的一个保持不变，较大的一个取 limit − 较小者，再逐 ulp 收到放得下。
        let a_is_min = (*a).partial_cmp(&*b).is_none_or(|o| o.is_le());
        let new_min = if a_is_min { *a } else { *b };
        let mut new_max = (limit - f64::from(new_min)) as f32;
        while f64::from(new_max + new_min) > limit {
            new_max = next_toward_zero(new_max);
        }
        if a_is_min {
            *b = new_max;
        } else {
            *a = new_max;
        }
    }
}

impl RRect {
    /// `SkRRect::setRectRadii(rect, radii)`。CSS 半径恒有限，`isValid` 在 `scaleRadii` 之后恒真，
    /// 不再重复检查。
    pub fn new(rect: [f32; 4], radii: [[f32; 2]; 4]) -> RRect {
        // initializeRect：先查有限再排序。
        if !rect.iter().all(|v| v.is_finite()) {
            return RRect {
                rect: [0.; 4],
                radii: [[0.; 2]; 4],
                kind: RRectType::Empty,
            };
        }
        let sorted = [
            if rect[2] < rect[0] { rect[2] } else { rect[0] },
            if rect[3] < rect[1] { rect[3] } else { rect[1] },
            if rect[0] < rect[2] { rect[2] } else { rect[0] },
            if rect[1] < rect[3] { rect[3] } else { rect[1] },
        ];
        let square = RRect {
            rect: sorted,
            radii: [[0.; 2]; 4],
            kind: RRectType::Rect,
        };
        if !(sorted[0] < sorted[2] && sorted[1] < sorted[3]) {
            return RRect {
                kind: RRectType::Empty,
                ..square
            };
        }
        if !radii.iter().flatten().all(|v| v.is_finite()) {
            return square;
        }
        let mut rr = RRect { radii, ..square };
        if clamp_to_zero(&mut rr.radii) {
            return square;
        }
        rr.scale_radii();
        rr
    }

    /// `SkRRect::scaleRadii`：W3C「重叠曲线」规则，所有半径按同一比例缩小。
    fn scale_radii(&mut self) {
        let [l, t, r, b] = self.rect;
        let width = f64::from(r) - f64::from(l);
        let height = f64::from(b) - f64::from(t);
        let rd = &mut self.radii;
        let mut scale = 1.0_f64;
        scale = compute_min_scale(rd[0][0], rd[1][0], width, scale);
        scale = compute_min_scale(rd[1][1], rd[2][1], height, scale);
        scale = compute_min_scale(rd[2][0], rd[3][0], width, scale);
        scale = compute_min_scale(rd[3][1], rd[0][1], height, scale);

        let [mut r0, mut r1, mut r2, mut r3] = *rd;
        flush_to_zero(&mut r0[0], &mut r1[0]);
        flush_to_zero(&mut r1[1], &mut r2[1]);
        flush_to_zero(&mut r2[0], &mut r3[0]);
        flush_to_zero(&mut r3[1], &mut r0[1]);
        if scale < 1.0 {
            adjust_radii(width, scale, &mut r0[0], &mut r1[0]);
            adjust_radii(height, scale, &mut r1[1], &mut r2[1]);
            adjust_radii(width, scale, &mut r2[0], &mut r3[0]);
            adjust_radii(height, scale, &mut r3[1], &mut r0[1]);
        }
        *rd = [r0, r1, r2, r3];
        clamp_to_zero(rd);
        self.compute_type();
    }

    /// `SkRRect::computeType`。
    fn compute_type(&mut self) {
        let [l, t, r, b] = self.rect;
        if !(l < r && t < b) {
            self.kind = RRectType::Empty;
            return;
        }
        let rd = &mut self.radii;
        let mut all_equal = true;
        let mut all_square = rd[0][0] == 0. || rd[0][1] == 0.;
        for i in 1..4 {
            if rd[i][0] != 0. && rd[i][1] != 0. {
                all_square = false;
            }
            if rd[i][0] != rd[i - 1][0] || rd[i][1] != rd[i - 1][1] {
                all_equal = false;
            }
        }
        if all_square {
            self.kind = RRectType::Rect;
            return;
        }
        if all_equal {
            // fRect.width() / 2.f：先做 float 减法再除。
            if rd[0][0] >= (r - l) / 2. && rd[0][1] >= (b - t) / 2. {
                self.kind = RRectType::Oval;
                // SkRectPriv::HalfWidth / HalfHeight：sk_float_midpoint(-l, r)。
                let hw = midpoint(-l, r);
                let hh = midpoint(-t, b);
                *rd = [[hw, hh]; 4];
            } else {
                self.kind = RRectType::Simple;
            }
            return;
        }
        self.kind = if radii_are_nine_patch(rd) {
            RRectType::NinePatch
        } else {
            RRectType::Complex
        };
    }

    pub fn is_empty(&self) -> bool {
        self.kind == RRectType::Empty
    }
}

/// 设备坐标下的 `SkPathRaw`。
struct RawPath {
    pts: Vec<Pt>,
    verbs: Vec<Verb>,
    weights: Vec<f32>,
    bounds: [f32; 4],
    fill: FillType,
    convex: bool,
    /// `segmentMasks() == kLine_SegmentMask`。
    lines_only: bool,
}

impl RawPath {
    fn translated(&self, dx: f32, dy: f32) -> Self {
        Self {
            pts: self
                .pts
                .iter()
                .map(|p| Pt {
                    x: p.x + dx,
                    y: p.y + dy,
                })
                .collect(),
            verbs: self.verbs.clone(),
            weights: self.weights.clone(),
            bounds: [
                self.bounds[0] + dx,
                self.bounds[1] + dy,
                self.bounds[2] + dx,
                self.bounds[3] + dy,
            ],
            fill: self.fill,
            convex: self.convex,
            lines_only: self.lines_only,
        }
    }
}

/// 将局部安全坐标瓦片内的光栅输出平移回原始设备坐标，突破 16 位定点数 ±16383 上限。
pub(crate) struct ShiftSink<'a> {
    pub(crate) inner: &'a mut dyn Sink,
    pub(crate) dx: i32,
    pub(crate) dy: i32,
}

impl Sink for ShiftSink<'_> {
    fn blit_h(&mut self, x: i32, y: i32, width: i32) {
        self.inner
            .blit_h(x.wrapping_add(self.dx), y.wrapping_add(self.dy), width);
    }

    fn blit_anti_h(&mut self, x: i32, y: i32, aa: &[u8]) {
        self.inner
            .blit_anti_h(x.wrapping_add(self.dx), y.wrapping_add(self.dy), aa);
    }

    fn blit_v(&mut self, x: i32, y: i32, height: i32, alpha: u8) {
        self.inner.blit_v(
            x.wrapping_add(self.dx),
            y.wrapping_add(self.dy),
            height,
            alpha,
        );
    }

    fn blit_rect(&mut self, x: i32, y: i32, width: i32, height: i32) {
        self.inner.blit_rect(
            x.wrapping_add(self.dx),
            y.wrapping_add(self.dy),
            width,
            height,
        );
    }

    fn blit_mask(&mut self, mask: &blit::MaskRef, clip: &IRect) {
        let shifted_mask = blit::MaskRef {
            buf: mask.buf,
            left: mask.left.wrapping_add(self.dx),
            top: mask.top.wrapping_add(self.dy),
            row_bytes: mask.row_bytes,
        };
        let shifted_clip = IRect {
            l: clip.l.wrapping_add(self.dx),
            t: clip.t.wrapping_add(self.dy),
            r: clip.r.wrapping_add(self.dx),
            b: clip.b.wrapping_add(self.dy),
        };
        self.inner.blit_mask(&shifted_mask, &shifted_clip);
    }

    fn blit_anti_rect(&mut self, x: i32, y: i32, width: i32, height: i32, la: u8, ra: u8) {
        self.inner.blit_anti_rect(
            x.wrapping_add(self.dx),
            y.wrapping_add(self.dy),
            width,
            height,
            la,
            ra,
        );
    }

    fn blit_anti_h2(&mut self, x: i32, y: i32, a0: u8, a1: u8) {
        self.inner
            .blit_anti_h2(x.wrapping_add(self.dx), y.wrapping_add(self.dy), a0, a1);
    }

    fn blit_anti_v2(&mut self, x: i32, y: i32, a0: u8, a1: u8) {
        self.inner
            .blit_anti_v2(x.wrapping_add(self.dx), y.wrapping_add(self.dy), a0, a1);
    }
}

/// `SkMatrix::rectStaysRect`（无透视的仿射矩阵）。
fn rect_stays_rect(ts: &Transform) -> bool {
    if ts.kx == 0. && ts.ky == 0. {
        ts.sx != 0. && ts.sy != 0.
    } else {
        ts.sx == 0. && ts.sy == 0. && ts.kx != 0. && ts.ky != 0.
    }
}

/// `SkPathPriv::TrimmedBounds`：末尾单独的 move 不计入包围盒；含非有限值时失败。
fn trimmed_bounds(pts: &[Pt], verbs: &[Verb]) -> Option<[f32; 4]> {
    let mut n = pts.len();
    if verbs.len() > 1 && verbs.last() == Some(&Verb::Move) {
        n -= 1;
    }
    let mut b = [pts[0].x, pts[0].y, pts[0].x, pts[0].y];
    for p in &pts[..n] {
        b[0] = b[0].min(p.x);
        b[1] = b[1].min(p.y);
        b[2] = b[2].max(p.x);
        b[3] = b[3].max(p.y);
    }
    if !pts[..n].iter().all(|p| p.x.is_finite() && p.y.is_finite()) {
        return None;
    }
    Some(b)
}

impl RawPath {
    /// `skcpu::Draw::drawPath`：单位矩阵直接取原路径；否则 `SkPathData::MakeTransform`——
    /// `SkMatrix::mapPoints`（`Affine_vpts`：`x·sx + y·kx + tx`、`y·sy + x·ky + ty`，加法交换律下
    /// 与此处写法逐位相同；仅缩放平移时 `x·sx + tx`），保持矩形的矩阵取 `mapRect(原包围盒)`，
    /// 否则取映射后点的 `TrimmedBounds`；凸性按 `TransformConvexity` 沿用或在映射后的点上计算。
    fn new(path: &Path, ts: Transform, fill: FillType) -> Option<RawPath> {
        let src = &path.pts;
        let verbs = path.verbs.clone();
        if verbs.is_empty() || src.is_empty() {
            return None;
        }
        let scale_translate = ts.kx == 0. && ts.ky == 0.;
        let map = |p: &Pt| -> Pt {
            if scale_translate {
                Pt {
                    x: p.x * ts.sx + ts.tx,
                    y: p.y * ts.sy + ts.ty,
                }
            } else {
                Pt {
                    x: p.x * ts.sx + p.y * ts.kx + ts.tx,
                    y: p.x * ts.ky + p.y * ts.sy + ts.ty,
                }
            }
        };
        let pts: Vec<Pt> = src.iter().map(map).collect();
        let bounds = if rect_stays_rect(&ts) {
            let b = trimmed_bounds(src, &verbs)?;
            if scale_translate {
                // mapRectScaleTranslate 后 sort。
                let l = b[0] * ts.sx + ts.tx;
                let t = b[1] * ts.sy + ts.ty;
                let r = b[2] * ts.sx + ts.tx;
                let bt = b[3] * ts.sy + ts.ty;
                [l.min(r), t.min(bt), l.max(r), t.max(bt)]
            } else {
                // 90° 旋转类：映射四角后取包围盒；每个输出分量只依赖一个输入分量，等于映射点的极值。
                let corners = [
                    map(&Pt { x: b[0], y: b[1] }),
                    map(&Pt { x: b[2], y: b[1] }),
                    map(&Pt { x: b[2], y: b[3] }),
                    map(&Pt { x: b[0], y: b[3] }),
                ];
                let mut m = [corners[0].x, corners[0].y, corners[0].x, corners[0].y];
                for c in &corners[1..] {
                    m[0] = m[0].min(c.x);
                    m[1] = m[1].min(c.y);
                    m[2] = m[2].max(c.x);
                    m[3] = m[3].max(c.y);
                }
                m
            }
        } else {
            trimmed_bounds(&pts, &verbs)?
        };
        if !bounds.iter().all(|v| v.is_finite()) {
            return None;
        }
        // SkPathData::MakeTransform → SkPathPriv::TransformConvexity，再 raw(kYes) 时补算：
        // 单位矩阵沿用源路径记下的凸性；否则只有「缩放平移 + 源点轴对齐」才保留，
        // 其余回到未知，在映射后的点上重新计算。
        let identity = ts.is_identity();
        let keep = path.known_convex && (identity || (scale_translate && is_axis_aligned(src)));
        let convex = keep || compute_convexity(&pts, &verbs);
        let lines_only = verbs
            .iter()
            .all(|v| matches!(v, Verb::Move | Verb::Line | Verb::Close))
            && verbs.contains(&Verb::Line);
        Some(RawPath {
            pts,
            verbs,
            weights: path.weights.clone(),
            bounds,
            fill,
            convex,
            lines_only,
        })
    }

    /// `SkPathRaw::isRect` → `SkPathPriv::IsRectContour(..., allowPartial = false)`。
    fn is_rect(&self) -> Option<[f32; 4]> {
        is_rect_contour(&self.pts, &self.verbs, self.lines_only)
    }
}

/// `SkPathPriv::IsAxisAligned`：相邻原始点两两共享 x 或 y（不区分轮廓）。
fn is_axis_aligned(pts: &[Pt]) -> bool {
    pts.windows(2).all(|w| w[0].x == w[1].x || w[0].y == w[1].y)
}

fn pts_in_verb(v: Verb) -> usize {
    match v {
        Verb::Move => 1,
        Verb::Line => 1,
        Verb::Quad | Verb::Conic => 2,
        Verb::Cubic => 3,
        Verb::Close => 0,
    }
}

fn cross(a: Pt, b: Pt) -> f32 {
    a.x * b.y - a.y * b.x
}

fn dot(a: Pt, b: Pt) -> f32 {
    a.x * b.x + a.y * b.y
}

fn sub(a: Pt, b: Pt) -> Pt {
    Pt {
        x: a.x - b.x,
        y: a.y - b.y,
    }
}

#[derive(Clone, Copy, PartialEq)]
enum DirChange {
    Unknown,
    Left,
    Right,
    Straight,
    Backwards,
    Invalid,
}

#[derive(Clone, Copy, PartialEq)]
enum FirstDir {
    Cw,
    Ccw,
    Unknown,
}

/// `Convexicator`（SkPathPriv.cpp）。
struct Convexicator {
    first_pt: Pt,
    first_vec: Pt,
    last_pt: Pt,
    last_vec: Pt,
    expected_dir: DirChange,
    first_direction: FirstDir,
    reversals: i32,
}

impl Convexicator {
    fn set_move_pt(&mut self, pt: Pt) {
        self.first_pt = pt;
        self.last_pt = pt;
        self.expected_dir = DirChange::Invalid;
    }

    fn add_pt(&mut self, pt: Pt) -> bool {
        if self.last_pt == pt {
            return true;
        }
        if self.first_pt == self.last_pt
            && self.expected_dir == DirChange::Invalid
            && self.last_vec.x == 0.
            && self.last_vec.y == 0.
        {
            self.last_vec = sub(pt, self.last_pt);
            self.first_vec = self.last_vec;
        } else if !self.add_vec(sub(pt, self.last_pt)) {
            return false;
        }
        self.last_pt = pt;
        true
    }

    fn close(&mut self) -> bool {
        let first = self.first_pt;
        let first_vec = self.first_vec;
        self.add_pt(first) && self.add_vec(first_vec)
    }

    fn direction_change(&self, cur: Pt) -> DirChange {
        let c = cross(self.last_vec, cur);
        if !c.is_finite() {
            return DirChange::Unknown;
        }
        if c == 0. {
            return if dot(self.last_vec, cur) < 0. {
                DirChange::Backwards
            } else {
                DirChange::Straight
            };
        }
        if c > 0. {
            DirChange::Right
        } else {
            DirChange::Left
        }
    }

    fn add_vec(&mut self, cur: Pt) -> bool {
        let dir = self.direction_change(cur);
        match dir {
            DirChange::Left | DirChange::Right => {
                if self.expected_dir == DirChange::Invalid {
                    self.expected_dir = dir;
                    self.first_direction = if dir == DirChange::Right {
                        FirstDir::Cw
                    } else {
                        FirstDir::Ccw
                    };
                } else if dir != self.expected_dir {
                    self.first_direction = FirstDir::Unknown;
                    return false;
                }
                self.last_vec = cur;
            }
            DirChange::Straight => {}
            DirChange::Backwards => {
                self.last_vec = cur;
                self.reversals += 1;
                return self.reversals < 3;
            }
            DirChange::Unknown => return false,
            DirChange::Invalid => {}
        }
        true
    }
}

/// `Convexicator::IsConcaveBySign`。
fn is_concave_by_sign(points: &[Pt]) -> bool {
    if points.len() <= 3 {
        return false;
    }
    let sign = |x: f32| i32::from(x < 0.);
    let mut curr = points[0];
    let first = curr;
    let mut dxes = 0;
    let mut dyes = 0;
    let mut last_sx = 2;
    let mut last_sy = 2;
    // 第一圈走完全部点，第二圈只处理回到首点的那一段。
    let seq = points[1..].iter().copied().chain(std::iter::once(first));
    for p in seq {
        let v = sub(p, curr);
        if !(v.x == 0. && v.y == 0.) {
            if !(v.x.is_finite() && v.y.is_finite()) {
                return true;
            }
            let sx = sign(v.x);
            let sy = sign(v.y);
            dxes += i32::from(sx != last_sx);
            dyes += i32::from(sy != last_sy);
            if dxes > 3 || dyes > 3 {
                return true;
            }
            last_sx = sx;
            last_sy = sy;
        }
        curr = p;
    }
    false
}

/// `SkPathPriv::ComputeConvexity` 是否得到凸（含退化）。
fn compute_convexity(points: &[Pt], verbs: &[Verb]) -> bool {
    // trim_trailing_moves
    let mut vn = verbs.len();
    while vn > 0 && verbs[vn - 1] == Verb::Move {
        vn -= 1;
    }
    let delta = verbs.len() - vn;
    let points = &points[..points.len() - delta];
    let verbs = &verbs[..vn];
    if verbs.is_empty() {
        return true;
    }
    if is_concave_by_sign(points) {
        return false;
    }
    let mut contour_count = 0;
    let mut needs_close = false;
    let mut state = Convexicator {
        first_pt: Pt { x: 0., y: 0. },
        first_vec: Pt { x: 0., y: 0. },
        last_pt: Pt { x: 0., y: 0. },
        last_vec: Pt { x: 0., y: 0. },
        expected_dir: DirChange::Invalid,
        first_direction: FirstDir::Unknown,
        reversals: 0,
    };
    let mut pi = 0_usize;
    for &verb in verbs {
        // SkPathIter：move 给出当前点，其余给出「上一点 + 新点」。
        let seg_start = if verb == Verb::Move {
            pi
        } else {
            pi.wrapping_sub(1)
        };
        let n = pts_in_verb(verb);
        if contour_count == 0 {
            if verb == Verb::Move {
                state.set_move_pt(points[seg_start]);
            } else {
                contour_count += 1;
                needs_close = true;
            }
        }
        if contour_count == 1 {
            if verb == Verb::Close || verb == Verb::Move {
                if !state.close() {
                    return false;
                }
                needs_close = false;
                contour_count += 1;
            } else {
                for i in 1..=n {
                    if !state.add_pt(points[seg_start + i]) {
                        return false;
                    }
                }
            }
        } else if verb != Verb::Move {
            return false;
        }
        pi += n;
    }
    if needs_close && !state.close() {
        return false;
    }
    !(state.first_direction == FirstDir::Unknown && state.reversals >= 3)
}

fn rect_make_dir(dx: f32, dy: f32) -> i32 {
    i32::from(dx != 0.) | (i32::from(dx > 0. || dy > 0.) << 1)
}

/// `SkPathPriv::IsRectContour(pts, verbs, mask, allowPartial = false)`，返回 LTRB。
fn is_rect_contour(pts: &[Pt], verbs: &[Verb], lines_only: bool) -> Option<[f32; 4]> {
    rect_contour(pts, verbs, lines_only).map(|rc| rc.rect)
}

/// `SkPathPriv::RectContour`：矩形、是否闭合（`autoClose`）、方向（顺时针为 true）。
#[derive(Clone, Copy, PartialEq, Debug)]
struct RectContour {
    rect: [f32; 4],
    closed: bool,
    cw: bool,
}

/// `SkPathPriv::IsRectContour` 的完整结果（`SkPath::isRect` 的矩形、闭合与方向）。
fn rect_contour(pts: &[Pt], verbs: &[Verb], lines_only: bool) -> Option<RectContour> {
    if !lines_only || pts.len() < 4 || verbs.len() < 4 {
        return None;
    }
    // trivial_rect
    if pts.len() == 4 && verbs == [Verb::Move, Verb::Line, Verb::Line, Verb::Line, Verb::Close] {
        let v0 = sub(pts[1], pts[0]);
        let v1 = sub(pts[2], pts[1]);
        let v2 = sub(pts[3], pts[2]);
        let v3 = sub(pts[0], pts[3]);
        let aao = |a: Pt, b: Pt| ((a.x == 0.) ^ (b.x == 0.)) & ((a.y == 0.) ^ (b.y == 0.));
        if ((v0.x == 0.) ^ (v0.y == 0.)) & aao(v0, v1) & aao(v1, v2) & aao(v2, v3) {
            let (l, t, r, b) = (pts[0].x, pts[0].y, pts[2].x, pts[2].y);
            return Some(RectContour {
                rect: [l.min(r), t.min(b), l.max(r), t.max(b)],
                closed: true,
                cw: cross(v0, v1) > 0.,
            });
        }
        return None;
    }
    let mut corners = 0;
    let mut line_start = Pt { x: 0., y: 0. };
    let mut first_pt: Option<usize> = None;
    let mut last_pt: Option<usize> = None;
    let mut first_corner = Pt { x: 0., y: 0. };
    let mut third_corner = Pt { x: 0., y: 0. };
    let mut pi = 0_usize;
    let mut directions = [-1_i32; 5];
    let mut closed_or_moved = false;
    let mut auto_close = false;
    for &verb in verbs {
        match verb {
            Verb::Close | Verb::Line => {
                if verb == Verb::Close {
                    auto_close = true;
                } else {
                    last_pt = Some(pi);
                }
                let line_end = if verb == Verb::Close {
                    pts[first_pt?]
                } else {
                    let p = pts[pi];
                    pi += 1;
                    p
                };
                let d = sub(line_end, line_start);
                if d.x != 0. && d.y != 0. {
                    return None;
                }
                if !(d.x.is_finite() && d.y.is_finite()) {
                    return None;
                }
                if line_start == line_end {
                    continue;
                }
                let next_direction = rect_make_dir(d.x, d.y);
                if corners == 0 {
                    directions[0] = next_direction;
                    corners = 1;
                    closed_or_moved = false;
                    line_start = line_end;
                    continue;
                }
                if closed_or_moved {
                    return None;
                }
                if auto_close && next_direction == directions[0] {
                    continue;
                }
                closed_or_moved = auto_close;
                if directions[corners - 1] == next_direction {
                    if corners == 3 && verb == Verb::Line {
                        third_corner = line_end;
                    }
                    line_start = line_end;
                    continue;
                }
                if corners >= 5 {
                    return None;
                }
                directions[corners] = next_direction;
                corners += 1;
                match corners {
                    2 => first_corner = line_start,
                    3 => {
                        if (directions[0] ^ directions[2]) != 2 {
                            return None;
                        }
                        third_corner = line_end;
                    }
                    4 => {
                        if (directions[1] ^ directions[3]) != 2 {
                            return None;
                        }
                    }
                    _ => return None,
                }
                line_start = line_end;
            }
            Verb::Quad | Verb::Conic | Verb::Cubic => return None,
            Verb::Move => {
                if corners == 0 {
                    first_pt = Some(pi);
                } else {
                    let c = sub(pts[first_pt?], pts[last_pt?]);
                    if c.x != 0. && c.y != 0. {
                        return None;
                    }
                }
                line_start = pts[pi];
                pi += 1;
                closed_or_moved = true;
            }
        }
    }
    if !(3..=4).contains(&corners) {
        return None;
    }
    let c = sub(pts[first_pt?], pts[last_pt?]);
    if c.x != 0. && c.y != 0. {
        return None;
    }
    let (a, b) = (first_corner, third_corner);
    Some(RectContour {
        rect: [a.x.min(b.x), a.y.min(b.y), a.x.max(b.x), a.y.max(b.y)],
        closed: auto_close,
        cw: directions[0] == ((directions[1] + 1) & 3),
    })
}

// ───────────────────────────── 建边（SkAnalyticEdgeBuilder） ─────────────────────────────

struct Builder {
    edges: Vec<Edge>,
    list: Vec<usize>,
    can_cull_to_the_right: bool,
}

#[derive(PartialEq)]
enum Combine {
    No,
    Partial,
    Total,
}

impl Builder {
    fn combine_vertical(&mut self, edge: &Edge, last_i: usize) -> Combine {
        let approx = |a: i32, b: i32| abs32(a.wrapping_sub(b)) < 0x100;
        let last = &mut self.edges[last_i];
        if last.edge_type != EdgeType::Line || last.dx != 0 || edge.x != last.x {
            return Combine::No;
        }
        if edge.winding == last.winding {
            if edge.lower_y == last.upper_y {
                last.upper_y = edge.upper_y;
                last.y = last.upper_y;
                return Combine::Partial;
            }
            if approx(edge.upper_y, last.lower_y) {
                last.lower_y = edge.lower_y;
                return Combine::Partial;
            }
            return Combine::No;
        }
        if !self.can_cull_to_the_right {
            return Combine::No;
        }
        if approx(edge.upper_y, last.upper_y) {
            if approx(edge.lower_y, last.lower_y) {
                return Combine::Total;
            }
            if edge.lower_y < last.lower_y {
                last.upper_y = edge.lower_y;
                last.y = last.upper_y;
                return Combine::Partial;
            }
            last.upper_y = last.lower_y;
            last.y = last.upper_y;
            last.lower_y = edge.lower_y;
            last.winding = edge.winding;
            return Combine::Partial;
        }
        if approx(edge.lower_y, last.lower_y) {
            if edge.upper_y > last.upper_y {
                last.lower_y = edge.upper_y;
                return Combine::Partial;
            }
            last.lower_y = last.upper_y;
            last.upper_y = edge.upper_y;
            last.y = last.upper_y;
            last.winding = edge.winding;
            return Combine::Partial;
        }
        Combine::No
    }

    fn push(&mut self, e: Edge) {
        self.edges.push(e);
        self.list.push(self.edges.len() - 1);
    }
}

/// `SkEdgeBuilder` 的虚函数部分：解析式边（`SkAnalyticEdgeBuilder`，本文件）与基本边
/// （`SkBasicEdgeBuilder`，`scan.rs`）共用 `build` / `buildPoly` 的路径遍历与几何裁剪。
trait EdgeSink {
    /// `fCanCullToTheRight`（凸路径为 false）。
    fn can_cull_to_the_right(&self) -> bool;
    fn add_line(&mut self, p0: Pt, p1: Pt);
    fn add_quad(&mut self, pts: &[Pt]);
    fn add_cubic(&mut self, pts: &[Pt]);
    /// 裁剪输出含非有限点时整批作废（`return rec.fIsFinite ? fList.size() : 0`）。
    fn clear(&mut self);
}

impl EdgeSink for Builder {
    fn can_cull_to_the_right(&self) -> bool {
        self.can_cull_to_the_right
    }

    fn add_line(&mut self, p0: Pt, p1: Pt) {
        let mut edge = Edge::new();
        if edge.set_line(p0, p1) {
            let vertical = edge.dx == 0 && edge.edge_type == EdgeType::Line;
            let last = self.list.last().copied();
            let combine = match last {
                Some(last) if vertical => self.combine_vertical(&edge, last),
                _ => Combine::No,
            };
            match combine {
                Combine::Total => {
                    self.list.pop();
                }
                Combine::Partial => {}
                Combine::No => self.push(edge),
            }
        }
    }

    fn add_quad(&mut self, pts: &[Pt]) {
        let mut edge = Edge::new();
        if edge.set_quadratic(pts) {
            self.push(edge);
        }
    }

    fn add_cubic(&mut self, pts: &[Pt]) {
        let mut edge = Edge::new();
        if edge.set_cubic(pts) {
            self.push(edge);
        }
    }

    fn clear(&mut self) {
        self.edges.clear();
        self.list.clear();
    }
}

/// `SkPathEdgeIter` 产出的一段（每条轮廓自动以直线闭合）。
#[derive(Clone, Copy)]
enum PathEdge {
    Line([Pt; 2]),
    Quad([Pt; 3]),
    Conic([Pt; 3], f32),
    Cubic([Pt; 4]),
}

/// `SkPathEdgeIter`：按动词顺序列出各段，未闭合的轮廓在下一个 move 或末尾补闭合线。
fn path_edges(raw: &RawPath) -> Vec<PathEdge> {
    let pts = &raw.pts;
    let mut out = Vec::new();
    let mut pi = 0_usize;
    let mut wi = 0_usize;
    let mut move_i = 0_usize;
    let mut needs_close = false;
    for &verb in &raw.verbs {
        match verb {
            Verb::Move => {
                if needs_close {
                    out.push(PathEdge::Line([pts[pi - 1], pts[move_i]]));
                    needs_close = false;
                }
                move_i = pi;
                pi += 1;
            }
            Verb::Close => {
                if needs_close {
                    out.push(PathEdge::Line([pts[pi - 1], pts[move_i]]));
                    needs_close = false;
                }
            }
            Verb::Line => {
                needs_close = true;
                out.push(PathEdge::Line([pts[pi - 1], pts[pi]]));
                pi += 1;
            }
            Verb::Quad => {
                needs_close = true;
                out.push(PathEdge::Quad([pts[pi - 1], pts[pi], pts[pi + 1]]));
                pi += 2;
            }
            Verb::Conic => {
                needs_close = true;
                let w = raw.weights.get(wi).copied().unwrap_or(1.);
                wi += 1;
                out.push(PathEdge::Conic([pts[pi - 1], pts[pi], pts[pi + 1]], w));
                pi += 2;
            }
            Verb::Cubic => {
                needs_close = true;
                out.push(PathEdge::Cubic([
                    pts[pi - 1],
                    pts[pi],
                    pts[pi + 1],
                    pts[pi + 2],
                ]));
                pi += 3;
            }
        }
    }
    if needs_close {
        out.push(PathEdge::Line([pts[pi - 1], pts[move_i]]));
    }
    out
}

/// `SkEdgeBuilder::buildEdges` 的圆锥曲线转二次容差 `kConicTol`。
const CONIC_TOL: f32 = 0.25;

/// `SkEdgeBuilder::recoverClip`：整数裁剪矩形转浮点。
fn recover_clip(c: &IRect) -> clip::Clip {
    [c.l as f32, c.t as f32, c.r as f32, c.b as f32]
}

/// `handle_quad`：按 y 极值切分后逐段建边。
fn handle_quad<B: EdgeSink>(b: &mut B, src: &[Pt; 3]) {
    let mut mono = [Pt { x: 0., y: 0. }; 5];
    let n = chop_quad_at_y_extrema(src, &mut mono);
    for i in 0..=n {
        b.add_quad(&mono[i * 2..i * 2 + 3]);
    }
}

/// `SkEdgeBuilder::buildPoly`：全是直线时的建边（有裁剪时逐条 `SkLineClipper::ClipLine`）。
fn build_poly<B: EdgeSink>(b: &mut B, raw: &RawPath, iclip: Option<&IRect>) {
    let edges = path_edges(raw);
    let clip = iclip.map(recover_clip);
    for e in edges {
        let PathEdge::Line(p) = e else {
            continue;
        };
        match &clip {
            Some(c) => {
                let mut lines = [Pt { x: 0., y: 0. }; clip::LINE_MAX_POINTS];
                let n = clip::clip_line(&p, c, &mut lines, b.can_cull_to_the_right());
                for i in 0..n {
                    b.add_line(lines[i], lines[i + 1]);
                }
            }
            None => b.add_line(p[0], p[1]),
        }
    }
}

/// `SkEdgeBuilder::build`：有裁剪时经 `SkEdgeClipper::ClipPath`（任一输出点非有限则整条路径
/// 不建边），否则直接按段建边。
fn build<B: EdgeSink>(b: &mut B, raw: &RawPath, iclip: Option<&IRect>) {
    let edges = path_edges(raw);
    if let Some(c) = iclip {
        let clip_rect = recover_clip(c);
        let mut clipper = clip::EdgeClipper::new(b.can_cull_to_the_right());
        let mut finite = true;
        let mut consume = |b: &mut B, clipper: &clip::EdgeClipper| {
            for seg in &clipper.segs {
                let pts: &[Pt] = match seg {
                    clip::Seg::Line(p) => p,
                    clip::Seg::Quad(p) => p,
                    clip::Seg::Cubic(p) => p,
                };
                if !pts.iter().all(|p| p.x.is_finite() && p.y.is_finite()) {
                    finite = false;
                    return;
                }
                match seg {
                    clip::Seg::Line(p) => b.add_line(p[0], p[1]),
                    clip::Seg::Quad(p) => b.add_quad(p),
                    clip::Seg::Cubic(p) => b.add_cubic(p),
                }
            }
        };
        for e in edges {
            match e {
                PathEdge::Line(p) => {
                    if clipper.clip_line(p[0], p[1], &clip_rect) {
                        consume(b, &clipper);
                    }
                }
                PathEdge::Quad(p) => {
                    if clipper.clip_quad(&p, &clip_rect) {
                        consume(b, &clipper);
                    }
                }
                PathEdge::Conic(p, w) => {
                    let quads = clip::conic_to_quads(&p, w, CONIC_TOL);
                    for q in quads.windows(3).step_by(2) {
                        if clipper.clip_quad(&[q[0], q[1], q[2]], &clip_rect) {
                            consume(b, &clipper);
                        }
                    }
                }
                PathEdge::Cubic(p) => {
                    if clipper.clip_cubic(&p, &clip_rect) {
                        consume(b, &clipper);
                    }
                }
            }
        }
        if !finite {
            b.clear();
        }
        return;
    }
    for e in edges {
        match e {
            PathEdge::Line(p) => b.add_line(p[0], p[1]),
            PathEdge::Quad(p) => handle_quad(b, &p),
            PathEdge::Conic(p, w) => {
                let quads = clip::conic_to_quads(&p, w, CONIC_TOL);
                for q in quads.windows(3).step_by(2) {
                    handle_quad(b, &[q[0], q[1], q[2]]);
                }
            }
            PathEdge::Cubic(p) => {
                let mut mono = [Pt { x: 0., y: 0. }; 10];
                let n = chop_cubic_at_y_extrema(&p, &mut mono);
                for i in 0..=n {
                    b.add_cubic(&mono[i * 3..i * 3 + 4]);
                }
            }
        }
    }
}

/// `SkEdgeBuilder::buildEdges(raw, shiftedClip)`：纯直线走 `buildPoly`，否则 `build`。
/// 调用方按 `!isKnownToBeConvex` 设好 `fCanCullToTheRight`（凸路径不能剔除右侧边）。
fn build_edges_with<B: EdgeSink>(b: &mut B, raw: &RawPath, iclip: Option<&IRect>) {
    if raw.lines_only {
        build_poly(b, raw, iclip);
    } else {
        build(b, raw, iclip);
    }
}

/// 解析式边的 `buildEdges`。
fn build_edges(raw: &RawPath, iclip: Option<&IRect>) -> Builder {
    let mut b = Builder {
        edges: Vec::new(),
        list: Vec::new(),
        can_cull_to_the_right: !raw.convex,
    };
    build_edges_with(&mut b, raw, iclip);
    b
}

// ───────────────────────────── SkTQSort（introsort） ─────────────────────────────

fn tqsort(v: &mut [usize], lt: &dyn Fn(usize, usize) -> bool) {
    let n = v.len();
    if n <= 1 {
        return;
    }
    let value = (n - 1) as u32;
    let depth = 2 * (32 - (value - 1).leading_zeros() as i32);
    intro_sort(depth, v, lt);
}

fn intro_sort(mut depth: i32, v: &mut [usize], lt: &dyn Fn(usize, usize) -> bool) {
    let mut left = 0_usize;
    let mut count = v.len();
    loop {
        if count <= 32 {
            insertion_sort(&mut v[left..left + count], lt);
            return;
        }
        if depth == 0 {
            heap_sort(&mut v[left..left + count], lt);
            return;
        }
        depth -= 1;
        let middle = (count - 1) >> 1;
        let pivot = partition(&mut v[left..left + count], middle, lt);
        intro_sort(depth, &mut v[left..left + pivot], lt);
        left += pivot + 1;
        count -= pivot + 1;
    }
}

fn insertion_sort(a: &mut [usize], lt: &dyn Fn(usize, usize) -> bool) {
    for next in 1..a.len() {
        if !lt(a[next], a[next - 1]) {
            continue;
        }
        let insert = a[next];
        let mut hole = next;
        loop {
            a[hole] = a[hole - 1];
            hole -= 1;
            if !(0 < hole && lt(insert, a[hole - 1])) {
                break;
            }
        }
        a[hole] = insert;
    }
}

fn partition(a: &mut [usize], pivot: usize, lt: &dyn Fn(usize, usize) -> bool) -> usize {
    let right = a.len() - 1;
    let pivot_value = a[pivot];
    a.swap(pivot, right);
    let mut new_pivot = 0;
    for left in 0..right {
        if lt(a[left], pivot_value) {
            a.swap(left, new_pivot);
            new_pivot += 1;
        }
    }
    a.swap(new_pivot, right);
    new_pivot
}

fn heap_sift_down(
    a: &mut [usize],
    mut root: usize,
    bottom: usize,
    lt: &dyn Fn(usize, usize) -> bool,
) {
    let x = a[root - 1];
    let mut child = root << 1;
    while child <= bottom {
        if child < bottom && lt(a[child - 1], a[child]) {
            child += 1;
        }
        if lt(x, a[child - 1]) {
            a[root - 1] = a[child - 1];
            root = child;
            child = root << 1;
        } else {
            break;
        }
    }
    a[root - 1] = x;
}

fn heap_sift_up(
    a: &mut [usize],
    mut root: usize,
    bottom: usize,
    lt: &dyn Fn(usize, usize) -> bool,
) {
    let x = a[root - 1];
    let start = root;
    let mut j = root << 1;
    while j <= bottom {
        if j < bottom && lt(a[j - 1], a[j]) {
            j += 1;
        }
        a[root - 1] = a[j - 1];
        root = j;
        j = root << 1;
    }
    j = root >> 1;
    while j >= start {
        if lt(a[j - 1], x) {
            a[root - 1] = a[j - 1];
            root = j;
            j = root >> 1;
        } else {
            break;
        }
    }
    a[root - 1] = x;
}

fn heap_sort(a: &mut [usize], lt: &dyn Fn(usize, usize) -> bool) {
    let count = a.len();
    let mut i = count >> 1;
    while i > 0 {
        heap_sift_down(a, i, count, lt);
        i -= 1;
    }
    let mut i = count - 1;
    while i > 0 {
        a.swap(0, i);
        heap_sift_up(a, 1, i, lt);
        i -= 1;
    }
}

// ───────────────────────────── A8 设备（SkA8_Blitter，SrcOver，alpha 255） ─────────────────────────────

fn div255(prod: u32) -> u8 {
    (((prod + 128) * 257) >> 16) as u8
}

fn srcover(src: u8, dst: u8) -> u8 {
    src.wrapping_add(div255(u32::from(255 - src) * u32::from(dst)))
}

/// 目标 A8 位图（`SkA8_Blitter`，SrcOver，画笔 alpha 255）；`ox`、`oy` 为左上角设备坐标。
struct Device {
    px: Vec<u8>,
    ox: i32,
    oy: i32,
    w: i32,
    h: i32,
}

impl Device {
    fn new(r: IRect) -> Device {
        let (w, h) = (r.width().max(0), r.height().max(0));
        Device {
            px: vec![0; w as usize * h as usize],
            ox: r.l,
            oy: r.t,
            w,
            h,
        }
    }

    fn at(&mut self, x: i32, y: i32) -> Option<&mut u8> {
        let (x, y) = (x.wrapping_sub(self.ox), y.wrapping_sub(self.oy));
        if x < 0 || y < 0 || x >= self.w || y >= self.h {
            return None;
        }
        self.px.get_mut(y as usize * self.w as usize + x as usize)
    }

    /// `fBWProc` 单像素：`srcover_p(255, d)`。
    fn bw(&mut self, x: i32, y: i32) {
        if let Some(d) = self.at(x, y) {
            *d = srcover(255, *d);
        }
    }

    /// `fAAProc` 单像素（canFoldAA）：`src = div255(255 * aa)`，再 `srcover_p`。
    fn aa(&mut self, x: i32, y: i32, aa: u8) {
        let s = div255(255 * u32::from(aa));
        if let Some(d) = self.at(x, y) {
            *d = srcover(s, *d);
        }
    }
}

impl Sink for Device {
    fn blit_h(&mut self, x: i32, y: i32, width: i32) {
        for i in 0..width.max(0) {
            self.bw(x.wrapping_add(i), y);
        }
    }

    /// `blitAntiH(x, y, antialias[], runs[])`：逐游程按 0xFF / 0 / 其它分别处理，逐像素等价。
    fn blit_anti_h(&mut self, x: i32, y: i32, aa: &[u8]) {
        for (i, &a) in aa.iter().enumerate() {
            let xi = x.wrapping_add(i as i32);
            if a == 0xFF {
                self.bw(xi, y);
            } else if a != 0 {
                self.aa(xi, y, a);
            }
        }
    }

    fn blit_v(&mut self, x: i32, y: i32, height: i32, aa: u8) {
        if aa == 0xFF {
            for j in 0..height.max(0) {
                self.bw(x, y.wrapping_add(j));
            }
        } else if aa != 0 {
            for j in 0..height.max(0) {
                self.aa(x, y.wrapping_add(j), aa);
            }
        }
    }

    fn blit_rect(&mut self, x: i32, y: i32, width: i32, height: i32) {
        for j in 0..height.max(0) {
            self.blit_h(x, y.wrapping_add(j), width);
        }
    }

    /// `SkA8_Blitter::blitMask`（A8 掩码）：`d = div255((255 − m)·d + m·srcover(255, d))`。
    fn blit_mask(&mut self, mask: &MaskRef, clip: &IRect) {
        for y in clip.t..clip.b {
            for x in clip.l..clip.r {
                let m = mask.get(x, y);
                if let Some(d) = self.at(x, y) {
                    let one = srcover(255, *d);
                    *d = div255(u32::from(255 - m) * u32::from(*d) + u32::from(m) * u32::from(one));
                }
            }
        }
    }
}

// ───────────────────────────── 累加 blitter ─────────────────────────────

/// `MaskAdditiveBlitter::kMAX_WIDTH` / `kMAX_STORAGE`。
const MASK_MAX_WIDTH: i32 = 32;
const MASK_MAX_STORAGE: i64 = 1024;
/// `uint32_t fStorage[(kMAX_STORAGE >> 2) + 2]` 的字节数。
const MASK_STORAGE_BYTES: usize = (((MASK_MAX_STORAGE >> 2) + 2) * 4) as usize;

/// `MaskAdditiveBlitter`：掩码像素从 `fStorage + 1` 开始、行距为 `ir.width()`（不对齐），
/// 所以越界一格的写入会落到相邻行——这里用平铺缓冲区如实复现。
struct MaskBlitter {
    buf: Vec<u8>,
    left: i32,
    top: i32,
    row_bytes: i32,
    clip: IRect,
}

impl MaskBlitter {
    fn can_handle_rect(bounds: &IRect) -> bool {
        let width = bounds.width();
        if width > MASK_MAX_WIDTH {
            return false;
        }
        let rb = i64::from(width.wrapping_add(3) & !3);
        let storage = rb * i64::from(bounds.height());
        width <= MASK_MAX_WIDTH && storage <= MASK_MAX_STORAGE
    }

    /// `getRow(y)` 对应的指针（相对 `fStorage` 的字节偏移，`row[x]` 即 `base + x`）。
    fn row(&self, y: i32) -> isize {
        1 + (y as isize - self.top as isize) * self.row_bytes as isize - self.left as isize
    }

    fn at(&mut self, idx: isize) -> Option<&mut u8> {
        if idx < 0 {
            return None;
        }
        self.buf.get_mut(idx as usize)
    }

    fn blit_v(&mut self, x: i32, y: i32, height: i32, alpha: u8) {
        if alpha == 0 {
            return;
        }
        let mut row = self.row(y);
        for _ in 0..height {
            if let Some(p) = self.at(row + x as isize) {
                *p = alpha;
            }
            row += self.row_bytes as isize;
        }
    }

    fn blit_rect(&mut self, x: i32, y: i32, width: i32, height: i32) {
        let mut row = self.row(y);
        for _ in 0..height {
            for i in 0..width {
                if let Some(p) = self.at(row + x.wrapping_add(i) as isize) {
                    *p = 0xFF;
                }
            }
            row += self.row_bytes as isize;
        }
    }

    fn blit_anti_rect(&mut self, x: i32, y: i32, width: i32, height: i32, la: u8, ra: u8) {
        self.blit_v(x, y, height, la);
        self.blit_v(x.wrapping_add(1).wrapping_add(width), y, height, ra);
        self.blit_rect(x.wrapping_add(1), y, width, height);
    }

    /// 析构时的 `fRealBlitter->blitMask(fMask, fClipRect)`。
    fn finish(&self, dev: &mut dyn Sink) {
        let mask = MaskRef {
            buf: &self.buf,
            left: self.left,
            top: self.top,
            row_bytes: self.row_bytes,
        };
        dev.blit_mask(&mask, &self.clip);
    }
}

/// `RunBasedAdditiveBlitter` / `SafeRLEAdditiveBlitter`：游程缓冲逐像素等价地表示为一行 alpha。
struct RleBlitter {
    safe: bool,
    left: i32,
    width: i32,
    top: i32,
    curr_y: i32,
    alpha: Vec<u8>,
}

impl RleBlitter {
    /// 反向填充时用裁剪矩形（可能画到 `ir` 之外），否则用 `ir ∩ clip`。
    fn new(ir: &IRect, clip: &IRect, safe: bool, inverse: bool) -> RleBlitter {
        let empty = IRect {
            l: 0,
            t: 0,
            r: 0,
            b: 0,
        };
        let sect = if inverse {
            *clip
        } else {
            ir.intersect(clip).unwrap_or(empty)
        };
        let width = sect.width();
        RleBlitter {
            safe,
            left: sect.l,
            width,
            top: sect.t,
            curr_y: sect.t.wrapping_sub(1),
            alpha: vec![0; usize::try_from(width).unwrap_or(0) + 1],
        }
    }

    fn check(&self, x: i32, width: i32) -> bool {
        x >= 0 && width >= 0 && i64::from(x) + i64::from(width) <= i64::from(self.width)
    }

    fn flush(&mut self, dev: &mut dyn Sink) {
        if self.curr_y >= self.top {
            let w = usize::try_from(self.width).unwrap_or(0);
            // snapAlpha
            for a in &mut self.alpha[..w] {
                *a = if *a > 247 {
                    0xFF
                } else if *a < 8 {
                    0
                } else {
                    *a
                };
            }
            if self.alpha[..w].iter().any(|&a| a != 0) {
                dev.blit_anti_h(self.left, self.curr_y, &self.alpha[..w]);
            }
            self.alpha.fill(0);
            self.curr_y = self.top.wrapping_sub(1);
        }
    }

    fn check_y(&mut self, dev: &mut dyn Sink, y: i32) {
        if y != self.curr_y {
            self.flush(dev);
            self.curr_y = y;
        }
    }

    fn add(&mut self, i: i32, delta: u8) {
        let a = &mut self.alpha[i as usize];
        if self.safe {
            safely_add_alpha(a, delta);
        } else {
            add_alpha(a, delta);
        }
    }

    fn blit_anti_h_arr(&mut self, dev: &mut dyn Sink, x: i32, y: i32, aa: &[u8]) {
        self.check_y(dev, y);
        let mut x = x.wrapping_sub(self.left);
        let mut len = aa.len() as i32;
        let mut off = 0_i32;
        if x < 0 {
            len = len.wrapping_add(x);
            off = x.wrapping_neg();
            x = 0;
        }
        len = len.min(self.width.wrapping_sub(x));
        if len <= 0 {
            return;
        }
        for i in 0..len {
            self.add(x + i, aa[(off + i) as usize]);
        }
    }

    fn blit_anti_h1(&mut self, dev: &mut dyn Sink, x: i32, y: i32, alpha: u8) {
        self.check_y(dev, y);
        let x = x.wrapping_sub(self.left);
        if self.check(x, 1) {
            self.add(x, alpha);
        }
    }

    fn blit_anti_hw(&mut self, dev: &mut dyn Sink, x: i32, y: i32, width: i32, alpha: u8) {
        self.check_y(dev, y);
        let mut x = x.wrapping_sub(self.left);
        let mut width = width;
        if x < 0 {
            width = width.wrapping_add(x);
            x = 0;
        }
        width = width.min(self.width.wrapping_sub(x));
        if width <= 0 {
            return;
        }
        if self.check(x, width) {
            for i in 0..width {
                self.add(x + i, alpha);
            }
        }
    }
}

enum Additive {
    Mask(MaskBlitter),
    Rle(RleBlitter),
}

/// `AdditiveBlitter` 及其「真实 blitter」（`getRealBlitter()`）。
struct Blit<'a> {
    dev: &'a mut dyn Sink,
    add: Additive,
}

impl Blit<'_> {
    fn mask_row(&self, y: i32) -> Option<isize> {
        match &self.add {
            Additive::Mask(m) => Some(m.row(y)),
            Additive::Rle(_) => None,
        }
    }

    fn mask_px(&mut self, idx: isize) -> Option<&mut u8> {
        match &mut self.add {
            Additive::Mask(m) => m.at(idx),
            Additive::Rle(_) => None,
        }
    }

    /// 虚函数 `blitAntiH(x, y, alpha)`。
    fn anti_h1(&mut self, x: i32, y: i32, alpha: u8) {
        match &mut self.add {
            Additive::Mask(m) => {
                let idx = m.row(y) + x as isize;
                if let Some(p) = m.at(idx) {
                    add_alpha(p, alpha);
                }
            }
            Additive::Rle(r) => r.blit_anti_h1(self.dev, x, y, alpha),
        }
    }

    /// 虚函数 `blitAntiH(x, y, width, alpha)`。
    fn anti_hw(&mut self, x: i32, y: i32, width: i32, alpha: u8) {
        match &mut self.add {
            Additive::Mask(m) => {
                let row = m.row(y);
                for i in 0..width {
                    if let Some(p) = m.at(row + x.wrapping_add(i) as isize) {
                        add_alpha(p, alpha);
                    }
                }
            }
            Additive::Rle(r) => r.blit_anti_hw(self.dev, x, y, width, alpha),
        }
    }

    /// 虚函数 `blitAntiH(x, y, antialias[], len)`（掩码版 SK_ABORT，调用方不会走到）。
    fn anti_h_arr(&mut self, x: i32, y: i32, aa: &[u8]) {
        if let Additive::Rle(r) = &mut self.add {
            r.blit_anti_h_arr(self.dev, x, y, aa);
        }
    }

    fn real_blit_v(&mut self, x: i32, y: i32, height: i32, alpha: u8) {
        match &mut self.add {
            Additive::Mask(m) => m.blit_v(x, y, height, alpha),
            Additive::Rle(_) => self.dev.blit_v(x, y, height, alpha),
        }
    }

    /// `getRealBlitter()->blitRect`（掩码版返回自身）。
    fn real_blit_rect(&mut self, x: i32, y: i32, width: i32, height: i32) {
        match &mut self.add {
            Additive::Mask(m) => m.blit_rect(x, y, width, height),
            Additive::Rle(_) => self.dev.blit_rect(x, y, width, height),
        }
    }

    fn real_blit_anti_rect(&mut self, x: i32, y: i32, w: i32, h: i32, la: u8, ra: u8) {
        match &mut self.add {
            Additive::Mask(m) => m.blit_anti_rect(x, y, w, h, la, ra),
            Additive::Rle(_) => self.dev.blit_anti_rect(x, y, w, h, la, ra),
        }
    }

    /// 掩码版的 `blitH` / `blitAntiH(runs)` / `blitAntiH2` 只有 SkDEBUGFAIL（release 下空操作）。
    fn real_blit_h(&mut self, x: i32, y: i32, w: i32) {
        if let Additive::Rle(_) = self.add {
            self.dev.blit_h(x, y, w);
        }
    }

    fn real_blit_anti_h(&mut self, x: i32, y: i32, aa: &[u8]) {
        if let Additive::Rle(_) = self.add {
            self.dev.blit_anti_h(x, y, aa);
        }
    }

    fn real_blit_anti_h2(&mut self, x: i32, y: i32, a0: u8, a1: u8) {
        if let Additive::Rle(_) = self.add {
            self.dev.blit_anti_h2(x, y, a0, a1);
        }
    }

    fn flush_if_y_changed(&mut self, y: i32, next_y: i32) {
        if let Additive::Rle(r) = &mut self.add {
            if fixed_floor_to_int(y) != fixed_floor_to_int(next_y) {
                r.flush(self.dev);
            }
        }
    }

    fn finish(self) {
        let Blit { dev, add } = self;
        match add {
            Additive::Mask(m) => m.finish(dev),
            Additive::Rle(mut r) => r.flush(dev),
        }
    }
}

// ───────────────────────────── 覆盖率计算（SkScan_AAAPath.cpp） ─────────────────────────────

fn trapezoid_to_alpha(l1: i32, l2: i32) -> u8 {
    let area = l1.wrapping_add(l2) / 2;
    (area >> 8) as u8
}

fn partial_triangle_to_alpha(a: i32, b: i32) -> u8 {
    let area = (a >> 11).wrapping_mul(a >> 11).wrapping_mul(b >> 11);
    ((area >> 8) & 0xFF) as u8
}

/// `get_partial_alpha(SkAlpha, SkFixed)`。
fn partial_alpha_fixed(alpha: u8, partial_height: i32) -> u8 {
    fixed_round_to_int(i32::from(alpha).wrapping_mul(partial_height)) as u8
}

/// `get_partial_alpha(SkAlpha, SkAlpha)`。
fn partial_alpha(alpha: u8, full_alpha: u8) -> u8 {
    ((u32::from(alpha) * u32::from(full_alpha)) >> 8) as u8
}

fn fixed_to_alpha(f: i32) -> u8 {
    partial_alpha_fixed(0xFF, f)
}

fn approximate_intersection(mut l1: i32, mut r1: i32, mut l2: i32, mut r2: i32) -> i32 {
    if l1 > r1 {
        std::mem::swap(&mut l1, &mut r1);
    }
    if l2 > r2 {
        std::mem::swap(&mut l2, &mut r2);
    }
    l1.max(l2).wrapping_add(r1.min(r2)) / 2
}

fn set_alpha(buf: &mut [u8], i: isize, v: u8) {
    if i >= 0 {
        if let Some(p) = buf.get_mut(i as usize) {
            *p = v;
        }
    }
}

fn compute_alpha_above_line(alphas: &mut [u8], base: isize, l: i32, r: i32, dy: i32, full: u8) {
    let rr = fixed_ceil_to_int(r);
    if rr == 0 {
        // 无覆盖。
    } else if rr == 1 {
        let v = (((rr << 17).wrapping_sub(l).wrapping_sub(r)) >> 9) as u8;
        set_alpha(alphas, base, partial_alpha(v, full));
    } else {
        let first = FIXED1.wrapping_sub(l);
        let last = r.wrapping_sub(rr.wrapping_sub(1) << 16);
        let first_h = fixed_mul(first, dy);
        set_alpha(alphas, base, (fixed_mul(first, first_h) >> 9) as u8);
        let mut alpha16 = sat_add(first_h, dy >> 1);
        for i in 1..rr.wrapping_sub(1) {
            set_alpha(alphas, base + i as isize, (alpha16 >> 8) as u8);
            alpha16 = sat_add(alpha16, dy);
        }
        let v = (i32::from(full) - i32::from(partial_triangle_to_alpha(last, dy))) as u8;
        set_alpha(alphas, base + rr.wrapping_sub(1) as isize, v);
    }
}

fn compute_alpha_below_line(alphas: &mut [u8], base: isize, l: i32, r: i32, dy: i32, full: u8) {
    let rr = fixed_ceil_to_int(r);
    if rr == 0 {
        // 无覆盖。
    } else if rr == 1 {
        set_alpha(alphas, base, partial_alpha(trapezoid_to_alpha(l, r), full));
    } else {
        let first = FIXED1.wrapping_sub(l);
        let last = r.wrapping_sub(rr.wrapping_sub(1) << 16);
        let last_h = fixed_mul(last, dy);
        set_alpha(
            alphas,
            base + rr.wrapping_sub(1) as isize,
            (fixed_mul(last, last_h) >> 9) as u8,
        );
        let mut alpha16 = sat_add(last_h, dy >> 1);
        let mut i = rr.wrapping_sub(2);
        while i > 0 {
            set_alpha(alphas, base + i as isize, ((alpha16 >> 8) & 0xFF) as u8);
            alpha16 = sat_add(alpha16, dy);
            i = i.wrapping_sub(1);
        }
        let v = (i32::from(full) - i32::from(partial_triangle_to_alpha(first, dy))) as u8;
        set_alpha(alphas, base, v);
    }
}

fn blit_single_alpha(
    b: &mut Blit,
    y: i32,
    x: i32,
    alpha: u8,
    full: u8,
    mask_row: Option<isize>,
    no_real: bool,
) {
    if let Some(row) = mask_row {
        if let Some(p) = b.mask_px(row + x as isize) {
            if full == 0xFF && !no_real {
                *p = alpha;
            } else {
                safely_add_alpha(p, partial_alpha(alpha, full));
            }
        }
    } else if full == 0xFF && !no_real {
        b.real_blit_v(x, y, 1, alpha);
    } else {
        b.anti_h1(x, y, partial_alpha(alpha, full));
    }
}

#[allow(clippy::too_many_arguments)]
fn blit_two_alphas(
    b: &mut Blit,
    y: i32,
    x: i32,
    a1: u8,
    a2: u8,
    full: u8,
    mask_row: Option<isize>,
    no_real: bool,
) {
    if let Some(row) = mask_row {
        if let Some(p) = b.mask_px(row + x as isize) {
            safely_add_alpha(p, a1);
        }
        if let Some(p) = b.mask_px(row + x as isize + 1) {
            safely_add_alpha(p, a2);
        }
    } else if full == 0xFF && !no_real {
        b.real_blit_anti_h2(x, y, a1, a2);
    } else {
        b.anti_h1(x, y, a1);
        b.anti_h1(x.wrapping_add(1), y, a2);
    }
}

fn blit_full_alpha(
    b: &mut Blit,
    y: i32,
    x: i32,
    len: i32,
    full: u8,
    mask_row: Option<isize>,
    no_real: bool,
) {
    if let Some(row) = mask_row {
        for i in 0..len {
            if let Some(p) = b.mask_px(row + x.wrapping_add(i) as isize) {
                safely_add_alpha(p, full);
            }
        }
    } else if full == 0xFF && !no_real {
        b.real_blit_h(x, y, len);
    } else {
        b.anti_hw(x, y, len, full);
    }
}

#[allow(clippy::too_many_arguments)]
fn blit_aaa_trapezoid_row(
    b: &mut Blit,
    y: i32,
    ul: i32,
    ur: i32,
    ll: i32,
    lr: i32,
    l_dy: i32,
    r_dy: i32,
    full: u8,
    mask_row: Option<isize>,
    no_real: bool,
) {
    let l = fixed_floor_to_int(ul);
    let r = fixed_ceil_to_int(lr);
    let len = r.wrapping_sub(l);
    if len == 1 {
        let alpha = trapezoid_to_alpha(ur.wrapping_sub(ul), lr.wrapping_sub(ll));
        blit_single_alpha(b, y, l, alpha, full, mask_row, no_real);
        return;
    }
    if len <= 0 {
        return;
    }
    let n = len as usize;
    let mut alphas = vec![full; n + 1];
    // tempAlphas 在 C++ 里未初始化；被读到的元素都会先被写入。
    let mut temp = vec![0_u8; n + 1];

    let u_l = fixed_floor_to_int(ul);
    let l_l = fixed_ceil_to_int(ll);
    if u_l.wrapping_add(2) == l_l {
        let first = int_to_fixed(u_l).wrapping_add(FIXED1).wrapping_sub(ul);
        let second = ll.wrapping_sub(ul).wrapping_sub(first);
        let a1 = full.wrapping_sub(partial_triangle_to_alpha(first, l_dy));
        let a2 = partial_triangle_to_alpha(second, l_dy);
        alphas[0] = alphas[0].saturating_sub(a1);
        alphas[1] = alphas[1].saturating_sub(a2);
    } else {
        compute_alpha_below_line(
            &mut temp,
            u_l.wrapping_sub(l) as isize,
            ul.wrapping_sub(int_to_fixed(u_l)),
            ll.wrapping_sub(int_to_fixed(u_l)),
            l_dy,
            full,
        );
        for i in u_l..l_l {
            let k = i.wrapping_sub(l) as usize;
            if k > n {
                continue;
            }
            if alphas[k] > temp[k] {
                alphas[k] -= temp[k];
            } else {
                alphas[k] = 0;
            }
        }
    }

    let u_r = fixed_floor_to_int(ur);
    let l_r = fixed_ceil_to_int(lr);
    if u_r.wrapping_add(2) == l_r {
        let first = int_to_fixed(u_r).wrapping_add(FIXED1).wrapping_sub(ur);
        let second = lr.wrapping_sub(ur).wrapping_sub(first);
        let a1 = partial_triangle_to_alpha(first, r_dy);
        let a2 = full.wrapping_sub(partial_triangle_to_alpha(second, r_dy));
        if n >= 2 {
            alphas[n - 2] = alphas[n - 2].saturating_sub(a1);
            alphas[n - 1] = alphas[n - 1].saturating_sub(a2);
        }
    } else {
        compute_alpha_above_line(
            &mut temp,
            u_r.wrapping_sub(l) as isize,
            ur.wrapping_sub(int_to_fixed(u_r)),
            lr.wrapping_sub(int_to_fixed(u_r)),
            r_dy,
            full,
        );
        for i in u_r..l_r {
            let k = i.wrapping_sub(l) as usize;
            if k > n {
                continue;
            }
            if alphas[k] > temp[k] {
                alphas[k] -= temp[k];
            } else {
                alphas[k] = 0;
            }
        }
    }

    if let Some(row) = mask_row {
        for (i, &a) in alphas[..n].iter().enumerate() {
            if let Some(p) = b.mask_px(row + l.wrapping_add(i as i32) as isize) {
                safely_add_alpha(p, a);
            }
        }
    } else if full == 0xFF && !no_real {
        b.real_blit_anti_h(l, y, &alphas[..n]);
    } else {
        b.anti_h_arr(l, y, &alphas[..n]);
    }
}

#[allow(clippy::too_many_arguments)]
fn blit_trapezoid_row(
    b: &mut Blit,
    y: i32,
    mut ul: i32,
    mut ur: i32,
    mut ll: i32,
    mut lr: i32,
    l_dy: i32,
    r_dy: i32,
    full: u8,
    mask_row: Option<isize>,
    no_real: bool,
) {
    if ul > ur {
        return;
    }
    if ll > lr {
        ll = approximate_intersection(ul, ll, ur, lr);
        lr = ll;
    }
    if ul == ur && ll == lr {
        return;
    }
    if ul > ll {
        std::mem::swap(&mut ul, &mut ll);
    }
    if ur > lr {
        std::mem::swap(&mut ur, &mut lr);
    }
    let join_left = fixed_ceil_to_fixed(ll);
    let join_rite = fixed_floor_to_fixed(ur);
    if join_left <= join_rite {
        if ul < join_left {
            let len = fixed_ceil_to_int(join_left.wrapping_sub(ul));
            if len == 1 {
                let alpha =
                    trapezoid_to_alpha(join_left.wrapping_sub(ul), join_left.wrapping_sub(ll));
                blit_single_alpha(b, y, ul >> 16, alpha, full, mask_row, no_real);
            } else if len == 2 {
                let first = join_left.wrapping_sub(FIXED1).wrapping_sub(ul);
                let second = ll.wrapping_sub(ul).wrapping_sub(first);
                let a1 = partial_triangle_to_alpha(first, l_dy);
                let a2 = full.wrapping_sub(partial_triangle_to_alpha(second, l_dy));
                blit_two_alphas(b, y, ul >> 16, a1, a2, full, mask_row, no_real);
            } else {
                blit_aaa_trapezoid_row(
                    b, y, ul, join_left, ll, join_left, l_dy, MAX_S32, full, mask_row, no_real,
                );
            }
        }
        if join_left < join_rite {
            blit_full_alpha(
                b,
                y,
                fixed_floor_to_int(join_left),
                fixed_floor_to_int(join_rite.wrapping_sub(join_left)),
                full,
                mask_row,
                no_real,
            );
        }
        if lr > join_rite {
            let len = fixed_ceil_to_int(lr.wrapping_sub(join_rite));
            if len == 1 {
                let alpha =
                    trapezoid_to_alpha(ur.wrapping_sub(join_rite), lr.wrapping_sub(join_rite));
                blit_single_alpha(b, y, join_rite >> 16, alpha, full, mask_row, no_real);
            } else if len == 2 {
                let first = join_rite.wrapping_add(FIXED1).wrapping_sub(ur);
                let second = lr.wrapping_sub(ur).wrapping_sub(first);
                let a1 = full.wrapping_sub(partial_triangle_to_alpha(first, r_dy));
                let a2 = partial_triangle_to_alpha(second, r_dy);
                blit_two_alphas(b, y, join_rite >> 16, a1, a2, full, mask_row, no_real);
            } else {
                blit_aaa_trapezoid_row(
                    b, y, join_rite, ur, join_rite, lr, MAX_S32, r_dy, full, mask_row, no_real,
                );
            }
        }
    } else {
        blit_aaa_trapezoid_row(b, y, ul, ur, ll, lr, l_dy, r_dy, full, mask_row, no_real);
    }
}

// ───────────────────────────── 边链表操作（SkScanPriv.h） ─────────────────────────────

fn remove_edge(e: &mut [Edge], i: usize) {
    let (p, n) = (e[i].prev, e[i].next);
    e[p].next = n;
    e[n].prev = p;
}

fn insert_edge_after(e: &mut [Edge], i: usize, after: usize) {
    e[i].prev = after;
    e[i].next = e[after].next;
    let n = e[after].next;
    e[n].prev = i;
    e[after].next = i;
}

fn backward_insert_edge_based_on_x(e: &mut [Edge], i: usize) {
    let x = e[i].x;
    let mut prev = e[i].prev;
    while e[prev].prev != NIL && e[prev].x > x {
        prev = e[prev].prev;
    }
    if e[prev].next != i {
        remove_edge(e, i);
        insert_edge_after(e, i, prev);
    }
}

fn backward_insert_start(e: &[Edge], mut prev: usize, x: i32) -> usize {
    while e[prev].prev != NIL && e[prev].x > x {
        prev = e[prev].prev;
    }
    prev
}

// ───────────────────────────── 凸路径扫描（aaa_walk_convex_edges） ─────────────────────────────

fn is_smooth_enough2(e: &[Edge], this: usize, next: usize) -> bool {
    let t = &e[this];
    if t.curve_count < 0 {
        let ddshift = i32::from(t.curve_shift);
        return (abs32(t.cdx) >> 1) >= (abs32(t.cddx) >> ddshift)
            && (abs32(t.cdy) >> 1) >= (abs32(t.cddy) >> ddshift)
            && (t.cdy.wrapping_sub(t.cddy >> ddshift) >> t.to_fixed_shift) >= FIXED1;
    } else if t.curve_count > 0 {
        return (abs32(t.qdx) >> 1) >= abs32(t.qddx)
            && (abs32(t.qdy) >> 1) >= abs32(t.qddy)
            && (t.qdy.wrapping_sub(t.qddy) >> t.curve_shift) >= FIXED1;
    }
    let n = &e[next];
    abs32(sat_sub(n.dx, t.dx)) <= FIXED1 && n.lower_y.wrapping_sub(n.upper_y) >= FIXED1
}

fn is_smooth_enough3(e: &[Edge], left: usize, rite: usize, curr: usize, stop_y: i32) -> bool {
    if e[curr].upper_y >= left_shift(stop_y, 16) {
        return false;
    }
    if e[left].lower_y.wrapping_add(FIXED1) < e[rite].lower_y {
        return is_smooth_enough2(e, left, curr);
    } else if e[left].lower_y > e[rite].lower_y.wrapping_add(FIXED1) {
        return is_smooth_enough2(e, rite, curr);
    }
    let mut curr = curr;
    let mut next_curr = e[curr].next;
    if next_curr == NIL || e[next_curr].upper_y >= left_shift(stop_y, 16) {
        return false;
    }
    if e[next_curr].upper_x < e[curr].upper_x {
        std::mem::swap(&mut curr, &mut next_curr);
    }
    is_smooth_enough2(e, left, curr) && is_smooth_enough2(e, rite, next_curr)
}

fn aaa_walk_convex_edges(
    e: &mut [Edge],
    head: usize,
    b: &mut Blit,
    stop_y: i32,
    left_bound: i32,
    rite_bound: i32,
    is_mask: bool,
) {
    let mut left_e = e[head].next;
    let mut rite_e = e[left_e].next;
    let mut curr_e = e[rite_e].next;
    let mut y = e[left_e].upper_y.max(e[rite_e].upper_y);

    'walk: loop {
        while e[left_e].lower_y <= y || e[rite_e].lower_y <= y {
            while e[left_e].lower_y <= y {
                if !e[left_e].update() {
                    if fixed_floor_to_int(e[curr_e].upper_y) >= stop_y {
                        break 'walk;
                    }
                    left_e = curr_e;
                    curr_e = e[curr_e].next;
                }
            }
            while e[rite_e].lower_y <= y {
                if !e[rite_e].update() {
                    if fixed_floor_to_int(e[curr_e].upper_y) >= stop_y {
                        break 'walk;
                    }
                    rite_e = curr_e;
                    curr_e = e[curr_e].next;
                }
            }
            let prev_y = y;
            y = y.max(e[left_e].upper_y).max(e[rite_e].upper_y);
            b.flush_if_y_changed(prev_y, y);
        }

        if fixed_floor_to_int(y) >= stop_y {
            break;
        }

        e[left_e].go_y(y);
        e[rite_e].go_y(y);

        if e[left_e].x > e[rite_e].x || (e[left_e].x == e[rite_e].x && e[left_e].dx > e[rite_e].dx)
        {
            std::mem::swap(&mut left_e, &mut rite_e);
        }

        let mut local_bot_fixed = e[left_e].lower_y.min(e[rite_e].lower_y);
        if is_smooth_enough3(e, left_e, rite_e, curr_e, stop_y) {
            local_bot_fixed = fixed_ceil_to_fixed(local_bot_fixed);
        }
        local_bot_fixed = local_bot_fixed.min(int_to_fixed(stop_y));

        let mut left = clamp(e[left_e].x, left_bound, rite_bound);
        let d_left = e[left_e].dx;
        let mut rite = clamp(e[rite_e].x, left_bound, rite_bound);
        let d_rite = e[rite_e].dx;
        if (d_left | d_rite) == 0 {
            let full_left = fixed_ceil_to_int(left);
            let full_rite = fixed_floor_to_int(rite);
            let partial_left = int_to_fixed(full_left).wrapping_sub(left);
            let partial_rite = rite.wrapping_sub(int_to_fixed(full_rite));
            let full_top = fixed_ceil_to_int(y);
            let full_bot = fixed_floor_to_int(local_bot_fixed);
            let mut partial_top = int_to_fixed(full_top).wrapping_sub(y);
            let mut partial_bot = local_bot_fixed.wrapping_sub(int_to_fixed(full_bot));
            if full_top > full_bot {
                partial_top = partial_top.wrapping_sub(FIXED1.wrapping_sub(partial_bot));
                partial_bot = 0;
            }

            if full_rite >= full_left {
                if partial_top > 0 {
                    if partial_left > 0 {
                        b.anti_h1(
                            full_left.wrapping_sub(1),
                            full_top.wrapping_sub(1),
                            fixed_to_alpha(fixed_mul(partial_top, partial_left)),
                        );
                    }
                    b.anti_hw(
                        full_left,
                        full_top.wrapping_sub(1),
                        full_rite.wrapping_sub(full_left),
                        fixed_to_alpha(partial_top),
                    );
                    if partial_rite > 0 {
                        b.anti_h1(
                            full_rite,
                            full_top.wrapping_sub(1),
                            fixed_to_alpha(fixed_mul(partial_top, partial_rite)),
                        );
                    }
                    b.flush_if_y_changed(y, y.wrapping_add(partial_top));
                }

                if full_bot > full_top
                    && (full_rite > full_left
                        || fixed_to_alpha(partial_left) > 0
                        || fixed_to_alpha(partial_rite) > 0)
                {
                    b.real_blit_anti_rect(
                        full_left.wrapping_sub(1),
                        full_top,
                        full_rite.wrapping_sub(full_left),
                        full_bot.wrapping_sub(full_top),
                        fixed_to_alpha(partial_left),
                        fixed_to_alpha(partial_rite),
                    );
                }

                if partial_bot > 0 {
                    if partial_left > 0 {
                        b.anti_h1(
                            full_left.wrapping_sub(1),
                            full_bot,
                            fixed_to_alpha(fixed_mul(partial_bot, partial_left)),
                        );
                    }
                    b.anti_hw(
                        full_left,
                        full_bot,
                        full_rite.wrapping_sub(full_left),
                        fixed_to_alpha(partial_bot),
                    );
                    if partial_rite > 0 {
                        b.anti_h1(
                            full_rite,
                            full_bot,
                            fixed_to_alpha(fixed_mul(partial_bot, partial_rite)),
                        );
                    }
                }
            } else {
                let width = rite.wrapping_sub(left);
                if width > 0 {
                    if partial_top > 0 {
                        b.anti_hw(
                            full_left.wrapping_sub(1),
                            full_top.wrapping_sub(1),
                            1,
                            fixed_to_alpha(fixed_mul(partial_top, width)),
                        );
                        b.flush_if_y_changed(y, y.wrapping_add(partial_top));
                    }
                    if full_bot > full_top {
                        b.real_blit_v(
                            full_left.wrapping_sub(1),
                            full_top,
                            full_bot.wrapping_sub(full_top),
                            fixed_to_alpha(width),
                        );
                    }
                    if partial_bot > 0 {
                        b.anti_hw(
                            full_left.wrapping_sub(1),
                            full_bot,
                            1,
                            fixed_to_alpha(fixed_mul(partial_bot, width)),
                        );
                    }
                }
            }

            y = local_bot_fixed;
        } else {
            const SNAP_DIGIT: i32 = FIXED1 >> 4;
            const SNAP_HALF: i32 = SNAP_DIGIT >> 1;
            const SNAP_MASK: i32 = -1 ^ (SNAP_DIGIT - 1);
            left = left.wrapping_add(SNAP_HALF);
            rite = rite.wrapping_add(SNAP_HALF);
            let min_x = left_bound.wrapping_add(SNAP_HALF);
            let max_x = rite_bound.wrapping_add(SNAP_HALF);

            let mut count = fixed_ceil_to_int(local_bot_fixed).wrapping_sub(fixed_floor_to_int(y));
            let mut mask_row = if is_mask { b.mask_row(y >> 16) } else { None };

            if count > 1 {
                if (y as u32 & 0xFFFF_0000) as i32 != y {
                    count = count.wrapping_sub(1);
                    let next_y = fixed_ceil_to_fixed(y.wrapping_add(1));
                    let dy = next_y.wrapping_sub(y);
                    let next_left = clamp(sat_add(left, fixed_mul(d_left, dy)), min_x, max_x);
                    let next_rite = clamp(sat_add(rite, fixed_mul(d_rite, dy)), min_x, max_x);
                    blit_trapezoid_row(
                        b,
                        y >> 16,
                        left & SNAP_MASK,
                        rite & SNAP_MASK,
                        next_left & SNAP_MASK,
                        next_rite & SNAP_MASK,
                        e[left_e].dy,
                        e[rite_e].dy,
                        partial_alpha_fixed(0xFF, dy),
                        mask_row,
                        false,
                    );
                    b.flush_if_y_changed(y, next_y);
                    left = next_left;
                    rite = next_rite;
                    y = next_y;
                }

                while count > 1 {
                    count = count.wrapping_sub(1);
                    if is_mask {
                        mask_row = b.mask_row(y >> 16);
                    }
                    let next_y = y.wrapping_add(FIXED1);
                    let next_left = clamp(sat_add(left, d_left), min_x, max_x);
                    let next_rite = clamp(sat_add(rite, d_rite), min_x, max_x);
                    blit_trapezoid_row(
                        b,
                        y >> 16,
                        left & SNAP_MASK,
                        rite & SNAP_MASK,
                        next_left & SNAP_MASK,
                        next_rite & SNAP_MASK,
                        e[left_e].dy,
                        e[rite_e].dy,
                        0xFF,
                        mask_row,
                        false,
                    );
                    b.flush_if_y_changed(y, next_y);
                    left = next_left;
                    rite = next_rite;
                    y = next_y;
                }
            }

            if is_mask {
                mask_row = b.mask_row(y >> 16);
            }

            let dy = local_bot_fixed.wrapping_sub(y);
            let next_left = clamp(sat_add(left, fixed_mul(d_left, dy)), min_x, max_x);
            let next_rite = clamp(sat_add(rite, fixed_mul(d_rite, dy)), min_x, max_x);
            blit_trapezoid_row(
                b,
                y >> 16,
                left & SNAP_MASK,
                rite & SNAP_MASK,
                next_left & SNAP_MASK,
                next_rite & SNAP_MASK,
                e[left_e].dy,
                e[rite_e].dy,
                partial_alpha_fixed(0xFF, dy),
                mask_row,
                false,
            );
            b.flush_if_y_changed(y, local_bot_fixed);
            left = next_left;
            rite = next_rite;
            y = local_bot_fixed;
            left = left.wrapping_sub(SNAP_HALF);
            rite = rite.wrapping_sub(SNAP_HALF);
        }

        e[left_e].x = left;
        e[rite_e].x = rite;
        e[left_e].y = y;
        e[rite_e].y = y;
    }
}

// ───────────────────────────── 一般路径扫描（aaa_walk_edges） ─────────────────────────────

fn update_next_next_y(y: i32, next_y: i32, nny: &mut i32) {
    *nny = if y > next_y && y < *nny { y } else { *nny };
}

fn check_intersection(e: &[Edge], i: usize, next_y: i32, nny: &mut i32) {
    let p = e[i].prev;
    if e[p].prev != NIL && e[p].x.wrapping_add(e[p].dx) > e[i].x.wrapping_add(e[i].dx) {
        *nny = next_y.wrapping_add(FIXED1 >> ACCURACY);
    }
}

fn check_intersection_fwd(e: &[Edge], i: usize, next_y: i32, nny: &mut i32) {
    let n = e[i].next;
    if e[n].next != NIL && e[i].x.wrapping_add(e[i].dx) > e[n].x.wrapping_add(e[n].dx) {
        *nny = next_y.wrapping_add(FIXED1 >> ACCURACY);
    }
}

fn insert_new_edges(e: &mut [Edge], mut new_edge: usize, y: i32, nny: &mut i32) {
    if e[new_edge].upper_y > y {
        update_next_next_y(e[new_edge].upper_y, y, nny);
        return;
    }
    let prev = e[new_edge].prev;
    if e[prev].x <= e[new_edge].x {
        while e[new_edge].upper_y <= y {
            check_intersection(e, new_edge, y, nny);
            update_next_next_y(e[new_edge].lower_y, y, nny);
            new_edge = e[new_edge].next;
        }
        update_next_next_y(e[new_edge].upper_y, y, nny);
        return;
    }
    let mut start = backward_insert_start(e, prev, e[new_edge].x);
    loop {
        let next = e[new_edge].next;
        let mut already = false;
        loop {
            if e[start].next == new_edge {
                already = true;
                break;
            }
            let after = e[start].next;
            if e[after].x >= e[new_edge].x {
                break;
            }
            start = after;
        }
        if !already {
            remove_edge(e, new_edge);
            insert_edge_after(e, new_edge, start);
        }
        check_intersection(e, new_edge, y, nny);
        check_intersection_fwd(e, new_edge, y, nny);
        update_next_next_y(e[new_edge].lower_y, y, nny);
        start = new_edge;
        new_edge = next;
        if e[new_edge].upper_y > y {
            break;
        }
    }
    update_next_next_y(e[new_edge].upper_y, y, nny);
}

fn edges_too_close(e: &[Edge], prev: usize, next: usize, lower_y: i32) -> bool {
    next != NIL
        && prev != NIL
        && e[next].upper_y < lower_y
        && e[prev].x.wrapping_add(FIXED1) >= e[next].x.wrapping_sub(abs32(e[next].dx))
}

fn edges_too_close_rite(prev_rite: i32, ul: i32, ll: i32) -> bool {
    prev_rite > fixed_floor_to_int(ul) || prev_rite > fixed_floor_to_int(ll)
}

#[allow(clippy::too_many_arguments)]
fn aaa_walk_edges(
    e: &mut [Edge],
    head: usize,
    tail: usize,
    b: &mut Blit,
    start_y: i32,
    stop_y: i32,
    left_clip: i32,
    right_clip: i32,
    is_mask: bool,
    fill: FillType,
    force_rle: bool,
    skip_intersect: bool,
) {
    e[head].x = left_clip;
    e[head].upper_x = left_clip;
    e[tail].x = right_clip;
    e[tail].upper_x = right_clip;
    let mut start_y = start_y;
    let mut y = e[e[head].next].upper_y.max(int_to_fixed(start_y));
    let mut nny = MAX_S32;
    {
        let mut edge = e[head].next;
        while e[edge].upper_y <= y {
            e[edge].go_y(y);
            update_next_next_y(e[edge].lower_y, y, &mut nny);
            edge = e[edge].next;
        }
        update_next_next_y(e[edge].upper_y, y, &mut nny);
    }
    let winding_mask = if fill.even_odd { 1_i32 } else { -1_i32 };
    let is_inverse = fill.inverse;

    // 反向填充：第一条边之上的整行直接交给真实 blitter，边所在的首个部分行按覆盖高度补齐。
    if is_inverse && int_to_fixed(start_y) != y {
        let width = fixed_floor_to_int(right_clip.wrapping_sub(left_clip));
        if fixed_floor_to_int(y) != start_y {
            b.dev.blit_rect(
                fixed_floor_to_int(left_clip),
                start_y,
                width,
                fixed_floor_to_int(y).wrapping_sub(start_y),
            );
            start_y = fixed_floor_to_int(y);
        }
        let mask_row = if is_mask { b.mask_row(start_y) } else { None };
        blit_full_alpha(
            b,
            start_y,
            fixed_floor_to_int(left_clip),
            width,
            fixed_to_alpha(y.wrapping_sub(int_to_fixed(start_y))),
            mask_row,
            false,
        );
    }

    loop {
        let mut w = 0_i32;
        let mut in_interval = is_inverse;
        let mut prev_x = e[head].x;
        let mut next_y = nny.min(fixed_ceil_to_fixed(y.wrapping_add(1)));
        let mut curr_e = e[head].next;
        let mut left_e = head;
        let mut left = left_clip;
        let mut left_dy = 0;
        let mut prev_rite = fixed_floor_to_int(left_clip);

        nny = MAX_S32;

        let mut y_shift = 0;
        if (next_y.wrapping_sub(y) & (FIXED1 >> 2)) != 0 {
            y_shift = 2;
            next_y = y.wrapping_add(FIXED1 >> 2);
        } else if (next_y.wrapping_sub(y) & (FIXED1 >> 1)) != 0 {
            y_shift = 1;
        }

        let full = fixed_to_alpha(next_y.wrapping_sub(y));
        let mask_row = if is_mask {
            b.mask_row(fixed_floor_to_int(y))
        } else {
            None
        };
        let no_real = force_rle;

        while e[curr_e].upper_y <= y {
            w = w.wrapping_add(i32::from(e[curr_e].winding));
            let prev_in = in_interval;
            in_interval = ((w & winding_mask) == 0) == is_inverse;

            let is_left = in_interval && !prev_in;
            let is_rite = !in_interval && prev_in;

            if is_rite {
                let mut rite = e[curr_e].x;
                e[curr_e].go_y_shift(next_y, y_shift);
                let next_left = left_clip.max(e[left_e].x);
                rite = right_clip.min(rite);
                let next_rite = right_clip.min(e[curr_e].x);
                let too_close = full == 0xFF
                    && (edges_too_close_rite(prev_rite, left, e[left_e].x)
                        || edges_too_close(e, curr_e, e[curr_e].next, next_y));
                let curr_dy = e[curr_e].dy;
                blit_trapezoid_row(
                    b,
                    y >> 16,
                    left,
                    rite,
                    next_left,
                    next_rite,
                    left_dy,
                    curr_dy,
                    full,
                    mask_row,
                    no_real || too_close,
                );
                prev_rite = fixed_ceil_to_int(rite.max(e[curr_e].x));
            } else {
                if is_left {
                    left = e[curr_e].x.max(left_clip);
                    left_dy = e[curr_e].dy;
                    left_e = curr_e;
                }
                e[curr_e].go_y_shift(next_y, y_shift);
            }

            let next = e[curr_e].next;

            while e[curr_e].lower_y <= next_y {
                if e[curr_e].curve_count < 0 {
                    e[curr_e].keep_continuous_cubic();
                    if !e[curr_e].update_cubic() {
                        break;
                    }
                } else if e[curr_e].curve_count > 0 {
                    e[curr_e].keep_continuous_quad();
                    if !e[curr_e].update_quadratic() {
                        break;
                    }
                } else {
                    break;
                }
            }

            if e[curr_e].lower_y <= next_y {
                remove_edge(e, curr_e);
            } else {
                update_next_next_y(e[curr_e].lower_y, next_y, &mut nny);
                let new_x = e[curr_e].x;
                if new_x < prev_x {
                    backward_insert_edge_based_on_x(e, curr_e);
                } else {
                    prev_x = new_x;
                }
                if !skip_intersect {
                    check_intersection(e, curr_e, next_y, &mut nny);
                }
            }

            curr_e = next;
        }

        if in_interval {
            let too_close = full == 0xFF && edges_too_close(e, e[left_e].prev, left_e, next_y);
            blit_trapezoid_row(
                b,
                y >> 16,
                left,
                right_clip,
                left_clip.max(e[left_e].x),
                right_clip,
                left_dy,
                0,
                full,
                mask_row,
                no_real || too_close,
            );
        }

        if force_rle {
            b.flush_if_y_changed(y, next_y);
        }

        y = next_y;
        if y >= int_to_fixed(stop_y) {
            break;
        }
        insert_new_edges(e, curr_e, y, &mut nny);
    }
}

// ───────────────────────────── 入口 ─────────────────────────────

/// `aaa_fill_path`（SkScan_AAAPath.cpp）。
#[allow(clippy::too_many_arguments)]
fn aaa_fill_path(
    raw: &RawPath,
    clip: IRect,
    b: &mut Blit,
    start_y: i32,
    stop_y: i32,
    contained: bool,
    is_mask: bool,
    force_rle: bool,
) {
    let builder = build_edges(raw, if contained { None } else { Some(&clip) });
    let mut edges = builder.edges;
    let mut list = builder.list;
    let count = list.len();
    let inverse = raw.fill.inverse;
    if count == 0 {
        if inverse {
            // 反向填充：调用方已经画了 start_y 之上与 stop_y 之下，这里只补两者之间。
            let mut rect = clip;
            if rect.t < start_y {
                rect.t = start_y;
            }
            if rect.b > stop_y {
                rect.b = stop_y;
            }
            if !rect.is_empty() {
                b.real_blit_rect(rect.l, rect.t, rect.width(), rect.height());
            }
        }
        return;
    }
    {
        let e = &edges;
        let lt = |a: usize, b: usize| -> bool {
            let (a, b) = (&e[a], &e[b]);
            if a.upper_y != b.upper_y {
                return a.upper_y < b.upper_y;
            }
            if a.x != b.x {
                return a.x < b.x;
            }
            a.dx < b.dx
        };
        tqsort(&mut list, &lt);
    }
    for i in 1..count {
        let (p, n) = (list[i - 1], list[i]);
        edges[p].next = n;
        edges[n].prev = p;
    }
    let first = list[0];
    let last = list[count - 1];

    let mut head = Edge::new();
    head.prev = NIL;
    head.next = first;
    head.upper_y = MIN_S32;
    head.lower_y = MIN_S32;
    head.x = MIN_S32;
    head.dx = 0;
    head.dy = MAX_S32;
    head.upper_x = MIN_S32;
    let mut tail = Edge::new();
    tail.prev = last;
    tail.next = NIL;
    tail.upper_y = MAX_S32;
    tail.lower_y = MAX_S32;
    tail.x = MAX_S32;
    tail.dx = 0;
    tail.dy = MAX_S32;
    tail.upper_x = MAX_S32;
    edges.push(head);
    let head_i = edges.len() - 1;
    edges.push(tail);
    let tail_i = edges.len() - 1;
    edges[first].prev = head_i;
    edges[last].next = tail_i;

    let mut start_y = start_y;
    let mut stop_y = stop_y;
    if !contained && start_y < clip.t {
        start_y = clip.t;
    }
    if !contained && stop_y > clip.b {
        stop_y = clip.b;
    }

    let mut left_bound = int_to_fixed(clip.l);
    let mut right_bound = int_to_fixed(clip.r);
    if is_mask {
        // 掩码模式下边界还要收进路径包围盒，否则边的漂移会越出掩码。
        let pb = round_out(raw.bounds);
        left_bound = left_bound.max(int_to_fixed(pb.l));
        right_bound = right_bound.min(int_to_fixed(pb.r));
    }

    if !inverse && raw.convex && count >= 2 {
        aaa_walk_convex_edges(
            &mut edges,
            head_i,
            b,
            stop_y,
            left_bound,
            right_bound,
            is_mask,
        );
    } else {
        // `points().size() > SkToSizeT((stop_y - start_y) * 2)`：负数转 size_t 后是极大值。
        let span = stop_y.wrapping_sub(start_y).wrapping_mul(2);
        let skip_intersect = (raw.pts.len() as u64) > (i64::from(span) as u64);
        aaa_walk_edges(
            &mut edges,
            head_i,
            tail_i,
            b,
            start_y,
            stop_y,
            left_bound,
            right_bound,
            is_mask,
            raw.fill,
            force_rle,
            skip_intersect,
        );
    }
}

/// `SkScan::AAAFillPath(path, blitter, ir, clipBounds, forceRLE)`：小区域且非反向、非 forceRLE 时
/// 用掩码累加（先试 `try_blit_fat_anti_rect`）；凸且非反向用 `RunBasedAdditiveBlitter`；
/// 其余用 `SafeRLEAdditiveBlitter`。
fn aaa_fill(raw: &RawPath, dev: &mut dyn Sink, ir: IRect, clip: IRect, force_rle: bool) {
    let contained = clip.contains(&ir);
    let inverse = raw.fill.inverse;
    let empty = IRect {
        l: 0,
        t: 0,
        r: 0,
        b: 0,
    };
    if MaskBlitter::can_handle_rect(&ir) && !inverse && !force_rle {
        // try_blit_fat_anti_rect
        if let Some(rect) = raw.is_rect() {
            // SkRect::intersect
            let c = [clip.l as f32, clip.t as f32, clip.r as f32, clip.b as f32];
            let l = if rect[0] > c[0] { rect[0] } else { c[0] };
            let t = if rect[1] > c[1] { rect[1] } else { c[1] };
            let r = if rect[2] < c[2] { rect[2] } else { c[2] };
            let bt = if rect[3] < c[3] { rect[3] } else { c[3] };
            if !(l < r && t < bt) {
                return;
            }
            let rect = [l, t, r, bt];
            if round_out(rect).width() >= 3 {
                dev.blit_fat_anti_rect(rect);
                return;
            }
        }
        let clip_rect = ir.intersect(&clip).unwrap_or(empty);
        let mask = MaskBlitter {
            buf: vec![0; MASK_STORAGE_BYTES],
            left: ir.l,
            top: ir.t,
            row_bytes: ir.width(),
            clip: clip_rect,
        };
        let mut b = Blit {
            dev,
            add: Additive::Mask(mask),
        };
        aaa_fill_path(raw, clip, &mut b, ir.t, ir.b, contained, true, force_rle);
        b.finish();
    } else {
        let safe = inverse || !raw.convex;
        let rle = RleBlitter::new(&ir, &clip, safe, inverse);
        let mut b = Blit {
            dev,
            add: Additive::Rle(rle),
        };
        aaa_fill_path(raw, clip, &mut b, ir.t, ir.b, contained, false, force_rle);
        b.finish();
    }
}

/// `safeRoundOut`：`roundOut` 后与 `±(SK_MaxS32 >> SK_SUPERSAMPLE_SHIFT)` 求交（交集为空时保持
/// `intersect` 失败前的原值）。
fn safe_round_out(bounds: [f32; 4]) -> IRect {
    let dst = round_out(bounds);
    let limit = MAX_S32 >> 2;
    let lim = IRect {
        l: -limit,
        t: -limit,
        r: limit,
        b: limit,
    };
    dst.intersect(&lim).unwrap_or(dst)
}

/// `overflows_short_shift(value, 2)`。
fn overflows_short_shift(value: i32) -> bool {
    const S: u32 = 16 + 2;
    (left_shift(value, S as i32) >> S) != value
}

/// `kMaxClipCoord`：游程下标是 int16，裁剪矩形不超过 32767。
const MAX_CLIP_COORD: i32 = 32767;

/// `SkScan::AntiFillPath(path, origClip, blitter, forceRLE)`，裁剪区域为矩形。
fn anti_fill_path(raw: &RawPath, orig_clip: IRect, sink: &mut dyn Sink, force_rle: bool) {
    if orig_clip.is_empty() {
        return;
    }
    let inverse = raw.fill.inverse;
    let ir = safe_round_out(raw.bounds);
    if ir.is_empty() {
        if inverse {
            // blitRegion(矩形) → blitRect
            sink.blit_rect(
                orig_clip.l,
                orig_clip.t,
                orig_clip.width(),
                orig_clip.height(),
            );
        }
        return;
    }
    let clipped_ir = if inverse {
        orig_clip
    } else {
        match ir.intersect(&orig_clip) {
            Some(r) => r,
            None => return,
        }
    };
    const SCAN_LIMIT: i32 = 32767 >> 1;
    if clipped_ir.l < -SCAN_LIMIT
        || clipped_ir.r > SCAN_LIMIT
        || clipped_ir.t < -SCAN_LIMIT
        || clipped_ir.b > SCAN_LIMIT
    {
        // 超出 16 位定点扫描器上限（±16383）时按局部安全瓦片平移后逐块抗锯齿光栅化，
        // 防止长页面/高 DPR 画布上的轮廓文字与圆角裁剪被静默丢弃。
        const TILE: i32 = 8000;
        let mut ty0 = clipped_ir.t;
        while ty0 < clipped_ir.b {
            let ty1 = ty0.saturating_add(TILE).min(clipped_ir.b);
            let mut tx0 = clipped_ir.l;
            while tx0 < clipped_ir.r {
                let tx1 = tx0.saturating_add(TILE).min(clipped_ir.r);
                let shifted = raw.translated(-(tx0 as f32), -(ty0 as f32));
                let local_clip = IRect {
                    l: 0,
                    t: 0,
                    r: tx1 - tx0,
                    b: ty1 - ty0,
                };
                let mut shift_sink = ShiftSink {
                    inner: sink,
                    dx: tx0,
                    dy: ty0,
                };
                anti_fill_path(&shifted, local_clip, &mut shift_sink, force_rle);
                tx0 = tx1;
            }
            ty0 = ty1;
        }
        return;
    }
    if overflows_short_shift(clipped_ir.l)
        || overflows_short_shift(clipped_ir.r)
        || overflows_short_shift(clipped_ir.t)
        || overflows_short_shift(clipped_ir.b)
    {
        // 放不进 16 位定点的超采样坐标：Skia 改走非抗锯齿的 SkScan::FillPath（同一 blitter、
        // 原始裁剪）。
        scan::fill_path(raw, orig_clip, sink);
        return;
    }
    let mut clip = orig_clip;
    if clip.r > MAX_CLIP_COORD || clip.b > MAX_CLIP_COORD {
        let limit = IRect {
            l: 0,
            t: 0,
            r: MAX_CLIP_COORD,
            b: MAX_CLIP_COORD,
        };
        match clip.intersect(&limit) {
            Some(c) => clip = c,
            // 裁剪区域变空：SkScanClipper 判为完全裁掉，反向填充的 blitRegion(空) 也不画。
            None => return,
        }
    }
    // SkScanClipper(blitter, clipRgn, ir)
    if clip.intersect(&ir).is_none() {
        if inverse {
            sink.blit_rect(clip.l, clip.t, clip.width(), clip.height());
        }
        return;
    }
    let wrap = !clip.contains(&ir) && (clip.l > ir.l || clip.r < ir.r);
    let mut rect_clip;
    let s: &mut dyn Sink = if wrap {
        rect_clip = blit::RectClip { inner: sink, clip };
        &mut rect_clip
    } else {
        sink
    };
    if inverse {
        // sk_blit_above
        let above = IRect {
            l: clip.l,
            t: clip.t,
            r: clip.r,
            b: ir.t,
        };
        if !above.is_empty() {
            s.blit_rect(above.l, above.t, above.width(), above.height());
        }
    }
    aaa_fill(raw, s, ir, clip, force_rle);
    if inverse {
        // sk_blit_below
        let below = IRect {
            l: clip.l,
            t: ir.b,
            r: clip.r,
            b: clip.b,
        };
        if !below.is_empty() {
            s.blit_rect(below.l, below.t, below.width(), below.height());
        }
    }
}

/// `SkPathPriv::TooBigForMath`：包围盒任一边超过 `SK_ScalarMax · 0.25`（或为 NaN）。
fn too_big_for_math(b: [f32; 4]) -> bool {
    let max = f32::MAX * 0.25;
    !(b[0] >= -max && b[1] >= -max && b[2] <= max && b[3] <= max)
}

/// `skcpu::Draw::drawPath` 到 `drawDevPath` → `SkScan::AntiFillPath` 的公共段（矩形裁剪，抗锯齿）。
fn draw_path(
    path: &Path,
    transform: Transform,
    fill: FillType,
    clip: IRect,
    sink: &mut dyn Sink,
    force_rle: bool,
) {
    let Some(raw) = RawPath::new(path, transform, fill) else {
        return;
    };
    if !fill.inverse && too_big_for_math(raw.bounds) {
        return;
    }
    anti_fill_path(&raw, clip, sink, force_rle);
}

/// 以调用方提供的真实 blitter 抗锯齿填充 `path`：`skcpu::Draw::drawPath`（`transform` 经
/// `SkPathData::MakeTransform` 映射到设备坐标）→ `drawDevPath` → `SkScan::AntiFillPath`，裁剪为
/// 设备矩形 `clip`（`SkRasterClip` 的 BW 矩形，不强制 RLE）。覆盖率按 Skia 的调用序列送进 `sink`
/// 的 `blitH` / `blitAntiH` / `blitV` / `blitRect` / `blitMask` 等接口，着色与混合由 `sink` 负责
/// （`SkRasterPipelineBlitter` 一类）。`even_odd` 为奇偶环绕，否则非零环绕。
///
/// 内置 tiny-skia 的抗锯齿路径填充经补丁改走这里（`third_party/tiny-skia/PATCHES.md`），
/// 使 resvg 绘制的 SVG 与 tiny-skia 的蒙版、裁剪路径与 Chromium 的 AAA 覆盖率一致。
pub fn fill_path_with_sink(
    path: &tiny_skia_path::Path,
    transform: Transform,
    even_odd: bool,
    clip: IRect,
    sink: &mut dyn Sink,
) {
    let fill = FillType {
        even_odd,
        inverse: false,
    };
    draw_path(&Path::from_tiny(path), transform, fill, clip, sink, false);
}

/// 在清零的 `width × height` A8 位图上，以 SrcOver、抗锯齿、非零环绕填充 `path`（先经 `transform`
/// 映射），返回行优先的覆盖率。语义对应 Skia `skcpu::Draw::drawPath` + `SkA8_Blitter`。
pub fn fill_path(
    path: &tiny_skia_path::Path,
    transform: Transform,
    width: u32,
    height: u32,
) -> Vec<u8> {
    let clip = IRect {
        l: 0,
        t: 0,
        r: i32::try_from(width).unwrap_or(i32::MAX),
        b: i32::try_from(height).unwrap_or(i32::MAX),
    };
    let mut dev = Device::new(clip);
    draw_path(
        &Path::from_tiny(path),
        transform,
        FillType::WINDING,
        clip,
        &mut dev,
        false,
    );
    dev.px
}

/// 以纯色 SrcOver 抗锯齿填充路径到 N32 位图：`SkCanvas::drawPath` → `skcpu::Draw::drawPath`，
/// 真实 blitter 为 `SkARGB32_*_Blitter`。`color` 为非预乘 RGBA；alpha 为 0 时按
/// `SkPaint::nothingToDraw` 不画。`pixmap` 放不下 `pixmap_width × pixmap_height` 时返回
/// [`PixmapTooSmall`]，不画。
pub fn fill_path_rgba(
    pixmap: &mut [u8],
    pixmap_width: u32,
    pixmap_height: u32,
    path: &Path,
    fill: FillType,
    transform: Transform,
    color: [u8; 4],
) -> Result<(), PixmapTooSmall> {
    fill_path_rgba_at(
        pixmap,
        [0, 0],
        pixmap_width,
        pixmap_height,
        path,
        fill,
        transform,
        color,
    )
}

/// 同 [`fill_path_rgba`]，但位图左上角对应整帧设备像素 `origin`（仅在 blitter 整数像素索引上
/// 平移，不改动路径矩阵或定点数运算）。
#[allow(clippy::too_many_arguments)]
pub fn fill_path_rgba_at(
    pixmap: &mut [u8],
    origin: [i32; 2],
    pixmap_width: u32,
    pixmap_height: u32,
    path: &Path,
    fill: FillType,
    transform: Transform,
    color: [u8; 4],
) -> Result<(), PixmapTooSmall> {
    let [ox, oy] = origin;
    let w = i32::try_from(pixmap_width).unwrap_or(i32::MAX);
    let h = i32::try_from(pixmap_height).unwrap_or(i32::MAX);
    check_pixmap(pixmap, w, h)?;
    if color[3] == 0 {
        return Ok(());
    }
    let clip = IRect {
        l: ox,
        t: oy,
        r: ox.saturating_add(w),
        b: oy.saturating_add(h),
    };
    let mut sink = blit::Argb::new_at(pixmap, ox, oy, w, h, color);
    draw_path(path, transform, fill, clip, &mut sink, false);
    Ok(())
}

/// `SkRectPriv::FitsInFixed`：四边都在 ±32767 内。
fn fits_in_fixed(r: [f32; 4]) -> bool {
    const MAX: f32 = 32767.;
    r.iter().all(|&v| (-MAX..=MAX).contains(&v))
}

/// 裁剪路径的覆盖率：`SkAAClip::setPath`——反向填充时 `ibounds` 取整个裁剪，否则
/// `ibounds = roundOut(路径包围盒) ∩ 裁剪`，再以 `SkAAClip::Builder::Blitter` 为真实 blitter 调
/// `SkScan::AntiFillPath(..., forceRLE = true)`。`transform` 为裁剪时的当前矩阵
/// （`SkPathData::MakeTransform` 映射到设备坐标），返回 `width × height` 的覆盖率。
pub fn clip_coverage(
    path: &Path,
    transform: Transform,
    fill: FillType,
    width: u32,
    height: u32,
) -> Vec<u8> {
    let clip = IRect {
        l: 0,
        t: 0,
        r: i32::try_from(width).unwrap_or(i32::MAX),
        b: i32::try_from(height).unwrap_or(i32::MAX),
    };
    let mut cov = blit::Coverage::new(clip);
    if let Some(raw) = RawPath::new(path, transform, fill) {
        let ibounds = if fill.inverse {
            Some(clip).filter(|c| !c.is_empty())
        } else {
            round_out(raw.bounds).intersect(&clip)
        };
        if let Some(ibounds) = ibounds {
            cov.bounds = ibounds;
            anti_fill_path(&raw, ibounds, &mut cov, true);
        }
    }
    cov.px
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fill_path_rgba_rejects_short_buffer() {
        let mut path = Path::new();
        path.move_to(0., 0.);
        path.line_to(4., 0.);
        path.line_to(4., 4.);
        path.close();
        let mut buf = [0u8; 15];
        let r = fill_path_rgba(
            &mut buf,
            2,
            2,
            &path,
            FillType::WINDING,
            Transform::identity(),
            [0, 0, 0, 255],
        );
        assert_eq!(
            r,
            Err(PixmapTooSmall {
                required: Some(16),
                actual: 15
            })
        );
        assert_eq!(buf, [0; 15]);
        // 尺寸乘积溢出 usize 时同样报错。
        let r = fill_path_rgba(
            &mut buf,
            u32::MAX,
            u32::MAX,
            &path,
            FillType::WINDING,
            Transform::identity(),
            [0, 0, 0, 255],
        );
        assert!(r.is_err());
    }

    fn poly(points: &[(f32, f32)]) -> tiny_skia_path::Path {
        let mut pb = tiny_skia_path::PathBuilder::new();
        pb.move_to(points[0].0, points[0].1);
        for p in &points[1..] {
            pb.line_to(p.0, p.1);
        }
        pb.close();
        pb.finish().unwrap()
    }

    #[test]
    fn aaa_fat_rect_integer_is_opaque() {
        let p = poly(&[(0., 0.), (4., 0.), (4., 4.), (0., 4.)]);
        let m = fill_path(&p, Transform::identity(), 4, 4);
        assert_eq!(m, vec![255; 16]);
    }

    #[test]
    fn aaa_fat_rect_half_pixel_truncates() {
        // blitFatAntiRect：scalar_to_alpha(0.5) = (SkAlpha)(127.5) = 127。
        let p = poly(&[(0.5, 0.), (3.5, 0.), (3.5, 2.), (0.5, 2.)]);
        let m = fill_path(&p, Transform::identity(), 4, 2);
        assert_eq!(m, vec![127, 255, 255, 127, 127, 255, 255, 127]);
    }

    #[test]
    fn aaa_triangle_mask_blitter() {
        // 凸路径 + MaskAdditiveBlitter：对角线像素为 trapezoid_to_alpha(0, 1.0) = 128。
        let p = poly(&[(0., 0.), (4., 0.), (0., 4.)]);
        let m = fill_path(&p, Transform::identity(), 4, 4);
        #[rustfmt::skip]
        let want = vec![
            255, 255, 255, 128,
            255, 255, 128, 0,
            255, 128, 0, 0,
            128, 0, 0, 0,
        ];
        assert_eq!(m, want);
    }

    #[test]
    fn aaa_wide_rect_run_based_rounds() {
        // 宽 40 超过掩码上限，走 RunBasedAdditiveBlitter + aaa_walk_convex_edges 的矩形分支：
        // fixed_to_alpha(0.5) = (255·32768 + 32768) >> 16 = 128（与 fat rect 的 127 不同）。
        let p = poly(&[(0.5, 0.), (39.5, 0.), (39.5, 2.), (0.5, 2.)]);
        let m = fill_path(&p, Transform::identity(), 40, 2);
        for row in m.chunks(40) {
            assert_eq!(row[0], 128);
            assert!(row[1..39].iter().all(|&a| a == 255));
            assert_eq!(row[39], 128);
        }
    }

    #[test]
    fn aaa_two_contours_safe_rle() {
        // 两条轮廓（非凸）走 aaa_walk_edges + SafeRLEAdditiveBlitter；左缘半像素经真实 blitV。
        let mut pb = tiny_skia_path::PathBuilder::new();
        for (l, r) in [(0.5_f32, 10.), (20., 30.)] {
            pb.move_to(l, 0.);
            pb.line_to(r, 0.);
            pb.line_to(r, 1.);
            pb.line_to(l, 1.);
            pb.close();
        }
        let p = pb.finish().unwrap();
        let m = fill_path(&p, Transform::identity(), 40, 1);
        let mut want = vec![0_u8; 40];
        want[0] = 128;
        for a in &mut want[1..10] {
            *a = 255;
        }
        for a in &mut want[20..30] {
            *a = 255;
        }
        assert_eq!(m, want);
    }

    #[test]
    fn aaa_lcd_scale_matches_translate() {
        // 横向 ×4 映射（LCD 采样）：矩形 [0.25, 1.75] → [1, 7]，整数边界全覆盖。
        let p = poly(&[(0.25, 0.), (1.75, 0.), (1.75, 1.), (0.25, 1.)]);
        let m = fill_path(&p, Transform::from_row(4., 0., 0., 1., 0., 0.), 8, 1);
        assert_eq!(m, vec![0, 255, 255, 255, 255, 255, 255, 0]);
    }

    fn own_poly(points: &[(f32, f32)]) -> Path {
        let mut p = Path::new();
        p.move_to(points[0].0, points[0].1);
        for q in &points[1..] {
            p.line_to(q.0, q.1);
        }
        p.close();
        p
    }

    fn rgba(w: u32, h: u32) -> crate::test_pixmap::Pixmap {
        crate::test_pixmap::Pixmap::new(w, h).unwrap()
    }

    #[test]
    fn aaa_clipped_path_covers_canvas() {
        // 画布完全落在越界大三角形内部：边经 SkEdgeClipper 裁成画布边上的竖直边后，环绕数仍正确。
        let p = poly(&[(-10., -10.), (30., 2.), (-10., 14.)]);
        let m = fill_path(&p, Transform::identity(), 8, 4);
        assert!(m.iter().all(|&a| a == 255));
        // 只越过左边界的三角形：左边界处有覆盖，尖端右侧为 0。
        let p = poly(&[(-10., 0.), (6., 2.), (-10., 4.)]);
        let m = fill_path(&p, Transform::identity(), 8, 4);
        assert!(m[8] > 0 && m[2 * 8] > 0);
        assert_eq!(m[8 + 7], 0);
    }

    #[test]
    fn aaa_even_odd_ring_has_hole() {
        let mut path = own_poly(&[(0., 0.), (8., 0.), (8., 8.), (0., 8.)]);
        path.move_to(2., 2.);
        path.line_to(6., 2.);
        path.line_to(6., 6.);
        path.line_to(2., 6.);
        path.close();
        let mut pm = rgba(8, 8);
        let (pw, ph) = (8, 8);
        fill_path_rgba(
            pm.data_mut(),
            pw,
            ph,
            &path,
            FillType::EVEN_ODD,
            Transform::identity(),
            [0, 0, 0, 255],
        )
        .unwrap();
        let a = |x: usize, y: usize| pm.data()[(y * 8 + x) * 4 + 3];
        assert_eq!(a(0, 0), 255);
        assert_eq!(a(4, 4), 0);
        let mut pm = rgba(8, 8);
        let (pw, ph) = (8, 8);
        fill_path_rgba(
            pm.data_mut(),
            pw,
            ph,
            &path,
            FillType::WINDING,
            Transform::identity(),
            [0, 0, 0, 255],
        )
        .unwrap();
        assert_eq!(pm.data()[(4 * 8 + 4) * 4 + 3], 255);
    }

    #[test]
    fn aaa_inverse_fill_covers_outside() {
        let path = own_poly(&[(2., 2.), (6., 2.), (6., 6.), (2., 6.)]);
        let mut pm = rgba(8, 8);
        let (pw, ph) = (8, 8);
        let fill = FillType {
            even_odd: false,
            inverse: true,
        };
        fill_path_rgba(
            pm.data_mut(),
            pw,
            ph,
            &path,
            fill,
            Transform::identity(),
            [0, 0, 0, 255],
        )
        .unwrap();
        let a = |x: usize, y: usize| pm.data()[(y * 8 + x) * 4 + 3];
        assert_eq!(a(0, 0), 255);
        assert_eq!(a(7, 7), 255);
        assert_eq!(a(0, 4), 255);
        assert_eq!(a(4, 4), 0);
    }

    /// 圆锥圆的中心全覆盖、角落为零。Skia 的 AAA 不保证左右镜像逐位对称（圆锥按 y 极值拆分、
    /// 定点前向差分的舍入与方向有关），逐像素结果见 `aaa_conic_clip_matches_skia` 对真实 Skia 的对照。
    #[test]
    fn aaa_conic_circle_covers_center_only() {
        let w = std::f32::consts::FRAC_1_SQRT_2;
        let mut p = Path::new();
        p.move_to(8., 2.);
        p.conic_to(14., 2., 14., 8., w);
        p.conic_to(14., 14., 8., 14., w);
        p.conic_to(2., 14., 2., 8., w);
        p.conic_to(2., 2., 8., 2., w);
        p.close();
        let cov = clip_coverage(&p, Transform::identity(), FillType::WINDING, 16, 16);
        assert_eq!(cov[8 * 16 + 8], 255);
        assert_eq!(cov[0], 0);
        assert_eq!(cov[15], 0);
        assert_eq!(cov[15 * 16], 0);
        assert_eq!(cov[15 * 16 + 15], 0);
    }

    /// 与真实 Skia 对照：`clipPath(AA)` 后 `drawPaint` 到 A8 画布，像素即 `SkAAClip` 的覆盖率。
    #[cfg(all(windows, feature = "windows-skia"))]
    #[test]
    fn aaa_conic_clip_matches_skia() {
        use skia_safe::{surfaces, AlphaType, ColorType, ImageInfo, Paint, PathBuilder, Point};
        let w = std::f32::consts::FRAC_1_SQRT_2;
        let mut p = Path::new();
        let mut sk = PathBuilder::new();
        p.move_to(8., 2.);
        sk.move_to((8., 2.));
        for [x1, y1, x, y] in [
            [14., 2., 14., 8.],
            [14., 14., 8., 14.],
            [2., 14., 2., 8.],
            [2., 2., 8., 2.],
        ] {
            p.conic_to(x1, y1, x, y, w);
            sk.conic_to(Point::new(x1, y1), Point::new(x, y), w);
        }
        p.close();
        sk.close();
        let ours = clip_coverage(&p, Transform::identity(), FillType::WINDING, 16, 16);
        let info = ImageInfo::new((16, 16), ColorType::Alpha8, AlphaType::Premul, None);
        let mut surface = surfaces::raster(&info, None, None).unwrap();
        let canvas = surface.canvas();
        canvas.clip_path(&sk.detach(), None, true);
        canvas.draw_paint(&Paint::default());
        let mut skia = vec![0_u8; 256];
        assert!(canvas.read_pixels(&info, &mut skia, 16, (0, 0)));
        assert_eq!(ours, skia);
    }

    #[test]
    fn aaa_skew_transform_fills() {
        let p = poly(&[(0., 0.), (4., 0.), (4., 4.), (0., 4.)]);
        let m = fill_path(&p, Transform::from_row(1., 0., 0.5, 1., 0., 0.), 8, 4);
        // 斜切后左下角整像素落在路径外，右下角落在路径内。
        assert_eq!(m[3 * 8], 0);
        assert_eq!(m[3 * 8 + 4], 255);
    }

    #[test]
    fn aaa_quick_inverse_table_shape() {
        assert_eq!(INVERSE_TABLE[0], -4096);
        assert_eq!(INVERSE_TABLE[1024], 0);
        assert_eq!(quick_inverse(256), 16384);
        assert_eq!(quick_div(-256, 256), -65536);
    }

    #[test]
    fn non_aa_fallback_draws_hard_edges_past_16_bit_supersampling() {
        // 裁剪后的包围盒超过 8191：SkScan::AntiFillPath 改走非抗锯齿的 SkScan::FillPath，
        // 不能什么都不画；只看像素中心，覆盖率非 0 即 255。
        let p = own_poly(&[(0.25, 0.5), (8300.5, 0.5), (8300.5, 3.25), (0.25, 3.25)]);
        let m = fill_path(
            &{
                let mut pb = tiny_skia_path::PathBuilder::new();
                pb.move_to(0.25, 0.5);
                pb.line_to(8300.5, 0.5);
                pb.line_to(8300.5, 3.25);
                pb.line_to(0.25, 3.25);
                pb.close();
                pb.finish().unwrap()
            },
            Transform::identity(),
            8400,
            4,
        );
        assert!(m.iter().all(|&a| a == 0 || a == 255));
        // 行 0 的中心 0.5 在上沿上（round(0.5) = 1 起），行 1、2 全覆盖，行 3 的中心 3.5 在外。
        assert_eq!(m[0], 0);
        assert_eq!(m[8400 + 10], 255);
        assert_eq!(m[2 * 8400 + 8299], 255);
        assert_eq!(m[2 * 8400 + 8301], 0);
        assert_eq!(m[3 * 8400 + 10], 0);
        let mut pm = rgba(8400, 4);
        let (pw, ph) = (8400, 4);
        fill_path_rgba(
            pm.data_mut(),
            pw,
            ph,
            &p,
            FillType::WINDING,
            Transform::identity(),
            [0, 0, 0, 255],
        )
        .unwrap();
        assert_eq!(pm.data()[(8400 + 10) * 4 + 3], 255);
        // 反向填充：路径外整块补齐。
        let mut pm = rgba(8400, 4);
        let (pw, ph) = (8400, 4);
        let inverse = FillType {
            even_odd: false,
            inverse: true,
        };
        fill_path_rgba(
            pm.data_mut(),
            pw,
            ph,
            &p,
            inverse,
            Transform::identity(),
            [0, 0, 0, 255],
        )
        .unwrap();
        assert_eq!(pm.data()[(8400 + 10) * 4 + 3], 0);
        assert_eq!(pm.data()[(3 * 8400 + 10) * 4 + 3], 255);
    }

    #[test]
    fn rrect_types_follow_set_rect_radii() {
        let r = [0., 0., 20., 10.];
        assert_eq!(RRect::new(r, [[0., 3.]; 4]).kind, RRectType::Rect);
        assert_eq!(RRect::new(r, [[3., 3.]; 4]).kind, RRectType::Simple);
        assert_eq!(RRect::new(r, [[10., 5.]; 4]).kind, RRectType::Oval);
        // 超出边长时等比缩小：上边 15 + 9 > 20，所有半径乘 20/24。
        let big = RRect::new(r, [[15., 2.], [9., 2.], [9., 2.], [15., 2.]]);
        assert_eq!(big.kind, RRectType::NinePatch);
        assert!(big.radii[0][0] + big.radii[1][0] <= 20.);
        assert_eq!(
            RRect::new(r, [[4., 2.], [1., 2.], [3., 2.], [3., 1.]]).kind,
            RRectType::Complex
        );
        assert_eq!(
            RRect::new([5., 0., 5., 10.], [[1.; 2]; 4]).kind,
            RRectType::Empty
        );
    }

    #[test]
    fn rrect_path_start_and_direction_match_sk_path() {
        // SkPath::RRect(rr)：顺时针、起点 6 = (L, B − 左下 y 半径)，先直线后圆锥曲线。
        let rr = RRect::new([0., 0., 20., 10.], [[2., 3.]; 4]);
        let p = Path::rrect(&rr);
        assert_eq!(p.pts[0], Pt { x: 0., y: 7. });
        assert_eq!(p.pts[1], Pt { x: 0., y: 3. });
        assert_eq!(p.pts[2], Pt { x: 0., y: 0. });
        assert_eq!(p.pts[3], Pt { x: 2., y: 0. });
        assert_eq!(p.verbs[1], Verb::Line);
        assert_eq!(p.verbs[2], Verb::Conic);
        assert!(p.known_convex);
        // 直角退化为 SkPath::Rect 起点 3 = 左下角，凸性不预先记下。
        let p = Path::rrect(&RRect::new([0., 0., 20., 10.], [[0.; 2]; 4]));
        assert_eq!(p.pts[0], Pt { x: 0., y: 10. });
        assert_eq!(p.pts[1], Pt { x: 0., y: 0. });
        assert!(!p.known_convex);
        // 椭圆：drawRRect 走 drawOval → SkPath::Oval 起点 1 = 右边中点。
        let p = Path::oval([0., 0., 20., 10.]);
        assert_eq!(p.pts[0], Pt { x: 20., y: 5. });
        assert_eq!(p.pts[1], Pt { x: 20., y: 10. });
        // 第二条轮廓让凸性回到未知。
        let mut p = Path::new();
        p.add_rrect(&rr, 6);
        assert!(p.known_convex);
        p.add_rrect(&RRect::new([4., 2., 16., 8.], [[1.; 2]; 4]), 6);
        assert!(!p.known_convex);
    }

    #[test]
    fn transform_convexity_keeps_axis_aligned_scale_only() {
        let rr = RRect::new([0., 0., 20., 10.], [[2., 3.]; 4]);
        let p = Path::rrect(&rr);
        let scaled = RawPath::new(&p, Transform::from_scale(1.5, 1.5), FillType::WINDING).unwrap();
        assert!(scaled.convex);
        let mut ring = Path::new();
        ring.add_rrect(&rr, 6);
        ring.add_rrect(&RRect::new([4., 2., 16., 8.], [[1.; 2]; 4]), 6);
        let raw = RawPath::new(&ring, Transform::from_scale(1.5, 1.5), FillType::EVEN_ODD).unwrap();
        assert!(!raw.convex);
    }

    #[test]
    fn past_16383_device_px_fill_and_clip_render_accurately() {
        // y > 16383 设备像素（如 6000 CSS px @ DPR 3 = 18000）：轮廓填充、子画布偏移填充、
        // 圆角裁剪覆盖率与非 AA 扫描都必须正常出墨，不能被 ±16383 限制静默抹除。
        let oy = 20_000_i32;
        let rect = Path::rect([4., (oy + 4) as f32, 24., (oy + 24) as f32]);
        let mut pm = rgba(32, 32);
        fill_path_rgba_at(
            pm.data_mut(),
            [0, oy],
            32,
            32,
            &rect,
            FillType::WINDING,
            Transform::identity(),
            [200, 10, 20, 255],
        )
        .unwrap();
        // 中心像素 (12, 12) 不透明，外部像素 (0, 0) 透明。
        assert_eq!(pm.data()[(12 * 32 + 12) * 4 + 3], 255);
        assert_eq!(pm.data()[3], 0);

        // 圆角裁剪跨越 y = 0..17000：16383 以上的底部区域覆盖率必须非零。
        let tall_h = 17_000_u32;
        let rr = RRect::new([2., 2., 30., (tall_h - 2) as f32], [[4., 4.]; 4]);
        let cov = clip_coverage(
            &Path::rrect(&rr),
            Transform::identity(),
            FillType::WINDING,
            32,
            tall_h,
        );
        assert_eq!(cov[16_900 * 32 + 16], 255);
        assert_eq!(cov[16_900 * 32], 0);

        // 非 AA 扫描器同样能画到 y >= 16383 的子裁剪范围。
        let raw = RawPath::new(&rect, Transform::identity(), FillType::WINDING).unwrap();
        let clip = IRect {
            l: 0,
            t: oy,
            r: 32,
            b: oy + 32,
        };
        let mut dev = Device::new(clip);
        scan::fill_path(&raw, clip, &mut dev);
        assert_eq!(dev.px[12 * 32 + 12], 255);
        assert_eq!(dev.px[0], 0);
    }
}
