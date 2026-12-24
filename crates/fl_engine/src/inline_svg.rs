//! 内联 SVG 与 HTML 布局的边界。把 DOM 子树按 Blink 的层叠结果重新序列化成一份自包含的
//! SVG 文档交给 usvg：样式脚本、外部图片、外部链接等都不随图形进入显示列表。
//!
//! 对照 Blink（LayoutSVGRoot / LayoutSVGShape / SVGShapePainter / SVGUseElement）：
//! - 几何：基本形状、path、嵌套 svg 的 viewBox / preserveAspectRatio 原样转交 usvg；
//! - 绘制属性：fill / stroke / marker 等走 HTML 引擎的级联（含呈现属性、样式表、`style`、继承，
//!   见 style/svg_style.rs），最外层写全部有效值，内层只写本元素的声明，继承交给 SVG 树；
//! - 引用：`use` / `marker` / `pattern` / 渐变的同文档 id 改写为节点编号；引用目标在
//!   别的 svg 里（常见的「隐藏 sprite + use」）时，把目标子树追加进本文档的 `<defs>`；
//! - `vector-effect: non-scaling-stroke`：Blink 先把路径变换到宿主坐标（去掉平移的 CTM）再描边，
//!   用逆变换画回（`LayoutSVGShape::UpdateNonScalingStrokeData`）。usvg 不支持，这里两遍序列化：
//!   第一遍取 CTM 与本地路径，第二遍把描边拆成一条预变换的路径。
use crate::dom::{DomTree, NodeId, NodeKind};
use crate::fragments::Rect;
use crate::images::{svg_tree, MAX_BYTES};
use crate::style::svg_style::{self, GEOMETRY};
use crate::style::{ComputedStyle, Display};
use resvg::usvg;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

#[path = "svg_hit.rs"]
pub(crate) mod input;

pub(crate) struct VectorImage {
    pub url: String,
    pub(crate) hit: input::Drawing,
}

pub(crate) fn content_box(rect: Rect, style: &ComputedStyle) -> Rect {
    content_box_with_padding(rect, style, style.padding)
}

pub(crate) fn content_box_with_padding(
    rect: Rect,
    style: &ComputedStyle,
    padding: [f64; 4],
) -> Rect {
    let [t, r, b, l] = style.border_width;
    let [pt, pr, pb, pl] = padding;
    Rect {
        x: rect.x + l + pl,
        y: rect.y + t + pt,
        width: (rect.width - l - r - pl - pr).max(0.),
        height: (rect.height - t - b - pt - pb).max(0.),
    }
}

/// 外部引用子树的数量上限，防止互相引用的 sprite 无限展开。
const MAX_EXTERNAL: usize = 256;

pub(crate) fn layout(
    dom: &DomTree,
    styles: &BTreeMap<NodeId, ComputedStyle>,
    selected_images: &BTreeMap<NodeId, crate::images::srcset::Selected>,
    rects: &mut BTreeMap<NodeId, Rect>,
) -> BTreeMap<NodeId, VectorImage> {
    // 只处理已参与 HTML 排版的最外层 svg，内层 svg 有自己的坐标转换。
    let roots: Vec<_> = rects
        .iter()
        .filter_map(|(&id, &rect)| svg_style::is_outermost_svg(dom, id).then_some((id, rect)))
        .collect();
    let ids = id_map(dom);
    let mut sources = BTreeMap::new();
    for (id, rect) in roots {
        let Some(style) = styles.get(&id) else {
            continue;
        };
        let viewport = content_box(rect, style);
        if viewport.width <= 0. || viewport.height <= 0. {
            empty_viewport_geometry(dom, styles, &ids, selected_images, id, viewport, rects);
            continue;
        }
        let mut first = Serializer::new(dom, styles, &ids, selected_images, id, BTreeMap::new());
        let Some(xml) = first.document(viewport) else {
            continue;
        };
        let Ok(tree) = svg_tree(&xml) else {
            continue;
        };
        let xml = if first.non_scaling.is_empty() {
            xml
        } else {
            let strokes = non_scaling_strokes(tree.root(), &first.non_scaling);
            let mut second = Serializer::new(dom, styles, &ids, selected_images, id, strokes);
            match second.document(viewport) {
                Some(xml) if svg_tree(&xml).is_ok() => xml,
                _ => xml,
            }
        };
        // 包围盒取第一遍：拆出的描边路径没有编号，不影响 getBoundingClientRect。
        collect(tree.root(), viewport, &first, false, rects);
        // data URL 的 # 与 % 会被解码器解释，须先编码；不允许原始 XML 破坏 URL 边界。
        let mut url = String::from("data:image/svg+xml,");
        for byte in xml.bytes() {
            if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
                url.push(char::from(byte));
            } else {
                write!(url, "%{byte:02X}").unwrap();
            }
        }
        sources.insert(
            id,
            VectorImage {
                url,
                hit: input::Drawing::new(tree.root(), &first, viewport),
            },
        );
    }
    sources
}

/// 视口为空的最外层 svg 不绘制，但子元素仍有几何。Blink `SVGFitToViewBox::ViewBoxToViewTransform`
/// 在视口为空时返回单位矩阵，用户坐标直接落在视口原点上；百分比长度按 viewBox 尺寸解析。
/// usvg 不接受空视口，这里以 viewBox 尺寸作视口（变换只剩 viewBox 原点的平移），
/// 再把该平移加回包围盒。没有 viewBox 时百分比基准为零，无法这样还原，保持不输出几何。
fn empty_viewport_geometry(
    dom: &DomTree,
    styles: &BTreeMap<NodeId, ComputedStyle>,
    ids: &BTreeMap<String, NodeId>,
    selected_images: &BTreeMap<NodeId, crate::images::srcset::Selected>,
    root: NodeId,
    viewport: Rect,
    rects: &mut BTreeMap<NodeId, Rect>,
) {
    let Some([vx, vy, vw, vh]) = dom.attr(root, "viewbox").and_then(crate::images::view_box) else {
        return;
    };
    let mut doc = Serializer::new(dom, styles, ids, selected_images, root, BTreeMap::new());
    let Some(xml) = doc.document(Rect {
        width: vw,
        height: vh,
        ..viewport
    }) else {
        return;
    };
    let Ok(tree) = svg_tree(&xml) else {
        return;
    };
    let origin = Rect {
        x: viewport.x + vx,
        y: viewport.y + vy,
        width: vw,
        height: vh,
    };
    collect(tree.root(), origin, &doc, false, rects);
}

/// SVG 内容里的 id → 节点。重复 id 取文档顺序第一个（与 getElementById 一致）。
fn id_map(dom: &DomTree) -> BTreeMap<String, NodeId> {
    let mut map = BTreeMap::new();
    let Some(root) = dom.document_element() else {
        return map;
    };
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        if let NodeKind::Element { attrs, .. } = &dom.node(n).kind {
            if let Some(v) = attrs.get("id").filter(|_| svg_style::in_svg(dom, n)) {
                map.entry(v.clone()).or_insert(n);
            }
        }
        // 逆序压栈保证先序遍历。
        stack.extend(dom.node(n).children.iter().rev());
    }
    map
}

fn node_id(name: &str) -> Option<NodeId> {
    name.strip_prefix('n')?.parse().ok()
}

fn group_has_visible_image(group: &usvg::Group) -> bool {
    group.children().iter().any(|child| match child {
        usvg::Node::Image(img) => img.is_visible(),
        usvg::Node::Group(g) => group_has_visible_image(g),
        _ => false,
    })
}

fn collect(
    group: &usvg::Group,
    viewport: Rect,
    doc: &Serializer<'_>,
    instance: bool,
    rects: &mut BTreeMap<NodeId, Rect>,
) {
    for node in group.children() {
        // 取不含描边的对象边界，保留 SVG 浮点精度；不能再次取整为 HTML 的 LayoutUnit。
        // `use` 实例化出来的副本带着被引用元素的编号（Blink 里它们在 use 的影子树中），
        // 不能让实例的位置冒充原元素的包围盒；defs / symbol 里的原元素本身不绘制。
        let id = node_id(node.id());
        match node {
            usvg::Node::Image(img) if !img.is_visible() => continue,
            usvg::Node::Group(g)
                if id.is_some_and(|nid| doc.dom.tag_name(nid) == Some("image"))
                    && !group_has_visible_image(g) =>
            {
                continue;
            }
            _ => {}
        }
        if let Some(id) = id.filter(|id| !instance && !doc.hidden.contains(id)) {
            // getBoundingClientRect 变换本地包围盒的四角。旋转后不能再取曲线
            // 的紧包围盒，否则倾斜边缘在目标坐标中的投影会丢失一段。
            let bbox = node
                .bounding_box()
                .transform(node.abs_transform())
                .unwrap_or_else(|| node.abs_bounding_box());
            rects.insert(
                id,
                Rect {
                    x: viewport.x + f64::from(bbox.x()),
                    y: viewport.y + f64::from(bbox.y()),
                    width: f64::from(bbox.width()),
                    height: f64::from(bbox.height()),
                },
            );
        }
        if let usvg::Node::Group(g) = node {
            let is_use = id.is_some_and(|id| doc.dom.tag_name(id) == Some("use"));
            collect(g, viewport, doc, instance || is_use, rects);
        }
    }
}

/// 第一遍树里每条 non-scaling-stroke 路径：(宿主坐标下的路径数据, 画回用的逆矩阵)。
fn non_scaling_strokes(
    group: &usvg::Group,
    wanted: &BTreeSet<NodeId>,
) -> BTreeMap<NodeId, (String, String)> {
    let mut out = BTreeMap::new();
    walk_strokes(group, wanted, &mut out);
    out
}

fn walk_strokes(
    group: &usvg::Group,
    wanted: &BTreeSet<NodeId>,
    out: &mut BTreeMap<NodeId, (String, String)>,
) {
    for node in group.children() {
        match node {
            usvg::Node::Group(g) => walk_strokes(g, wanted, out),
            usvg::Node::Path(path) => {
                let Some(id) = node_id(path.id()).filter(|id| wanted.contains(id)) else {
                    continue;
                };
                if out.contains_key(&id) {
                    continue;
                }
                // Blink 的 non-scaling-stroke 变换是到 SVG 根的 CTM 去掉平移：
                // 描边宽度与平移无关，平移留在画回的矩阵里。
                let mut host = path.abs_transform();
                host.tx = 0.;
                host.ty = 0.;
                let (Some(data), Some(inverse)) =
                    (path.data().clone().transform(host), host.invert())
                else {
                    continue;
                };
                let matrix = format!(
                    "matrix({} {} {} {} {} {})",
                    inverse.sx, inverse.ky, inverse.kx, inverse.sy, inverse.tx, inverse.ty
                );
                out.insert(id, (path_string(&data), matrix));
            }
            _ => {}
        }
    }
}

fn path_string(path: &usvg::tiny_skia_path::Path) -> String {
    use usvg::tiny_skia_path::PathSegment;
    let mut d = String::new();
    for seg in path.segments() {
        let written = match seg {
            PathSegment::MoveTo(p) => write!(d, "M{} {}", p.x, p.y),
            PathSegment::LineTo(p) => write!(d, "L{} {}", p.x, p.y),
            PathSegment::QuadTo(a, b) => write!(d, "Q{} {} {} {}", a.x, a.y, b.x, b.y),
            PathSegment::CubicTo(a, b, c) => {
                write!(d, "C{} {} {} {} {} {}", a.x, a.y, b.x, b.y, c.x, c.y)
            }
            PathSegment::Close => write!(d, "Z"),
        };
        written.unwrap();
    }
    d
}

/// HTML 解析器把属性名与标签名转成了小写；按 SVG 2 的大小写还原（HTML §13.2.6.1 的调整表）。
pub(crate) fn svg_tag(tag: &str) -> Option<&'static str> {
    Some(match tag {
        "svg" => "svg",
        // SVG 的 `a` 按容器绘制（Blink LayoutSVGTransformableContainer）。
        "g" | "a" => "g",
        "path" => "path",
        "rect" => "rect",
        "circle" => "circle",
        "ellipse" => "ellipse",
        "polygon" => "polygon",
        "polyline" => "polyline",
        "line" => "line",
        "defs" => "defs",
        "symbol" => "symbol",
        "use" => "use",
        "image" => "image",
        "marker" => "marker",
        "pattern" => "pattern",
        "lineargradient" => "linearGradient",
        "radialgradient" => "radialGradient",
        "stop" => "stop",
        // 滤镜、遮罩与裁剪路径（Filter Effects 1、CSS Masking 1）由 usvg / resvg 解析与绘制。
        // feImage 可以引用外部资源，不收录；<image> 仅放行经 srcset 沙箱解析的内嵌位图。
        "filter" => "filter",
        "mask" => "mask",
        "clippath" => "clipPath",
        "feblend" => "feBlend",
        "fecolormatrix" => "feColorMatrix",
        "fecomponenttransfer" => "feComponentTransfer",
        "fecomposite" => "feComposite",
        "feconvolvematrix" => "feConvolveMatrix",
        "fediffuselighting" => "feDiffuseLighting",
        "fedisplacementmap" => "feDisplacementMap",
        "fedistantlight" => "feDistantLight",
        "fedropshadow" => "feDropShadow",
        "feflood" => "feFlood",
        "fefunca" => "feFuncA",
        "fefuncb" => "feFuncB",
        "fefuncg" => "feFuncG",
        "fefuncr" => "feFuncR",
        "fegaussianblur" => "feGaussianBlur",
        "femerge" => "feMerge",
        "femergenode" => "feMergeNode",
        "femorphology" => "feMorphology",
        "feoffset" => "feOffset",
        "fepointlight" => "fePointLight",
        "fespecularlighting" => "feSpecularLighting",
        "fespotlight" => "feSpotLight",
        "fetile" => "feTile",
        "feturbulence" => "feTurbulence",
        _ => return None,
    })
}

/// 滤镜图元及其子元素（光源、传递函数、合并节点）。
pub(crate) fn is_filter_primitive(tag: &str) -> bool {
    tag.starts_with("fe") && svg_tag(tag).is_some()
}

/// 这些元素只在被引用时绘制，`display` 不作用于它们（SVG 2 §11.6.2、§14.2、§13.3）。
fn referenced_only(tag: &str) -> bool {
    matches!(
        tag,
        "defs"
            | "symbol"
            | "marker"
            | "pattern"
            | "lineargradient"
            | "radialgradient"
            | "stop"
            | "filter"
            | "mask"
            | "clippath"
    ) || is_filter_primitive(tag)
}

fn is_shape(tag: &str) -> bool {
    matches!(
        tag,
        "path" | "rect" | "circle" | "ellipse" | "polygon" | "polyline" | "line"
    )
}

/// 转交给 usvg 的几何 / 结构属性（不含呈现属性：它们已进入级联，从计算值写出）。
pub(crate) fn attribute(name: &str, root: bool) -> Option<&'static str> {
    Some(match name {
        "viewbox" => "viewBox",
        "preserveaspectratio" => "preserveAspectRatio",
        // 最外层的位置与尺寸由 HTML 布局决定。
        _ if root => return None,
        "x" => "x",
        "y" => "y",
        "width" => "width",
        "height" => "height",
        "transform" => "transform",
        "d" => "d",
        "points" => "points",
        "cx" => "cx",
        "cy" => "cy",
        "r" => "r",
        "rx" => "rx",
        "ry" => "ry",
        "x1" => "x1",
        "y1" => "y1",
        "x2" => "x2",
        "y2" => "y2",
        "fx" => "fx",
        "fy" => "fy",
        "fr" => "fr",
        "pathlength" => "pathLength",
        "refx" => "refX",
        "refy" => "refY",
        "markerwidth" => "markerWidth",
        "markerheight" => "markerHeight",
        "markerunits" => "markerUnits",
        "orient" => "orient",
        "patternunits" => "patternUnits",
        "patterncontentunits" => "patternContentUnits",
        "patterntransform" => "patternTransform",
        "gradientunits" => "gradientUnits",
        "gradienttransform" => "gradientTransform",
        "spreadmethod" => "spreadMethod",
        "offset" => "offset",
        "href" => "href",
        // 资源元素的坐标系（Filter Effects 1 §5、CSS Masking 1 §6 / §7）。
        "filterunits" => "filterUnits",
        "primitiveunits" => "primitiveUnits",
        "maskunits" => "maskUnits",
        "maskcontentunits" => "maskContentUnits",
        "clippathunits" => "clipPathUnits",
        // 滤镜图元属性（Filter Effects 1 §9–§15）。
        "in" => "in",
        "in2" => "in2",
        "result" => "result",
        "z" => "z",
        "stddeviation" => "stdDeviation",
        "dx" => "dx",
        "dy" => "dy",
        "values" => "values",
        "type" => "type",
        "mode" => "mode",
        "operator" => "operator",
        "k1" => "k1",
        "k2" => "k2",
        "k3" => "k3",
        "k4" => "k4",
        "basefrequency" => "baseFrequency",
        "numoctaves" => "numOctaves",
        "seed" => "seed",
        "stitchtiles" => "stitchTiles",
        "radius" => "radius",
        "tablevalues" => "tableValues",
        "slope" => "slope",
        "intercept" => "intercept",
        "amplitude" => "amplitude",
        "exponent" => "exponent",
        "kernelmatrix" => "kernelMatrix",
        "order" => "order",
        "divisor" => "divisor",
        "bias" => "bias",
        "targetx" => "targetX",
        "targety" => "targetY",
        "edgemode" => "edgeMode",
        "preservealpha" => "preserveAlpha",
        "kernelunitlength" => "kernelUnitLength",
        "surfacescale" => "surfaceScale",
        "diffuseconstant" => "diffuseConstant",
        "specularconstant" => "specularConstant",
        "specularexponent" => "specularExponent",
        "azimuth" => "azimuth",
        "elevation" => "elevation",
        "pointsatx" => "pointsAtX",
        "pointsaty" => "pointsAtY",
        "pointsatz" => "pointsAtZ",
        "limitingconeangle" => "limitingConeAngle",
        "scale" => "scale",
        "xchannelselector" => "xChannelSelector",
        "ychannelselector" => "yChannelSelector",
        _ => return None,
    })
}

/// CSS 几何属性对哪些元素生效（SVG 2 §9 / §10：cx、cy、r、rx、ry、x、y、d）。
fn geometry_applies(prop: &str, tag: &str) -> bool {
    match prop {
        "cx" | "cy" => matches!(tag, "circle" | "ellipse"),
        "r" => tag == "circle",
        "rx" | "ry" => matches!(tag, "rect" | "ellipse"),
        "x" | "y" => matches!(tag, "rect" | "svg" | "image"),
        "d" => tag == "path",
        _ => false,
    }
}

struct Serializer<'a> {
    dom: &'a DomTree,
    styles: &'a BTreeMap<NodeId, ComputedStyle>,
    ids: &'a BTreeMap<String, NodeId>,
    selected_images: &'a BTreeMap<NodeId, crate::images::srcset::Selected>,
    root: NodeId,
    /// 第二遍才有：要拆出描边的元素。
    strokes: BTreeMap<NodeId, (String, String)>,
    /// 第一遍收集：带 non-scaling-stroke 的形状。
    non_scaling: BTreeSet<NodeId>,
    /// 根之外被引用、需要追加进 `<defs>` 的子树。
    external: BTreeSet<NodeId>,
    /// 不直接绘制的元素（defs / symbol / marker / pattern 内部与外部引用子树）。
    hidden: BTreeSet<NodeId>,
}

impl<'a> Serializer<'a> {
    fn new(
        dom: &'a DomTree,
        styles: &'a BTreeMap<NodeId, ComputedStyle>,
        ids: &'a BTreeMap<String, NodeId>,
        selected_images: &'a BTreeMap<NodeId, crate::images::srcset::Selected>,
        root: NodeId,
        strokes: BTreeMap<NodeId, (String, String)>,
    ) -> Self {
        Self {
            dom,
            styles,
            ids,
            selected_images,
            root,
            strokes,
            non_scaling: BTreeSet::new(),
            external: BTreeSet::new(),
            hidden: BTreeSet::new(),
        }
    }

    fn document(&mut self, viewport: Rect) -> Option<String> {
        let mut xml = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="{}" height="{}""#,
            viewport.width, viewport.height
        );
        self.element(self.root, 0, false, &mut xml)?;
        // 外部引用目标：放进 defs，本身不绘制；目标里再引用别处的继续展开。
        let mut done = BTreeSet::new();
        let mut defs = String::new();
        while let Some(n) = self.external.iter().copied().find(|n| !done.contains(n)) {
            if done.len() >= MAX_EXTERNAL {
                break;
            }
            done.insert(n);
            self.element(n, 1, true, &mut defs)?;
        }
        if !defs.is_empty() {
            // 根元素已闭合，把 defs 插到闭合标签之前。
            let close = xml.rfind("</svg>")?;
            xml.insert_str(close, &format!("<defs>{defs}</defs>"));
        }
        (xml.len() <= MAX_BYTES).then_some(xml)
    }

    /// 同文档引用改写为节点编号；目标不在本根之下时登记为外部子树。找不到的引用指向
    /// 不存在的 id，usvg 按无效引用处理（与 Blink 一样回落或不绘制）。
    fn reference(&mut self, fragment: &str) -> String {
        let Some(&target) = self.ids.get(fragment) else {
            return "fl-missing".into();
        };
        if !self.descends_from_root(target) {
            self.external.insert(target);
        }
        format!("n{target}")
    }

    fn descends_from_root(&self, mut n: NodeId) -> bool {
        for _ in 0..1024 {
            if n == self.root {
                return true;
            }
            match self.dom.node(n).parent {
                Some(p) => n = p,
                None => return false,
            }
        }
        false
    }

    /// `url(#a) red` 一类计算值里的引用改写。
    fn rewrite_url(&mut self, value: &str) -> String {
        let Some(rest) = value.strip_prefix("url(#") else {
            return value.to_owned();
        };
        let Some(close) = rest.find(')') else {
            return value.to_owned();
        };
        let target = self.reference(&rest[..close]);
        format!("url(#{target}){}", &rest[close + 1..])
    }

    fn element(&mut self, id: NodeId, depth: usize, hidden: bool, xml: &mut String) -> Option<()> {
        if depth >= 128 || xml.len() > MAX_BYTES {
            return None;
        }
        let (dom, styles) = (self.dom, self.styles);
        let NodeKind::Element { tag, attrs } = &dom.node(id).kind else {
            return Some(());
        };
        // 未纳入白名单的元素连同子树跳过，不影响其余图形。
        let (Some(name), Some(style)) = (svg_tag(tag), styles.get(&id)) else {
            return Some(());
        };
        if depth > 0 && style.display == Display::None && !referenced_only(tag) {
            return Some(());
        }
        // 未通过沙箱选图校验的 `<image>`（外部路径、超预算、嵌套 SVG 等）直接跳过。
        if tag == "image" && !self.selected_images.contains_key(&id) {
            return Some(());
        }
        let hidden = hidden || (depth > 0 && referenced_only(tag));
        if hidden {
            self.hidden.insert(id);
        }
        // 第一遍：登记需要拆描边的形状。
        let non_scaling = is_shape(tag)
            && style.svg.get("vector-effect") == Some("non-scaling-stroke")
            && style.svg.get("stroke").is_some_and(|s| s != "none");
        if non_scaling {
            self.non_scaling.insert(id);
        }
        let split = self.strokes.get(&id).cloned().filter(|_| non_scaling);

        // 绘制属性：最外层写全部有效值，内层只写本元素的声明。
        let mut props: BTreeMap<&str, String> = BTreeMap::new();
        let values: Vec<(&str, String)> = if depth == 0 {
            // 最外层 svg 的 filter / mask / clip-path 作用于 HTML 盒，由效果图层与裁剪图层处理，
            // 不能在 SVG 内部再应用一次。
            style
                .svg
                .effective()
                .filter(|(k, _)| !crate::style::svg_style::SHARED.contains(k))
                .map(|(k, v)| (k, v.to_owned()))
                .collect()
        } else {
            style
                .svg
                .declared()
                .map(|(k, v)| (k, v.to_owned()))
                .collect()
        };
        // 根传入 HTML 祖先的策略。内部不展开继承，让 use 影子树从实例处继承。
        if style.pointer_events.declared
            || (depth == 0 && style.pointer_events.mode != usvg::PointerMode::Auto)
        {
            props.insert(
                "pointer-events",
                style.pointer_events.mode.keyword().to_owned(),
            );
        }
        let mut geometry: BTreeMap<&str, String> = BTreeMap::new();
        for (k, v) in values {
            if GEOMETRY.contains(&k) {
                // 最外层 svg 的位置由 HTML 布局决定，几何属性不作用。
                if depth > 0 && geometry_applies(k, tag) {
                    geometry.insert(k, v);
                }
                continue;
            }
            let v = self.rewrite_url(&v);
            props.insert(k, v);
        }
        // currentColor 按各元素自己的 color 解析；em 类几何属性按元素字号解析。
        let [r, g, b, a] = style.color;
        props.insert(
            "color",
            format!("rgba({r},{g},{b},{})", f32::from(a) / 255.),
        );
        props.insert("font-size", format!("{}px", style.font_size as f32));
        let mut opacity = None;
        if depth > 0 && style.opacity < 1. {
            opacity = Some(format!("{}", style.opacity.max(0.) as f32));
        }

        if split.is_some() {
            // 包一层组，承载元素自身的变换与不透明度，使拆出的描边处在同一 CTM 下。
            xml.push_str("<g");
            if let Some(t) = attrs.get("transform") {
                attr(xml, "transform", t);
            }
            if let Some(o) = opacity.take() {
                attr(xml, "opacity", &o);
            }
            xml.push('>');
        }
        // paint-order 可继承，取计算值；拆出的描边按它排在填充之前或之后。
        let stroke_first = split.is_some()
            && style
                .svg
                .get("paint-order")
                .is_some_and(|o| o.starts_with("stroke"));
        if stroke_first {
            self.split_stroke(id, &props, xml);
        }

        // 最外层的开始标签（命名空间与视口尺寸）已由 document 写出。
        if depth > 0 {
            write!(xml, "<{name} id=\"n{id}\"").unwrap();
        }
        for (key, value) in attrs {
            let Some(attr_name) = attribute(key, depth == 0) else {
                continue;
            };
            if split.is_some() && attr_name == "transform" {
                continue;
            }
            let prop_name = key.as_str();
            if geometry.contains_key(prop_name) {
                continue;
            }
            if attr_name == "href" {
                if tag == "image" {
                    continue;
                }
                let target = value
                    .trim()
                    .strip_prefix('#')
                    .map(|f| self.reference(f))
                    .unwrap_or_else(|| "fl-missing".into());
                attr(xml, "href", &format!("#{target}"));
            } else {
                attr(xml, attr_name, value);
            }
        }
        if tag == "image" {
            if let Some(sel) = self.selected_images.get(&id) {
                attr(xml, "href", &sel.url);
            }
        }
        for (k, v) in &geometry {
            // CSS `d: none` 等价于空路径。
            let v = if *k == "d" && v == "none" {
                ""
            } else {
                v.as_str()
            };
            attr(xml, k, v);
        }
        if let Some(o) = &opacity {
            attr(xml, "opacity", o);
        }
        let mut own = props.clone();
        if split.is_some() {
            own.insert("stroke", "none".into());
        }
        attr(xml, "style", &style_string(&own));
        xml.push('>');
        for &child in &dom.node(id).children {
            self.element(child, depth + 1, hidden, xml)?;
        }
        write!(xml, "</{name}>").unwrap();
        if split.is_some() {
            if !stroke_first {
                self.split_stroke(id, &props, xml);
            }
            xml.push_str("</g>");
        }
        (xml.len() <= MAX_BYTES - 16).then_some(())
    }

    /// 拆出的描边：宿主坐标下的路径数据，逆矩阵画回；只带描边，不带填充与标记。
    fn split_stroke(&self, id: NodeId, props: &BTreeMap<&str, String>, xml: &mut String) {
        let Some((d, matrix)) = self.strokes.get(&id) else {
            return;
        };
        let mut own: BTreeMap<&str, String> = props
            .iter()
            .filter(|(k, _)| {
                k.starts_with("stroke")
                    || matches!(
                        **k,
                        "visibility" | "color" | "font-size" | "shape-rendering"
                    )
            })
            .map(|(k, v)| (*k, v.clone()))
            .collect();
        own.insert("fill", "none".into());
        for m in ["marker-start", "marker-mid", "marker-end"] {
            own.insert(m, "none".into());
        }
        xml.push_str("<path");
        attr(xml, "d", d);
        attr(xml, "transform", matrix);
        attr(xml, "style", &style_string(&own));
        xml.push_str("/>");
    }
}

fn style_string(props: &BTreeMap<&str, String>) -> String {
    let mut s = String::new();
    for (k, v) in props {
        write!(s, "{k}:{v};").unwrap();
    }
    s
}

fn attr(xml: &mut String, name: &str, value: &str) {
    write!(xml, " {name}=\"").unwrap();
    for ch in value.chars() {
        match ch {
            '&' => xml.push_str("&amp;"),
            '<' => xml.push_str("&lt;"),
            '"' => xml.push_str("&quot;"),
            _ => xml.push(ch),
        }
    }
    xml.push('"');
}

/// 最外层 svg 的 `width` / `height` 属性作为固有尺寸（Blink `SVGSVGElement::IntrinsicWidth`）：
/// 百分比、auto 与无法解析的值没有固有尺寸；无单位数字是用户单位（px）；
/// 绝对单位按 CSS Values 4 §6.2 换算；em 相对元素字号。
pub(crate) fn intrinsic_length(raw: &str, font_size: f64) -> Option<f64> {
    let t = raw.trim();
    let lower = t.to_ascii_lowercase();
    let split = lower
        .find(|c: char| c.is_ascii_alphabetic() || c == '%')
        .filter(|&i| {
            // 指数记号 1e3 不是单位。
            !(lower[i..].starts_with('e')
                && lower[i + 1..]
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_digit() || c == '+' || c == '-'))
        })
        .unwrap_or(lower.len());
    let (num, unit) = lower.split_at(split);
    let n = num.parse::<f64>().ok().filter(|v| v.is_finite())?;
    let scale = match unit {
        "" | "px" => 1.,
        "in" => 96.,
        "cm" => 96. / 2.54,
        "mm" => 96. / 25.4,
        "q" => 96. / 101.6,
        "pt" => 96. / 72.,
        "pc" => 16.,
        "em" => font_size,
        _ => return None,
    };
    Some(n * scale).filter(|v| *v >= 0.)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        images::Image,
        pipeline::{render_frame, Axes},
        style::MatrixInjection,
        RenderOptions,
    };
    use std::path::Path;

    #[test]
    fn transformed_path_and_content_viewport_share_pixels() {
        let opts = RenderOptions {
            case_id: "unit/svg.html".into(),
            viewport_width: 360.,
            viewport_height: 640.,
            device_pixel_ratio: 1.,
            font_size_px: 16.,
            line_height: "normal".into(),
            matrix_injection: MatrixInjection::Layer,
            hyphen_data_dir: None,
            resource_root: Some(std::path::PathBuf::from(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../.."
            ))),
        };
        let html = r##"<!doctype html><style>
        body {margin:0}body::after{content:"";display:block}
        svg {display:block; width:100px; height:60px; border:2px solid red; padding:3px; color:#008000}
        </style><body><svg viewBox="0 0 30 30" fill="currentColor">
          <g transform="translate(2 3)"><path d="M1 2h8v5H1z" onclick="forbidden()"/></g>
          <image href="file:///blocked.png"/>
        </svg></body>"##;
        let (out, _, frame) = render_frame(
            DomTree::parse(html),
            Path::new("."),
            &opts,
            &Axes::default(),
        )
        .unwrap();
        let svg = &out.layout_dump.root.children[1].children[0];
        let path = &svg.children[0].children[0];
        assert_eq!(path.tag, "path");
        // 内容宽 100、高 60，meet 等比放大两倍，左右各留 20。
        assert_eq!(path.rect.x, svg.rect.x + 5. + 20. + 6.);
        assert_eq!(path.rect.y, svg.rect.y + 5. + 10.);
        assert_eq!((path.rect.width, path.rect.height), (16., 10.));
        assert_eq!(frame.images.len(), 1);
        assert!(!frame.images[0].contains("blocked"));
        assert!(!frame.images[0].contains("forbidden"));
        let pixels = Image::from_data_url(&frame.images[0])
            .unwrap()
            .rasterize(100, 60)
            .unwrap();
        assert_eq!(pixels.pixel(28, 12).unwrap().green(), 128);
        assert_eq!(pixels.pixel(10, 12).unwrap().alpha(), 0);
    }

    fn serialized(body: &str) -> (Vec<String>, fl_tree::LayoutDump) {
        let opts = RenderOptions {
            case_id: "unit/svg-serialize.html".into(),
            viewport_width: 360.,
            viewport_height: 640.,
            device_pixel_ratio: 1.,
            font_size_px: 16.,
            line_height: "normal".into(),
            matrix_injection: MatrixInjection::Layer,
            hyphen_data_dir: None,
            resource_root: Some(std::path::PathBuf::from(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../.."
            ))),
        };
        let html = format!(
            "<!doctype html><style>body{{margin:0}}svg{{display:block}}</style><body>{body}</body>"
        );
        let (out, _, frame) = render_frame(
            DomTree::parse(&html),
            Path::new("."),
            &opts,
            &Axes::default(),
        )
        .unwrap();
        let xml = frame
            .images
            .iter()
            .map(|src| crate::data_url::parse_data_url(src).unwrap().decode_text())
            .collect();
        (xml, out.layout_dump)
    }

    #[test]
    fn nested_viewport_applies_opacity_and_the_element_transform_exactly_once() {
        use base64::{engine::general_purpose::STANDARD, Engine};
        let (xml, layout) = serialized(
            r#"<svg width="200" height="140"><svg x="10" y="10" transform="translate(30 25)" width="80" height="60" viewBox="0 0 80 60" pointer-events="bounding-box" opacity=".5"><rect x="10" y="10" width="35" height="20" fill="blue"/></svg></svg>"#,
        );
        let nested = &layout.root.children[1].children[0].children[0];
        for r in [&nested.rect, &nested.children[0].rect] {
            assert_eq!((r.x, r.y, r.width, r.height), (50., 45., 35., 20.));
        }
        let data = format!("data:image/svg+xml;base64,{}", STANDARD.encode(&xml[0]));
        let raster = Image::from_data_url(&data)
            .unwrap()
            .rasterize(200, 140)
            .unwrap();
        assert_eq!(raster.pixel(52, 47).unwrap().alpha(), 128);
        assert_eq!(raster.pixel(82, 72).unwrap().alpha(), 0);
    }

    #[test]
    fn cascade_references_and_non_scaling_stroke_reach_usvg() {
        let (xml, _) = serialized(
            r##"<style>.a path{stroke-width:2em;font-size:2px} rect{fill:#00f}</style>
            <svg width="0" height="0" style="position:absolute"><symbol id="s" viewBox="0 0 2 2"><rect width="2" height="2"/></symbol></svg>
            <div style="fill:#f00"><svg class="a" width="40" height="20">
              <rect width="5" height="5" fill="#0f0"/>
              <path d="M0 0H4" stroke="black" stroke-linejoin="miter-clip"/>
              <use href="#s" width="8" height="8"/>
              <g transform="scale(4 1)"><line x2="5" stroke="#000" vector-effect="non-scaling-stroke"/></g>
            </svg></div>"##,
        );
        assert_eq!(xml.len(), 1);
        let xml = &xml[0];
        // 从 HTML 祖先继承的 fill 写在根上；样式表覆盖呈现属性。
        assert!(xml.contains("fill:rgba(255,0,0,1)"));
        assert!(xml.contains("fill:rgba(0,0,255,1)"));
        assert!(!xml.contains("rgba(0,255,0,1)"));
        // em 按元素字号换算；Blink 不认的 miter-clip 整条丢弃。
        assert!(xml.contains("stroke-width:4;"));
        assert!(!xml.contains("miter-clip"));
        // 跨 svg 的 symbol 被搬进 defs，use 指向节点编号。
        assert!(xml.contains("<defs><symbol id=\"n"));
        assert!(xml.contains("href=\"#n"));
        // non-scaling-stroke：原形状不描边，拆出的描边路径在宿主坐标里（x 放大 4 倍）。
        assert!(xml.contains("M0 0L20 0"));
        assert!(xml.contains("matrix(0.25 0 0 1 "));
    }

    #[test]
    fn outermost_svg_lengths_are_presentation_attributes() {
        let (_, dump) = serialized(
            r#"<div style="font-size:10px"><svg width="3em" height="0.5in"></svg><svg viewBox="0 0 4 1" style="width:auto"></svg><svg></svg></div>"#,
        );
        let div = &dump.root.children[1].children[0];
        assert_eq!(
            (div.children[0].rect.width, div.children[0].rect.height),
            (30., 48.)
        );
        // 只有 viewBox：宽度取包含块，高度按比例。
        assert_eq!(
            (div.children[1].rect.width, div.children[1].rect.height),
            (360., 90.)
        );
        assert_eq!(
            (div.children[2].rect.width, div.children[2].rect.height),
            (300., 150.)
        );
    }

    #[test]
    fn inline_svg_image_parses_usvg_node_records_bbox_and_rasterizes() {
        use base64::{engine::general_purpose::STANDARD, Engine};

        fn contains_usvg_image(group: &usvg::Group) -> bool {
            group.children().iter().any(|n| match n {
                usvg::Node::Image(_) => true,
                usvg::Node::Group(g) => contains_usvg_image(g),
                _ => false,
            })
        }

        let mut tile = tiny_skia::Pixmap::new(4, 4).unwrap();
        tile.fill(tiny_skia::Color::from_rgba8(15, 160, 220, 255));
        let png_url = format!(
            "data:image/png;base64,{}",
            STANDARD.encode(tile.encode_png().unwrap())
        );

        let opts = RenderOptions {
            case_id: "unit/svg-image.html".into(),
            viewport_width: 360.,
            viewport_height: 640.,
            device_pixel_ratio: 1.,
            font_size_px: 16.,
            line_height: "normal".into(),
            matrix_injection: MatrixInjection::Layer,
            hyphen_data_dir: None,
            resource_root: Some(std::path::PathBuf::from(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../.."
            ))),
        };
        let html = format!(
            r#"<?xml version="1.0" encoding="utf-8"?>
            <html xmlns="http://www.w3.org/1999/xhtml">
            <head><style>body{{margin:0}}svg{{display:block;width:80px;height:80px}}</style></head>
            <body>
              <svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" viewBox="0 0 10 10">
                <image width="10" height="10" xlink:href="{png_url}"/>
                <image width="10" height="10" xlink:href="data:image/svg+xml;base64,PHN2Zy8+"/>
              </svg>
            </body></html>"#
        );
        let (out, _, frame) = render_frame(
            DomTree::parse(&html),
            Path::new("."),
            &opts,
            &Axes::default(),
        )
        .unwrap();
        assert_eq!(frame.images.len(), 1);
        let xml = crate::data_url::parse_data_url(&frame.images[0])
            .unwrap()
            .decode_text();
        assert!(!xml.contains("PHN2Zy8+"));
        let tree = svg_tree(&xml).unwrap();
        assert!(contains_usvg_image(tree.root()));

        let svg = &out.layout_dump.root.children[1].children[0];
        let image = &svg.children[0];
        assert_eq!(image.tag, "image");
        assert_eq!(
            (
                image.rect.x,
                image.rect.y,
                image.rect.width,
                image.rect.height
            ),
            (0., 0., 80., 80.)
        );
        // 嵌套 SVG `<image>` 被拦截，不生成包围盒。
        let blocked_svg_img = &svg.children[1];
        assert_eq!(
            (blocked_svg_img.rect.width, blocked_svg_img.rect.height),
            (0., 0.)
        );

        let raster = Image::from_data_url(&frame.images[0])
            .unwrap()
            .rasterize(80, 80)
            .unwrap();
        let center = raster.pixel(40, 40).unwrap();
        assert_eq!(
            (center.red(), center.green(), center.blue(), center.alpha()),
            (15, 160, 220, 255)
        );
    }
}
