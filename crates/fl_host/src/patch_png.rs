//! 只有双方约定复用底图后的补片需要这里的编码。保留 PNG 的实际像素、
//! 尺寸和位深，减少重复通道。整帧仍用原编码，透明像素仍由 tiny-skia 反预乘。
use crate::Error;
use png::{ColorType, Encoder, EncodingError};
use std::collections::BTreeMap;
use tiny_skia::Pixmap;

pub(super) fn encode(image: &Pixmap) -> Result<Vec<u8>, Error> {
    lossless(image).map_err(|e| Error::Render(e.to_string()))
}

fn lossless(image: &Pixmap) -> Result<Vec<u8>, EncodingError> {
    let (alpha, chroma) = image.pixels().iter().fold((255, 0), |(a, c), p| {
        (
            a & p.alpha(),
            c | (p.red() ^ p.green()) | (p.green() ^ p.blue()),
        )
    });
    if alpha != 255 {
        return image.encode_png();
    }
    let mut out = Vec::new();
    let mut encoder = Encoder::new(&mut out, image.width(), image.height());
    encoder.set_depth(png::BitDepth::Eight);
    let bytes = if chroma == 0 {
        encoder.set_color(ColorType::Grayscale);
        image.pixels().iter().map(|p| p.red()).collect::<Vec<_>>()
    } else if let Some((colors, indices)) = indexed(image) {
        encoder.set_color(ColorType::Indexed);
        encoder.set_palette(colors);
        indices
    } else {
        return image.encode_png();
    };
    let mut writer = encoder.write_header()?;
    writer.write_image_data(&bytes)?;
    writer.finish()?;
    Ok(out)
}

// 常见的文字抗锯齿只产生少量颜色。通道和只用于查找最近的候选，
// 命中必须逐通道相同。冲突时查有序表，索引始终按像素第一次出现的顺序分配。
fn indexed(image: &Pixmap) -> Option<(Vec<u8>, Vec<u8>)> {
    let mut cache = [(0u32, 0u8); 3 * 255 + 1];
    let mut unique = BTreeMap::new();
    let mut palette = Vec::with_capacity(3 * 256);
    let mut indices = vec![0; image.pixels().len()];
    for (p, index) in image.pixels().iter().zip(&mut indices) {
        let (r, g, b) = (p.red(), p.green(), p.blue());
        // 只处理不透明补片，零值不会与黑色混淆。
        let rgb = u32::from_le_bytes([r, g, b, 255]);
        let slot = &mut cache[usize::from(r) + usize::from(g) + usize::from(b)];
        if slot.0 != rgb {
            let n = unique.entry(rgb).or_insert_with(|| {
                let next = palette.len() / 3;
                palette.extend_from_slice(&[r, g, b]);
                next
            });
            *slot = (rgb, u8::try_from(*n).ok()?);
        }
        *index = slot.1;
    }
    Some((palette, indices))
}

#[cfg(test)]
mod tests {
    use super::*;
    use png::ColorType;
    use tiny_skia::PremultipliedColorU8;

    fn image(colors: u32) -> Pixmap {
        // 红绿两通道互补，前 256 种颜色的通道和相同。第 257 种只改蓝色。
        let mut p = Pixmap::new(colors, 16).unwrap();
        for (i, pixel) in p.pixels_mut().iter_mut().enumerate() {
            let k = i % colors as usize;
            *pixel =
                PremultipliedColorU8::from_rgba(k as u8, !(k as u8), (k >> 8) as u8, 255).unwrap();
        }
        p
    }

    fn check(p: &Pixmap, kind: ColorType) {
        let original = p.encode_png().unwrap();
        let png = encode(p).unwrap();
        let decoder = png::Decoder::new(png.as_slice()).read_info().unwrap();
        assert_eq!(decoder.info().color_type, kind);
        if kind == ColorType::Rgba {
            assert_eq!(png, original);
        }
        assert_eq!(
            Pixmap::decode_png(&png).unwrap(),
            Pixmap::decode_png(&original).unwrap()
        );
        assert_eq!(png, encode(p).unwrap());
    }

    #[test]
    fn every_opaque_gray_level_roundtrips_in_one_channel() {
        let mut p = image(256);
        for pixel in p.pixels_mut() {
            let v = pixel.red();
            *pixel = PremultipliedColorU8::from_rgba(v, v, v, 255).unwrap();
        }
        check(&p, ColorType::Grayscale);
    }

    #[test]
    fn palette_keeps_distinct_colors_and_switches_before_any_loss() {
        for colors in [1, 2, 255, 256] {
            check(&image(colors), ColorType::Indexed);
        }
        check(&image(257), ColorType::Rgba);
    }

    #[test]
    fn transparent_or_partly_covered_pixels_use_the_original_rgba_codec() {
        for alpha in [0, 1, 127, 254] {
            let mut p = image(17);
            let pixel = PremultipliedColorU8::from_rgba(alpha, alpha / 2, 0, alpha).unwrap();
            *p.pixels_mut().last_mut().unwrap() = pixel;
            check(&p, ColorType::Rgba);
            p.pixels_mut()
                .fill(PremultipliedColorU8::from_rgba(alpha, alpha, alpha, alpha).unwrap());
            check(&p, ColorType::Rgba);
        }
    }
}
