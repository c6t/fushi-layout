//! Windows 原生对照端以同一字体实例查询装饰带与字形轮廓的交点。
//! Chromium 的墨迹避让在 CSS 坐标系中计算，边界按设备像素取整在后。
//! https://chromium.googlesource.com/chromium/src/+/158.0.8127.88/third_party/blink/renderer/core/paint/text_painter.cc
use crate::windows_face;

use super::Run;
use crate::fonts::cached_font_size;
use skia_safe::{font::Edging, Data, Font, FontHinting, FontMgr, Point, Typeface};
use std::{cell::RefCell, collections::BTreeMap};

#[derive(Default)]
pub(in crate::layout) struct Ink {
    // 每个排版上下文只对应一个 FontRegistry，已区分同名字体的 unicode-range。
    waves: RefCell<BTreeMap<u32, std::sync::Arc<super::windows_wave::Tile>>>,
    faces: RefCell<BTreeMap<(String, u16), Typeface>>,
}

impl Ink {
    /// 蒙版不含颜色，页面内同一笔宽可共用，跨文档不共享状态。
    pub(super) fn wave(&self, thickness: f32) -> Option<std::sync::Arc<super::windows_wave::Tile>> {
        let key = thickness.to_bits();
        let mut cache = self.waves.borrow_mut();
        if let Some(tile) = cache.get(&key) {
            return Some(tile.clone());
        }
        let tile = std::sync::Arc::new(super::windows_wave::Tile::record(thickness)?);
        cache.insert(key, tile.clone());
        Some(tile)
    }
    pub(super) fn intervals(
        &self,
        run: &Run<'_>,
        top: f64,
        bottom: f64,
    ) -> Option<Vec<(f64, f64)>> {
        use std::collections::btree_map::Entry;
        let source = run.font?;
        let mut faces = self.faces.borrow_mut();
        let key = (source.family.clone(), run.weight);
        let face = match faces.entry(key) {
            Entry::Occupied(e) => e.into_mut(),
            Entry::Vacant(e) => {
                let base = FontMgr::new()
                    .new_from_data(Data::new_copy(&source.data), source.face_index)?;
                // 字体匹配实例自带完整坐标，与整形和绘制用同一组轴值。
                e.insert(
                    match &source.instance {
                        Some(instance) => windows_face::instanced(
                            &base,
                            source.face_index,
                            &instance.resolved_variations(),
                        ),
                        None => windows_face::weighted(&base, source.face_index, run.weight),
                    }
                    .ok()?,
                )
            }
        };
        let mut font = Font::new(face.clone(), cached_font_size(run.size) as f32);
        font.set_subpixel(true)
            .set_hinting(FontHinting::Normal)
            .set_edging(Edging::SubpixelAntiAlias);
        let first = run.glyphs.first()?;
        let ids: Vec<_> = run.glyphs.iter().map(|g| g.glyph_id).collect();
        let offsets: Vec<_> = run
            .glyphs
            .iter()
            .map(|g| Point::new((g.x - first.x) as f32, (g.y - first.y) as f32))
            .collect();
        // 装饰带来自行内盒的未取整几何；字形绘制基线先落在整数 CSS 像素上。
        let paint_y = (first.y + 0.5).floor();
        let bounds = ((top - paint_y) as f32, (bottom - paint_y) as f32);
        let gaps = font.get_intercepts(&ids, &offsets, bounds, None);
        Some(
            gaps.chunks_exact(2)
                .map(|p| (first.x + f64::from(p[0]), first.x + f64::from(p[1])))
                .collect(),
        )
    }
}
