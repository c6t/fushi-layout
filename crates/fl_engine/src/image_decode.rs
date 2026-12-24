//! 内嵌位图解码：按文件签名识别 PNG / GIF / JPEG / WebP（Chromium `ImageDecoder::SniffMimeType`
//! 同样按内容而不是 MIME 判断）。GIF 取第一帧；JPEG 支持基线、扩展顺序与渐进式哈夫曼
//! （SOF0 / SOF1 / SOF2，渐进式见 [`super::jpeg_progressive`]），
//! 灰度或 YCbCr 三分量，逐位对应 Chromium 所用 libjpeg-turbo 的默认解码路径：
//! `JDCT_ISLOW` 整数 IDCT、`do_fancy_upsampling` 三角形上采样与 `ycc_rgb_convert` 定点转换。
//! WebP 见 [`super::webp`]。算术编码、CMYK 与嵌入色彩配置不支持，解码失败时图片按损坏处理。
//!
//! JPEG 部分移植自 Chromium 158 DEPS 钉的 libjpeg-turbo（chromium/deps/libjpeg_turbo 提交 640f254a）的
//! `src/jidctint.c`、`jdsample.c`、`jdcolor.c` 与 `jdmaster.c`（prepare_range_limit_table），IJG 许可，全文见
//! `crates/fl_engine/LICENSE-IJG`，登记在仓库根 THIRD_PARTY_NOTICES。This software is based in part on the
//! work of the Independent JPEG Group.

use tiny_skia::Pixmap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Png,
    Gif,
    Jpeg,
    WebP,
}

pub(crate) fn sniff(bytes: &[u8]) -> Option<Kind> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some(Kind::Png)
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some(Kind::Gif)
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some(Kind::Jpeg)
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        // Blink `ImageDecoder::SniffMimeType`：RIFF 头 + "WEBPVP"（这里放宽到 WEBP 四字节，
        // 由 WebP 解码器判定块类型）。
        Some(Kind::WebP)
    } else {
        None
    }
}

/// PNG 首块：签名之后紧跟的 IHDR 的声明长度与宽高（不校验宽高取值）。
#[derive(Clone, Copy)]
pub struct PngIhdr {
    /// 块头里声明的数据长度（合法 IHDR 为 13）。
    pub chunk_len: u32,
    /// IHDR 宽。
    pub width: u32,
    /// IHDR 高。
    pub height: u32,
}

/// 读 PNG 签名与首块 IHDR 的头部；签名不符、首块不是 IHDR 或不足 24 字节时为 None。
/// 是否要求声明长度为 13、宽高是否须非零由调用方按各自对照的解码器决定。
pub fn png_ihdr(bytes: &[u8]) -> Option<PngIhdr> {
    if bytes.len() < 24 || !bytes.starts_with(b"\x89PNG\r\n\x1a\n") || &bytes[12..16] != b"IHDR" {
        return None;
    }
    let be =
        |at: usize| u32::from_be_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]);
    Some(PngIhdr {
        chunk_len: be(8),
        width: be(16),
        height: be(20),
    })
}

/// 只读头部得到的像素尺寸，排版阶段不解码整幅图。
pub(crate) fn size(kind: Kind, bytes: &[u8]) -> Result<(u32, u32), String> {
    match kind {
        Kind::Png => png_ihdr(bytes)
            .filter(|h| h.chunk_len == 13)
            .map(|h| (h.width, h.height))
            .ok_or_else(|| "PNG 缺少合法 IHDR".into()),
        Kind::Gif => {
            if bytes.len() < 10 {
                return Err("GIF 头部不完整".into());
            }
            let w = u16::from_le_bytes([bytes[6], bytes[7]]);
            let h = u16::from_le_bytes([bytes[8], bytes[9]]);
            Ok((u32::from(w), u32::from(h)))
        }
        Kind::Jpeg => {
            let mut i = 2;
            while i + 4 <= bytes.len() {
                if bytes[i] != 0xFF {
                    return Err("JPEG 标记错位".into());
                }
                let marker = bytes[i + 1];
                if marker == 0xFF {
                    i += 1;
                    continue;
                }
                let len = usize::from(u16::from_be_bytes([bytes[i + 2], bytes[i + 3]]));
                if matches!(marker, 0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF) {
                    let seg = bytes.get(i + 4..i + 9).ok_or("JPEG 帧头不完整")?;
                    let h = u16::from_be_bytes([seg[1], seg[2]]);
                    let w = u16::from_be_bytes([seg[3], seg[4]]);
                    return Ok((u32::from(w), u32::from(h)));
                }
                if len < 2 {
                    return Err("JPEG 段长度非法".into());
                }
                i += 2 + len;
            }
            Err("JPEG 缺少帧头".into())
        }
        Kind::WebP => super::webp::size(bytes),
    }
}

pub(crate) fn decode(kind: Kind, bytes: &[u8]) -> Result<Pixmap, String> {
    match kind {
        Kind::Png => Pixmap::decode_png(bytes).map_err(|e| e.to_string()),
        Kind::Gif => decode_gif(bytes),
        Kind::Jpeg => decode_jpeg(bytes),
        Kind::WebP => super::webp::decode(bytes),
    }
}

fn check(w: u32, h: u32) -> Result<(), String> {
    if w == 0 || h == 0 || u64::from(w) * u64::from(h) > super::MAX_PIXELS {
        return Err("无效或过大的图片尺寸".into());
    }
    Ok(())
}

// ---------------------------------------------------------------- GIF

struct Cursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl Cursor<'_> {
    fn u8(&mut self) -> Result<u8, String> {
        let b = *self.bytes.get(self.pos).ok_or("GIF 数据截断")?;
        self.pos += 1;
        Ok(b)
    }
    fn u16(&mut self) -> Result<u16, String> {
        Ok(u16::from_le_bytes([self.u8()?, self.u8()?]))
    }
    fn take(&mut self, n: usize) -> Result<&[u8], String> {
        let end = self.pos.checked_add(n).ok_or("GIF 数据截断")?;
        let s = self.bytes.get(self.pos..end).ok_or("GIF 数据截断")?;
        self.pos = end;
        Ok(s)
    }
    /// 连续的数据子块，以长度 0 结束。
    fn sub_blocks(&mut self) -> Result<Vec<u8>, String> {
        let mut out = Vec::new();
        loop {
            let n = usize::from(self.u8()?);
            if n == 0 {
                return Ok(out);
            }
            out.extend_from_slice(self.take(n)?);
            if out.len() > super::MAX_BYTES * 4 {
                return Err("GIF 数据过大".into());
            }
        }
    }
}

/// 第一帧画到逻辑屏幕大小的透明画布上；帧外与透明索引保持透明。
fn decode_gif(bytes: &[u8]) -> Result<Pixmap, String> {
    let mut c = Cursor { bytes, pos: 6 };
    let (sw, sh) = (u32::from(c.u16()?), u32::from(c.u16()?));
    check(sw, sh)?;
    let flags = c.u8()?;
    c.u8()?; // 背景色索引：首帧之外的区域按 Chromium 保持透明
    c.u8()?;
    let global = if flags & 0x80 != 0 {
        Some(c.take(3 << ((flags & 7) + 1))?.to_vec())
    } else {
        None
    };
    let mut transparent = None;
    loop {
        match c.u8()? {
            0x21 => {
                let label = c.u8()?;
                let data = c.sub_blocks()?;
                if label == 0xF9 && data.len() >= 4 {
                    transparent = (data[0] & 1 != 0).then_some(data[3]);
                }
            }
            0x2C => break,
            0x3B => return Err("GIF 没有图像帧".into()),
            _ => return Err("GIF 块类型非法".into()),
        }
    }
    let (fx, fy) = (u32::from(c.u16()?), u32::from(c.u16()?));
    let (fw, fh) = (u32::from(c.u16()?), u32::from(c.u16()?));
    let fflags = c.u8()?;
    let local = if fflags & 0x80 != 0 {
        Some(c.take(3 << ((fflags & 7) + 1))?.to_vec())
    } else {
        None
    };
    let palette = local.or(global).ok_or("GIF 缺少调色板")?;
    let min_code = c.u8()?;
    if !(1..=11).contains(&min_code) {
        return Err("GIF LZW 码长非法".into());
    }
    let data = c.sub_blocks()?;
    let count = fw as usize * fh as usize;
    if count as u64 > super::MAX_PIXELS {
        return Err("GIF 帧过大".into());
    }
    let indices = lzw(&data, min_code, count);
    let mut out = Pixmap::new(sw, sh).ok_or("创建图片画布失败")?;
    let interlaced = fflags & 0x40 != 0;
    let rows: Vec<u32> = if interlaced {
        [(0, 8), (4, 8), (2, 4), (1, 2)]
            .iter()
            .flat_map(|&(start, step)| (start..fh).step_by(step))
            .collect()
    } else {
        (0..fh).collect()
    };
    let stride = sw as usize * 4;
    let pixels = out.data_mut();
    for (src_row, &row) in rows.iter().enumerate() {
        let y = fy + row;
        if y >= sh {
            continue;
        }
        for col in 0..fw {
            let x = fx + col;
            if x >= sw {
                continue;
            }
            // 数据不足时剩余像素保持透明，与 Chromium 对截断帧的处理一致。
            let Some(&index) = indices.get(src_row * fw as usize + col as usize) else {
                continue;
            };
            if Some(index) == transparent {
                continue;
            }
            let p = usize::from(index) * 3;
            let Some(rgb) = palette.get(p..p + 3) else {
                continue;
            };
            let o = y as usize * stride + x as usize * 4;
            pixels[o..o + 4].copy_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
        }
    }
    Ok(out)
}

/// GIF 变长 LZW。遇到结束码、数据耗尽或输出足量时停止。
fn lzw(data: &[u8], min_code: u8, limit: usize) -> Vec<u8> {
    let clear = 1u16 << min_code;
    let end = clear + 1;
    let mut prefix = vec![0u16; 4096];
    let mut suffix = vec![0u8; 4096];
    let mut first = vec![0u8; 4096];
    for i in 0..clear {
        suffix[usize::from(i)] = i as u8;
        first[usize::from(i)] = i as u8;
    }
    let mut out = Vec::with_capacity(limit);
    let mut size = u32::from(min_code) + 1;
    let mut next = end + 1;
    let mut prev: Option<u16> = None;
    let (mut acc, mut bits) = (0u32, 0u32);
    let mut stack = Vec::with_capacity(4096);
    let mut bytes = data.iter();
    while out.len() < limit {
        while bits < size {
            let Some(&b) = bytes.next() else {
                return out;
            };
            acc |= u32::from(b) << bits;
            bits += 8;
        }
        let code = (acc & ((1 << size) - 1)) as u16;
        acc >>= size;
        bits -= size;
        if code == clear {
            size = u32::from(min_code) + 1;
            next = end + 1;
            prev = None;
            continue;
        }
        if code == end {
            break;
        }
        let Some(p) = prev else {
            if code >= clear {
                return out;
            }
            out.push(code as u8);
            prev = Some(code);
            continue;
        };
        let known = code < next;
        if !known && code != next {
            return out;
        }
        let head = if known {
            first[usize::from(code)]
        } else {
            first[usize::from(p)]
        };
        if next < 4096 {
            prefix[usize::from(next)] = p;
            suffix[usize::from(next)] = head;
            first[usize::from(next)] = first[usize::from(p)];
            next += 1;
            if u32::from(next) == 1 << size && size < 12 {
                size += 1;
            }
        }
        stack.clear();
        let mut cur = code;
        while cur > end {
            stack.push(suffix[usize::from(cur)]);
            cur = prefix[usize::from(cur)];
        }
        stack.push(suffix[usize::from(cur)]);
        out.extend(stack.iter().rev());
        prev = Some(code);
    }
    out.truncate(limit);
    out
}

// ---------------------------------------------------------------- JPEG

pub(super) const ZIGZAG: [usize; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20,
    13, 6, 7, 14, 21, 28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59,
    52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];

#[derive(Clone, Default)]
pub(super) struct Huffman {
    /// 每个码长的 (最小码, 最大码, 值偏移)；最大码为 -1 表示该码长没有码字。
    min: [i32; 17],
    max: [i32; 18],
    offset: [i32; 17],
    values: Vec<u8>,
    /// DHT 原始码长计数（`htbl->bits[1..=16]`），供扫描开始时校验。
    counts: [u8; 16],
    /// 是否由 DHT 定义过（libjpeg 中 `*_huff_tbl_ptrs[n] != NULL`）。
    defined: bool,
}

impl Huffman {
    fn new(counts: &[u8; 16], values: Vec<u8>) -> Self {
        let mut h = Self {
            values,
            counts: *counts,
            defined: true,
            ..Self::default()
        };
        let mut code = 0i32;
        let mut k = 0i32;
        for len in 1..=16 {
            let n = i32::from(counts[len - 1]);
            h.offset[len] = k - code;
            h.min[len] = code;
            code += n;
            k += n;
            h.max[len] = if n > 0 { code - 1 } else { -1 };
            code <<= 1;
        }
        h.max[17] = i32::MAX;
        h
    }

    /// 扫描开始时对用到的表做的校验，对应 libjpeg-turbo jdhuff.c `jpeg_make_d_derived_tbl`：
    /// 表必须已定义（`JERR_NO_HUFF_TABLE`）、符号总数不超过 256、码字不溢出码长
    /// （不允许全 1 码，`JERR_BAD_HUFF_TABLE`），DC 表的符号只能是 0..=15（有损模式）。
    /// 未被扫描引用的表不校验，与上游一致。
    pub(super) fn validate(&self, is_dc: bool) -> Result<(), String> {
        if !self.defined {
            return Err("JPEG 引用了未定义的哈夫曼表".into());
        }
        let mut total = 0usize;
        let mut code = 0u32;
        for (l, &n) in self.counts.iter().enumerate() {
            total += usize::from(n);
            if total > 256 {
                return Err("JPEG 哈夫曼表非法".into());
            }
            code += u32::from(n);
            // Figure C.2：当前码长 si = l + 1 的码用完后仍须能放进 si 位。
            if n > 0 && code >= 1 << (l + 1) {
                return Err("JPEG 哈夫曼表非法".into());
            }
            code <<= 1;
        }
        if is_dc && self.values.iter().any(|&v| v > 15) {
            return Err("JPEG 直流哈夫曼符号非法".into());
        }
        Ok(())
    }
}

#[derive(Clone)]
pub(super) struct Component {
    pub(super) id: u8,
    pub(super) h: usize,
    pub(super) v: usize,
    pub(super) tq: usize,
    pub(super) td: usize,
    pub(super) ta: usize,
    /// 以 8×8 块为单位的平面尺寸（含填充）。
    pub(super) bw: usize,
    pub(super) bh: usize,
    pub(super) plane: Vec<u8>,
    pub(super) pred: i32,
}

pub(super) struct Bits<'a> {
    data: &'a [u8],
    pub(super) pos: usize,
    acc: u32,
    count: u32,
    /// `acc` 末尾的补零位数：遇到标记或数据尾时以 0 补位。
    pad: u32,
    /// libjpeg `insufficient_data`：消费到了补零位（`JWRN_HIT_MARKER`）。
    pub(super) exhausted: bool,
}

impl<'a> Bits<'a> {
    pub(super) fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            pos: 0,
            acc: 0,
            count: 0,
            pad: 0,
            exhausted: false,
        }
    }
}

impl Bits<'_> {
    fn fill(&mut self) {
        while self.count <= 24 {
            let mut b = 0u8;
            let mut real = false;
            if self.pos < self.data.len() {
                let cur = self.data[self.pos];
                if cur == 0xFF {
                    let next = self.data.get(self.pos + 1).copied().unwrap_or(0);
                    if next == 0 {
                        self.pos += 2;
                        b = 0xFF;
                        real = true;
                    }
                    // 其他标记：停止读取，以 0 补位（libjpeg 的 insufficient data 处理）。
                } else {
                    self.pos += 1;
                    b = cur;
                    real = true;
                }
            }
            // 停在标记或数据尾上（不前进），之后每次补位都记为补零位。
            if !real {
                self.pad += 8;
            }
            self.acc |= u32::from(b) << (24 - self.count);
            self.count += 8;
        }
    }
    /// 取走 n 位；超出真实位时记下数据不足。
    fn consume(&mut self, n: u32) {
        if n > self.count - self.pad {
            self.exhausted = true;
        }
        self.acc = if n >= 32 { 0 } else { self.acc << n };
        self.count -= n;
        self.pad = self.pad.min(self.count);
    }
    fn bit(&mut self) -> i32 {
        self.fill();
        let b = (self.acc >> 31) as i32;
        self.consume(1);
        b
    }
    pub(super) fn bits(&mut self, n: u32) -> i32 {
        if n == 0 {
            return 0;
        }
        self.fill();
        let v = (self.acc >> (32 - n)) as i32;
        self.consume(n);
        v
    }
    pub(super) fn decode(&mut self, table: &Huffman) -> Result<u8, String> {
        let mut code = 0i32;
        for len in 1..=16 {
            code = (code << 1) | self.bit();
            if table.max[len] >= 0 && code <= table.max[len] && code >= table.min[len] {
                let idx = (code + table.offset[len]) as usize;
                return table
                    .values
                    .get(idx)
                    .copied()
                    .ok_or_else(|| "JPEG 哈夫曼值越界".into());
            }
        }
        Err("JPEG 哈夫曼码非法".into())
    }
    /// 重启标记前按字节对齐并跳过 RSTn（`process_restart` 同时清除数据不足标记）。
    pub(super) fn restart(&mut self) {
        self.acc = 0;
        self.count = 0;
        self.pad = 0;
        self.exhausted = false;
        while self.pos + 1 < self.data.len() {
            if self.data[self.pos] == 0xFF && (0xD0..=0xD7).contains(&self.data[self.pos + 1]) {
                self.pos += 2;
                return;
            }
            self.pos += 1;
        }
    }
}

/// Chromium `ProgressMonitor` 的扫描数上限（jpeg_image_decoder.cc：`scan >= 100` 即中止）。
const MAX_SCANS: usize = 100;

/// 基线 DC 预测累加，对应 libjpeg-turbo jdhuff.c `decode_mcu_slow` / `decode_mcu_fast`：
/// `s += last_dc_val[ci]` 以 int 回绕（上游注释说明这是已知无害的溢出），系数按
/// `(JCOEF)s` 截成 16 位。渐进式的 `decode_mcu_DC_first` 则在溢出时报错，见 jpeg_progressive。
fn accumulate_dc(pred: &mut i32, diff: i32) -> i32 {
    *pred = pred.wrapping_add(diff);
    i32::from(*pred as i16)
}

pub(super) fn extend(v: i32, n: u32) -> i32 {
    if n == 0 {
        0
    } else if v < 1 << (n - 1) {
        v - (1 << n) + 1
    } else {
        v
    }
}

fn decode_jpeg(bytes: &[u8]) -> Result<Pixmap, String> {
    let mut quant = [[0i32; 64]; 4];
    let mut dc: [Huffman; 4] = Default::default();
    let mut ac: [Huffman; 4] = Default::default();
    let mut comps: Vec<Component> = Vec::new();
    let (mut width, mut height) = (0usize, 0usize);
    let mut restart = 0usize;
    let mut i = 2;
    let mut decoded = false;
    let mut adobe_rgb = false;
    let mut progressive: Option<bool> = None;
    let mut prog: Option<super::jpeg_progressive::Progressive> = None;
    // `cinfo->quant_tbl_ptrs[n] != NULL`：latch_quant_tables 要求扫描用到的量化表已定义。
    let mut quant_defined = [false; 4];
    // `cinfo->input_scan_number`：每个 SOS 加一。
    let mut scans = 0usize;
    while i + 4 <= bytes.len() {
        if bytes[i] != 0xFF {
            return Err("JPEG 标记错位".into());
        }
        let marker = bytes[i + 1];
        if marker == 0xFF {
            i += 1;
            continue;
        }
        if marker == 0xD9 {
            break;
        }
        let len = usize::from(u16::from_be_bytes([bytes[i + 2], bytes[i + 3]]));
        let seg = bytes.get(i + 4..i + 2 + len).ok_or("JPEG 段截断")?;
        match marker {
            0xDB => {
                let mut p = 0;
                while p < seg.len() {
                    // jdmarker.c get_dqt：高 4 位非 0 即 16 位精度；表号 ≥ NUM_QUANT_TBLS 为
                    // JERR_DQT_INDEX。量化值 0 上游不拒绝（平滑判定 smoothing_ok 另行处理）。
                    let pq = seg[p] >> 4;
                    let tq = usize::from(seg[p] & 15);
                    if tq >= 4 {
                        return Err("JPEG 量化表号非法".into());
                    }
                    quant_defined[tq] = true;
                    p += 1;
                    for k in 0..64 {
                        let v = if pq == 0 {
                            i32::from(*seg.get(p + k).ok_or("JPEG 量化表截断")?)
                        } else {
                            let b = seg.get(p + 2 * k..p + 2 * k + 2).ok_or("JPEG 量化表截断")?;
                            i32::from(u16::from_be_bytes([b[0], b[1]]))
                        };
                        quant[tq][ZIGZAG[k]] = v;
                    }
                    p += if pq == 0 { 64 } else { 128 };
                }
            }
            0xC4 => {
                // jdmarker.c get_dht：0x10 位选 AC 表，其余位是表号（≥ NUM_HUFF_TBLS 为
                // JERR_DHT_INDEX）；符号数超过 256 或超出段长为 JERR_BAD_HUFF_TABLE；
                // 段内剩余字节不为 0 为 JERR_BAD_LENGTH。码字溢出与 DC 符号范围在扫描开始时
                // 由 `Huffman::validate` 检查（jdhuff.c jpeg_make_d_derived_tbl）。
                let mut p = 0;
                while seg.len() - p > 16 {
                    let index = seg[p];
                    let is_ac = index & 0x10 != 0;
                    let th = usize::from(index & !0x10);
                    if th >= 4 {
                        return Err("JPEG 哈夫曼表号非法".into());
                    }
                    let mut counts = [0u8; 16];
                    counts.copy_from_slice(&seg[p + 1..p + 17]);
                    let n: usize = counts.iter().map(|&c| usize::from(c)).sum();
                    if n > 256 || n > seg.len() - p - 17 {
                        return Err("JPEG 哈夫曼表非法".into());
                    }
                    let values = seg[p + 17..p + 17 + n].to_vec();
                    let table = Huffman::new(&counts, values);
                    if is_ac {
                        ac[th] = table;
                    } else {
                        dc[th] = table;
                    }
                    p += 17 + n;
                }
                if p != seg.len() {
                    return Err("JPEG 哈夫曼段长度非法".into());
                }
            }
            0xDD => {
                let b = seg.get(..2).ok_or("JPEG DRI 截断")?;
                restart = usize::from(u16::from_be_bytes([b[0], b[1]]));
            }
            0xC0..=0xC2 => {
                if progressive.is_some() {
                    return Err("JPEG 帧头重复".into());
                }
                progressive = Some(marker == 0xC2);
                if seg.len() < 6 || seg[0] != 8 {
                    return Err("仅支持 8 位 JPEG".into());
                }
                height = usize::from(u16::from_be_bytes([seg[1], seg[2]]));
                width = usize::from(u16::from_be_bytes([seg[3], seg[4]]));
                check(width as u32, height as u32)?;
                let n = usize::from(seg[5]);
                if !(n == 1 || n == 3) {
                    return Err("仅支持灰度或 YCbCr JPEG".into());
                }
                for k in 0..n {
                    let c = seg.get(6 + 3 * k..9 + 3 * k).ok_or("JPEG 帧头截断")?;
                    let (h, v) = (usize::from(c[1] >> 4), usize::from(c[1] & 15));
                    if !(1..=4).contains(&h) || !(1..=4).contains(&v) {
                        return Err("JPEG 采样因子非法".into());
                    }
                    comps.push(Component {
                        id: c[0],
                        h,
                        v,
                        // 表号原样保存，扫描开始时按 latch_quant_tables 校验。
                        tq: usize::from(c[2]),
                        td: 0,
                        ta: 0,
                        bw: 0,
                        bh: 0,
                        plane: Vec::new(),
                        pred: 0,
                    });
                }
            }
            0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF => {
                return Err("不支持无损、分层或算术编码的 JPEG".into());
            }
            0xEE
                // Adobe APP14：transform = 0 表示 RGB 直存，Chromium 按 RGB 输出，此处不支持。
                if seg.starts_with(b"Adobe") && seg.get(11) == Some(&0) => {
                    adobe_rgb = true;
                }
            0xDA => {
                if comps.is_empty() {
                    return Err("JPEG 扫描先于帧头".into());
                }
                // Blink jpeg_image_decoder.cc `ProgressMonitor`：input_scan_number 达到 100
                // 即中止，基线与渐进式一视同仁（每个 SOS 都会重解整幅扫描，须有总量上限）。
                scans += 1;
                if scans >= MAX_SCANS {
                    return Err("JPEG 扫描数过多".into());
                }
                let hmax = comps.iter().map(|c| c.h).max().unwrap_or(1);
                let vmax = comps.iter().map(|c| c.v).max().unwrap_or(1);
                let mcux = width.div_ceil(8 * hmax);
                let mcuy = height.div_ceil(8 * vmax);
                if !decoded {
                    if adobe_rgb && comps.len() == 3 {
                        return Err("不支持未做颜色变换的 Adobe JPEG".into());
                    }
                    // jdsample.c jinit_upsampler：每个分量的输出组须是输入组的整数倍，
                    // 否则 JERR_FRACT_SAMPLE_NOTIMPL。
                    if comps.iter().any(|c| hmax % c.h != 0 || vmax % c.v != 0) {
                        return Err("JPEG 采样比非整数".into());
                    }
                    for c in &mut comps {
                        c.bw = mcux * c.h;
                        c.bh = mcuy * c.v;
                        c.plane = vec![0; c.bw * c.bh * 64];
                    }
                }
                let ns = usize::from(*seg.first().ok_or("JPEG 扫描头截断")?);
                // jdmarker.c get_sos：length == n * 2 + 6 且 1 ≤ n ≤ MAX_COMPS_IN_SCAN。
                if !(1..=4).contains(&ns) || seg.len() != 2 * ns + 4 {
                    return Err("JPEG 扫描头长度非法".into());
                }
                let mut order = Vec::new();
                for k in 0..ns {
                    let s = &seg[1 + 2 * k..3 + 2 * k];
                    let idx = comps
                        .iter()
                        .position(|c| c.id == s[0])
                        .ok_or("JPEG 扫描分量未知")?;
                    // 表号原样保存（`(c >> 4) & 15`、`c & 15`），越界由 Huffman 校验报错。
                    comps[idx].td = usize::from(s[1] >> 4);
                    comps[idx].ta = usize::from(s[1] & 15);
                    order.push(idx);
                }
                // jdinput.c per_scan_setup：交错扫描每 MCU 的块数不超过 D_MAX_BLOCKS_IN_MCU。
                if ns > 1
                    && order
                        .iter()
                        .map(|&k| comps[k].h * comps[k].v)
                        .sum::<usize>()
                        > 10
                {
                    return Err("JPEG 每 MCU 块数过多".into());
                }
                // jdinput.c latch_quant_tables：表号越界或未定义为 JERR_NO_QUANT_TABLE。
                for &k in &order {
                    if !quant_defined.get(comps[k].tq).copied().unwrap_or(false) {
                        return Err("JPEG 引用了未定义的量化表".into());
                    }
                }
                let start = i + 2 + len;
                let data = &bytes[start..];
                let used = if progressive == Some(true) {
                    // SOS 段尾：Ss、Se、Ah/Al（jdmarker.c get_sos）。
                    let tail = seg.get(1 + 2 * ns..4 + 2 * ns).ok_or("JPEG 扫描头截断")?;
                    let params = super::jpeg_progressive::ScanParams {
                        ss: usize::from(tail[0]),
                        se: usize::from(tail[1]),
                        ah: u32::from(tail[2] >> 4),
                        al: u32::from(tail[2] & 15),
                    };
                    let state = prog
                        .get_or_insert_with(|| super::jpeg_progressive::Progressive::new(&comps));
                    state.scan(
                        data,
                        &mut comps,
                        &order,
                        params,
                        &quant,
                        (&dc, &ac),
                        [mcux, mcuy],
                        [width, height, hmax, vmax],
                        restart,
                    )?
                } else {
                    // jdhuff.c start_pass_huff_decoder：本扫描各分量的 DC、AC 表都要建派生表。
                    for &k in &order {
                        dc.get(comps[k].td)
                            .ok_or("JPEG 引用了未定义的哈夫曼表")?
                            .validate(true)?;
                        ac.get(comps[k].ta)
                            .ok_or("JPEG 引用了未定义的哈夫曼表")?
                            .validate(false)?;
                    }
                    scan(
                        data,
                        &mut comps,
                        &order,
                        &quant,
                        (&dc, &ac),
                        [mcux, mcuy],
                        [width, height, hmax, vmax],
                        restart,
                    )?
                };
                decoded = true;
                // 跳过熵编码数据，停在下一个非填充、非重启的标记上。
                let mut k = start + used;
                while k + 1 < bytes.len()
                    && (bytes[k] != 0xFF || matches!(bytes[k + 1], 0x00 | 0xD0..=0xD7 | 0xFF))
                {
                    k += 1;
                }
                i = k;
                continue;
            }
            _ => {}
        }
        i += 2 + len;
    }
    if !decoded {
        return Err("JPEG 缺少扫描数据".into());
    }
    let hmax = comps.iter().map(|c| c.h).max().unwrap_or(1);
    let vmax = comps.iter().map(|c| c.v).max().unwrap_or(1);
    if let Some(state) = &prog {
        // 缓冲图像模式：全部扫描读完后一次输出（jdcoefct.c decompress_data / smooth）。
        state.output(
            &mut comps,
            [width, height, hmax, vmax],
            height.div_ceil(8 * vmax),
        );
    }
    let planes: Vec<Vec<u8>> = comps
        .iter()
        .map(|c| upsample(c, [width, height], [hmax, vmax]))
        .collect();
    let mut out = Pixmap::new(width as u32, height as u32).ok_or("创建图片画布失败")?;
    let px = out.data_mut();
    for k in 0..width * height {
        let rgb = if planes.len() == 1 {
            let y = planes[0][k];
            [y, y, y]
        } else {
            ycc_to_rgb(planes[0][k], planes[1][k], planes[2][k])
        };
        px[k * 4..k * 4 + 4].copy_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
    }
    Ok(out)
}

#[allow(clippy::too_many_arguments)]
fn scan(
    data: &[u8],
    comps: &mut [Component],
    order: &[usize],
    quant: &[[i32; 64]; 4],
    (dc, ac): (&[Huffman; 4], &[Huffman; 4]),
    [mcux, mcuy]: [usize; 2],
    [width, height, hmax, vmax]: [usize; 4],
    restart: usize,
) -> Result<usize, String> {
    let mut bits = Bits::new(data);
    let decode_block =
        |bits: &mut Bits<'_>, c: &mut Component, bx: usize, by: usize| -> Result<(), String> {
            let mut block = [0i32; 64];
            // DC 表已在扫描开始时校验，符号 ≤ 15。
            let n = u32::from(bits.decode(&dc[c.td])?);
            let diff = extend(bits.bits(n), n);
            block[0] = accumulate_dc(&mut c.pred, diff);
            let mut k = 1;
            while k < 64 {
                let rs = bits.decode(&ac[c.ta])?;
                let (r, s) = (usize::from(rs >> 4), u32::from(rs & 15));
                if s == 0 {
                    if r == 15 {
                        k += 16;
                        continue;
                    }
                    break;
                }
                k += r;
                if k > 63 {
                    return Err("JPEG 交流系数越界".into());
                }
                block[ZIGZAG[k]] = extend(bits.bits(s), s);
                k += 1;
            }
            let q = &quant[c.tq];
            let mut out = [0u8; 64];
            idct_islow(&block, q, &mut out);
            let stride = c.bw * 8;
            for row in 0..8 {
                let o = (by * 8 + row) * stride + bx * 8;
                c.plane[o..o + 8].copy_from_slice(&out[row * 8..row * 8 + 8]);
            }
            Ok(())
        };
    let mut done = 0usize;
    let check_restart =
        |bits: &mut Bits<'_>, comps: &mut [Component], done: usize, total: usize| {
            if restart > 0 && done % restart == 0 && done < total {
                bits.restart();
                for c in comps.iter_mut() {
                    c.pred = 0;
                }
            }
        };
    if order.len() == 1 {
        // 非交错扫描：只遍历覆盖该分量实际尺寸的块。
        let idx = order[0];
        let (h, v) = (comps[idx].h, comps[idx].v);
        let cw = (width * h).div_ceil(hmax).div_ceil(8);
        let ch = (height * v).div_ceil(vmax).div_ceil(8);
        let total = cw * ch;
        for by in 0..ch {
            for bx in 0..cw {
                decode_block(&mut bits, &mut comps[idx], bx, by)?;
                done += 1;
                check_restart(&mut bits, &mut *comps, done, total);
            }
        }
    } else {
        let total = mcux * mcuy;
        for my in 0..mcuy {
            for mx in 0..mcux {
                for &idx in order {
                    let (h, v) = (comps[idx].h, comps[idx].v);
                    for y in 0..v {
                        for x in 0..h {
                            decode_block(&mut bits, &mut comps[idx], mx * h + x, my * v + y)?;
                        }
                    }
                }
                done += 1;
                check_restart(&mut bits, &mut *comps, done, total);
            }
        }
    }
    Ok(bits.pos)
}

/// libjpeg `prepare_range_limit_table` 的 IDCT 输出表：按 10 位回绕后再限幅。
fn range_limit(x: i32) -> u8 {
    let idx = x & 1023;
    match idx {
        0..=127 => (idx + 128) as u8,
        128..=511 => 255,
        512..=895 => 0,
        _ => (idx - 896) as u8,
    }
}

/// libjpeg `jpeg_idct_islow`（CONST_BITS = 13，PASS1_BITS = 2）。
pub(super) fn idct_islow(coef: &[i32; 64], quant: &[i32; 64], out: &mut [u8; 64]) {
    const CONST_BITS: i32 = 13;
    const PASS1_BITS: i32 = 2;
    const F0_298: i64 = 2446;
    const F0_390: i64 = 3196;
    const F0_541: i64 = 4433;
    const F0_765: i64 = 6270;
    const F0_899: i64 = 7373;
    const F1_175: i64 = 9633;
    const F1_501: i64 = 12299;
    const F1_847: i64 = 15137;
    const F1_961: i64 = 16069;
    const F2_053: i64 = 16819;
    const F2_562: i64 = 20995;
    const F3_072: i64 = 25172;
    let descale = |x: i64, n: i32| (x + (1i64 << (n - 1))) >> n;
    // 偶部与奇部共用，输入为 8 个已反量化的值，返回 (tmp10..13, tmp0..3)。
    let butterfly = |v: [i64; 8]| -> [i64; 8] {
        let (z2, z3) = (v[2], v[6]);
        let z1 = (z2 + z3) * F0_541;
        let tmp2 = z1 + z3 * -F1_847;
        let tmp3 = z1 + z2 * F0_765;
        let tmp0 = (v[0] + v[4]) << CONST_BITS;
        let tmp1 = (v[0] - v[4]) << CONST_BITS;
        let (tmp10, tmp13) = (tmp0 + tmp3, tmp0 - tmp3);
        let (tmp11, tmp12) = (tmp1 + tmp2, tmp1 - tmp2);
        let (mut t0, mut t1, mut t2, mut t3) = (v[7], v[5], v[3], v[1]);
        let z1 = t0 + t3;
        let z2 = t1 + t2;
        let z3 = t0 + t2;
        let z4 = t1 + t3;
        let z5 = (z3 + z4) * F1_175;
        t0 *= F0_298;
        t1 *= F2_053;
        t2 *= F3_072;
        t3 *= F1_501;
        let z1 = z1 * -F0_899;
        let z2 = z2 * -F2_562;
        let z3 = z3 * -F1_961 + z5;
        let z4 = z4 * -F0_390 + z5;
        t0 += z1 + z3;
        t1 += z2 + z4;
        t2 += z2 + z3;
        t3 += z1 + z4;
        [
            tmp10 + t3,
            tmp11 + t2,
            tmp12 + t1,
            tmp13 + t0,
            tmp13 - t0,
            tmp12 - t1,
            tmp11 - t2,
            tmp10 - t3,
        ]
    };
    let mut ws = [0i64; 64];
    for col in 0..8 {
        let deq = |k: usize| i64::from(coef[k * 8 + col]) * i64::from(quant[k * 8 + col]);
        if (1..8).all(|k| coef[k * 8 + col] == 0) {
            let dc = deq(0) << PASS1_BITS;
            for k in 0..8 {
                ws[k * 8 + col] = dc;
            }
            continue;
        }
        let r = butterfly(std::array::from_fn(deq));
        for k in 0..8 {
            ws[k * 8 + col] = descale(r[k], CONST_BITS - PASS1_BITS);
        }
    }
    for row in 0..8 {
        let w = &ws[row * 8..row * 8 + 8];
        if w[1..].iter().all(|&v| v == 0) {
            let v = range_limit(descale(w[0], PASS1_BITS + 3) as i32);
            out[row * 8..row * 8 + 8].fill(v);
            continue;
        }
        let r = butterfly(std::array::from_fn(|k| w[k]));
        for k in 0..8 {
            out[row * 8 + k] = range_limit(descale(r[k], CONST_BITS + PASS1_BITS + 3) as i32);
        }
    }
}

/// 把分量平面上采样到整幅图尺寸。比例为 2:1 时用 libjpeg-turbo 的三角形滤波，
/// 其他比例按整数倍复制（`int_upsample`）。上下边界复制首末行（jdmainct 的上下文行）。
/// jdsample.c `jinit_upsampler`：h2v1 / h2v2 只有下采样宽度大于 2 时才用 fancy 滤波，
/// 否则退回逐点复制（`h2v1_upsample` / `h2v2_upsample`，纵向也不混合）；h1v2 不受此限。
fn upsample(c: &Component, [width, height]: [usize; 2], [hmax, vmax]: [usize; 2]) -> Vec<u8> {
    let stride = c.bw * 8;
    let rows = c.bh * 8;
    // 下采样后的有效尺寸（jdinput.c 的 downsampled_width / height）。
    let dw = (width * c.h).div_ceil(hmax).max(1);
    let dh = (height * c.v).div_ceil(vmax).max(1);
    let at = |x: usize, y: usize| i32::from(c.plane[y.min(rows - 1) * stride + x.min(stride - 1)]);
    let (fx, fy) = (hmax / c.h, vmax / c.v);
    let fancy_h2 = dw > 2;
    let mut out = vec![0u8; width * height];
    // 横向：2 倍时三角形滤波；输入为一行（可能已是纵向混合后的列和）。
    let h2 = |row: &dyn Fn(usize) -> i32, x: usize, last: usize| -> (i32, i32) {
        let (i, odd) = (x / 2, x % 2 == 1);
        let cur = row(i);
        if !odd {
            if i == 0 {
                (cur, 0)
            } else {
                (cur * 3 + row(i - 1), 1)
            }
        } else if i + 1 >= last.max(1) {
            (cur, 0)
        } else {
            (cur * 3 + row(i + 1), 2)
        }
    };
    for y in 0..height {
        for x in 0..width {
            let v = if fx == 1 && fy == 1 {
                at(x, y)
            } else if fx == 2 && (fy == 1 || fy == 2) && !fancy_h2 {
                at(x / 2, y / fy)
            } else if fx == 2 && fy == 1 {
                let row = |i: usize| at(i, y);
                let (sum, kind) = h2(&row, x, dw);
                match kind {
                    0 => sum,
                    1 => (sum + 1) >> 2,
                    _ => (sum + 2) >> 2,
                }
            } else if fx == 1 && fy == 2 {
                let (i, odd) = (y / 2, y % 2 == 1);
                let other = if odd {
                    (i + 1).min(dh - 1)
                } else {
                    i.saturating_sub(1)
                };
                let sum = at(x, i) * 3 + at(x, other);
                (sum + if odd { 2 } else { 1 }) >> 2
            } else if fx == 2 && fy == 2 {
                let (i, odd) = (y / 2, y % 2 == 1);
                let other = if odd {
                    (i + 1).min(dh - 1)
                } else {
                    i.saturating_sub(1)
                };
                let colsum = |k: usize| at(k, i) * 3 + at(k, other);
                let (j, right) = (x / 2, x % 2 == 1);
                let this = colsum(j);
                if !right {
                    if j == 0 {
                        (this * 4 + 8) >> 4
                    } else {
                        (this * 3 + colsum(j - 1) + 8) >> 4
                    }
                } else if j + 1 >= dw {
                    (this * 4 + 7) >> 4
                } else {
                    (this * 3 + colsum(j + 1) + 7) >> 4
                }
            } else {
                at(x / fx, y / fy)
            };
            out[y * width + x] = v.clamp(0, 255) as u8;
        }
    }
    out
}

/// libjpeg `ycc_rgb_convert`，SCALEBITS = 16 的定点表。
fn ycc_to_rgb(y: u8, cb: u8, cr: u8) -> [u8; 3] {
    const ONE_HALF: i64 = 1 << 15;
    let (y, cb, cr) = (i64::from(y), i64::from(cb) - 128, i64::from(cr) - 128);
    let r = y + ((91881 * cr + ONE_HALF) >> 16);
    let g = y + ((-22554 * cb + ONE_HALF + -46802 * cr) >> 16);
    let b = y + ((116130 * cb + ONE_HALF) >> 16);
    [r, g, b].map(|v| v.clamp(0, 255) as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sniffs_by_signature() {
        assert_eq!(sniff(b"GIF89a...."), Some(Kind::Gif));
        assert_eq!(sniff(&[0xFF, 0xD8, 0xFF, 0xE0]), Some(Kind::Jpeg));
        assert_eq!(sniff(b"<svg"), None);
    }

    #[test]
    fn png_ihdr_header_is_shared_by_all_size_readers() {
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        png.extend(13u32.to_be_bytes());
        png.extend(b"IHDR");
        png.extend(3u32.to_be_bytes());
        png.extend(5u32.to_be_bytes());
        assert_eq!(size(Kind::Png, &png), Ok((3, 5)));
        let h = png_ihdr(&png).unwrap();
        assert_eq!((h.chunk_len, h.width, h.height), (13, 3, 5));
        // 声明长度不是 13：排版尺寸按 IHDR 非法拒绝，位图字形（png crate 语义）照常取宽高。
        png[11] = 14;
        assert_eq!(size(Kind::Png, &png), Err("PNG 缺少合法 IHDR".into()));
        assert_eq!(png_ihdr(&png).map(|h| h.width), Some(3));
        // 首块不是 IHDR、或不足 24 字节。
        png[12] = b'X';
        assert!(png_ihdr(&png).is_none());
        assert!(png_ihdr(&png[..23]).is_none());
    }

    #[test]
    fn gif_first_frame_with_transparency() {
        // 2×1 逻辑屏幕，全局调色板 2 色（红、蓝），透明索引 1，像素 [0, 1]。
        let mut gif = b"GIF89a".to_vec();
        gif.extend([2, 0, 1, 0, 0x80, 0, 0]);
        gif.extend([255, 0, 0, 0, 0, 255]);
        gif.extend([0x21, 0xF9, 4, 1, 0, 0, 1, 0]);
        gif.extend([0x2C, 0, 0, 0, 0, 2, 0, 1, 0, 0]);
        // 最小码长 2：清除码 4，结束码 5；码流 4, 0, 1, 5（3 位）。
        gif.extend([2, 2, 0x44, 0x0A, 0, 0x3B]);
        let image = decode(Kind::Gif, &gif).unwrap();
        assert_eq!(&image.data()[..4], &[255, 0, 0, 255]);
        assert_eq!(image.data()[7], 0);
    }

    #[test]
    fn narrow_chroma_uses_box_upsampling() {
        // 4×1 的 4:2:2：色度下采样宽 2，libjpeg-turbo 不走 fancy，逐点复制。
        let mut plane = vec![0u8; 64];
        plane[..2].copy_from_slice(&[10, 50]);
        let c = Component {
            id: 1,
            h: 1,
            v: 1,
            tq: 0,
            td: 0,
            ta: 0,
            bw: 1,
            bh: 1,
            plane,
            pred: 0,
        };
        assert_eq!(upsample(&c, [4, 1], [2, 1]), vec![10, 10, 50, 50]);
    }

    #[test]
    fn idct_dc_only_and_color_conversion() {
        let mut coef = [0; 64];
        coef[0] = 8;
        let mut quant = [1; 64];
        quant[0] = 16;
        let mut out = [0u8; 64];
        idct_islow(&coef, &quant, &mut out);
        // DC = 128 → 平移 128 + 128 / 8 = 144。
        assert!(out.iter().all(|&v| v == 144));
        assert_eq!(ycc_to_rgb(128, 128, 128), [128, 128, 128]);
        assert_eq!(range_limit(-300), 0);
        assert_eq!(range_limit(300), 255);
    }

    // ---- 构造最小 JPEG：8×8、全 1 量化表、DC / AC 表各只有一个 1 位码（符号 0），
    // 熵编码数据一个 0 字节 = DC 差 0 + EOB，解出全 128 灰。

    fn seg(marker: u8, body: &[u8]) -> Vec<u8> {
        let mut v = vec![0xFF, marker];
        v.extend(u16::try_from(body.len() + 2).unwrap().to_be_bytes());
        v.extend(body);
        v
    }

    fn dqt(index: u8) -> Vec<u8> {
        let mut body = vec![index];
        body.extend([1u8; 64]);
        seg(0xDB, &body)
    }

    fn dht(index: u8, counts: [u8; 16], values: &[u8]) -> Vec<u8> {
        let mut body = vec![index];
        body.extend(counts);
        body.extend(values);
        seg(0xC4, &body)
    }

    fn one_code() -> [u8; 16] {
        let mut c = [0u8; 16];
        c[0] = 1;
        c
    }

    fn sof(comps: &[[u8; 3]]) -> Vec<u8> {
        let mut body = vec![8, 0, 8, 0, 8, u8::try_from(comps.len()).unwrap()];
        for c in comps {
            body.extend(c);
        }
        seg(0xC0, &body)
    }

    fn sos(comps: &[[u8; 2]]) -> Vec<u8> {
        let mut body = vec![u8::try_from(comps.len()).unwrap()];
        for c in comps {
            body.extend(c);
        }
        body.extend([0, 63, 0]);
        let mut v = seg(0xDA, &body);
        v.push(0);
        v
    }

    fn jpeg(parts: &[Vec<u8>]) -> Vec<u8> {
        let mut v = vec![0xFF, 0xD8];
        for p in parts {
            v.extend(p);
        }
        v.extend([0xFF, 0xD9]);
        v
    }

    fn gray(dc_table: Vec<u8>) -> Vec<u8> {
        jpeg(&[
            dqt(0),
            sof(&[[1, 0x11, 0]]),
            dc_table,
            dht(0x10, one_code(), &[0]),
            sos(&[[1, 0x00]]),
        ])
    }

    fn err(bytes: &[u8]) -> Option<String> {
        decode(Kind::Jpeg, bytes).err()
    }

    #[test]
    fn minimal_baseline_jpeg_decodes() {
        let image = decode(Kind::Jpeg, &gray(dht(0x00, one_code(), &[0]))).unwrap();
        assert!(image.data().chunks(4).all(|p| p == [128, 128, 128, 255]));
    }

    #[test]
    fn baseline_dc_prediction_wraps_like_libjpeg() {
        // jdhuff.c：last_dc_val 以 int 回绕，输出系数截成 JCOEF（16 位）。
        let mut pred = i32::MAX;
        assert_eq!(accumulate_dc(&mut pred, 1), 0);
        assert_eq!(pred, i32::MIN);
        let mut pred = 32767;
        assert_eq!(accumulate_dc(&mut pred, 1), -32768);
        assert_eq!(pred, 32768);
    }

    #[test]
    fn dc_huffman_symbol_above_15_is_rejected() {
        assert_eq!(
            err(&gray(dht(0x00, one_code(), &[16]))).as_deref(),
            Some("JPEG 直流哈夫曼符号非法")
        );
        // 上游只在扫描引用时校验：未被引用的 DC 表 1 里有非法符号不影响解码。
        let mut bytes = gray(dht(0x00, one_code(), &[0]));
        let extra = dht(0x01, one_code(), &[16]);
        bytes.splice(2..2, extra);
        assert!(decode(Kind::Jpeg, &bytes).is_ok());
    }

    #[test]
    fn malformed_huffman_tables_are_rejected() {
        // 3 个 1 位码：码字溢出（jpeg_make_d_derived_tbl JERR_BAD_HUFF_TABLE）。
        let mut over = [0u8; 16];
        over[0] = 3;
        assert_eq!(
            err(&gray(dht(0x00, over, &[0, 1, 2]))).as_deref(),
            Some("JPEG 哈夫曼表非法")
        );
        // 符号总数 257 > 256（get_dht）。
        let mut many = [0u8; 16];
        many[14] = 2;
        many[15] = 255;
        assert_eq!(
            err(&gray(dht(0x00, many, &[0; 257]))).as_deref(),
            Some("JPEG 哈夫曼表非法")
        );
        // 表号 4（index 0x04）超出 NUM_HUFF_TBLS。
        assert_eq!(
            err(&gray(dht(0x04, one_code(), &[0]))).as_deref(),
            Some("JPEG 哈夫曼表号非法")
        );
        // 段尾多出不足一张表的字节（JERR_BAD_LENGTH）。
        let mut body = vec![0x00];
        body.extend(one_code());
        body.extend([0, 0xAA]);
        assert_eq!(
            err(&gray(seg(0xC4, &body))).as_deref(),
            Some("JPEG 哈夫曼段长度非法")
        );
    }

    #[test]
    fn quant_table_index_must_be_defined_and_in_range() {
        // DQT 表号 5 不再被掩成 1。
        let mut bytes = gray(dht(0x00, one_code(), &[0]));
        bytes.splice(2..2, dqt(0x05));
        assert_eq!(err(&bytes).as_deref(), Some("JPEG 量化表号非法"));
        // 分量引用未定义的量化表 1。
        let bytes = jpeg(&[
            dqt(0),
            sof(&[[1, 0x11, 1]]),
            dht(0x00, one_code(), &[0]),
            dht(0x10, one_code(), &[0]),
            sos(&[[1, 0x00]]),
        ]);
        assert_eq!(err(&bytes).as_deref(), Some("JPEG 引用了未定义的量化表"));
    }

    #[test]
    fn baseline_scan_count_is_capped() {
        // Blink ProgressMonitor：第 100 个 SOS 中止；99 个照常解码。
        let with_scans = |n: usize| {
            let mut parts = vec![
                dqt(0),
                sof(&[[1, 0x11, 0]]),
                dht(0x00, one_code(), &[0]),
                dht(0x10, one_code(), &[0]),
            ];
            parts.extend(std::iter::repeat_n(sos(&[[1, 0x00]]), n));
            jpeg(&parts)
        };
        assert!(decode(Kind::Jpeg, &with_scans(99)).is_ok());
        assert_eq!(err(&with_scans(100)).as_deref(), Some("JPEG 扫描数过多"));
    }

    #[test]
    fn sampling_factors_and_mcu_size_are_checked() {
        let tables = || {
            vec![
                dqt(0),
                dht(0x00, one_code(), &[0]),
                dht(0x10, one_code(), &[0]),
            ]
        };
        // 3:2:1 横向采样：2 不整除 3（jdsample.c JERR_FRACT_SAMPLE_NOTIMPL）。
        let mut parts = tables();
        parts.push(sof(&[[1, 0x31, 0], [2, 0x21, 0], [3, 0x11, 0]]));
        parts.push(sos(&[[1, 0], [2, 0], [3, 0]]));
        assert_eq!(err(&jpeg(&parts)).as_deref(), Some("JPEG 采样比非整数"));
        // 三个 2×2 分量交错：每 MCU 12 块 > D_MAX_BLOCKS_IN_MCU。
        let mut parts = tables();
        parts.push(sof(&[[1, 0x22, 0], [2, 0x22, 0], [3, 0x22, 0]]));
        parts.push(sos(&[[1, 0], [2, 0], [3, 0]]));
        assert_eq!(err(&jpeg(&parts)).as_deref(), Some("JPEG 每 MCU 块数过多"));
        // 扫描头分量数为 0（get_sos JERR_BAD_LENGTH）。
        let mut parts = tables();
        parts.push(sof(&[[1, 0x11, 0]]));
        parts.push(seg(0xDA, &[0, 0, 63, 0]));
        assert_eq!(err(&jpeg(&parts)).as_deref(), Some("JPEG 扫描头长度非法"));
    }
}
