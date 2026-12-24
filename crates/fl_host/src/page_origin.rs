//! 将静态章原点的实际位图留到首次分页。页内排版和绘制已完成后才比较，
//! 不从断点、字数或命令位置推测哪些像素会变。
use crate::{endpoint::Reply, Error};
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

    pub(super) fn page(
        &mut self,
        held: bool,
        mut metadata: Value,
        page: Pixmap,
    ) -> Result<Reply, Error> {
        let base = self.0.get_mut().and_then(Option::take);
        let delta = base
            .as_ref()
            .filter(|_| held)
            .and_then(|old| difference(old, &page));
        match delta {
            Some(Delta::Same) => {
                metadata["origin_patch"] = json!([0, 0, 0, 0]);
                return Ok(Reply {
                    metadata,
                    png: Vec::new(),
                });
            }
            Some(Delta::Rect(rect)) => {
                if let Some(region) = page.clone_rect(rect) {
                    metadata["origin_patch"] =
                        json!([rect.x(), rect.y(), rect.width(), rect.height()]);
                    return Ok(Reply {
                        metadata,
                        png: crate::patch_png::encode(&region)?,
                    });
                }
            }
            None => {}
        }
        let png = page
            .encode_png()
            .map_err(|e| Error::Render(e.to_string()))?;
        Ok(Reply { metadata, png })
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
    let width = page.width() as usize;
    let height = page.height() as usize;
    let (mut left, mut top, mut right, mut bottom) = (width, height, 0, 0);
    let old = base.data().chunks_exact(width * 4);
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
        if (right - left) * (bottom - top) > width * height / 2 {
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
    use tiny_skia::{Color, Pixmap};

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
