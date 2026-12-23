//! 静态章节原生分页。页号只在当前排版内有效，重排后按学习单位重新找页。
use super::{
    cfi::{self, Fragments, Origin},
    Anchor, Index,
};
use crate::{
    endpoint::{Endpoint, Reply},
    text::{Hit, Model, Position, Text},
    Document, Error, Version,
};
use fl_engine::{
    dom::DomTree,
    paged::{PageOptions, PageSide},
    pipeline::{render_host_pages_with_frames, HostPagePaint},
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
    fragments: Fragments<usize>,
    unplaced: usize,
    ordered: bool,
    reverse: bool,
}

pub(super) fn page_at(pages: &[fl_engine::paged::Page], reverse: bool, x: f64) -> usize {
    pages.partition_point(|p| {
        let b = p.page_box;
        if reverse {
            x < b.x
        } else {
            x >= b.x + b.width
        }
    })
}

struct Landing {
    page: usize,
    fragment: Option<cfi::Hit<usize>>,
}
impl Landing {
    fn page(page: usize) -> Self {
        Self {
            page,
            fragment: None,
        }
    }
}

fn page_owner(pages: &[fl_engine::paged::Page], reverse: bool, rect: &Rect) -> Option<usize> {
    if rect.width <= 0. || rect.height <= 0. {
        return None;
    }
    let n = page_at(pages, reverse, rect.x + rect.width / 2.);
    let page = pages.get(n)?;
    crate::text::page_owns(page.page_box.into(), rect).then_some(n)
}

impl Deck {
    fn build(doc: &Document, index: &Index) -> Result<Self, Error> {
        let s = &doc.snapshot;
        let (opts, axes) = s.view.layout_options(s.version.document);
        let book = render_host_pages_with_frames(
            s.view.prepare_document(&doc.parsed),
            &doc.root.dir,
            &opts,
            &axes,
            doc.root.source.clone(),
            s.view.pointers,
            &PageOptions::default(),
            doc.root.frames.as_deref(),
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
        let fragments = Fragments::build(&doc.parsed.dom, &model, &book.layout, |r| {
            page_owner(pages, reverse, r)
        });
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

    // 目标可能位于本页中段。合页、缩放和历史返回不能把学习位置改成页首。
    fn fragment_unit(&self, index: &Index, dom: &DomTree, hit: &cfi::Hit<usize>) -> Option<usize> {
        let n = hit.mark.location;
        let on_page = |i: usize| {
            self.locations
                .get(i)
                .is_some_and(|l| l.is_some_and(|v| v.page == n))
        };
        match hit.mark.origin {
            Origin::Body(i) => index
                .unit_at(&self.text, &self.text.body.spans.get(i)?.source)
                .filter(|&i| on_page(i)),
            Origin::Ruby(_) => None,
            Origin::Box(id) => {
                let range = self.ranges.get(n)?;
                (range.first?..=range.last?).find(|&i| {
                    if !on_page(i) {
                        return false;
                    }
                    let mut owner = Some(index.units[i].parent);
                    while let Some(key) = owner {
                        if key == id {
                            return true;
                        }
                        owner = dom.node(key).parent;
                    }
                    false
                })
            }
        }
    }

    fn resolve(
        &self,
        index: &Index,
        dom: &DomTree,
        target: Target,
    ) -> Result<(Landing, Option<usize>, &'static str), Error> {
        let locate = |unit: usize, kind: &'static str| {
            self.locations
                .get(unit)
                .and_then(|v| *v)
                .map(|v| (Landing::page(v.page), Some(unit), kind))
                .ok_or(Error::InvalidRange)
        };
        match target {
            Target::Page { index: i } => Ok((Landing::page(i), None, "page")),
            Target::Fragment { chapter, fragment } => {
                if chapter != index.key || fragment.is_empty() {
                    return Err(Error::InvalidRange);
                }
                let hit = self.fragments.locate(dom, &self.text, &fragment, |r| {
                    page_owner(self.book.pages(), self.reverse, r)
                })?;
                let page = hit.mark.location;
                Ok((
                    Landing {
                        page,
                        fragment: Some(hit),
                    },
                    None,
                    "fragment",
                ))
            }
            Target::Anchor { anchor: a } => locate(index.check(&a)?, "exact"),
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
                        return Ok((Landing::page(0), None, "invalid_start"));
                    }
                    return locate(unit, "exact");
                }
                if char_offset == 0 || norm <= 0 {
                    return Ok((Landing::page(0), None, "start"));
                }
                if norm >= 9900 {
                    return Ok((Landing::page(self.ranges.len() - 1), None, "end"));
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
        let (destination, selected, landing) = deck.resolve(index, &doc.parsed.dom, target)?;
        let n = destination.page;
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
        if let Some(hit) = destination.fragment {
            metadata["fragment_point"] = point(deck.fragment_unit(index, &doc.parsed.dom, &hit))?;
            hit.write_media(&mut metadata);
        }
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
