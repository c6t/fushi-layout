//! 行外插入点查询独立于链接及控件命中。空白处不产生激活目标。
use super::{page_owns, Model, Position, Selection, Span, Text};
use crate::{Error, Session, Version};
use fl_engine::transform3d::HitMap;
use fl_tree::Rect;

impl Session {
    /// 在当前连续视口内查找最近的可选文本边界。不会派发事件或更改选区。
    pub fn caret_at(&self, version: Version, x: f64, y: f64) -> Result<Option<Position>, Error> {
        let s = self.snapshot(version)?;
        let viewport = Rect {
            x: 0.,
            y: 0.,
            width: s.view.width,
            height: s.view.height,
        };
        s.text.nearest(&s.layout.hit_map, viewport, [x, y], false)
    }
}

impl Text {
    fn insertion(&self, span: &Span, after: bool) -> Option<Position> {
        // 和拖选共用边界。禁选内容、强制全选内容和跨节点音节不得产生内部端点。
        let bounds = self.selection_bounds(span.range.start, false)?;
        if !after {
            return self.position(bounds.start).cloned();
        }
        let i = self.spans.partition_point(|s| s.range.end < bounds.end);
        let tail = self.spans.get(i)?;
        let mut end = tail.source.clone();
        end.offset += tail.range.len() as u32;
        Some(end)
    }
}

fn within(path: &str, parent: &str) -> bool {
    parent.is_empty()
        || path == parent
        || path
            .strip_prefix(parent)
            .is_some_and(|p| p.starts_with('/'))
}

impl Model {
    pub(crate) fn nearest(
        &self,
        map: &HitMap,
        b: Rect,
        [x, y]: [f64; 2],
        paged: bool,
    ) -> Result<Option<Position>, Error> {
        if !x.is_finite() || !y.is_finite() {
            return Err(Error::InvalidPoint);
        }
        if !(0. ..b.width).contains(&x) || !(0. ..b.height).contains(&y) {
            return Ok(None);
        }
        let point = [b.x + x, b.y + y];
        let root = map
            .hit_test(point[0], point[1])
            .and_then(|id| self.paths.get(&id));
        let mut best = None;
        let mut distance = [f64::INFINITY; 2];
        for text in [&self.ruby, &self.body] {
            for span in &text.spans {
                if span.selection == Selection::None
                    || root.is_some_and(|p| !within(&span.source.path, p))
                {
                    continue;
                }
                for (i, r) in span.rects.iter().enumerate() {
                    if (paged && !page_owns(b, r)) || !overlaps(b, r) {
                        continue;
                    }
                    // 半开矩形的共边上，前一个字素的投影距离也可能为零。
                    // 实际命中的字素优先，保留其原始文本节点编号。
                    let fragment = span.fragment(i);
                    if let Some(after) = map.caret_after(fragment, point) {
                        return Ok(text.insertion(span, after));
                    }
                    let Some(c) = map.caret_candidate(fragment, point) else {
                        continue;
                    };
                    if c.distances < distance {
                        distance = c.distances;
                        best = Some((text, span, c.after));
                    }
                }
            }
        }
        Ok(best.and_then(|(text, span, after)| text.insertion(span, after)))
    }
}

fn overlaps(b: Rect, r: &Rect) -> bool {
    r.x < b.x + b.width && r.y < b.y + b.height && r.x + r.width > b.x && r.y + r.height > b.y
}
