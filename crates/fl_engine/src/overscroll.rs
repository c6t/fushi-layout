//! CSS Overscroll Behavior 1 §4。逻辑轴按最终书写模式参与物理轴的同一条级联。
use super::{cascade_fixup, custom_props, ComputedStyle, DeclKey};
use fl_script::scroll_view::boundary::{self, Behavior};

pub(super) struct Declaration {
    name: &'static str,
    origin: (u8, u32),
    values: [&'static str; 2],
}

fn declaration(
    name: &str,
    raw: &str,
    origin: (u8, u32),
    style: &ComputedStyle,
    registry: &custom_props::PropertyRegistry,
    pending: bool,
) -> Option<Declaration> {
    use boundary::{BLOCK, INLINE, SHORTHAND, X, Y};
    let name = [SHORTHAND, X, Y, INLINE, BLOCK]
        .into_iter()
        .find(|&k| name == k)?;
    let syntax = if pending { SHORTHAND } else { name };
    let values = if super::first_var(raw).is_some() {
        custom_props::substitute_property(raw, &style.custom_props, registry)
            .and_then(|text| boundary::parse(syntax, &text.to_ascii_lowercase()))
            .unwrap_or(["unset"; 2])
    } else {
        boundary::parse(syntax, &raw.to_ascii_lowercase())?
    };
    Some(Declaration {
        name,
        origin,
        values,
    })
}

pub(super) fn collect(
    stream: &[(DeclKey, &str, &str)],
    style: &ComputedStyle,
    registry: &custom_props::PropertyRegistry,
    saved: Option<&str>,
) -> Vec<Declaration> {
    use super::{BAND_INLINE, BAND_INLINE_IMPORTANT, UNLAYERED};
    type Saved = Vec<(String, String, bool, bool)>;
    let entries = saved
        .and_then(|text| serde_json::from_str::<Saved>(text).ok())
        .filter(|v| !v.is_empty() && v.len() <= 4);
    let mut list = Vec::new();
    for &((band, layer, ..), name, raw) in stream {
        if !name.starts_with(boundary::SHORTHAND) {
            continue;
        }
        if entries.is_some() && matches!(band, BAND_INLINE | BAND_INLINE_IMPORTANT) {
            continue;
        }
        list.extend(declaration(
            name,
            raw,
            (band, layer),
            style,
            registry,
            false,
        ));
    }
    if let Some(entries) = entries {
        for (name, raw, important, pending) in entries {
            let band = if important {
                BAND_INLINE_IMPORTANT
            } else {
                BAND_INLINE
            };
            list.extend(declaration(
                &name,
                &raw,
                (band, UNLAYERED),
                style,
                registry,
                pending,
            ));
        }
        list.sort_by_key(|declaration| declaration.origin);
    }
    list
}
impl ComputedStyle {
    pub(super) fn cascade_boundary(&mut self, decls: &[Declaration], parent: &Self) {
        if decls.is_empty() {
            return;
        }
        let vertical = self.writing_mode.is_vertical();
        for axis in 0..2 {
            let entries = decls
                .iter()
                .filter_map(|entry| {
                    let active = boundary::axes(entry.name, vertical)?;
                    active[axis].then_some((entry.origin.0, entry.origin.1, entry.values[axis]))
                })
                .collect::<Vec<_>>();
            self.overflow_ext.boundary[axis] = match cascade_fixup::cascaded_value(&entries) {
                Some("inherit") => parent.overflow_ext.boundary[axis],
                Some(value) => Behavior::parse(value).unwrap_or_default(),
                None => Behavior::Auto,
            };
        }
    }

    /// 当前滚动口的物理 X、Y 轴策略。仅用于宿主的用户输入。
    pub fn overscroll_behavior(&self) -> [Behavior; 2] {
        self.overflow_ext.boundary
    }

    pub(crate) fn write_boundary(&self, mut put: impl FnMut(&str, String)) {
        let vertical = usize::from(self.writing_mode.is_vertical());
        let pair = self.overscroll_behavior();
        for (key, i) in [
            (boundary::X, 0),
            (boundary::Y, 1),
            (boundary::INLINE, vertical),
            (boundary::BLOCK, 1 - vertical),
        ] {
            put(key, pair[i].css().to_owned());
        }
    }
}
