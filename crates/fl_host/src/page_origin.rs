//! 将静态章原点的实际位图留到首次分页。核对字形蒙版或重绘整页后，
//! 以实际像素确定补片。
use crate::{endpoint::Reply, Error};
use fl_engine::TextUpdate;
use serde_json::{json, Value};
use std::sync::OnceLock;
use tiny_skia::{IntRect, Pixmap};

const LIMIT: usize = 8 * 1024 * 1024;

#[derive(Default)]
pub(super) struct Origin(OnceLock<Option<Pixmap>>);

impl Origin {
    pub(super) fn remember(&self, image: Pixmap) {
        if image.data().len() <= LIMIT {
            // 与快照同寿命。首个分页请求取走后保留空槽，再滚回原点也不重新积累。
            let _ = self.0.set(Some(image));
        }
    }

    pub(super) fn available(&self) -> bool {
        self.0.get().is_some_and(Option::is_some)
    }

    fn take(&mut self) -> Option<Pixmap> {
        self.0.get_mut().and_then(Option::take)
    }

    fn page(&mut self, held: bool, metadata: Value, page: Pixmap) -> Result<Reply, Error> {
        if let Some(base) = self.take().filter(|_| held) {
            match difference(&base, &page) {
                Some(Delta::Same) => return reply_patch(metadata, TextUpdate::Same),
                Some(Delta::Rect(rect)) => {
                    if let Some(pixels) = page.clone_rect(rect) {
                        return reply_patch(metadata, TextUpdate::Patch(rect, pixels));
                    }
                }
                None => {}
            }
        }
        let png = page
            .encode_png()
            .map_err(|e| Error::Render(e.to_string()))?;
        Ok(Reply { metadata, png })
    }
}

fn reply_patch(mut metadata: Value, change: TextUpdate) -> Result<Reply, Error> {
    let png = match change {
        TextUpdate::Same => {
            metadata["origin_patch"] = json!([0, 0, 0, 0]);
            Vec::new()
        }
        TextUpdate::Patch(rect, pixels) => {
            metadata["origin_patch"] = json!([rect.x(), rect.y(), rect.width(), rect.height()]);
            crate::patch_png::encode(&pixels)?
        }
    };
    Ok(Reply { metadata, png })
}

impl crate::Snapshot {
    /// 只在同一排版代的静态滚动原点成立。原点帧与位图不匹配时，
    /// 沿用整幅绘制路径，仍由两张实际位图决定是否发补片。
    pub(super) fn paint_page(
        &mut self,
        base: Option<&crate::ScrollBase>,
        frame: &fl_engine::frame::Frame,
        fonts: &fl_engine::fonts::FontRegistry,
        held: bool,
        metadata: Value,
    ) -> Result<Reply, Error> {
        let origin = base.filter(|b| held && b.layout.script_geometry.viewport_scroll == [0., 0.]);
        let patch = origin.and_then(|b| {
            let saved = self.page_origin.0.get()?.as_ref()?;
            let size = b.frame.viewport.map(|v| (v * b.frame.dpr).round() as u32);
            if size != [saved.width(), saved.height()] {
                return None;
            }
            let change = TextUpdate::between(&b.frame, &self.fonts, frame, fonts)?;
            crop(saved, change)
        });
        if let Some(change) = patch {
            self.page_origin.take();
            return reply_patch(metadata, change);
        }
        let pixels = self
            .rasters
            .rasterize(frame, fonts)
            .map_err(Error::Render)?;
        self.page_origin.page(held, metadata, pixels)
    }
}

// 先重绘蒙版覆盖区域，再按实际 RGBA 像素收紧范围。即使差异占满
// 整张局部图，是否发送整页也要与整张原点图的面积比较。
fn crop(base: &Pixmap, change: TextUpdate) -> Option<TextUpdate> {
    let TextUpdate::Patch(tile, pixels) = change else {
        return Some(TextUpdate::Same);
    };
    let offset = [tile.x().try_into().ok()?, tile.y().try_into().ok()?];
    match difference_at(base, &pixels, offset)? {
        Delta::Same => Some(TextUpdate::Same),
        Delta::Rect(region) => {
            let part = if region.width() == pixels.width() && region.height() == pixels.height() {
                pixels
            } else {
                pixels.clone_rect(region)?
            };
            Some(TextUpdate::Patch(
                region.translate(tile.x(), tile.y())?,
                part,
            ))
        }
    }
}

enum Delta {
    Same,
    Rect(IntRect),
}

// 整行比较用连续的 RGBA 字节。只有行内出现先前范围以外的变化时才逐像素扩边。
fn difference(base: &Pixmap, page: &Pixmap) -> Option<Delta> {
    if (base.width(), base.height()) != (page.width(), page.height()) {
        return None;
    }
    difference_at(base, page, [0, 0])
}

fn difference_at(
    base: &Pixmap,
    page: &Pixmap,
    [left_offset, top_offset]: [usize; 2],
) -> Option<Delta> {
    let width = page.width() as usize;
    let height = page.height() as usize;
    let (mut left, mut top, mut right, mut bottom) = (width, height, 0, 0);
    let stride = base.width() as usize;
    if left_offset.checked_add(width)? > stride
        || top_offset.checked_add(height)? > base.height() as usize
    {
        return None;
    }
    let old = base
        .data()
        .chunks_exact(stride * 4)
        .skip(top_offset)
        .map(|row| &row[left_offset * 4..(left_offset + width) * 4]);
    let new = page.data().chunks_exact(width * 4);
    for (y, (a, b)) in old.zip(new).enumerate() {
        if a == b {
            continue;
        }
        top = top.min(y);
        bottom = y + 1;
        if a[..left * 4] != b[..left * 4] {
            left = a
                .chunks_exact(4)
                .zip(b.chunks_exact(4))
                .position(|(a, b)| a != b)?;
        }
        if a[right * 4..] != b[right * 4..] {
            right = width
                - a.rchunks_exact(4)
                    .zip(b.rchunks_exact(4))
                    .position(|(a, b)| a != b)?;
        }
        // 包围盒只会增大。接近整帧时直接编码整页。
        if (right - left) * (bottom - top) > base.data().len() / 8 {
            return None;
        }
    }
    if bottom == 0 {
        return Some(Delta::Same);
    }
    IntRect::from_xywh(
        left as i32,
        top as i32,
        (right - left) as u32,
        (bottom - top) as u32,
    )
    .map(Delta::Rect)
}

#[cfg(test)]
mod tests {
    use super::{difference, Delta, Origin};
    use serde_json::json;
    use tiny_skia::{Color, IntRect, Pixmap};

    #[test]
    fn full_patch_of_a_small_tile_is_not_an_empty_update() {
        let base = Pixmap::new(40, 64).unwrap();
        let rect = IntRect::from_xywh(7, 20, 5, 2).unwrap();
        let mut tile = Pixmap::new(5, 2).unwrap();
        tile.fill(Color::BLACK);
        let change = fl_engine::TextUpdate::Patch(rect, tile.clone());
        let Some(fl_engine::TextUpdate::Patch(area, pixels)) = super::crop(&base, change) else {
            panic!("整块变化不可当作空图")
        };
        assert_eq!(area, rect);
        assert_eq!(pixels.data(), tile.data());
    }
    #[test]
    fn every_subset_of_a_small_image_has_the_exact_changed_rectangle() {
        let base = Pixmap::new(4, 3).unwrap();
        for bits in 0..4096 {
            let mut next = base.clone();
            let changed: Vec<_> = (0..12).filter(|i| bits & (1 << i) != 0).collect();
            for &i in &changed {
                // 单通道变化也不能漏掉。透明黑与黑色仅相差 alpha。
                next.data_mut()[4 * i + 3] = 1;
            }
            let delta = difference(&base, &next);
            if bits == 0 {
                assert!(matches!(delta, Some(Delta::Same)));
                continue;
            }
            let x = changed.iter().map(|i| i % 4).min().unwrap();
            let y = changed[0] / 4;
            let width = changed.iter().map(|i| i % 4).max().unwrap() + 1 - x;
            let height = changed.last().unwrap() / 4 + 1 - y;
            if width * height > 6 {
                assert!(delta.is_none());
            } else {
                let Some(Delta::Rect(r)) = delta else {
                    panic!("丢失变化区域 {bits}")
                };
                assert_eq!(
                    [
                        r.x() as usize,
                        r.y() as usize,
                        r.width() as usize,
                        r.height() as usize
                    ],
                    [x, y, width, height]
                );
            }
        }
    }

    #[test]
    fn the_slot_is_bounded_and_consumed_once_even_without_an_opt_in() {
        let mut slot = Origin::default();
        slot.remember(Pixmap::new(2048, 1025).unwrap());
        assert!(!slot.available());
        let mut page = Pixmap::new(2048, 1024).unwrap();
        page.fill(Color::WHITE);
        slot.remember(page);
        assert!(slot.available());
        let response = slot
            .page(false, json!({}), Pixmap::new(2, 2).unwrap())
            .unwrap();
        assert!(!response.png.is_empty());
        assert!(response.metadata.get("origin_patch").is_none());
        slot.remember(Pixmap::new(2, 2).unwrap());
        assert!(!slot.available());
    }
}
