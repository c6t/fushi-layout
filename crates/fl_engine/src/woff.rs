//! `@font-face` 的 WOFF 1.0 / WOFF 2.0 容器解码：还原成 SFNT（TrueType / OpenType）字节交给 rustybuzz。
//!
//! - WOFF 1.0（W3C REC「WOFF File Format 1.0」§3–§5）：逐表 zlib 压缩，`compLength == origLength` 时未压缩；
//! - WOFF 2.0（W3C REC「WOFF File Format 2.0」§3–§5）：全部表拼接后整体 Brotli 压缩；
//!   `glyf` / `loca` 的变换（§5.1–§5.3）与 `hmtx` 的变换（§5.4）在这里逆变换回标准表。
//!
//! 只用 `miniz_oxide`（zlib，`#![forbid(unsafe_code)]`）与 `brotli-decompressor`（默认特性下
//! `forbid(unsafe_code)`），不引入含 `unsafe` 的依赖。字体集合（`ttcf` flavor 的 WOFF2）暂不支持，按
//! 加载失败处理，由 `@font-face` 的 `src` 回退到下一个候选。

use std::io::Read;

/// 解压后 SFNT 的上限（防御构造的超大声明长度）。
const MAX_SFNT_BYTES: usize = 64 * 1024 * 1024;

const TAG_GLYF: [u8; 4] = *b"glyf";
const TAG_HEAD: [u8; 4] = *b"head";
const TAG_LOCA: [u8; 4] = *b"loca";
const TAG_HMTX: [u8; 4] = *b"hmtx";
const TAG_HHEA: [u8; 4] = *b"hhea";
const TAG_MAXP: [u8; 4] = *b"maxp";

/// 把 WOFF 1.0（`wOFF`）或 WOFF 2.0（`wOF2`）容器还原成 SFNT；其他载荷原样返回。
pub fn decode_font_container(bytes: Vec<u8>) -> Result<Vec<u8>, String> {
    Ok(decompress(&bytes)?.unwrap_or(bytes))
}

/// 只有压缩容器才产生新的载荷。未压缩时由调用方继续使用原分配。
pub(crate) fn decompress(bytes: &[u8]) -> Result<Option<Vec<u8>>, String> {
    if bytes.starts_with(b"wOFF") {
        decode_woff1(bytes)
            .map(Some)
            .map_err(|e| format!("WOFF 1.0 解码失败：{e}"))
    } else if bytes.starts_with(b"wOF2") {
        decode_woff2(bytes)
            .map(Some)
            .map_err(|e| format!("WOFF 2.0 解码失败：{e}"))
    } else {
        Ok(None)
    }
}

/// 大端顺序读取器（越界一律报错，不 panic）。
struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn bytes(&mut self, n: usize) -> Result<&'a [u8], String> {
        let end = self
            .pos
            .checked_add(n)
            .filter(|&e| e <= self.data.len())
            .ok_or_else(|| "数据被截断".to_owned())?;
        let out = &self.data[self.pos..end];
        self.pos = end;
        Ok(out)
    }

    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.bytes(1)?[0])
    }

    fn u16(&mut self) -> Result<u16, String> {
        let b = self.bytes(2)?;
        Ok(u16::from_be_bytes([b[0], b[1]]))
    }

    fn i16(&mut self) -> Result<i16, String> {
        let b = self.bytes(2)?;
        Ok(i16::from_be_bytes([b[0], b[1]]))
    }

    fn u32(&mut self) -> Result<u32, String> {
        let b = self.bytes(4)?;
        Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn tag(&mut self) -> Result<[u8; 4], String> {
        let b = self.bytes(4)?;
        Ok([b[0], b[1], b[2], b[3]])
    }

    /// WOFF2 §4.1 UIntBase128：至多 5 字节，不允许前导 0x80，不得溢出 32 位。
    fn base128(&mut self) -> Result<u32, String> {
        let mut acc: u32 = 0;
        for i in 0..5 {
            let b = self.u8()?;
            if i == 0 && b == 0x80 {
                return Err("UIntBase128 有前导零".to_owned());
            }
            if acc & 0xFE00_0000 != 0 {
                return Err("UIntBase128 溢出".to_owned());
            }
            acc = (acc << 7) | u32::from(b & 0x7F);
            if b & 0x80 == 0 {
                return Ok(acc);
            }
        }
        Err("UIntBase128 超过 5 字节".to_owned())
    }

    /// WOFF2 §4.2 255UInt16。
    fn u255(&mut self) -> Result<u16, String> {
        match self.u8()? {
            253 => self.u16(),
            255 => Ok(u16::from(self.u8()?) + 253),
            254 => Ok(u16::from(self.u8()?) + 506),
            c => Ok(u16::from(c)),
        }
    }
}

fn usize_of(v: u32) -> usize {
    usize::try_from(v).unwrap_or(usize::MAX)
}

/// WOFF 1.0 §4 / §5：44 字节文件头 + 每表 20 字节目录项，表数据逐个 zlib 解压。
fn decode_woff1(data: &[u8]) -> Result<Vec<u8>, String> {
    let mut r = Reader::new(data);
    r.tag()?; // signature
    let flavor = r.u32()?;
    r.u32()?; // length
    let num_tables = r.u16()?;
    r.u16()?; // reserved
    let total_sfnt = usize_of(r.u32()?);
    if total_sfnt > MAX_SFNT_BYTES {
        return Err("totalSfntSize 过大".to_owned());
    }
    r.bytes(2 + 2 + 4 * 5)?; // version、metadata、private 块
    let mut tables: Vec<([u8; 4], Vec<u8>)> = Vec::with_capacity(usize::from(num_tables));
    for _ in 0..num_tables {
        let tag = r.tag()?;
        let offset = usize_of(r.u32()?);
        let comp_len = usize_of(r.u32()?);
        let orig_len = usize_of(r.u32()?);
        r.u32()?; // origChecksum
        if orig_len > MAX_SFNT_BYTES {
            return Err("表长度过大".to_owned());
        }
        let raw = offset
            .checked_add(comp_len)
            .and_then(|end| data.get(offset..end))
            .ok_or_else(|| "表数据越界".to_owned())?;
        let table = match comp_len.cmp(&orig_len) {
            std::cmp::Ordering::Equal => raw.to_vec(),
            std::cmp::Ordering::Less => {
                let out = miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(raw, orig_len)
                    .map_err(|e| format!("zlib 解压失败：{e:?}"))?;
                if out.len() != orig_len {
                    return Err("解压后长度与 origLength 不符".to_owned());
                }
                out
            }
            std::cmp::Ordering::Greater => return Err("compLength 大于 origLength".to_owned()),
        };
        tables.push((tag, table));
    }
    Ok(build_sfnt(flavor, tables))
}

/// WOFF2 §4.1 已知表标签（目录项 flags 低 6 位的索引）。
const KNOWN_TAGS: [&[u8; 4]; 63] = [
    b"cmap", b"head", b"hhea", b"hmtx", b"maxp", b"name", b"OS/2", b"post", b"cvt ", b"fpgm",
    b"glyf", b"loca", b"prep", b"CFF ", b"VORG", b"EBDT", b"EBLC", b"gasp", b"hdmx", b"kern",
    b"LTSH", b"PCLT", b"VDMX", b"vhea", b"vmtx", b"BASE", b"GDEF", b"GPOS", b"GSUB", b"EBSC",
    b"JSTF", b"MATH", b"CBDT", b"CBLC", b"COLR", b"CPAL", b"SVG ", b"sbix", b"acnt", b"avar",
    b"bdat", b"bloc", b"bsln", b"cvar", b"fdsc", b"feat", b"fmtx", b"fvar", b"gvar", b"hsty",
    b"just", b"lcar", b"mort", b"morx", b"opbd", b"prop", b"trak", b"Zapf", b"Silf", b"Glat",
    b"Gloc", b"Feat", b"Sill",
];

struct Woff2Entry {
    tag: [u8; 4],
    transform_version: u8,
    stored_len: usize,
}

impl Woff2Entry {
    /// §4.1：`glyf` / `loca` 的变换版本 0 表示已变换、3 表示空变换；其余表 0 表示空变换。
    fn transformed(&self) -> bool {
        if self.tag == TAG_GLYF || self.tag == TAG_LOCA {
            self.transform_version != 3
        } else {
            self.transform_version != 0
        }
    }
}

/// WOFF 2.0 §3 / §4 / §5：48 字节文件头、变长表目录、Brotli 压缩的表数据流，再逆变换 glyf/loca/hmtx。
fn decode_woff2(data: &[u8]) -> Result<Vec<u8>, String> {
    let mut r = Reader::new(data);
    r.tag()?; // signature
    let flavor = r.u32()?;
    if flavor == u32::from_be_bytes(*b"ttcf") {
        return Err("暂不支持 WOFF2 字体集合".to_owned());
    }
    r.u32()?; // length
    let num_tables = r.u16()?;
    r.u16()?; // reserved
    r.u32()?; // totalSfntSize（只作参考，以实际重建的表为准）
    let compressed_len = usize_of(r.u32()?);
    r.bytes(2 + 2 + 4 * 5)?; // version、metadata、private 块

    let mut entries: Vec<Woff2Entry> = Vec::with_capacity(usize::from(num_tables));
    let mut total_stored: usize = 0;
    for _ in 0..num_tables {
        let flags = r.u8()?;
        let tag = match flags & 0x3F {
            63 => r.tag()?,
            idx => *KNOWN_TAGS[usize::from(idx)],
        };
        let orig_len = usize_of(r.base128()?);
        let mut entry = Woff2Entry {
            tag,
            transform_version: (flags >> 6) & 0x03,
            stored_len: orig_len,
        };
        if entry.transformed() {
            entry.stored_len = usize_of(r.base128()?);
        }
        total_stored = total_stored
            .checked_add(entry.stored_len)
            .filter(|&t| t <= MAX_SFNT_BYTES)
            .ok_or_else(|| "表数据总长过大".to_owned())?;
        entries.push(entry);
    }

    let compressed = r.bytes(compressed_len)?;
    let mut stream: Vec<u8> = Vec::new();
    brotli_decompressor::Decompressor::new(compressed, 4096)
        .take(total_stored as u64 + 1)
        .read_to_end(&mut stream)
        .map_err(|e| format!("Brotli 解压失败：{e}"))?;
    if stream.len() != total_stored {
        return Err("Brotli 解压后的长度与表目录不符".to_owned());
    }

    let mut raw_tables: Vec<([u8; 4], &[u8], bool)> = Vec::with_capacity(entries.len());
    let mut pos: usize = 0;
    for e in &entries {
        raw_tables.push((e.tag, &stream[pos..pos + e.stored_len], e.transformed()));
        pos += e.stored_len;
    }

    let find = |tag: [u8; 4]| raw_tables.iter().find(|t| t.0 == tag);
    let mut out: Vec<([u8; 4], Vec<u8>)> = Vec::with_capacity(raw_tables.len());
    let mut x_mins: Option<Vec<i16>> = None;
    let mut upgraded_loca = false;
    match (find(TAG_GLYF), find(TAG_LOCA)) {
        (Some(&(_, glyf, true)), Some(&(_, _, true))) => {
            let rebuilt = reconstruct_glyf(glyf)?;
            out.push((TAG_GLYF, rebuilt.glyf));
            out.push((TAG_LOCA, rebuilt.loca));
            x_mins = Some(rebuilt.x_mins);
            upgraded_loca = rebuilt.upgraded_loca;
        }
        (Some(&(_, _, true)), _) | (_, Some(&(_, _, true))) => {
            return Err("glyf 与 loca 必须同时变换".to_owned());
        }
        _ => {}
    }
    let mut patched_head = false;
    for &(tag, table, transformed) in &raw_tables {
        if tag == TAG_GLYF || tag == TAG_LOCA {
            if !transformed {
                out.push((tag, table.to_vec()));
            }
            continue;
        }
        if !transformed {
            let mut owned = table.to_vec();
            if upgraded_loca && tag == TAG_HEAD {
                let slot = owned
                    .get_mut(50..52)
                    .ok_or_else(|| "升级长格式 loca 时 head 表长度不足".to_owned())?;
                slot.copy_from_slice(&1i16.to_be_bytes());
                patched_head = true;
            }
            out.push((tag, owned));
            continue;
        }
        if tag != TAG_HMTX {
            return Err(format!("不认识 {} 表的变换", String::from_utf8_lossy(&tag)));
        }
        let x_mins = x_mins
            .as_deref()
            .ok_or_else(|| "hmtx 变换需要变换后的 glyf".to_owned())?;
        let num_h_metrics = find(TAG_HHEA)
            .and_then(|t| t.1.get(34..36))
            .map(|b| u16::from_be_bytes([b[0], b[1]]))
            .ok_or_else(|| "hmtx 变换缺 hhea".to_owned())?;
        let num_glyphs = find(TAG_MAXP)
            .and_then(|t| t.1.get(4..6))
            .map(|b| u16::from_be_bytes([b[0], b[1]]))
            .ok_or_else(|| "hmtx 变换缺 maxp".to_owned())?;
        out.push((
            TAG_HMTX,
            reconstruct_hmtx(table, num_h_metrics, num_glyphs, x_mins)?,
        ));
    }
    if upgraded_loca && !patched_head {
        return Err("升级长格式 loca 缺 head 表".to_owned());
    }
    Ok(build_sfnt(flavor, out))
}

struct RebuiltGlyf {
    glyf: Vec<u8>,
    loca: Vec<u8>,
    /// 每个字形的 xMin（空字形为 0），供 hmtx 逆变换补 lsb。
    x_mins: Vec<i16>,
    /// 原字体使用短格式 `loca`（`index_format == 0`），但非压缩重建后的 `glyf`
    /// 超过短格式上限（131,070 字节），已自动升级为 32 位长格式 `loca`，需同步更新
    /// `head.indexToLocFormat = 1`。
    upgraded_loca: bool,
}

/// WOFF2 §5.1–§5.3：从变换后的 glyf 数据重建标准 glyf 与 loca。
fn reconstruct_glyf(data: &[u8]) -> Result<RebuiltGlyf, String> {
    let mut h = Reader::new(data);
    h.u16()?; // reserved
    let option_flags = h.u16()?;
    let num_glyphs = usize::from(h.u16()?);
    let index_format = h.u16()?;
    let mut sizes = [0usize; 7];
    for s in &mut sizes {
        *s = usize_of(h.u32()?);
    }
    let mut streams: Vec<Reader<'_>> = Vec::with_capacity(7);
    for &s in &sizes {
        streams.push(Reader::new(h.bytes(s)?));
    }
    let overlap_bitmap: Option<&[u8]> = if option_flags & 1 != 0 {
        Some(h.bytes(num_glyphs.div_ceil(8))?)
    } else {
        None
    };
    let mut it = streams.into_iter();
    let (
        Some(mut n_contour),
        Some(mut n_points),
        Some(mut flags),
        Some(mut glyphs),
        Some(mut composite),
        Some(mut bbox),
        Some(mut instructions),
    ) = (
        it.next(),
        it.next(),
        it.next(),
        it.next(),
        it.next(),
        it.next(),
        it.next(),
    )
    else {
        return Err("glyf 变换数据流不全".to_owned());
    };
    let bbox_bitmap = bbox.bytes(num_glyphs.div_ceil(32) * 4)?;
    let bit = |bitmap: &[u8], i: usize| bitmap[i >> 3] & (0x80 >> (i & 7)) != 0;

    let mut glyf: Vec<u8> = Vec::new();
    let mut offsets: Vec<usize> = Vec::with_capacity(num_glyphs + 1);
    let mut x_mins: Vec<i16> = Vec::with_capacity(num_glyphs);
    for i in 0..num_glyphs {
        offsets.push(glyf.len());
        let nc = n_contour.i16()?;
        let has_bbox = bit(bbox_bitmap, i);
        if nc == 0 {
            if has_bbox {
                return Err("空字形不应带 bbox".to_owned());
            }
            x_mins.push(0);
            continue;
        }
        if nc < 0 {
            if nc != -1 || !has_bbox {
                return Err("复合字形缺 bbox 或轮廓数非法".to_owned());
            }
            let bb = [bbox.i16()?, bbox.i16()?, bbox.i16()?, bbox.i16()?];
            put_i16(&mut glyf, -1);
            for v in bb {
                put_i16(&mut glyf, v);
            }
            let mut have_instructions = false;
            loop {
                let flag = composite.u16()?;
                let mut len = 2 + if flag & 0x0001 != 0 { 4 } else { 2 };
                if flag & 0x0008 != 0 {
                    len += 2;
                } else if flag & 0x0040 != 0 {
                    len += 4;
                } else if flag & 0x0080 != 0 {
                    len += 8;
                }
                glyf.extend_from_slice(&flag.to_be_bytes());
                glyf.extend_from_slice(composite.bytes(len)?);
                have_instructions |= flag & 0x0100 != 0;
                if flag & 0x0020 == 0 {
                    break;
                }
            }
            if have_instructions {
                let n = glyphs.u255()?;
                glyf.extend_from_slice(&n.to_be_bytes());
                glyf.extend_from_slice(instructions.bytes(usize::from(n))?);
            }
            x_mins.push(bb[0]);
        } else {
            let mut end_points: Vec<u16> = Vec::with_capacity(usize::try_from(nc).unwrap_or(0));
            let mut total: usize = 0;
            for _ in 0..nc {
                total += usize::from(n_points.u255()?);
                let last = total
                    .checked_sub(1)
                    .and_then(|v| u16::try_from(v).ok())
                    .ok_or_else(|| "轮廓点数非法".to_owned())?;
                end_points.push(last);
            }
            let flag_bytes = flags.bytes(total)?;
            let mut points: Vec<(i32, i32, bool)> = Vec::with_capacity(total);
            let (mut x, mut y) = (0i32, 0i32);
            for &f in flag_bytes {
                let (dx, dy) = decode_triplet(f, &mut glyphs)?;
                x += dx;
                y += dy;
                points.push((x, y, f & 0x80 == 0));
            }
            let instruction_len = glyphs.u255()?;
            let bb = if has_bbox {
                [bbox.i16()?, bbox.i16()?, bbox.i16()?, bbox.i16()?]
            } else {
                let fold = |sel: fn(&(i32, i32, bool)) -> i32, min: bool| {
                    points
                        .iter()
                        .map(sel)
                        .reduce(|a, b| if min { a.min(b) } else { a.max(b) })
                        .unwrap_or(0)
                };
                [
                    to_i16(fold(|p| p.0, true))?,
                    to_i16(fold(|p| p.1, true))?,
                    to_i16(fold(|p| p.0, false))?,
                    to_i16(fold(|p| p.1, false))?,
                ]
            };
            put_i16(&mut glyf, nc);
            for v in bb {
                put_i16(&mut glyf, v);
            }
            for e in &end_points {
                glyf.extend_from_slice(&e.to_be_bytes());
            }
            glyf.extend_from_slice(&instruction_len.to_be_bytes());
            glyf.extend_from_slice(instructions.bytes(usize::from(instruction_len))?);
            // 输出不做压缩编码：每点一个标志字节（只有 ON_CURVE 与首点的 OVERLAP_SIMPLE），
            // 坐标一律写 int16 增量，是合法的 TrueType 简单字形。
            let overlap = overlap_bitmap.is_some_and(|b| bit(b, i));
            for (k, p) in points.iter().enumerate() {
                let mut f = u8::from(p.2);
                if k == 0 && overlap {
                    f |= 0x40;
                }
                glyf.push(f);
            }
            for axis in 0..2 {
                let mut prev = 0i32;
                for p in &points {
                    let v = if axis == 0 { p.0 } else { p.1 };
                    put_i16(&mut glyf, to_i16(v - prev)?);
                    prev = v;
                }
            }
            x_mins.push(bb[0]);
        }
        while glyf.len() % 4 != 0 {
            glyf.push(0);
        }
    }
    offsets.push(glyf.len());

    let use_long_loca = index_format != 0
        || offsets
            .iter()
            .any(|&o| o % 2 != 0 || u16::try_from(o / 2).is_err());
    let upgraded_loca = index_format == 0 && use_long_loca;
    let mut loca: Vec<u8> = Vec::with_capacity(offsets.len() * if use_long_loca { 4 } else { 2 });
    for &o in &offsets {
        if !use_long_loca {
            let half = u16::try_from(o / 2).map_err(|_| "短格式 loca 放不下偏移".to_owned())?;
            loca.extend_from_slice(&half.to_be_bytes());
        } else {
            let full = u32::try_from(o).map_err(|_| "loca 偏移溢出".to_owned())?;
            loca.extend_from_slice(&full.to_be_bytes());
        }
    }
    Ok(RebuiltGlyf {
        glyf,
        loca,
        x_mins,
        upgraded_loca,
    })
}

/// WOFF2 §5.2 点坐标三元组编码：标志字节最高位为 1 表示离线点，低 7 位选定 dx / dy 的字节数与符号。
fn decode_triplet(flag: u8, glyphs: &mut Reader<'_>) -> Result<(i32, i32), String> {
    let f = i32::from(flag & 0x7F);
    let with_sign = |sel: i32, v: i32| if sel & 1 != 0 { v } else { -v };
    let (dx, dy) = if f < 10 {
        let b0 = i32::from(glyphs.u8()?);
        (0, with_sign(f, ((f & 14) << 7) + b0))
    } else if f < 20 {
        let b0 = i32::from(glyphs.u8()?);
        (with_sign(f, (((f - 10) & 14) << 7) + b0), 0)
    } else if f < 84 {
        let b0 = f - 20;
        let b1 = i32::from(glyphs.u8()?);
        (
            with_sign(f, 1 + (b0 & 0x30) + (b1 >> 4)),
            with_sign(f >> 1, 1 + ((b0 & 0x0C) << 2) + (b1 & 0x0F)),
        )
    } else if f < 120 {
        let b0 = f - 84;
        let b1 = i32::from(glyphs.u8()?);
        let b2 = i32::from(glyphs.u8()?);
        (
            with_sign(f, 1 + ((b0 / 12) << 8) + b1),
            with_sign(f >> 1, 1 + (((b0 % 12) >> 2) << 8) + b2),
        )
    } else if f < 124 {
        let b1 = i32::from(glyphs.u8()?);
        let b2 = i32::from(glyphs.u8()?);
        let b3 = i32::from(glyphs.u8()?);
        (
            with_sign(f, (b1 << 4) + (b2 >> 4)),
            with_sign(f >> 1, ((b2 & 0x0F) << 8) + b3),
        )
    } else {
        let b = glyphs.bytes(4)?;
        (
            with_sign(f, (i32::from(b[0]) << 8) + i32::from(b[1])),
            with_sign(f >> 1, (i32::from(b[2]) << 8) + i32::from(b[3])),
        )
    };
    Ok((dx, dy))
}

/// WOFF2 §5.4：变换后的 hmtx 省略了等于字形 xMin 的 lsb，按 glyf 的 xMin 补回。
fn reconstruct_hmtx(
    data: &[u8],
    num_h_metrics: u16,
    num_glyphs: u16,
    x_mins: &[i16],
) -> Result<Vec<u8>, String> {
    let n_metrics = usize::from(num_h_metrics);
    let n_glyphs = usize::from(num_glyphs);
    if n_metrics == 0 || n_metrics > n_glyphs || x_mins.len() != n_glyphs {
        return Err("hmtx 变换的字形数不一致".to_owned());
    }
    let mut r = Reader::new(data);
    let flags = r.u8()?;
    let mut advances: Vec<u16> = Vec::with_capacity(n_metrics);
    for _ in 0..n_metrics {
        advances.push(r.u16()?);
    }
    let mut lsbs: Vec<i16> = Vec::with_capacity(n_glyphs);
    for (i, &x_min) in x_mins.iter().enumerate() {
        let explicit = if i < n_metrics {
            flags & 0x01 == 0
        } else {
            flags & 0x02 == 0
        };
        lsbs.push(if explicit { r.i16()? } else { x_min });
    }
    let mut out: Vec<u8> = Vec::with_capacity(n_metrics * 4 + (n_glyphs - n_metrics) * 2);
    for (i, lsb) in lsbs.iter().enumerate() {
        if let Some(adv) = advances.get(i) {
            out.extend_from_slice(&adv.to_be_bytes());
        }
        put_i16(&mut out, *lsb);
    }
    Ok(out)
}

fn put_i16(out: &mut Vec<u8>, v: i16) {
    out.extend_from_slice(&v.to_be_bytes());
}

fn to_i16(v: i32) -> Result<i16, String> {
    i16::try_from(v).map_err(|_| "坐标超出 int16".to_owned())
}

/// 按 OpenType 规范「Organization of an OpenType Font」拼出 SFNT：表目录按标签升序，表数据 4 字节对齐，
/// 每表校验和按 uint32 大端求和（`head.checksumAdjustment` 不重算，解析时不校验）。
fn build_sfnt(flavor: u32, mut tables: Vec<([u8; 4], Vec<u8>)>) -> Vec<u8> {
    tables.sort_by_key(|t| t.0);
    let n = u16::try_from(tables.len()).unwrap_or(u16::MAX);
    let entry_selector = if n == 0 {
        0
    } else {
        15 - n.leading_zeros() as u16
    };
    let search_range = (1u16 << entry_selector).saturating_mul(16);
    let range_shift = n.saturating_mul(16).saturating_sub(search_range);

    let mut out: Vec<u8> = Vec::new();
    out.extend_from_slice(&flavor.to_be_bytes());
    for v in [n, search_range, entry_selector, range_shift] {
        out.extend_from_slice(&v.to_be_bytes());
    }
    let mut offset = 12 + 16 * tables.len();
    for (tag, data) in &tables {
        out.extend_from_slice(tag);
        out.extend_from_slice(&table_checksum(data).to_be_bytes());
        out.extend_from_slice(&(offset as u32).to_be_bytes());
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        offset += data.len().div_ceil(4) * 4;
    }
    for (_, data) in &tables {
        out.extend_from_slice(data);
        while out.len() % 4 != 0 {
            out.push(0);
        }
    }
    out
}

fn table_checksum(data: &[u8]) -> u32 {
    data.chunks(4).fold(0u32, |sum, c| {
        let mut word = [0u8; 4];
        word[..c.len()].copy_from_slice(c);
        sum.wrapping_add(u32::from_be_bytes(word))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readers_decode_variable_length_integers() {
        assert_eq!(Reader::new(&[0x3F]).base128(), Ok(63));
        assert_eq!(Reader::new(&[0x81, 0x00]).base128(), Ok(128));
        assert_eq!(
            Reader::new(&[0x8F, 0xFF, 0xFF, 0xFF, 0x7F]).base128(),
            Ok(u32::MAX)
        );
        assert!(Reader::new(&[0x80, 0x01]).base128().is_err());
        assert!(Reader::new(&[0x90, 0x80, 0x80, 0x80, 0x00])
            .base128()
            .is_err());
        assert!(Reader::new(&[0x81, 0x81, 0x81, 0x81, 0x81])
            .base128()
            .is_err());

        assert_eq!(Reader::new(&[252]).u255(), Ok(252));
        assert_eq!(Reader::new(&[255, 0]).u255(), Ok(253));
        assert_eq!(Reader::new(&[254, 0]).u255(), Ok(506));
        assert_eq!(Reader::new(&[253, 0x12, 0x34]).u255(), Ok(0x1234));
        assert!(Reader::new(&[253, 0x12]).u255().is_err());
    }

    #[test]
    fn triplets_cover_every_encoding_class() {
        let dec = |flag: u8, bytes: &[u8]| {
            let mut r = Reader::new(bytes);
            let d = decode_triplet(flag, &mut r).unwrap();
            assert_eq!(r.pos, bytes.len(), "flag {flag} 消耗的字节数");
            d
        };
        assert_eq!(dec(0, &[5]), (0, -5));
        assert_eq!(dec(1, &[5]), (0, 5));
        assert_eq!(dec(3, &[5]), (0, 256 + 5));
        assert_eq!(dec(10, &[7]), (-7, 0));
        assert_eq!(dec(11, &[7]), (7, 0));
        // 20 ≤ f < 84：一字节，高低半字节分属 dx / dy。
        assert_eq!(dec(20, &[0x23]), (-3, -4));
        assert_eq!(dec(23, &[0x23]), (3, 4));
        assert_eq!(dec(84, &[1, 2]), (-2, -3));
        assert_eq!(dec(120, &[0x12, 0x34, 0x56]), (-0x123, -0x456));
        assert_eq!(dec(127, &[0x01, 0x02, 0x03, 0x04]), (0x0102, 0x0304));
        // 最高位只表示离线点，不影响增量。
        assert_eq!(dec(0x80 | 11, &[7]), (7, 0));
        assert!(decode_triplet(124, &mut Reader::new(&[1, 2])).is_err());
    }

    #[test]
    fn sfnt_directory_is_sorted_and_aligned() {
        let sfnt = build_sfnt(
            0x0001_0000,
            vec![(*b"name", vec![1, 2, 3]), (*b"cmap", vec![0; 8])],
        );
        assert_eq!(&sfnt[4..12], &[0, 2, 0, 32, 0, 1, 0, 0]);
        assert_eq!(&sfnt[12..16], b"cmap");
        assert_eq!(&sfnt[28..32], b"name");
        // cmap 从 12 + 32 = 44 开始，name 在 52；name 的 3 字节补齐到 4。
        assert_eq!(&sfnt[20..24], &44u32.to_be_bytes());
        assert_eq!(&sfnt[36..40], &52u32.to_be_bytes());
        assert_eq!(sfnt.len(), 56);
        assert_eq!(table_checksum(&[1, 2, 3]), 0x0102_0300);
    }

    #[test]
    fn rejects_truncated_and_inconsistent_containers() {
        assert_eq!(
            decode_font_container(vec![0, 1, 0, 0]),
            Ok(vec![0, 1, 0, 0])
        );
        assert!(decode_font_container(b"wOFF\0\0\0\0".to_vec()).is_err());
        assert!(decode_font_container(b"wOF2\0\x01\0\0".to_vec()).is_err());
        // 合法头 + 一张 compLength > origLength 的表。
        let mut woff1 = b"wOFF".to_vec();
        woff1.extend_from_slice(&0x0001_0000u32.to_be_bytes());
        woff1.extend_from_slice(&[0; 4]);
        woff1.extend_from_slice(&1u16.to_be_bytes());
        woff1.extend_from_slice(&[0; 2 + 4 + 2 + 2 + 20]);
        woff1.extend_from_slice(b"cmap");
        for v in [64u32, 8, 4, 0] {
            woff1.extend_from_slice(&v.to_be_bytes());
        }
        woff1.extend_from_slice(&[0; 8]);
        assert!(decode_font_container(woff1).is_err());
    }

    #[test]
    fn short_loca_auto_upgrades_to_long_loca_when_reconstructed_glyf_exceeds_limit() {
        // 构造一个原为短格式 loca（index_format == 0）的 WOFF2 变换 glyf，
        // 含 900 个 34 点简单字形，非压缩重建后约 165 KB > 131,070 字节。
        let num_glyphs: u16 = 900;
        let pts_per_glyph: u8 = 34;
        let mut n_contour = Vec::with_capacity(usize::from(num_glyphs) * 2);
        let mut n_points = Vec::with_capacity(usize::from(num_glyphs));
        let mut flags = Vec::with_capacity(usize::from(num_glyphs) * usize::from(pts_per_glyph));
        let mut glyphs =
            Vec::with_capacity(usize::from(num_glyphs) * (usize::from(pts_per_glyph) + 1));
        for _ in 0..num_glyphs {
            n_contour.extend_from_slice(&1i16.to_be_bytes());
            n_points.push(pts_per_glyph);
            for _ in 0..pts_per_glyph {
                flags.push(11); // on-curve, dx = +b0, dy = 0
                glyphs.push(2);
            }
            glyphs.push(0); // instruction_len = 0 (u255 in glyphs stream)
        }
        let bbox_bitmap_len = usize::from(num_glyphs).div_ceil(32) * 4;
        let bbox_stream = vec![0u8; bbox_bitmap_len];
        let mut glyf_xform = Vec::new();
        glyf_xform.extend_from_slice(&0u16.to_be_bytes()); // reserved
        glyf_xform.extend_from_slice(&0u16.to_be_bytes()); // option_flags
        glyf_xform.extend_from_slice(&num_glyphs.to_be_bytes());
        glyf_xform.extend_from_slice(&0u16.to_be_bytes()); // index_format == 0 (short loca)
        let streams: [&[u8]; 7] = [
            &n_contour,
            &n_points,
            &flags,
            &glyphs,
            &[],
            &bbox_stream,
            &[],
        ];
        for s in streams {
            glyf_xform.extend_from_slice(&(s.len() as u32).to_be_bytes());
        }
        for s in streams {
            glyf_xform.extend_from_slice(s);
        }

        // 先验证 reconstruct_glyf 自动升级为长格式 loca。
        let rebuilt = reconstruct_glyf(&glyf_xform).expect("应自动升级长格式 loca");
        assert!(rebuilt.upgraded_loca);
        assert!(rebuilt.glyf.len() > 131_070);
        assert_eq!(rebuilt.loca.len(), (usize::from(num_glyphs) + 1) * 4);

        // 再拼装完整 wOF2 容器（含 head 表 indexToLocFormat = 0，Brotli 无压缩块），
        // 验证 decode_font_container 同步改写 head.indexToLocFormat = 1。
        let mut head = vec![0u8; 54];
        head[12..16].copy_from_slice(&0x5F0F_3CF5u32.to_be_bytes());
        head[50..52].copy_from_slice(&0i16.to_be_bytes());
        let mut raw_stream = Vec::new();
        raw_stream.extend_from_slice(&head);
        raw_stream.extend_from_slice(&glyf_xform);

        // RFC 7932 无压缩 Brotli 元块（每次最多 65536 字节）。
        let mut brotli = Vec::new();
        let mut bits: u64 = 0;
        let mut nbits: u32 = 0;
        let push_bits =
            |val: u64, count: u32, bits: &mut u64, nbits: &mut u32, out: &mut Vec<u8>| {
                *bits |= val << *nbits;
                *nbits += count;
                while *nbits >= 8 {
                    out.push((*bits & 0xFF) as u8);
                    *bits >>= 8;
                    *nbits -= 8;
                }
            };
        push_bits(0, 1, &mut bits, &mut nbits, &mut brotli); // WBITS = 16
        let mut off = 0;
        while off < raw_stream.len() {
            let chunk_len = (raw_stream.len() - off).min(65536);
            push_bits(0, 1, &mut bits, &mut nbits, &mut brotli); // ISLAST = 0
            push_bits(0, 2, &mut bits, &mut nbits, &mut brotli); // MNIBBLES = 4
            push_bits(
                (chunk_len - 1) as u64,
                16,
                &mut bits,
                &mut nbits,
                &mut brotli,
            );
            push_bits(1, 1, &mut bits, &mut nbits, &mut brotli); // ISUNCOMPRESSED = 1
            if nbits > 0 {
                brotli.push((bits & 0xFF) as u8);
                bits = 0;
                nbits = 0;
            }
            brotli.extend_from_slice(&raw_stream[off..off + chunk_len]);
            off += chunk_len;
        }
        push_bits(1, 1, &mut bits, &mut nbits, &mut brotli); // ISLAST = 1
        push_bits(1, 1, &mut bits, &mut nbits, &mut brotli); // ISLASTEMPTY = 1
        if nbits > 0 {
            brotli.push((bits & 0xFF) as u8);
        }

        let encode_base128 = |mut v: u32, out: &mut Vec<u8>| {
            let mut tmp = [0u8; 5];
            let mut n = 0;
            loop {
                tmp[n] = (v & 0x7F) as u8;
                v >>= 7;
                n += 1;
                if v == 0 {
                    break;
                }
            }
            for i in (0..n).rev() {
                let mut b = tmp[i];
                if i > 0 {
                    b |= 0x80;
                }
                out.push(b);
            }
        };

        let mut dir = Vec::new();
        // head (known tag index 1, transform = 0 => untransformed)
        dir.push(1u8);
        encode_base128(head.len() as u32, &mut dir);
        // glyf (known tag index 10, transform = 0 => transformed)
        dir.push(10u8);
        encode_base128(rebuilt.glyf.len() as u32, &mut dir);
        encode_base128(glyf_xform.len() as u32, &mut dir);
        // loca (known tag index 11, transform = 0 => transformed, transformLength = 0)
        dir.push(11u8);
        encode_base128(rebuilt.loca.len() as u32, &mut dir);
        encode_base128(0, &mut dir);

        let total_len = 48 + dir.len() + brotli.len();
        let mut wof2 = Vec::with_capacity(total_len);
        wof2.extend_from_slice(b"wOF2");
        wof2.extend_from_slice(&0x0001_0000u32.to_be_bytes());
        wof2.extend_from_slice(&(total_len as u32).to_be_bytes());
        wof2.extend_from_slice(&3u16.to_be_bytes()); // numTables
        wof2.extend_from_slice(&0u16.to_be_bytes()); // reserved
        wof2.extend_from_slice(
            &((rebuilt.glyf.len() + rebuilt.loca.len() + 64) as u32).to_be_bytes(),
        );
        wof2.extend_from_slice(&(brotli.len() as u32).to_be_bytes());
        wof2.extend_from_slice(&[0u8; 24]); // major/minor/meta/priv
        wof2.extend_from_slice(&dir);
        wof2.extend_from_slice(&brotli);

        let sfnt = decode_font_container(wof2).expect("WOFF2 短 loca 自动升级解码应成功");
        let raw = rustybuzz::ttf_parser::RawFace::parse(&sfnt, 0).expect("输出 SFNT 应合法");
        let head_out = raw
            .table(rustybuzz::ttf_parser::Tag::from_bytes(b"head"))
            .unwrap();
        assert_eq!(i16::from_be_bytes([head_out[50], head_out[51]]), 1);
        let loca_out = raw
            .table(rustybuzz::ttf_parser::Tag::from_bytes(b"loca"))
            .unwrap();
        assert_eq!(loca_out.len(), (usize::from(num_glyphs) + 1) * 4);
    }
}
