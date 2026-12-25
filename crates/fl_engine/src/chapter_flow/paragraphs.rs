//! 对连续静态章节的行内格式化上下文逐块验证。这里只保留断点，
//! 不复用字形位置、行高、页面坐标、绘制命令或命中结果。
#[path = "markup.rs"]
mod markup;
use super::super::{CollapsedMark, InlineItem, InlinePayload, LineInfo};
use super::{Inputs, LayoutContext, NodeId, NodeKind, RunEnv};
use std::{collections::BTreeMap, sync::Arc};

// 这是可复用记录的存储预算。超出时继续使用原来的全段求解器。
const MAX_RECORD_BYTES: usize = 2 << 20;

#[derive(Default)]
pub(in crate::layout) struct Plans {
    previous: Option<Arc<Book>>,
    saved: BTreeMap<NodeId, Arc<Record>>,
    bytes: usize,
}

pub(super) struct Book {
    inputs: Arc<super::MeasureInputs>,
    rows: BTreeMap<NodeId, Arc<Record>>,
}

impl Plans {
    pub(super) fn begin(previous: Option<Arc<Book>>, env: &RunEnv<'_>) -> Self {
        Self {
            previous: previous.filter(|old| {
                old.inputs.same_settings(env) && old.inputs.fonts.same_resolved_faces(env.fonts)
            }),
            ..Self::default()
        }
    }

    pub(super) fn finish(self, inputs: &Inputs) -> Option<Arc<Book>> {
        (!self.saved.is_empty()).then(|| {
            Arc::new(Book {
                inputs: Arc::clone(&inputs.measure),
                rows: self.saved,
            })
        })
    }

    fn available(&self, id: NodeId) -> usize {
        // 同一块的多轮试排只会留下最后一份结果，替换时原记录的配额可以重用。
        MAX_RECORD_BYTES - self.bytes + self.saved.get(&id).map_or(0, |row| row.bytes())
    }

    fn keep(&mut self, id: NodeId, item: Arc<Record>) {
        if let Some(prior) = self.saved.remove(&id) {
            self.bytes -= prior.bytes();
        }
        let size = item.bytes();
        if size <= MAX_RECORD_BYTES - self.bytes {
            self.bytes += size;
            self.saved.insert(id, item);
        }
    }
}

/// 一项只有一个直属文本节点，字素文本就是行缓冲区中的原切片。
/// 记录每项的结束位置、簇号、空格与软连字符标志，不能只比较字符串长度。
#[derive(PartialEq)]
struct Span {
    end: usize,
    cluster: usize,
    space: bool,
    soft: bool,
}

enum Parts {
    Plain(NodeId, Vec<Span>),
    Inline(Box<markup::Markup>),
}

pub(in crate::layout) struct Pending(Parts);

struct Record {
    width: f64,
    vertical: bool,
    clearance: Option<(f64, f64)>,
    lang: Option<String>,
    text: String,
    parts: Parts,
    lines: Vec<LineInfo>,
}

impl Record {
    fn bytes(&self) -> usize {
        std::mem::size_of::<Self>()
            + self.lang.as_ref().map_or(0, String::capacity)
            + self.text.capacity()
            + match &self.parts {
                Parts::Plain(_, spans) => spans.capacity() * std::mem::size_of::<Span>(),
                Parts::Inline(saved) => saved.bytes(),
            }
            + self.lines.capacity() * std::mem::size_of::<LineInfo>()
    }
}

// 本次解析与级联已经完成。浮动避让、首行替换和
// 分页续排都还有额外输入或副作用，继续走各自的完整路径。
pub(in crate::layout) struct Paragraph<'a> {
    owner: NodeId,
    node: Option<NodeId>,
    width: f64,
    vertical: bool,
    text: &'a str,
}

impl<'a> Paragraph<'a> {
    pub(in crate::layout) fn new(
        ctx: &LayoutContext<'_>,
        owner: NodeId,
        text: &'a str,
        width: f64,
        vertical: bool,
    ) -> Option<Self> {
        ctx.paragraphs.as_ref()?;
        if !width.is_finite()
            || ctx.line_slots.is_some()
            || ctx.lines.alternate.is_some()
            || ctx.lines.continuation.is_some()
            || ctx.lines.initial_letter.is_some()
            || !ctx.lines.overlay.is_empty()
            || ctx.tracks.forced_line_starts.contains_key(&owner)
            || ctx.item_styles.contains_key(&owner)
            || ctx.ruby_base_depth != 0
        {
            return None;
        }
        let node = match ctx.dom.nodes[owner].children.as_slice() {
            [id] if matches!(ctx.dom.nodes[*id].kind, NodeKind::Text(_)) => Some(*id),
            _ => None,
        };
        Some(Self {
            owner,
            node,
            width,
            vertical,
            text,
        })
    }

    fn span(&self, item: &InlineItem, start: usize) -> Option<Span> {
        let InlinePayload::Text {
            text_node_id,
            cluster_idx,
            is_space,
            is_soft_hyphen,
        } = item.payload
        else {
            return None;
        };
        if Some(text_node_id) != self.node
            || item.owner_elem != self.owner
            || !item.edges.is_empty()
            || start != item.buf_start
            || self.text.get(start..item.buf_end)? != item.shaped_text
        {
            return None;
        }
        Some(Span {
            end: item.buf_end,
            cluster: cluster_idx,
            space: is_space,
            soft: is_soft_hyphen,
        })
    }

    fn same_parts(
        &self,
        row: &Record,
        ctx: &LayoutContext<'_>,
        book: &Book,
        items: &[InlineItem],
        collapsed: &[CollapsedMark],
    ) -> bool {
        if row.width != self.width || row.vertical != self.vertical || row.text != self.text {
            return false;
        }
        match &row.parts {
            Parts::Plain(node, spans) => {
                if Some(*node) != self.node || spans.len() != items.len() {
                    return false;
                }
                let mut start = 0;
                for (item, span) in items.iter().zip(spans) {
                    if self.span(item, start).as_ref() != Some(span) {
                        return false;
                    }
                    start = span.end;
                }
                start == self.text.len()
            }
            Parts::Inline(saved) => {
                self.node.is_none() && saved.matches(ctx, book, items, collapsed)
            }
        }
    }

    pub(in crate::layout) fn lookup(
        &self,
        ctx: &mut LayoutContext<'_>,
        items: &mut Vec<InlineItem>,
        collapsed: &mut [CollapsedMark],
    ) -> Option<Vec<LineInfo>> {
        let old = ctx.paragraphs.as_ref()?.previous.as_ref()?;
        let row = old.rows.get(&self.owner)?;
        if old.inputs.styles.get(&self.owner)? != ctx.styles.get(&self.owner)?
            || row.clearance != ctx.active_hang_clearance
            || row.lang != ctx.dom.effective_lang(self.owner)
            || !self.same_parts(row, ctx, old, items, collapsed)
        {
            return None;
        }
        if let Parts::Inline(saved) = &row.parts {
            saved.restore(items, collapsed);
        }
        #[cfg(test)]
        HITS.set(HITS.get() + 1);
        let copy = Arc::clone(row);
        let lines = copy.lines.clone();
        ctx.paragraphs.as_mut()?.keep(self.owner, copy);
        Some(lines)
    }

    pub(in crate::layout) fn prepare(
        &self,
        ctx: &LayoutContext<'_>,
        items: &[InlineItem],
        collapsed: &[CollapsedMark],
    ) -> Option<Pending> {
        // 克隆行内项和子树之前先核对余量，长章超出总预算后不再为每段分配临时副本。
        let room = ctx
            .paragraphs
            .as_ref()?
            .available(self.owner)
            .checked_sub(std::mem::size_of::<Record>())?
            .checked_sub(self.text.len())?;
        if let Some(node) = self.node {
            room.checked_sub(items.len() * std::mem::size_of::<Span>())?;
            Some(Pending(Parts::Plain(node, Vec::new())))
        } else {
            markup::Markup::capture(ctx, self.owner, items, collapsed, room)
                .map(|value| Pending(Parts::Inline(Box::new(value))))
        }
    }

    pub(in crate::layout) fn save(
        &self,
        ctx: &mut LayoutContext<'_>,
        items: &[InlineItem],
        collapsed: &[CollapsedMark],
        lines: &[LineInfo],
        Pending(mut parts): Pending,
    ) -> Option<()> {
        if lines.len() < 2 || items.len() > super::MAX_CLUSTERS {
            return None;
        }
        match &mut parts {
            Parts::Plain(_, spans) => {
                let mut start = 0;
                spans.reserve_exact(items.len());
                for it in items {
                    spans.push(self.span(it, start)?);
                    start = it.buf_end;
                }
                if start != self.text.len() {
                    return None;
                }
            }
            Parts::Inline(saved) => saved.finish(items, collapsed)?,
        }
        ctx.paragraphs.as_mut()?.keep(
            self.owner,
            Arc::new(Record {
                width: self.width,
                vertical: self.vertical,
                clearance: ctx.active_hang_clearance,
                lang: ctx.dom.effective_lang(self.owner),
                text: self.text.to_owned(),
                parts,
                lines: lines.to_vec(),
            }),
        );
        Some(())
    }
}

#[cfg(test)]
thread_local! {
    pub(super) static HITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
impl Book {
    pub(super) fn retained(&self) -> usize {
        let bytes: usize = self.rows.values().map(|row| row.bytes()).sum();
        assert!(bytes <= MAX_RECORD_BYTES);
        self.rows.len()
    }
}
