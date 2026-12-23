//! 主轨含字偶距时，放松问题仍逐片重新整形。安全字形的向下取整
//! 只限定扫描范围，绝不作为排版宽度。命中的路径按真实三轨复测。
use super::{tracks, Fragment, LayoutContext, Paragraph, RubyCut, RubyTracks, Track, Transition};
use crate::text::ceil_layout_unit;

pub(in crate::layout::optimal) struct MeasuredAxis {
    at: usize,
    axis: usize,
    track: Track,
    whole: f64,
    lower: Vec<f64>,
}

impl MeasuredAxis {
    pub fn new(
        ctx: &LayoutContext<'_>,
        para: Paragraph<'_>,
        at: usize,
        axis: usize,
        data: &RubyTracks,
    ) -> Option<Self> {
        let item = &para.items[at];
        let parts = tracks(item);
        if !item.edges.is_empty()
            || !parts.iter().flat_map(|v| v.iter()).all(|p| {
                p.is_plain_text()
                    && p.edges.is_empty()
                    && !ctx.is_block_level(p.owner_elem)
                    && p.shaped_text
                        .chars()
                        .all(|ch| matches!(ch,'一'..='鿿'|'ぁ'..='ゖ'|'ァ'..='ヺ'))
            })
        {
            return None;
        }
        let items = parts[axis];
        let track = Track::new(items, &data.cuts[axis]);
        let lower = track
            .advances(ctx, items, para.vertical)?
            .lower(ctx, items, para.vertical)?;
        let whole = ctx
            .measure_ruby_column(std::slice::from_ref(item), 0, para.vertical, &[])
            .advance;
        Some(Self {
            at,
            axis,
            track,
            whole,
            lower,
        })
    }

    pub fn minimum(&self, from: Option<RubyCut>, until: RubyCut) -> f64 {
        self.lower[until.index[self.axis]] - self.lower[from.map_or(0, |p| p.index[self.axis])]
    }

    fn width(
        &self,
        ctx: &LayoutContext<'_>,
        para: Paragraph<'_>,
        from: Option<RubyCut>,
        until: Option<RubyCut>,
    ) -> f64 {
        let items = tracks(&para.items[self.at])[self.axis];
        let start = from.map_or(0, |p| p.index[self.axis]);
        let end = until.map_or(items.len(), |p| p.index[self.axis]);
        ceil_layout_unit(self.track.width(ctx, items, start, end, para.vertical))
    }

    pub fn transition(
        &self,
        ctx: &LayoutContext<'_>,
        para: Paragraph<'_>,
        edge: Fragment,
    ) -> Transition {
        let mut step = Transition::new(edge);
        if edge.start > self.at || edge.fit <= self.at {
            return step;
        }
        if edge.from.is_none() && edge.until.is_none() {
            step.peak = self.whole;
            return step;
        }
        let peak = self.width(ctx, para, edge.from, edge.until);
        let shape = para.positions.unwrap();
        let left = shape
            .candidate_width(edge.start, self.at, para.vertical)
            .unwrap();
        let right = shape
            .candidate_width(self.at + 1, edge.fit, para.vertical)
            .unwrap();
        step.peak = peak;
        step.standalone = Some(left + peak + right);
        step
    }

    /// 任何一片的另外两轨不能收在主轨之内，就不接受放松解。
    pub fn verifies(
        &self,
        ctx: &LayoutContext<'_>,
        para: Paragraph<'_>,
        cuts: impl Iterator<Item = RubyCut>,
    ) -> bool {
        let mut from = None;
        for to in cuts.map(Some).chain([None]) {
            let piece = super::super::ruby_fragment(&para.items[self.at], from, to);
            let actual = ctx.measure_ruby_column(&[piece], 0, para.vertical, &[]);
            if actual.advance != self.width(ctx, para, from, to) {
                return false;
            }
            from = to;
        }
        true
    }
}
