//! 静态视口的滚动补片。预取只绘制下一条可能露出的区域，不改变命中、语义或当前版本。
use super::{Endpoint, Error, Reply, Retained, Scripts, Snapshot, Version};
use fl_engine::{frame::Frame, ScrollPlan};
use serde_json::{json, Value};

struct Patch {
    index: usize,
    delta: [f64; 2],
    strip: [f64; 4],
    position: [f64; 2],
}

impl Patch {
    fn new(frame: &Frame, index: usize, from: [f64; 2], to: [f64; 2]) -> Option<Self> {
        let [w, h] = frame.viewport;
        let (dx, dy) = (from[0] - to[0], from[1] - to[1]);
        // 斜向滚动需两条补片，或两次滚动相距一屏以上，均走整帧。
        if !dx.is_finite()
            || !dy.is_finite()
            || (dx != 0. && dy != 0.)
            || dx.abs() >= w
            || dy.abs() >= h
        {
            return None;
        }
        let strip = if dy == 0. {
            [if dx < 0. { w + dx } else { 0. }, 0., dx.abs(), h]
        } else {
            [0., if dy < 0. { h + dy } else { 0. }, w, dy.abs()]
        };
        Some(Self {
            index,
            delta: [dx, dy],
            strip,
            position: [to[0] + strip[0], to[1] + strip[1]],
        })
    }

    fn area(&self) -> f64 {
        self.strip[2] * self.strip[3]
    }

    fn draw(
        &self,
        s: &Snapshot,
        plan: &ScrollPlan,
        frame: &Frame,
        mut metadata: Value,
    ) -> Result<Option<Reply>, Error> {
        let png = if self.delta == [0.; 2] {
            Vec::new()
        } else {
            let Some(part) = plan.strip(frame, self.strip) else {
                return Ok(None);
            };
            plan.rasterize(&part, &s.fonts, self.position)
                .map_err(Error::Render)?
                .encode_png()
                .map_err(|e| Error::Render(e.to_string()))?
        };
        let scale = |v: f64| v * frame.dpr;
        metadata["reuse"] = json!({"index": self.index,"delta":self.delta.map(scale),"strip":self.strip.map(scale)});
        Ok(Some(Reply { metadata, png }))
    }
}

impl Endpoint {
    pub(super) fn scrolled(s: &Snapshot, retained: Option<&Retained>) -> Result<Reply, Error> {
        let (Some(plan), Some(cache)) = (&s.scroll_plan, retained) else {
            return Self::frame(s);
        };
        if cache.generation != s.layout_revision || cache.offsets.len() > 8 {
            return Self::frame(s);
        }
        let to = s.layout.script_geometry.viewport_scroll;
        let best = cache
            .offsets
            .iter()
            .enumerate()
            .filter_map(|(i, &from)| Patch::new(&s.frame, i, from, to))
            .min_by(|a, b| a.area().total_cmp(&b.area()));
        if let Some(patch) = best {
            if let Some(reply) = patch.draw(s, plan, &s.frame, s.metadata())? {
                return Ok(reply);
            }
        }
        Self::frame(s)
    }

    pub(super) fn preview_scroll(&self, version: Version, to: [f64; 2]) -> Result<Reply, Error> {
        let s = self.session.snapshot(version)?;
        // 只投影最后一次成功提交的画面，不采样动画或运行页面代码。
        // 正式滚动仍执行脚本，内容发生变化时不会沿用此版面代号。
        if matches!(&self.scripts, Scripts::Running(page, _) if !page.can_project()) {
            return Err(Error::InvalidRequest);
        }
        let doc = self.session.document.as_ref().ok_or(Error::Empty)?;
        let base = doc.base.as_ref().ok_or(Error::InvalidRequest)?;
        let plan = s.scroll_plan.as_ref().ok_or(Error::InvalidRequest)?;
        let from = s.layout.script_geometry.viewport_scroll;
        let patch = Patch::new(&s.frame, 0, from, to)
            .filter(|p| p.area() > 0.)
            .ok_or(Error::InvalidPoint)?;
        let frame = plan
            .project_frame(&base.layout, &base.frame, to)
            .ok_or(Error::InvalidPoint)?;
        let metadata = json!({"document":version.document,"revision":version.revision,
             "generation":s.layout_revision,"scroll":to,"dpr":frame.dpr,"preview":true});
        patch
            .draw(s, plan, &frame, metadata)?
            .ok_or(Error::InvalidPoint)
    }
}
