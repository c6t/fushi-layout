//! 静态章节原生分页。页号只在当前排版内有效，重排后按学习单位重新找页。
use super::{Anchor, Index};
use crate::{
    endpoint::{Endpoint, Reply},
    text::{Hit, Model, Position, Text},
    Document, Error, Version,
};
use fl_engine::{
    dom::DomTree,
    paged::{PageOptions, PageSide},
    pipeline::{render_host_pages, HostPagePaint},
    transform3d::HitMap,
};
use fl_tree::Rect;
use serde::Deserialize;
use serde_json::{json, Value};

/// 客户端仍持有的原生页位图。静态页组在视图变化后失效，版本校验始终先于匹配。
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RetainedPages {
    document: u64,
    generation: u64,
    pages: Vec<usize>,
}

impl RetainedPages {
    fn contains(&self, version: Version, generation: u64, page: usize) -> bool {
        self.document == version.document
            && self.generation == generation
            && self.pages.len() <= 8
            && self.pages.contains(&page)
    }
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Target {
    Page {
        index: usize,
    },
    Fragment {
        chapter: String,
        fragment: String,
    },
    Anchor {
        anchor: Anchor,
    },
    Bookmark {
        chapter: String,
        char_offset: i64,
        norm: i32,
    },
}

#[derive(Clone, Copy)]
struct Location {
    page: usize,
    rect: Rect,
}

#[derive(Default, Clone)]
struct Range {
    first: Option<usize>,
    last: Option<usize>,
    count: usize,
}

pub(crate) struct Deck {
    book: HostPagePaint,
    text: Model,
    hits: HitMap,
    locations: Vec<Option<Location>>,
    ranges: Vec<Range>,
    fragments: std::collections::HashMap<String, usize>,
    unplaced: usize,
    ordered: bool,
    reverse: bool,
}

fn page_at(pages: &[fl_engine::paged::Page], reverse: bool, x: f64) -> usize {
    pages.partition_point(|p| {
        let b = p.page_box;
        if reverse {
            x < b.x
        } else {
            x >= b.x + b.width
        }
    })
}

impl Deck {
    fn build(doc: &Document, index: &Index) -> Result<Self, Error> {
        let s = &doc.snapshot;
        let (opts, axes) = s.view.layout_options(s.version.document);
        let book = render_host_pages(
            s.view.prepare_document(&doc.parsed),
            &doc.root.dir,
            &opts,
            &axes,
            doc.root.source.clone(),
            s.view.pointers,
            &PageOptions::default(),
        )
        .map_err(Error::Render)?;
        let pages = book.paint.pages();
        if pages.is_empty() {
            return Err(Error::InvalidRange);
        }
        let model = Model::build(&doc.parsed.dom, &book.layout.layout_dump.root, &book.styles);
        let mut rects = std::collections::HashMap::new();
        for span in &model.body.spans {
            if let Some(r) = span.rects.iter().find(|r| r.width > 0. && r.height > 0.) {
                rects
                    .entry((
                        span.source.path.as_str(),
                        span.source.node_index,
                        span.source.offset,
                    ))
                    .or_insert(*r);
            }
        }
        let reverse = pages
            .get(1)
            .is_some_and(|p| p.page_box.x < pages[0].page_box.x);
        // 位置取首个有面积的页内片段。元素路径由文本模型与布局转储共享。
        // 同名时先取文档顺序中的第一个 id，再考虑旧式 <a name>。
        let ids: std::collections::HashMap<_, _> = model
            .paths
            .iter()
            .map(|(&id, path)| (path.as_str(), id))
            .collect();
        let mut fragments = std::collections::HashMap::new();
        let mut named = Vec::new();
        let mut stack = vec![&book.layout.layout_dump.root];
        while let Some(node) = stack.pop() {
            stack.extend(node.children.iter().rev());
            let Some(&id) = ids.get(node.path.as_str()) else {
                continue;
            };
            let dom = &doc.parsed.dom;
            let key = dom.attr(id, "id").filter(|s| !s.is_empty());
            let name = if node.tag == "a" {
                dom.attr(id, "name").filter(|s| !s.is_empty())
            } else {
                None
            };
            if key.is_none() && name.is_none() {
                continue;
            }
            let Some(rect) = node
                .fragment_rects()
                .iter()
                .find(|r| r.width > 0. && r.height > 0.)
            else {
                continue;
            };
            let x = rect.x + rect.width / 2.;
            let n = page_at(pages, reverse, x);
            if !pages
                .get(n)
                .is_some_and(|p| crate::text::page_owns(p.page_box.into(), rect))
            {
                continue;
            }
            if let Some(target) = key {
                fragments.entry(target.to_owned()).or_insert(n);
            }
            if let Some(target) = name {
                named.push((target, n));
            }
        }
        for (name, n) in named {
            fragments.entry(name.to_owned()).or_insert(n);
        }
        let mut ranges = vec![Range::default(); pages.len()];
        let mut locations = vec![None; index.units.len()];
        let mut unplaced = 0;
        let mut ordered = true;
        let mut prev = 0;
        for (i, u) in index.units.iter().enumerate() {
            let Some(&original) = model
                .paths
                .get(&u.parent)
                .and_then(|path| rects.get(&(path.as_str(), u.node, u.start)))
            else {
                unplaced += 1;
                continue;
            };
            let mut rect = original;
            let x = rect.x + rect.width / 2.;
            // 页盒按阅读顺序排列。允许 RTL、负坐标和按页变化的宽度。
            let page = page_at(pages, reverse, x);
            let Some(p) = pages.get(page) else {
                unplaced += 1;
                continue;
            };
            let b = p.page_box;
            rect.x -= b.x;
            rect.y -= b.y;
            if !crate::text::page_owns(b.into(), &original) {
                unplaced += 1;
                continue;
            }
            locations[i] = Some(Location { page, rect });
            ordered &= prev <= page;
            prev = page;
            let r = &mut ranges[page];
            r.first.get_or_insert(i);
            r.last = Some(i);
            r.count += 1;
        }
        Ok(Self {
            text: model,
            hits: book.layout.hit_map,
            book: book.paint,
            locations,
            fragments,
            ranges,
            unplaced,
            ordered,
            reverse,
        })
    }

    fn resolve(
        &self,
        index: &Index,
        target: Target,
    ) -> Result<(usize, Option<usize>, &'static str), Error> {
        let locate = |unit: usize, kind: &'static str| {
            self.locations
                .get(unit)
                .and_then(|v| *v)
                .map(|v| (v.page, Some(unit), kind))
                .ok_or(Error::InvalidRange)
        };
        match target {
            Target::Page { index: i } => Ok((i, None, "page")),
            Target::Fragment { chapter, fragment } => {
                if chapter != index.key || fragment.is_empty() {
                    return Err(Error::InvalidRange);
                }
                let n = *self.fragments.get(&fragment).ok_or(Error::InvalidRange)?;
                Ok((n, None, "fragment"))
            }
            Target::Anchor { anchor: a } => {
                if a.chapter != index.key
                    || index.units.get(a.unit).map(|u| u.cp as u32) != Some(a.cp)
                {
                    return Err(Error::InvalidRange);
                }
                locate(a.unit, "exact")
            }
            Target::Bookmark {
                chapter,
                char_offset,
                norm,
            } => {
                if chapter != index.key {
                    return Err(Error::InvalidRange);
                }
                if char_offset > 0 {
                    let unit = usize::try_from(char_offset).map_err(|_| Error::InvalidRange)?;
                    if unit >= index.units.len() {
                        return Ok((0, None, "invalid_start"));
                    }
                    return locate(unit, "exact");
                }
                if char_offset == 0 || norm <= 0 {
                    return Ok((0, None, "start"));
                }
                if norm >= 9900 {
                    return Ok((self.ranges.len() - 1, None, "end"));
                }
                let unit = index
                    .estimate(norm as u16, |i| self.locations[i].is_some())
                    .ok_or(Error::InvalidRange)?;
                locate(unit, "approximate")
            }
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Point {
    page: usize,
    x: f64,
    y: f64,
}

fn position(p: &Position) -> Value {
    json!({"path":p.path,"node_index":p.node_index,"offset":p.offset})
}

impl Deck {
    fn hit<'a>(&'a self, dom: &'a DomTree, p: &Point) -> Result<Option<Hit<'a>>, Error> {
        let b = self
            .book
            .pages()
            .get(p.page)
            .ok_or(Error::InvalidRange)?
            .page_box;
        if !(0. ..b.width).contains(&p.x) || !(0. ..b.height).contains(&p.y) {
            return Err(Error::InvalidPoint);
        }
        Ok(self
            .text
            .hit(dom, &self.hits, b.x + p.x, b.y + p.y, Some(b.into())))
    }

    fn track(&self, p: &Position) -> Option<(&Text, usize, bool)> {
        let m = &self.text;
        if let Some(n) = m.body.offset(p) {
            return Some((&m.body, n, false));
        }
        m.ruby.offset(p).map(|n| (&m.ruby, n, true))
    }
}

impl Endpoint {
    pub(crate) fn page_pick(
        &self,
        version: Version,
        page: usize,
        origin: Point,
        focus: Option<Point>,
    ) -> Result<Reply, Error> {
        let doc = self.session.current(version)?;
        let deck = doc.pages.as_ref().ok_or(Error::InvalidRequest)?;
        let index = doc.chapter.as_ref().ok_or(Error::InvalidRequest)?;
        let b = deck
            .book
            .pages()
            .get(page)
            .ok_or(Error::InvalidRange)?
            .page_box;
        let dom = &doc.parsed.dom;
        let hit = deck.hit(dom, &origin)?;
        let tip = focus
            .as_ref()
            .map(|p| deck.hit(dom, p))
            .transpose()?
            .flatten();
        let mut metadata = json!({"document":version.document,"revision":version.revision,
            "chapter":index.key,"page":page,"selection":Value::Null});
        if let Some(h) = hit {
            metadata["path"] = json!(h.path);
            metadata["href"] = json!(h.href);
            metadata["image"] = json!(h.image);
            if let Some(pos) = h.position {
                metadata["position"] = position(pos);
                metadata["caret"] = json!(h.caret.as_ref().map(position));
                if let Some((text, a, ruby)) = deck.track(pos) {
                    let other = if focus.is_some() {
                        let (_, z, other_ruby) = tip
                            .and_then(|t| t.position)
                            .and_then(|p| deck.track(p))
                            .ok_or(Error::InvalidRange)?;
                        if ruby != other_ruby {
                            return Err(Error::InvalidRange);
                        }
                        Some(z)
                    } else {
                        None
                    };
                    let ranges = text.selected_ranges(a, other);
                    if !ranges.is_empty() {
                        if !ruby {
                            metadata["anchor"] = json!(index.at(&deck.text, pos));
                        }
                        metadata["selection"] = super::selection(
                            text,
                            &ranges,
                            b.into(),
                            true,
                            ruby,
                            other.is_some_and(|z| z < a),
                        )?;
                    }
                }
            }
        }
        if focus.is_some() && metadata["selection"].is_null() {
            return Err(Error::InvalidRange);
        }
        Ok(Reply {
            metadata,
            png: Vec::new(),
        })
    }
}

impl Endpoint {
    /// 只在宿主明确激活当前可见链接时解析地址，语义树本身不下发 URL。
    pub(crate) fn reading_link(
        &self,
        version: Version,
        path: &str,
        page: Option<usize>,
        visible: Option<[f64; 2]>,
    ) -> Result<Reply, Error> {
        let doc = self.session.current(version)?;
        let chapter = doc.chapter.as_ref().ok_or(Error::InvalidRequest)?;
        let (model, clip) = match (page, visible) {
            (Some(n), None) => {
                let deck = doc.pages.as_ref().ok_or(Error::InvalidRequest)?;
                let b = deck
                    .book
                    .pages()
                    .get(n)
                    .ok_or(Error::InvalidRange)?
                    .page_box;
                (&deck.text, b.into())
            }
            (None, Some(band)) => (&doc.snapshot.text, Self::band_rect(&doc.snapshot, band)?),
            _ => return Err(Error::InvalidRequest),
        };
        if !model
            .reading_entries(clip, page.is_some())
            .iter()
            .any(|n| n.role == crate::semantics::Role::Link && n.path == path)
        {
            return Err(Error::InvalidRange);
        }
        let href = model
            .paths
            .iter()
            .find(|(_, p)| p.as_str() == path)
            .and_then(|(&id, _)| doc.parsed.dom.attr(id, "href"))
            .ok_or(Error::InvalidRange)?;
        Ok(Reply {
            metadata: json!({"document":version.document,"revision":version.revision,"chapter":chapter.key,"path":path,"page":page,"href":href}),
            png: Vec::new(),
        })
    }

    pub(crate) fn native_page(
        &mut self,
        version: Version,
        target: Target,
        retained: Option<RetainedPages>,
    ) -> Result<Reply, Error> {
        self.session.current(version)?;
        let doc = self.session.document.as_mut().ok_or(Error::Empty)?;
        let index = doc.chapter.as_ref().ok_or(Error::InvalidRequest)?;
        if doc.pages.is_none() {
            doc.pages = Some(Box::new(Deck::build(doc, index)?));
        }
        let deck = doc.pages.as_mut().ok_or(Error::Empty)?;
        let (n, selected, landing) = deck.resolve(index, target)?;
        let range = deck.ranges.get(n).ok_or(Error::InvalidRange)?;
        let p = &deck.book.pages()[n];
        let side = match p.side {
            PageSide::Left => "left",
            PageSide::Right => "right",
        };
        let b = p.page_box;
        let mut area = p.page_area;
        area.x -= b.x;
        area.y -= b.y;
        let dpr = doc.snapshot.view.dpr;
        let w = (b.width * dpr).ceil();
        let h = (b.height * dpr).ceil();
        if !(1. ..=16384.).contains(&w) || !(1. ..=16384.).contains(&h) || w * h > 16_777_216. {
            return Err(Error::InvalidView);
        }
        let point = |unit: Option<usize>| -> Result<Value, Error> {
            let Some(i) = unit else {
                return Ok(Value::Null);
            };
            let u = &index.units[i];
            let loc = deck.locations[i].ok_or(Error::InvalidRange)?;
            let path = doc
                .snapshot
                .text
                .paths
                .get(&u.parent)
                .ok_or(Error::InvalidRange)?;
            Ok(
                json!({"unit":i,"cp":u.cp as u32,"path":path,"node_index":u.node,"offset":u.start,"rect":loc.rect}),
            )
        };
        let generation = doc.snapshot.layout_revision;
        let mut metadata = json!({"document":version.document,"revision":version.revision,"chapter":index.key,
            "page_generation":generation,"page":n,"pages":deck.ranges.len(),"side":side,"reverse":deck.reverse,"area":area,
            "viewport":[b.width,b.height],"dpr":dpr,"first":point(range.first)?,"last":point(range.last)?,
            "count":range.count,"total":index.units.len(),"unplaced":deck.unplaced,"ordered":deck.ordered,
            "semantics":crate::semantics::metadata(&deck.text.reading_entries(b.into(),true)),
            "landing":landing,"selected":point(selected)?});
        // 书签和片段可能落在同一页的不同位置。仅复用像素，选择、落点及语义仍从本次请求取得。
        if retained.is_some_and(|r| r.contains(version, generation, n)) {
            metadata["reused_page"] = json!(n);
            return Ok(Reply {
                metadata,
                png: Vec::new(),
            });
        }
        let (frame, fonts) = deck.book.page_frame(n).map_err(Error::Render)?;
        let png = doc
            .snapshot
            .rasters
            .rasterize(frame, fonts)
            .map_err(Error::Render)?
            .encode_png()
            .map_err(|e| Error::Render(e.to_string()))?;
        Ok(Reply { metadata, png })
    }
}
