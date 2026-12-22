//! 只在字形层比较。按字体分组复用解析结果，忽略平台光栅与行布局。
use std::{
    env, fs,
    io::{self, BufRead},
    path::Path,
    time::Instant,
};
type Glyph = (u32, u32, i32, i32, i32, i32);
fn original(face: &rustybuzz::Face<'_>, s: &str, vertical: bool, lang: &str) -> Vec<Glyph> {
    let mut buf = rustybuzz::UnicodeBuffer::new();
    buf.push_str(s);
    if vertical {
        buf.set_direction(rustybuzz::Direction::TopToBottom);
    }
    if let Ok(language) = lang.parse() {
        buf.set_language(language);
    }
    buf.guess_segment_properties();
    let out = rustybuzz::shape(face, &[], buf);
    out.glyph_infos()
        .iter()
        .zip(out.glyph_positions())
        .map(|(g, p)| {
            (
                g.glyph_id,
                g.cluster,
                p.x_advance,
                p.y_advance,
                p.x_offset,
                p.y_offset,
            )
        })
        .collect()
}
fn candidate(
    face: &harfrust::ShaperFont<'_, '_>,
    s: &str,
    vertical: bool,
    lang: &str,
) -> Vec<Glyph> {
    let mut buf = harfrust::Buffer::new();
    buf.push_str(s);
    if vertical {
        buf.set_direction(harfrust::Direction::TopToBottom);
    }
    buf.set_language(lang.parse().ok());
    buf.guess_segment_properties();
    harfrust::shape(face, &mut buf, Default::default()).unwrap();
    buf.glyph_infos()
        .iter()
        .zip(buf.glyph_positions())
        .map(|(g, p)| {
            (
                g.glyph_id,
                g.cluster,
                p.x_advance,
                p.y_advance,
                p.x_offset,
                p.y_offset,
            )
        })
        .collect()
}
fn time(f: impl Fn() -> Vec<Glyph>) -> u128 {
    let start = Instant::now();
    for _ in 0..10 {
        std::hint::black_box(f());
    }
    start.elapsed().as_nanos() / 10
}
fn main() {
    let file = env::args_os().nth(1).expect("缺少字体文件");
    let bytes = fs::read(Path::new(&file)).unwrap();
    let face = rustybuzz::Face::from_slice(&bytes, 0).unwrap();
    let font = harfrust::Font::new(bytes.clone(), 0).unwrap();
    let other = harfrust::ShaperFont::new(&font).with_scale(face.units_per_em());
    for (i, line) in io::stdin().lock().lines().enumerate() {
        let line = line.unwrap();
        let (lang, s) = line.split_once('\t').unwrap();
        for vertical in [false, true] {
            let a = || original(&face, s, vertical, lang);
            let b = || candidate(&other, s, vertical, lang);
            let old = a();
            let new = b();
            let (ta, tb) = if i % 2 == 0 {
                (time(a), time(b))
            } else {
                let t = time(b);
                (time(a), t)
            };
            let outcome = classify(&old, &new);
            let diff = if old == new {
                String::new()
            } else {
                let k = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
                format!("{k} {:?} -> {:?}", old.get(k), new.get(k))
            };
            println!("{i}\t{vertical}\t{outcome}\t{ta}\t{tb}\t{diff}");
        }
    }
}

fn classify(old: &[Glyph], new: &[Glyph]) -> &'static str {
    if old.is_empty() || new.is_empty() || old.iter().chain(new).any(|g| g.0 == 0) {
        "missing"
    } else if old == new {
        "same"
    } else if old
        .iter()
        .map(|g| (g.0, g.1))
        .eq(new.iter().map(|g| (g.0, g.1)))
    {
        "position"
    } else {
        "glyph"
    }
}

#[test]
fn classify_keeps_positions_clusters_and_missing_separate() {
    let glyph = (1, 0, 20, 0, 0, 0);
    assert_eq!(classify(&[glyph], &[glyph]), "same");
    assert_eq!(classify(&[glyph], &[(1, 0, 20, 0, 0, 1)]), "position");
    assert_eq!(classify(&[glyph], &[(1, 3, 20, 0, 0, 0)]), "glyph");
    assert_eq!(classify(&[glyph], &[glyph, glyph]), "glyph");
    assert_eq!(classify(&[glyph], &[(0, 0, 20, 0, 0, 0)]), "missing");
    assert_eq!(classify(&[], &[]), "missing");
}
