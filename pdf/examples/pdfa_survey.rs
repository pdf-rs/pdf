//! Report what stands between a document and PDF/A-2b, as far as the object
//! graph shows it.  Not a conformance checker: it looks at the entries that
//! most often block conversion (XMP, output intent, /ID, encryption, font
//! embedding, forbidden actions and annotations).
//!
//!     cargo run --example pdfa_survey -- file.pdf...

use std::collections::HashMap;

use pdf::file::FileOptions;
use pdf::font::{Font, FontData, FontDescriptor};
use pdf::object::*;
use pdf::primitive::{Dictionary, Primitive};

fn dict_has(d: &Dictionary, key: &str) -> bool {
    d.get(key).is_some_and(|p| !matches!(p, Primitive::Null))
}

/// Follow a reference if there is one.
fn deref(p: &Primitive, resolve: &impl Resolve) -> Primitive {
    match p {
        Primitive::Reference(r) => resolve.resolve(*r).unwrap_or(Primitive::Null),
        p => p.clone(),
    }
}

fn descriptor_of(font: &Font, resolve: &impl Resolve) -> Option<bool> {
    // `Some(embedded)` when the font has a descriptor at all.
    fn of_descriptor(d: &FontDescriptor) -> bool {
        d.font_file.is_some() || d.font_file2.is_some() || d.font_file3.is_some()
    }
    match &font.data {
        FontData::Type1(f) | FontData::TrueType(f) => f.font_descriptor.as_ref().map(of_descriptor),
        FontData::CIDFontType0(c) | FontData::CIDFontType2(c) => Some(of_descriptor(&c.font_descriptor)),
        FontData::Type0(f) => {
            for df in &f.descendant_fonts {
                let desc: &Font = df;
                if let Some(d) = descriptor_of(desc, resolve) {
                    return Some(d);
                }
            }
            None
        }
        FontData::Other(_) => None,
    }
}

fn subtype_name(t: pdf::font::FontType) -> &'static str {
    match t {
        pdf::font::FontType::Type0 => "Type0",
        pdf::font::FontType::Type1 => "Type1",
        pdf::font::FontType::MMType1 => "MMType1",
        pdf::font::FontType::Type3 => "Type3",
        pdf::font::FontType::TrueType => "TrueType",
        pdf::font::FontType::CIDFontType0 => "CIDFontType0",
        pdf::font::FontType::CIDFontType2 => "CIDFontType2",
    }
}

fn survey(path: &str) -> Result<(), String> {
    let data = std::fs::read(path).map_err(|e| format!("read: {e}"))?;
    let file = FileOptions::cached()
        .load(data)
        .map_err(|e| format!("open: {e}"))?;
    let resolver = file.resolver();

    let mut out = vec![];
    out.push(format!("== {path}"));
    let version = file.version().unwrap_or_else(|e| format!("? ({e})"));
    out.push(format!(
        "version {version}; encrypted {}; /ID {} entries; /Info {}",
        file.trailer.encrypt_dict.is_some(),
        file.trailer.id.len(),
        file.trailer.info_dict.is_some()
    ));

    // The catalog is typed, but the interesting PDF/A entries are not modelled.
    let root = file.trailer.root.get_ref().get_inner();
    let cat = match resolver.resolve(root) {
        Ok(Primitive::Dictionary(d)) => d,
        other => {
            out.push(format!("catalog: {other:?}"));
            return finish(out);
        }
    };
    let keys: Vec<String> = cat.iter().map(|(k, _)| k.to_string()).collect();
    out.push(format!("catalog keys: {}", keys.join(" ")));
    let names: Vec<&str> = [
        "Metadata",
        "OutputIntents",
        "MarkInfo",
        "Lang",
        "OpenAction",
        "AcroForm",
        "StructTreeRoot",
        "OCProperties",
        "Perms",
        "Collection",
        "AF",
    ]
    .into_iter()
    .filter(|k| dict_has(&cat, k))
    .collect();
    out.push(format!("catalog entries: {}", names.join(", ")));

    if let Some(p) = cat.get("Metadata") {
        if let Primitive::Stream(s) = deref(p, &resolver) {
            let xmp = s.raw_data(&resolver).unwrap_or_default();
            let text = String::from_utf8_lossy(&xmp).into_owned();
            let part = text
                .find("pdfaid:part")
                .map(|i| text[i..].chars().take(40).collect::<String>())
                .unwrap_or_else(|| "no pdfaid:part".into());
            out.push(format!("XMP: {} bytes, {part}", xmp.len()));
        }
    }

    if let Some(n) = cat.get("Names") {
        if let Primitive::Dictionary(nd) = deref(n, &resolver) {
            let keys: Vec<&str> = ["JavaScript", "EmbeddedFiles", "AlternatePresentations"]
                .into_iter()
                .filter(|k| dict_has(&nd, k))
                .collect();
            out.push(format!("/Names: {}", keys.join(", ")));
        }
    }

    // Fonts, across all pages, keyed by what the file says about them.
    let mut fonts: HashMap<String, bool> = HashMap::new();
    let mut no_unicode = 0usize;
    let mut pages = 0usize;
    let mut trans = 0usize;
    let mut annots = 0usize;
    let mut annot_kinds: HashMap<String, usize> = HashMap::new();
    for page in file.pages() {
        let page = match page {
            Ok(p) => p,
            Err(e) => {
                out.push(format!("page {pages}: {e}"));
                break;
            }
        };
        pages += 1;
        if page.other.get("Trans").is_some() || page.other.get("Dur").is_some() {
            trans += 1;
        }
        if let Ok(resources) = page.resources() {
            for font in resources.fonts.values() {
                let font = match font.load(&resolver) {
                    Ok(f) => f,
                    Err(e) => {
                        out.push(format!("  font: {e}"));
                        continue;
                    }
                };
                let embedded = descriptor_of(&font, &resolver).unwrap_or(false);
                let name = font
                    .name
                    .as_ref()
                    .map(|n| n.to_string())
                    .unwrap_or_else(|| "?".into());
                let desc = format!(
                    "{} {name} {}",
                    subtype_name(font.subtype),
                    if embedded { "embedded" } else { "NOT-EMBEDDED" }
                );
                if font.to_unicode.is_none() && !matches!(font.data, FontData::Type0(_)) {
                    no_unicode += 1;
                }
                fonts.insert(desc, embedded);
            }
        }
        let annots_of_page = match page.annotations.load(&resolver) {
            Ok(a) => a,
            Err(e) => {
                out.push(format!("  annotations: {e}"));
                continue;
            }
        };
        for annot in annots_of_page.iter() {
            annots += 1;
            let a: &Annot = annot;
            let sub = a.subtype.to_string();
            let key = if a.action.is_some() { format!("{sub}+A") } else { sub };
            *annot_kinds.entry(key).or_default() += 1;
        }
    }

    let total = fonts.len();
    let mut list: Vec<&String> = fonts.keys().collect();
    list.sort();
    out.push(format!("{pages} pages, {annots} annotations, {trans} with transitions"));
    out.push(format!("{total} fonts: {}", list.iter().map(|s| s.as_str()).collect::<Vec<_>>().join("; ")));
    out.push(format!("{no_unicode} non-Type0 fonts without /ToUnicode"));
    if !annot_kinds.is_empty() {
        let mut kinds: Vec<_> = annot_kinds.into_iter().collect();
        kinds.sort();
        out.push(format!(
            "annotation kinds: {}",
            kinds
                .iter()
                .map(|(k, n)| format!("{k}×{n}"))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    finish(out)
}

fn finish(lines: Vec<String>) -> Result<(), String> {
    println!("{}", lines.join("\n"));
    println!();
    Ok(())
}

fn main() {
    for path in std::env::args().skip(1) {
        if let Err(e) = survey(&path) {
            println!("{path}: {e}\n");
        }
    }
}
