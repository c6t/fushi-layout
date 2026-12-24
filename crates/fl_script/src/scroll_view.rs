//! CSSOM View §6 和 CSS Scroll Snap 1 §5。脚本与静态书签共享从内向外的滚动计划。
//! 每层只传递实际可滚动量，防止把被夹取的部分也从外层目标扣掉。
mod pin;
pub use pin::Pin;

use crate::LayoutRect;
use std::collections::BTreeMap;
use std::sync::Arc;

pub type Offset = [f64; 2];
pub type Sides = [f64; 4];

/// 物理坐标的滚动口。rect 是扣除边框和滚动条的客户区，padding 顺序为上右下左。
#[derive(Debug, Default, Clone, Copy)]
pub struct Port {
    pub rect: LayoutRect,
    pub range: [[f64; 2]; 2],
    pub offset: Offset,
    pub padding: Sides,
    pub vertical: bool,
    pub reverse: [bool; 2],
    pub clip: [bool; 2],
    pub scrollable: bool,
}

/// 与布局阶段判断后代是否跟随滚动口移动的包含块链保持一致。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Attachment {
    #[default]
    Flow,
    ContainingBlock,
    Absolute,
    Fixed,
}

#[derive(Debug, Default, Clone)]
pub struct Element {
    pub margin: Sides,
    pub port: Option<Port>,
    pub attachment: Attachment,
    /// 变换、滤镜及布局或绘制包含会截获固定定位后代。
    pub contains_fixed: bool,
}

/// 只保留带滚动口、裁剪、滚动外边距或固定定位的元素。键与 DOM 的元素路径一致。
#[derive(Debug, Clone, Default)]
pub struct Context {
    pub viewport: Port,
    pub elements: BTreeMap<String, Element>,
    /// 只为受变换影响的滚动口保留与其布局同代的平面映射。
    pub planes: BTreeMap<String, Arc<dyn Plane>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Align {
    Start,
    End,
    Center,
    Nearest,
    /// 精确书签已经完整可见时不移动，否则把字素置于阅读区中点。
    CenterIfNeeded,
}

#[derive(Debug, Clone, Copy)]
pub struct Options {
    pub block: Align,
    pub inline: Align,
    pub nearest_only: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            block: Align::Start,
            inline: Align::Nearest,
            nearest_only: false,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Movement {
    pub elements: Vec<(String, Offset)>,
    pub viewport: Option<Offset>,
}

impl Movement {
    fn push(&mut self, key: &str, offset: Offset) {
        if key.is_empty() {
            self.viewport = Some(offset);
        } else {
            self.elements.push((key.to_owned(), offset));
        }
    }
}

#[derive(Clone, Copy)]
struct Interval {
    lo: f64,
    hi: f64,
}

impl Interval {
    fn new(rect: LayoutRect, axis: usize, inset: Sides) -> Self {
        let (pos, size, start, end) = if axis == 0 {
            (rect.x, rect.width, inset[3], inset[1])
        } else {
            (rect.y, rect.height, inset[0], inset[2])
        };
        let lo = pos + start;
        let hi = pos + size - end;
        if lo > hi {
            let center = (lo + hi) * 0.5;
            Self {
                lo: center,
                hi: center,
            }
        } else {
            Self { lo, hi }
        }
    }

    fn shift(self, port: Self, reverse: bool, align: Align) -> f64 {
        let a = self.lo - port.lo;
        let b = self.hi - port.hi;
        match align {
            Align::Start => {
                if reverse {
                    b
                } else {
                    a
                }
            }
            Align::End => {
                if reverse {
                    a
                } else {
                    b
                }
            }
            Align::CenterIfNeeded if a >= 0. && b <= 0. => 0.,
            Align::Center | Align::CenterIfNeeded => (a + b) / 2.,
            // 小目标落在可见区内或大目标已盖住整个可见区，两种情况均不移动。
            // 其余情况同向的两个候选中取移动距离较短的一个。
            Align::Nearest if a < 0. && b < 0. => a.max(b),
            Align::Nearest if a > 0. && b > 0. => a.min(b),
            Align::Nearest => 0.,
        }
    }
}

/// CSSOM 中 block / inline 在传给滚动链前按目标的书写模式转换，
/// 与已有 WebView 脚本的物理对齐和 CSS 像素滚动位置一致。原生书签逐层
/// 使用各滚动口自己的书写模式，保留完整的子像素阅读位置。
#[derive(Debug, Clone, Copy)]
enum Source {
    Anchor,
    Script { vertical: bool, reverse: [bool; 2] },
}

impl Port {
    /// 快照可以仅平移投影视口。容器相对于文档的位置保持不变。
    fn at(mut self, delta: Offset) -> Self {
        self.rect.x += delta[0];
        self.rect.y += delta[1];
        self
    }

    fn reveal(
        &self,
        rect: &mut LayoutRect,
        margin: Sides,
        options: Options,
        source: Source,
    ) -> Option<Offset> {
        let (vertical, reverse) = match source {
            Source::Anchor => (self.vertical, self.reverse),
            Source::Script { vertical, reverse } => (vertical, reverse),
        };
        let mut offset = self.offset;
        for (axis, value) in offset.iter_mut().enumerate() {
            let align = if axis == usize::from(!vertical) {
                options.block
            } else {
                options.inline
            };
            let target = Interval::new(*rect, axis, margin.map(|m| -m));
            let port = Interval::new(self.rect, axis, self.padding);
            let delta = target.shift(port, reverse[axis], align);
            let [lo, hi] = self.range[axis];
            if lo <= hi && delta.is_finite() {
                let target = *value + delta;
                *value = match source {
                    Source::Anchor => target,
                    Source::Script { .. } => (target + 0.5).floor(),
                }
                .clamp(lo, hi);
            }
        }
        // 同位置的脚本请求仍须中断正在前往别处的平滑滚动。
        if offset == self.offset && matches!(source, Source::Anchor) {
            return None;
        }
        rect.x += self.offset[0] - offset[0];
        rect.y += self.offset[1] - offset[1];
        Some(offset)
    }

    fn intersect(&self, r: &mut LayoutRect) -> bool {
        if self.clip[0] {
            let right = (r.x + r.width).min(self.rect.x + self.rect.width);
            r.x = r.x.max(self.rect.x);
            r.width = right - r.x;
        }
        if self.clip[1] {
            let bottom = (r.y + r.height).min(self.rect.y + self.rect.height);
            r.y = r.y.max(self.rect.y);
            r.height = bottom - r.y;
        }
        r.width > 0. && r.height > 0.
    }
}

/// 从当前视口到滚动口的局部平面。实现使用排版引擎的变换矩阵和射影裁剪。
pub trait Plane: std::fmt::Debug + Send + Sync {
    fn to_local(&self, rect: LayoutRect) -> Option<LayoutRect>;
    fn to_view(&self, rect: LayoutRect) -> Option<LayoutRect>;
    fn clip(&self, rect: LayoutRect, port: Port) -> Option<LayoutRect>;
}

struct Layer<'a> {
    port: Port,
    delta: Offset,
    plane: Option<&'a dyn Plane>,
}

impl Layer<'_> {
    fn translate(&self, mut r: LayoutRect, scale: f64) -> LayoutRect {
        r.x += scale * self.delta[0];
        r.y += scale * self.delta[1];
        r
    }

    fn reveal(
        &self,
        rect: &mut LayoutRect,
        margin: Sides,
        options: Options,
        source: Source,
    ) -> Option<Offset> {
        let Some(plane) = self.plane else {
            return self.port.reveal(rect, margin, options, source);
        };
        let mut local = self.translate(plane.to_local(self.translate(*rect, -1.))?, 1.);
        let offset = self.port.reveal(&mut local, margin, options, source)?;
        *rect = self.translate(plane.to_view(self.translate(local, -1.))?, 1.);
        Some(offset)
    }

    fn intersect(&self, rect: &mut LayoutRect) -> bool {
        let Some(plane) = self.plane else {
            return self.port.intersect(rect);
        };
        let mut port = self.port;
        port.rect = self.translate(port.rect, -1.);
        let Some(visible) = plane.clip(self.translate(*rect, -1.), port) else {
            return false;
        };
        *rect = self.translate(visible, 1.);
        true
    }
}

fn parent(path: &str) -> Option<&str> {
    if path.is_empty() {
        return None;
    }
    Some(path.rsplit_once('/').map_or("", |p| p.0))
}

impl Context {
    /// 取得目标在指定滚动口局部坐标中的矩形。选择时裁掉中间各层不可见的部分，
    /// 计算位移时保留完整边缘。跨越滚动口的定位元素没有随该口移动的坐标。
    pub(crate) fn anchor_rect(
        &self,
        path: &str,
        scroller: &str,
        mut rect: LayoutRect,
        clip: bool,
    ) -> Option<LayoutRect> {
        for (key, layer) in self.ports(path, self.viewport.offset, false) {
            if key == scroller {
                return match layer.plane {
                    Some(plane) => plane.to_local(rect),
                    None => Some(rect),
                };
            }
            if clip && !layer.intersect(&mut rect) {
                return None;
            }
        }
        None
    }

    fn ports<'a>(
        &'a self,
        path: &'a str,
        offset: Offset,
        text: bool,
    ) -> impl Iterator<Item = (&'a str, Layer<'a>)> {
        let delta = [
            self.viewport.offset[0] - offset[0],
            self.viewport.offset[1] - offset[1],
        ];
        let chain = std::iter::successors(Some(path), |p| parent(p));
        let mut seek = Attachment::Flow;
        let mut viewport = self.viewport;
        viewport.offset = offset;
        chain
            .map(Some)
            .chain([None])
            .map_while(move |key| {
                let Some(key) = key else {
                    return (seek != Attachment::Fixed).then_some(Some(("", viewport)));
                };
                let Some(item) = self.elements.get(key) else {
                    return Some(None);
                };
                // 绝对定位后代可以跨过中间的普通裁剪祖先。找到自己的包含块
                // 后才重新随容器滚动；若包含块也绝对定位，则在下一段继续查找。
                if (seek == Attachment::Fixed && !item.contains_fixed)
                    || (seek == Attachment::Absolute && item.attachment == Attachment::Flow)
                {
                    return Some(None);
                }
                seek = item.attachment;
                // 文本锚点位于所属元素内部；元素本身作为目标时不滚动自己的内容。
                if !text && key == path {
                    return Some(None);
                }
                Some(item.port.map(|p| (key, p.at(delta))))
            })
            .flatten()
            .map(move |(key, port)| {
                let plane = if key.is_empty() {
                    None
                } else {
                    self.planes.get(key).map(AsRef::as_ref)
                };
                (key, Layer { port, delta, plane })
            })
    }

    /// 返回内层到外层的有序操作，调用者在所有验证通过后再整体发布。
    pub fn plan(
        &self,
        path: &str,
        rect: LayoutRect,
        offset: Offset,
        text: bool,
        options: Options,
    ) -> Movement {
        self.compute(path, rect, offset, text, options, Source::Anchor)
    }

    /// 页面脚本的逻辑对齐基于目标，而非脚本所在文档的主书写方向。
    pub fn script_plan(
        &self,
        path: &str,
        target: &crate::ElementLayout,
        options: Options,
    ) -> Movement {
        let property = |key: &str| target.style.get(key).map(String::as_str).unwrap_or("");
        let wm = property("writing-mode");
        let vertical = matches!(wm, "vertical-lr" | "vertical-rl");
        let rtl = property("direction") == "rtl";
        self.compute(
            path,
            target.border_box,
            self.viewport.offset,
            false,
            options,
            Source::Script {
                vertical,
                reverse: [wm == "vertical-rl" || !vertical && rtl, vertical && rtl],
            },
        )
    }

    fn compute(
        &self,
        path: &str,
        mut rect: LayoutRect,
        offset: Offset,
        text: bool,
        options: Options,
        source: Source,
    ) -> Movement {
        let margin = self.elements.get(path).map_or([0.; 4], |e| e.margin);
        let mut out = Movement::default();
        for (key, port) in self.ports(path, offset, text) {
            if !port.port.scrollable {
                continue;
            }
            if let Some(next) = port.reveal(&mut rect, margin, options, source) {
                out.push(key, next);
            }
            if options.nearest_only {
                break;
            }
        }
        out
    }

    /// 判断字素是否可能通过祖先裁剪。只在局部副本上移动，不能让一次试探改变滚动位置。
    pub fn reachable(&self, path: &str, mut rect: LayoutRect, offset: Offset) -> bool {
        let nearest = Options {
            block: Align::Nearest,
            inline: Align::Nearest,
            nearest_only: false,
        };
        for (key, port) in self.ports(path, offset, true) {
            if key.is_empty() {
                break;
            }
            if port.port.scrollable {
                port.reveal(&mut rect, [0.; 4], nearest, Source::Anchor);
            }
            if !port.intersect(&mut rect) {
                return false;
            }
        }
        true
    }

    /// 只施加嵌套裁剪，保留视口外的章节几何，供平移后的阅读进度复用。
    pub fn within_ancestors(
        &self,
        path: &str,
        mut rect: LayoutRect,
        offset: Offset,
    ) -> Option<LayoutRect> {
        if !self.elements.is_empty() {
            for (key, port) in self.ports(path, offset, true) {
                if !key.is_empty() && !port.intersect(&mut rect) {
                    return None;
                }
            }
        }
        (rect.width > 0. && rect.height > 0.).then_some(rect)
    }

    /// 字素真正可见的交集须同时通过所有祖先的逐轴裁剪和视口。
    pub fn visible(&self, path: &str, rect: LayoutRect, offset: Offset) -> Option<LayoutRect> {
        let mut rect = self.within_ancestors(path, rect, offset)?;
        self.viewport.intersect(&mut rect).then_some(rect)
    }
}

/// 所有分支都以客户区为基准，边框和滚动条不能算作可读区域。
pub fn client_box(b: LayoutRect, border: Sides, bars: Sides) -> LayoutRect {
    LayoutRect {
        x: b.x + border[3] + bars[3],
        y: b.y + border[0] + bars[0],
        width: (b.width - border[3] - border[1] - bars[3] - bars[1]).max(0.),
        height: (b.height - border[0] - border[2] - bars[0] - bars[2]).max(0.),
    }
}
