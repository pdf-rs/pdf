//! Rewrite a document as PDF/A-2b, as far as the mechanical part goes: add the
//! XMP identification and an sRGB output intent, and raise a too-low catalog
//! /Version.  Everything PDF/A asks of the producer rather than of the writer —
//! embedded fonts, a file identifier — is a precondition: the converter checks
//! it and refuses, instead of inventing what the file should have said.
//!
//! Two preconditions can be repaired on request:
//!
//! * `--with-id` writes the two-string /ID itself (ISO 19005-2, 6.1.3). It is
//!   derived from the input, so converting the same file twice gives the same
//!   identifier, and two different files get different ones.
//! * `--fontmap map.txt` embeds a substitute font program for every font the
//!   file names but does not carry (6.2.11.4.1). Each line names a font and the
//!   file to stand in for it:
//!
//!         ArialMT = /usr/share/fonts/truetype/dejavu/DejaVuSans.ttf
//!         TimesNewRomanPSMT = /usr/share/fonts/truetype/dejavu/DejaVuSerif.ttf
//!
//!   The substitute is a *different* font: the original's codes, widths and
//!   /ToUnicode are kept, so the page geometry does not move, but the glyphs in
//!   the output are the substitute's. That is a repair of the file, not a
//!   recovery of the document — say so when you hand the result on. Composite
//!   (Type0) fonts are refused: their two-byte codes are glyph numbers in the
//!   font that is missing, and a substitute would redecode every string.
//!
//!     cargo run --example pdfa_convert -- in.pdf out.pdf [srgb.icc] \
//!         [--with-id] [--fontmap map.txt] [--fonts dir] [--keep-version]
//!
//! With `--fontmap` the pack is used for every font the map does not name. It
//! is DejaVu, taken from <https://github.com/s3bk/pdf_fonts> (folder `dejavu`)
//! rather than from this repository: `--fonts dir` or `$PDFA_FONTS` points at
//! it, otherwise a `pdf_fonts` checkout beside this one and the usual Linux
//! font directories are tried.

use pdf::file::{FileOptions, UpdateOptions};
use pdf::font::{Font, FontData, FontDescriptor, FontType};
use pdf::object::*;
use pdf::primitive::{Dictionary, PdfStream, PdfString, Primitive};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

const DEFAULT_ICC: &str = "/usr/share/color/icc/ghostscript/srgb.icc";

fn dict(pairs: &[(&str, Primitive)]) -> Dictionary {
    let mut d = Dictionary::new();
    for (k, v) in pairs {
        d.insert(*k, v.clone());
    }
    d
}

fn add(d: &mut Dictionary, key: &str, val: impl Into<Primitive>) {
    if d.get(key).is_none() {
        d.insert(key, val);
    }
}

fn xmp(title: Option<&str>) -> Vec<u8> {
    let title = title
        .map(|t| {
            let escaped = t
                .replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;");
            format!(
                "\n  <rdf:Description rdf:about=\"\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\">\
                 \n   <dc:title><rdf:Alt><rdf:li xml:lang=\"x-default\">{escaped}</rdf:li></rdf:Alt></dc:title>\
                 \n   <dc:format>application/pdf</dc:format>\
                 \n  </rdf:Description>"
            )
        })
        .unwrap_or_default();
    let packet = format!(
        "<?xpacket begin=\"\u{feff}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>\n\
         <x:xmpmeta xmlns:x=\"adobe:ns:meta/\">\n\
         <rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\n\
         \n  <rdf:Description rdf:about=\"\" xmlns:pdfaid=\"http://www.aiim.org/pdfa/ns/id/\">\
         \n   <pdfaid:part>2</pdfaid:part>\n   <pdfaid:conformance>B</pdfaid:conformance>\
         \n  </rdf:Description>{title}\n\
         </rdf:RDF>\n</x:xmpmeta>\n\
         <?xpacket end=\"w\"?>\n"
    );
    packet.into_bytes()
}

/// Whether the font's outlines travel with the document. A Type3 font is its
/// glyph procedures, so it is embedded by construction.
fn embedded(font: &Font) -> bool {
    fn in_descriptor(d: &FontDescriptor) -> bool {
        d.font_file.is_some() || d.font_file2.is_some() || d.font_file3.is_some()
    }
    match &font.data {
        FontData::Type1(f) | FontData::TrueType(f) => {
            f.font_descriptor.as_ref().is_some_and(in_descriptor)
        }
        FontData::CIDFontType0(c) | FontData::CIDFontType2(c) => in_descriptor(&c.font_descriptor),
        FontData::Type0(f) => f.descendant_fonts.iter().any(|df| embedded(df)),
        FontData::Other(_) => matches!(font.subtype, FontType::Type3),
    }
}

// ---------------------------------------------------------------------------
// the font map

/// Where the substitute faces come from: <https://github.com/s3bk/pdf_fonts>,
/// folder `dejavu` (Bitstream Vera licence, `LICENSE.txt` beside the files).
/// They are not part of this repository. One family per generic class, bold
/// the only distinction the pack draws; an oblique request is served upright
/// and the substitution says so.
const PACK_URL: &str = "https://github.com/s3bk/pdf_fonts/tree/master/dejavu";

/// `class[-bold]` to the face's file name in the pack.
const FACES: &[(&str, &str)] = &[
    ("sans", "DejaVuSans.ttf"),
    ("sans-bold", "DejaVuSans-Bold.ttf"),
    ("serif", "DejaVuSerif.ttf"),
    ("serif-bold", "DejaVuSerif-Bold.ttf"),
    ("mono", "DejaVuSansMono.ttf"),
    ("mono-bold", "DejaVuSansMono-Bold.ttf"),
];

/// The directory holding the pack: `$PDFA_FONTS` when it is set (and holds the
/// faces), then a `pdf_fonts` checkout beside this one, then the places a
/// DejaVu package installs to on Linux.
fn pack_dir() -> Result<PathBuf, String> {
    let has_pack = |dir: &Path| dir.join("DejaVuSerif.ttf").is_file();
    if let Some(dir) = std::env::var_os("PDFA_FONTS") {
        let dir = PathBuf::from(dir);
        if has_pack(&dir) {
            return Ok(dir);
        }
        return Err(format!(
            "PDFA_FONTS={} does not hold the DejaVu faces (get them from {PACK_URL})",
            dir.display()
        ));
    }
    let candidates = [
        "pdf_fonts/dejavu",
        "../pdf_fonts/dejavu",
        "../../pdf_fonts/dejavu",
        "/usr/share/fonts/truetype/dejavu",
        "/usr/share/fonts/dejavu",
        "/usr/local/share/fonts/dejavu",
    ];
    for dir in candidates {
        let dir = PathBuf::from(dir);
        if has_pack(&dir) {
            return Ok(dir);
        }
    }
    Err(format!(
        "no substitute fonts: set PDFA_FONTS to a directory with the DejaVu faces, \
         or get them from {PACK_URL}"
    ))
}

fn pack_face(class: &str, bold: bool) -> Result<Vec<u8>, String> {
    let key = if bold { format!("{class}-bold") } else { class.to_string() };
    let name = FACES
        .iter()
        .find(|(k, _)| *k == key)
        .or_else(|| FACES.iter().find(|(k, _)| *k == class))
        .map(|(_, name)| *name)
        .unwrap_or(FACES[0].1);
    let dir = pack_dir()?;
    let path = dir.join(name);
    std::fs::read(&path).map_err(|e| format!("read {}: {e}", path.display()))
}

fn pack_name(class: &str, bold: bool) -> &'static str {
    match (class, bold) {
        ("serif", false) => "DejaVu Serif",
        ("serif", true) => "DejaVu Serif Bold",
        ("mono", false) => "DejaVu Sans Mono",
        ("mono", true) => "DejaVu Sans Mono Bold",
        (_, false) => "DejaVu Sans",
        (_, true) => "DejaVu Sans Bold",
    }
}

/// Bold or not, italic or not — the two things a font name states and a
/// substitute has to match.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Style {
    pub bold: bool,
    pub italic: bool,
}

/// What stands in for a missing font: either a file the user named, or a face
/// of the pack.
#[derive(Debug, Clone)]
enum Substitute {
    Pack { class: &'static str, bold: bool },
    File(PathBuf),
}

impl Substitute {
    fn name(&self) -> String {
        match self {
            Substitute::Pack { class, bold } => format!("{} (pack)", pack_name(class, *bold)),
            Substitute::File(p) => p.display().to_string(),
        }
    }

    fn read(&self) -> Result<Vec<u8>, String> {
        match self {
            Substitute::Pack { class, bold } => pack_face(class, *bold),
            Substitute::File(p) => {
                std::fs::read(p).map_err(|e| format!("read {}: {e}", p.display()))
            }
        }
    }
}

/// Which file stands in for which missing font.
///
/// Two lookups, most specific first: the name as the file writes it (subset
/// prefix ignored, case folded), then the family and style that name states.
/// Nothing that matches falls back to the pack's generic class, so with no map
/// at all every name resolves and the substitution is what decides the look.
#[derive(Debug, Default)]
pub struct FontMap {
    names: HashMap<String, Substitute>,
    families: HashMap<(String, Style), Substitute>,
}

impl FontMap {
    /// The pack alone: nothing named, every name resolved by class.
    pub fn bundled() -> Self {
        Self::default()
    }

    /// The pack, with the lines of `path` taking precedence. Each line names a
    /// font and the file to stand in for it:
    ///
    ///     Arial = /path/to/MyArial.ttf
    ///     Arial,Bold = /path/to/MyArial-Bold.ttf
    ///
    /// A line may also name a whole family (`Arial = ...`), which then serves
    /// every style of it that is not named itself.
    pub fn load(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| format!("read {}: {e}", path.display()))?;
        let mut map = FontMap::bundled();
        for (line_no, line) in text.lines().enumerate() {
            let line = line.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            let Some((name, file)) = line.split_once('=') else {
                return Err(format!(
                    "{}:{}: expected `Name = font.ttf`",
                    path.display(),
                    line_no + 1
                ));
            };
            let (name, file) = (name.trim(), PathBuf::from(file.trim()));
            if name.is_empty() || file.as_os_str().is_empty() {
                return Err(format!("{}:{}: expected `Name = font.ttf`", path.display(), line_no + 1));
            }
            if !file.is_file() {
                return Err(format!("{}:{}: no such file: {}", path.display(), line_no + 1, file.display()));
            }
            let substitute = Substitute::File(file);
            map.names
                .insert(strip_subset(name).to_ascii_lowercase(), substitute.clone());
            let (family, style) = parse_name(name);
            map.families.insert((family, style), substitute);
        }
        Ok(map)
    }

    /// The face to put in place of `base_font`, and the style that was asked
    /// for, which a file substitute may or may not have.
    fn resolve(&self, base_font: &str) -> (Substitute, Style) {
        let name = strip_subset(base_font).trim().to_ascii_lowercase();
        let (family, style) = parse_name(&name);
        if let Some(s) = self.names.get(&name) {
            return (s.clone(), style);
        }
        // The same family in a lesser style is a better answer than another
        // family: drop the italic first, then the weight.
        let wanted = [
            Style { bold: style.bold, italic: style.italic },
            Style { bold: style.bold, italic: false },
            Style { bold: false, italic: style.italic },
            Style::default(),
        ];
        for s in wanted {
            if let Some(sub) = self.families.get(&(family.clone(), s)) {
                return (sub.clone(), style);
            }
        }
        let class = class_of(&family);
        (Substitute::Pack { class, bold: style.bold }, style)
    }
}

/// The generic class a family name suggests. Enough to pick one of the pack's
/// three families for Arial, Times, Courier and the rest of the standard 14.
fn class_of(family: &str) -> &'static str {
    if family.contains("mono") || family.contains("courier") || family.contains("consol") {
        "mono"
    } else if family.contains("serif")
        || family.contains("times")
        || family.contains("roman")
        || family.contains("georgia")
        || family.contains("garamond")
        || family.contains("book")
        || family.contains("palatino")
        || family.contains("century")
    {
        "serif"
    } else {
        "sans"
    }
}

/// The family and the style a font name states: `Arial-BoldItalicMT` is `arial`
/// in bold italic, `TimesNewRomanPS-ItalicMT` is `timesnewromanps` in italic
/// (the foundry tags are not part of the family).
fn parse_name(name: &str) -> (String, Style) {
    let mut s = strip_subset(name).to_ascii_lowercase();
    let mut style = Style::default();
    for (word, bold, italic) in [
        ("bolditalic", true, true),
        ("boldoblique", true, true),
        ("bold", true, false),
        ("italic", false, true),
        ("oblique", false, true),
    ] {
        while let Some(i) = s.find(word) {
            style.bold |= bold;
            style.italic |= italic;
            s.replace_range(i..i + word.len(), "");
        }
    }
    for tag in ["psmt", "abtt", "mt", "ps", "std"] {
        if s.len() > tag.len() && s.ends_with(tag) {
            s.truncate(s.len() - tag.len());
            break;
        }
    }
    (s.chars().filter(|c| c.is_alphanumeric()).collect(), style)
}

/// 9.6.4: the six capitals and the `+` in `ABCDEF+ArialMT` are not part of the
/// font's name.
fn strip_subset(name: &str) -> &str {
    let b = name.as_bytes();
    if b.len() > 7 && b[6] == b'+' && b[..6].iter().all(|c| c.is_ascii_uppercase()) {
        &name[7..]
    } else {
        name
    }
}

// ---------------------------------------------------------------------------
// embedding a substitute

/// The WinAnsiEncoding code points for 0x80..0x9F; the rest of WinAnsi is
/// Latin-1, and 0x81, 0x8D, 0x8F, 0x90 and 0x9D are undefined (Annex D).
const WIN_ANSI_HIGH: [u32; 32] = [
    0x20AC, 0, 0x201A, 0x0192, 0x201E, 0x2026, 0x2020, 0x2021, 0x02C6, 0x2030, 0x0160, 0x2039,
    0x0152, 0, 0x017D, 0, 0, 0x2018, 0x2019, 0x201C, 0x201D, 0x2022, 0x2013, 0x2014, 0x02DC,
    0x2122, 0x0161, 0x203A, 0x0153, 0, 0x017E, 0x0178,
];

fn win_ansi(code: u8) -> Option<char> {
    match code {
        32..=126 | 160..=255 => Some(code as char),
        128..=159 => match WIN_ANSI_HIGH[(code - 128) as usize] {
            0 => None,
            c => char::from_u32(c),
        },
        _ => None,
    }
}

/// The widths the font dictionary states, from `/FirstChar` on, in 1/1000 em.
/// `None` when the file states none — then the substitute's own are used and
/// there is nothing to align with.
fn declared_widths(file: &impl Resolve, font: &Dictionary) -> Option<(i64, Vec<i64>)> {
    let first = match font.get("FirstChar")?.clone().resolve(file).ok()? {
        Primitive::Integer(i) => i,
        _ => return None,
    };
    let Primitive::Array(widths) = font.get("Widths")?.clone().resolve(file).ok()? else {
        return None;
    };
    let mut out = Vec::with_capacity(widths.len());
    for w in &widths {
        out.push(match w {
            Primitive::Integer(i) => *i,
            Primitive::Number(n) => n.round() as i64,
            _ => return None,
        });
    }
    Some((first, out))
}

fn be16(ttf: &[u8], at: usize) -> Result<u16, String> {
    ttf.get(at..at + 2)
        .map(|b| u16::from_be_bytes([b[0], b[1]]))
        .ok_or_else(|| "the font ends inside a table".to_string())
}

fn be32(ttf: &[u8], at: usize) -> Result<u32, String> {
    ttf.get(at..at + 4)
        .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
        .ok_or_else(|| "the font ends inside a table".to_string())
}

struct TableEntry {
    tag: [u8; 4],
    /// where the 16-byte record itself sits
    record: usize,
    offset: usize,
    len: usize,
}

fn table_directory(ttf: &[u8]) -> Result<Vec<TableEntry>, String> {
    let num = be16(ttf, 4)? as usize;
    let mut out = Vec::with_capacity(num);
    for i in 0..num {
        let record = 12 + 16 * i;
        let tag = ttf
            .get(record..record + 4)
            .ok_or_else(|| "the font ends inside the table directory".to_string())?;
        out.push(TableEntry {
            tag: [tag[0], tag[1], tag[2], tag[3]],
            record,
            offset: be32(ttf, record + 8)? as usize,
            len: be32(ttf, record + 12)? as usize,
        });
    }
    Ok(out)
}

fn table(ttf: &[u8], tag: &[u8; 4]) -> Result<(usize, usize), String> {
    table_directory(ttf)?
        .iter()
        .find(|t| &t.tag == tag)
        .map(|t| (t.offset, t.len))
        .ok_or_else(|| format!("no `{}` table", String::from_utf8_lossy(tag)))
}

fn checksum(data: &[u8]) -> u32 {
    let mut sum = 0u32;
    for chunk in data.chunks(4) {
        let mut word = [0u8; 4];
        word[..chunk.len()].copy_from_slice(chunk);
        sum = sum.wrapping_add(u32::from_be_bytes(word));
    }
    sum
}

/// A table that was written to has to carry its own checksum, and `head` a
/// correct `checkSumAdjustment`, or a reader that verifies them calls the
/// program damaged.
fn fix_checksums(ttf: &mut [u8]) -> Result<(), String> {
    let dir = table_directory(ttf)?;
    for t in &dir {
        let sum = checksum(&ttf[t.offset..t.offset + t.len]);
        ttf[t.record + 4..t.record + 8].copy_from_slice(&sum.to_be_bytes());
    }
    let (head, _) = table(ttf, b"head")?;
    ttf[head + 8..head + 12].copy_from_slice(&[0; 4]);
    let adjustment = 0xB1B0AFBAu32.wrapping_sub(checksum(ttf));
    ttf[head + 8..head + 12].copy_from_slice(&adjustment.to_be_bytes());
    Ok(())
}

/// 6.2.11.6: a symbolic TrueType font is looked up through a Microsoft Symbol
/// (3,0) cmap, which the text fonts of the pack do not carry. Write one that
/// maps every code straight to the glyph the plan has chosen for it, so the
/// program answers exactly as the font dictionary says it will.
fn symbolic_cmap(ttf: &mut [u8], plan: &[(u8, u16, i64)]) -> Result<(), String> {
    let dir = table_directory(ttf)?;
    let entry = dir
        .iter()
        .find(|t| &t.tag == b"cmap")
        .ok_or_else(|| "no `cmap` table".to_string())?;
    let (at, len, record) = (entry.offset, entry.len, entry.record);
    // header 12 bytes, then a format 6 subtable: 10 bytes and 256 glyph ids
    let needed = 12 + 10 + 2 * 256;
    if len < needed {
        return Err("the `cmap` table has no room for a symbol subtable".into());
    }
    let mut cmap = vec![0u8; len];
    cmap[0..2].copy_from_slice(&0u16.to_be_bytes());
    cmap[2..4].copy_from_slice(&1u16.to_be_bytes());
    cmap[4..6].copy_from_slice(&3u16.to_be_bytes());
    cmap[6..8].copy_from_slice(&0u16.to_be_bytes());
    cmap[8..12].copy_from_slice(&12u32.to_be_bytes());
    let s = &mut cmap[12..];
    s[0..2].copy_from_slice(&6u16.to_be_bytes());
    s[2..4].copy_from_slice(&((10 + 2 * 256) as u16).to_be_bytes());
    s[4..6].copy_from_slice(&0u16.to_be_bytes());
    s[6..8].copy_from_slice(&0u16.to_be_bytes());
    s[8..10].copy_from_slice(&256u16.to_be_bytes());
    for (i, (_, gid, _)) in plan.iter().enumerate() {
        s[10 + 2 * i..12 + 2 * i].copy_from_slice(&gid.to_be_bytes());
    }
    ttf[at..at + len].copy_from_slice(&cmap);
    ttf[record + 12..record + 16].copy_from_slice(&(needed as u32).to_be_bytes());
    Ok(())
}

/// 6.2.11.5: set the substitute's advance for every glyph a stated width is
/// about, so that program and font dictionary say the same thing.
fn realign_advances(ttf: &mut [u8], pairs: &[(u16, i64)]) -> Result<usize, String> {
    let (hmtx, _) = table(ttf, b"hmtx")?;
    let (hhea, _) = table(ttf, b"hhea")?;
    // hhea version 1.0: numberOfHMetrics is the last of its fixed fields.
    let num_metrics = be16(ttf, hhea + 34)? as usize;
    // head: unitsPerEm, at a fixed offset in every version of the table.
    let (head, _) = table(ttf, b"head")?;
    let upem = be16(ttf, head + 18)? as f64;
    let mut changed = 0;
    for (gid, width) in pairs {
        let gid = *gid as usize;
        // Glyphs past numberOfHMetrics share the last advance; those cannot be
        // given one of their own without rewriting the table's shape.
        if gid >= num_metrics {
            continue;
        }
        let advance = ((*width as f64) * upem / 1000.0).round().clamp(0.0, 65535.0) as u16;
        let at = hmtx + 4 * gid;
        if ttf[at..at + 2] != advance.to_be_bytes() {
            ttf[at..at + 2].copy_from_slice(&advance.to_be_bytes());
            changed += 1;
        }
    }
    if changed > 0 {
        fix_checksums(ttf)?;
    }
    Ok(changed)
}

/// The glyph names the file's own encoding gives its codes: what /Differences
/// states, and nothing else — the base encoding is WinAnsi for the codes it
/// does not name.
fn differences(file: &impl Resolve, font: &Dictionary) -> BTreeMap<u16, String> {
    let mut out = BTreeMap::new();
    let Some(Primitive::Dictionary(enc)) =
        font.get("Encoding").and_then(|p| p.clone().resolve(file).ok())
    else {
        return out;
    };
    let Some(Primitive::Array(items)) =
        enc.get("Differences").and_then(|p| p.clone().resolve(file).ok())
    else {
        return out;
    };
    let mut code = 0u16;
    for item in items {
        match item {
            Primitive::Integer(i) => code = i.clamp(0, 255) as u16,
            Primitive::Name(n) => {
                let name = n.to_string();
                out.insert(code, name.trim_start_matches('/').to_string());
                code = (code + 1).min(255);
            }
            _ => {}
        }
    }
    out
}

/// Which glyph each code selects in the substitute, and that glyph's advance in
/// 1/1000 em, so that the dictionary can be made to say exactly what the
/// program will do. A glyph the substitute does not have selects `.notdef` —
/// that is what a viewer will draw — and `.notdef`'s advance is what is
/// reported for it.
fn code_plan(ttf: &[u8], diffs: &BTreeMap<u16, String>) -> Result<Vec<(u8, u16, i64)>, String> {
    use ttf_parser::GlyphId;
    let face = ttf_parser::Face::parse(ttf, 0).map_err(|e| format!("font: {e}"))?;
    let upem = face.units_per_em() as f64;
    let mut by_name: HashMap<String, u16> = HashMap::new();
    if !diffs.is_empty() {
        for gid in 0..face.number_of_glyphs() {
            if let Some(name) = face.glyph_name(GlyphId(gid)) {
                by_name.entry(name.to_string()).or_insert(gid);
            }
        }
    }
    let notdef = face.glyph_hor_advance(GlyphId(0)).unwrap_or(0);
    let mut out = Vec::with_capacity(256);
    for code in 0..=255u16 {
        let gid = diffs
            .get(&code)
            .and_then(|name| by_name.get(name).copied())
            .or_else(|| {
                win_ansi(code as u8).and_then(|c| face.glyph_index(c)).map(|g| g.0)
            })
            .unwrap_or(0);
        let advance = face.glyph_hor_advance(GlyphId(gid)).unwrap_or(notdef);
        out.push((code as u8, gid, (advance as f64 * 1000.0 / upem).round() as i64));
    }
    Ok(out)
}

/// The character each code will stand for once the substitute answers it: the
/// glyph the /Differences name chose, read back through the substitute's own
/// Unicode cmap. Without this the text would still render, but nothing could
/// extract it — and extractable text is what PDF/A is for.
fn chars_of(
    ttf: &[u8],
    plan: &[(u8, u16, i64)],
    diffs: &BTreeMap<u16, String>,
) -> Result<Vec<(u8, char)>, String> {
    let face = ttf_parser::Face::parse(ttf, 0).map_err(|e| format!("font: {e}"))?;
    let mut by_glyph: HashMap<u16, u32> = HashMap::new();
    if let Some(cmap) = face.tables().cmap {
        for subtable in cmap.subtables {
            if !subtable.is_unicode() {
                continue;
            }
            subtable.codepoints(|cp| {
                if let Some(gid) = subtable.glyph_index(cp) {
                    // A glyph can answer to several code points; the lowest is
                    // the plainest one, which is the one to name.
                    let entry = by_glyph.entry(gid.0).or_insert(cp);
                    if cp < *entry {
                        *entry = cp;
                    }
                }
            });
        }
    }
    let mut out = Vec::new();
    for (code, gid, _) in plan {
        let ch = if diffs.contains_key(&(*code as u16)) {
            by_glyph.get(gid).and_then(|cp| char::from_u32(*cp))
        } else {
            win_ansi(*code)
        };
        if let Some(ch) = ch {
            out.push((*code, ch));
        }
    }
    Ok(out)
}

/// Put a font program into the font dictionary `target`, in place, so every
/// page that names it keeps naming it. The original's codes, widths and
/// /ToUnicode stay; only the outlines and the descriptor are new.
fn embed(
    file: &mut (impl Updater + Resolve),
    target: PlainRef,
    mut font: Dictionary,
    mut ttf: Vec<u8>,
) -> Result<(), String> {
    let diffs = differences(file, &font);
    let plan = code_plan(&ttf, &diffs)?;
    // 6.2.11.5: the widths the font dictionary states and the advances of the
    // program it now carries are checked against each other. The stated ones
    // are the metrics the page was set in, so the program is made to agree with
    // them; otherwise every glyph would move.
    if let Some((first, widths)) = declared_widths(file, &font) {
        let pairs: Vec<(u16, i64)> = widths
            .iter()
            .enumerate()
            .filter_map(|(i, w)| {
                let code = first + i as i64;
                if !(0..=255).contains(&code) {
                    return None;
                }
                let (_, gid, _) = plan[code as usize];
                Some((gid, *w))
            })
            .collect();
        match realign_advances(&mut ttf, &pairs) {
            Ok(0) => {}
            Ok(n) => println!("  aligned {n} advance(s) with the /Widths the file states"),
            Err(e) => println!("  note: advances not aligned with /Widths: {e}"),
        }
    }
    let mut symbolic_chars = None;
    if !diffs.is_empty() {
        // Read before the cmap is replaced: the glyph numbers do not change,
        // and only the substitute's own cmap knows what character each is.
        symbolic_chars = Some(chars_of(&ttf, &plan, &diffs)?);
        symbolic_cmap(&mut ttf, &plan)?;
        fix_checksums(&mut ttf)?;
    }
    let face = ttf_parser::Face::parse(&ttf, 0)
        .map_err(|e| format!("not a usable font file: {e}"))?;
    if face.tables().glyf.is_none() {
        return Err("only TrueType outlines can be embedded here; this file has CFF/OpenType outlines".into());
    }
    let upem = face.units_per_em() as f32;
    let at_1000 = |v: i16| (v as f32 * 1000.0 / upem).round() as i64;

    let program = PdfStream::new_memory(
        dict(&[
            ("Length1", Primitive::Integer(ttf.len() as i64)),
            ("Filter", Primitive::Name("FlateDecode".into())),
        ]),
        deflate(&ttf)?,
    );
    let program = file
        .create(Primitive::Stream(program))
        .map_err(|e| format!("font program: {e}"))?
        .get_ref()
        .get_inner();

    // A descriptor the file already has is kept for its numbers — they describe
    // the font's shape as the producer sized it — and only gets the program.
    let mut desc = font
        .get("FontDescriptor")
        .and_then(|p| p.clone().resolve(file).ok())
        .and_then(|p| match p {
            Primitive::Dictionary(d) => Some(d),
            _ => None,
        })
        .unwrap_or_default();
    desc.insert("Type", Primitive::Name("FontDescriptor".into()));
    desc.remove("FontFile");
    desc.remove("FontFile3");
    let bbox = face.global_bounding_box();
    add(&mut desc, "FontName", font.get("BaseFont").cloned().unwrap_or(Primitive::Name("Substitute".into())));
    add(
        &mut desc,
        "Flags",
        Primitive::Integer(if face.is_italic() { 32 | 64 } else { 32 }),
    );
    add(
        &mut desc,
        "FontBBox",
        Primitive::Array(vec![
            Primitive::Integer(at_1000(bbox.x_min)),
            Primitive::Integer(at_1000(bbox.y_min)),
            Primitive::Integer(at_1000(bbox.x_max)),
            Primitive::Integer(at_1000(bbox.y_max)),
        ]),
    );
    add(
        &mut desc,
        "ItalicAngle",
        Primitive::Number(face.italic_angle().unwrap_or(0.0)),
    );
    add(&mut desc, "Ascent", Primitive::Integer(at_1000(face.ascender())));
    add(&mut desc, "Descent", Primitive::Integer(at_1000(face.descender())));
    add(
        &mut desc,
        "CapHeight",
        Primitive::Integer(at_1000(face.capital_height().unwrap_or(face.ascender()))),
    );
    add(&mut desc, "StemV", Primitive::Integer(80));
    if !diffs.is_empty() {
        // Codes that carry glyph names of their own are a symbolic font: say so
        // rather than claim the WinAnsi code space the file does not use.
        let flags = match desc.get("Flags") {
            Some(Primitive::Integer(i)) => *i,
            _ => 32,
        };
        desc.insert("Flags", Primitive::Integer((flags & !32) | 4));
    }
    desc.insert("FontFile2", Primitive::Reference(program));
    let descriptor = file
        .create(Primitive::Dictionary(desc))
        .map_err(|e| format!("font descriptor: {e}"))?
        .get_ref()
        .get_inner();

    // A TrueType font is not one of the standard 14, so it needs widths of its
    // own (9.6.2.1). The producer's are kept when they are there — they are the
    // metrics the page was set in — and the substitute's are used only where the
    // file has none at all.
    // A TrueType font is not one of the standard 14, so it needs widths of its
    // own (9.6.2.1). The producer's are kept when they are there — they are the
    // metrics the page was set in — and the substitute's are used only where the
    // file has none at all, over the codes its own encoding names.
    if font.get("Widths").is_none() {
        let (first, last) = match (diffs.keys().next(), diffs.keys().next_back()) {
            (Some(lo), Some(hi)) => (*lo, *hi),
            _ => (32, 255),
        };
        let widths: Vec<Primitive> = (first..=last)
            .map(|code| Primitive::Integer(plan[code as usize].2))
            .collect();
        font.insert("FirstChar", Primitive::Integer(first as i64));
        font.insert("LastChar", Primitive::Integer(last as i64));
        font.insert("Widths", Primitive::Array(widths));
        if diffs.is_empty() {
            add(&mut font, "Encoding", Primitive::Name("WinAnsiEncoding".into()));
        }
    }

    if !diffs.is_empty() {
        // 6.2.11.6: a symbolic TrueType font shall not state an /Encoding —
        // its codes go straight through the (3,0) cmap written above.
        font.remove("Encoding");
    }
    font.insert("Subtype", Primitive::Name("TrueType".into()));
    font.insert("FontDescriptor", Primitive::Reference(descriptor));

    // 6.2.11.7.2: what the codes mean, in the file. A font whose encoding is
    // plain WinAnsi gets the standard table; a symbolic one gets the characters
    // read back from the substitute, so the text survives the substitution.
    let plain_win_ansi = font.get("Encoding").is_some_and(|e| match e {
        // a /Name prints with its leading slash
        Primitive::Name(n) => n.to_string().trim_start_matches('/') == "WinAnsiEncoding",
        _ => false,
    });
    let chars = match symbolic_chars {
        Some(chars) if !chars.is_empty() => Some(chars),
        _ if plain_win_ansi => Some(
            (0u16..=255)
                .filter_map(|code| Some((code as u8, win_ansi(code as u8)?)))
                .collect::<Vec<_>>(),
        ),
        _ => None,
    };
    if let Some(chars) = chars {
        if font.get("ToUnicode").is_none() {
            let cmap = to_unicode_cmap(&chars);
            let stream = PdfStream::new_memory(
                dict(&[("Filter", Primitive::Name("FlateDecode".into()))]),
                deflate(cmap.as_bytes())?,
            );
            let stream = file
                .create(Primitive::Stream(stream))
                .map_err(|e| format!("to unicode: {e}"))?
                .get_ref()
                .get_inner();
            font.insert("ToUnicode", Primitive::Reference(stream));
        }
    }

    file.update_with(
        target,
        Primitive::Dictionary(font),
        UpdateOptions { in_place: true, ..Default::default() },
    )
    .map_err(|e| format!("replace font: {e}"))?;
    Ok(())
}

// ---------------------------------------------------------------------------

#[derive(Default)]
pub struct ConvertOptions {
    /// Write a two-string /ID when the file has none, or a malformed one.
    pub with_id: bool,
    /// Stand-in programs for fonts the file leaves out. The default is the
    /// bundled pack; `None` refuses such a file instead.
    pub fontmap: Option<FontMap>,
    /// Leave a catalog /Version that is below 1.7 alone.
    pub keep_version: bool,
}

fn convert(input: &str, output: &str, icc_path: &str, opts: &ConvertOptions) -> Result<(), String> {
    let data = std::fs::read(input).map_err(|e| format!("read: {e}"))?;
    let icc = std::fs::read(icc_path).map_err(|e| format!("read {icc_path}: {e}"))?;
    let mut file = FileOptions::cached()
        .load(data.clone())
        .map_err(|e| format!("open: {e}"))?;
    if file.trailer.encrypt_dict.is_some() {
        return Err(
            "the document is encrypted; PDF/A forbids it, and decrypting is a separate step".into(),
        );
    }

    // 6.1.3: a file identifier. It is a property of the document, so a producer
    // that left it out is asked for it; with `with_id` it is derived from the
    // bytes instead, which at least is stable across runs and unique per input.
    match file.trailer.id.len() {
        2 => {}
        n if opts.with_id => {
            let first = md5::compute(&data).0;
            let mut second_input = first.to_vec();
            second_input.extend_from_slice(b"/pdfa-convert");
            let second = md5::compute(&second_input).0;
            file.trailer.id = vec![
                PdfString::new(first.to_vec().into()),
                PdfString::new(second.to_vec().into()),
            ];
            println!(
                "no usable /ID ({n} string(s)); wrote one derived from the input: {}",
                hex(&first)
            );
        }
        0 => return Err("no /ID in the trailer; PDF/A requires one, written by the producer (or --with-id)".into()),
        n => return Err(format!("/ID has {n} string(s); PDF/A requires exactly two")),
    }

    // 6.2.11.4.1: a font embedded for every font a page uses. One entry per
    // font object, not per page it is named on. A font that carries its own
    // program can still be outside what PDF/A allows (see `loose_reason`), and
    // is handled here too, because the repair is the same.
    let loose = {
        let mut loose: BTreeMap<u64, Loose> = BTreeMap::new();
        for (index, page) in file.pages().enumerate() {
            let page = page.map_err(|e| format!("page {}: {e}", index + 1))?;
            let page_dict = as_dict(
                file.resolve(page.get_ref().clone())
                    .map_err(|e| format!("page {}: {e}", index + 1))?,
            )
            .ok_or_else(|| format!("page {} is not a dictionary", index + 1))?;
            for resources in resource_dicts(&file, &page_dict) {
                let Some(fonts) = resources
                    .get("Font")
                    .and_then(|p| as_dict(p.clone().resolve(&file).ok()?))
                else {
                    continue;
                };
                for (name, entry) in fonts.iter() {
                    let Primitive::Reference(target) = entry else {
                        continue;
                    };
                    let Ok(font) = file.get(Ref::<Font>::new(*target)) else {
                        continue;
                    };
                    let Ok(Primitive::Dictionary(raw)) = file.resolve(*target) else {
                        continue;
                    };
                    let Some(why) = loose_reason(&file, &font, &raw) else {
                        continue;
                    };
                    let base = font
                        .name
                        .as_ref()
                        .map(|n| {
                            let name = n.to_string();
                            name.strip_prefix('/').unwrap_or(&name).to_string()
                        })
                        .unwrap_or_else(|| "?".into());
                    loose
                        .entry(target.id as u64)
                        .or_insert_with(|| Loose {
                            page: index + 1,
                            name: name.to_string(),
                            base,
                            target: *target,
                            subtype: font.subtype.clone(),
                            why,
                            pages: 0,
                        })
                        .pages += 1;
                }
            }
        }
        loose
    };

    if !loose.is_empty() {
        let describe = |l: &Loose| {
            let mut s = if l.pages > 1 {
                format!("{} ({}, {} pages, from page {})", l.base, l.name, l.pages, l.page)
            } else {
                format!("{} ({}, page {})", l.base, l.name, l.page)
            };
            if l.why != "not embedded" {
                s = format!("{s}: {}", l.why);
            }
            s
        };
        let Some(map) = &opts.fontmap else {
            let list: Vec<String> = loose.values().map(describe).collect();
            return Err(format!(
                "{} font(s) PDF/A cannot take as they are: {}. Every font must carry \
                 its program; embed them and convert again, or leave the bundled \
                 substitutes on",
                list.len(),
                list.join(", ")
            ));
        };
        let mut refused = Vec::new();
        for l in loose.values() {
            if matches!(l.subtype, FontType::Type0) {
                refused.push(format!(
                    "{}: a composite (Type0) font; its two-byte codes are glyph numbers \
                     in the missing program, so a substitute would redecode every string",
                    describe(l)
                ));
                continue;
            }
            let (substitute, wanted) = map.resolve(&l.base);
            let ttf = substitute.read()?;
            let raw = as_dict(
                file.resolve(l.target)
                    .map_err(|e| format!("font {}: {e}", l.base))?,
            )
            .ok_or_else(|| format!("font {} is not a dictionary", l.base))?;
            embed(&mut file, l.target, raw, ttf)
                .map_err(|e| format!("font {}: {e}", l.base))?;
            let mut note = String::new();
            if wanted.italic && !substitute.name().to_ascii_lowercase().contains("italic") {
                note = ", upright — the pack has no oblique face".into();
            }
            let verb = if l.why == "not embedded" { "embedded" } else { "replaced" };
            println!("{verb} {} as {}{note}", describe(l), substitute.name());
        }
        if !refused.is_empty() {
            return Err(format!(
                "{} font(s) could not be substituted:\n  {}",
                refused.len(),
                refused.join("\n  ")
            ));
        }
    }

    let root = file.trailer.root.get_ref().get_inner();
    let mut cat = match file.resolve(root).map_err(|e| format!("catalog: {e}"))? {
        Primitive::Dictionary(d) => d,
        p => return Err(format!("catalog is not a dictionary: {:?}", p.get_debug_name())),
    };

    let title = file
        .trailer
        .info_dict
        .as_ref()
        .and_then(|i| i.title.as_ref())
        .map(|t| t.to_string_lossy());

    // 1. XMP identification.
    let meta = PdfStream::new_memory(
        dict(&[
            ("Type", Primitive::Name("Metadata".into())),
            ("Subtype", Primitive::Name("XML".into())),
        ]),
        xmp(title.as_deref()),
    );
    let meta = file
        .create(Primitive::Stream(meta))
        .map_err(|e| format!("metadata stream: {e}"))?
        .get_ref()
        .get_inner();
    cat.insert("Metadata", Primitive::Reference(meta));

    // 2. An sRGB output intent, so the device RGB the content uses is defined.
    let profile = PdfStream::new_memory(dict(&[("N", Primitive::Integer(3))]), icc);
    let profile = file
        .create(Primitive::Stream(profile))
        .map_err(|e| format!("icc stream: {e}"))?
        .get_ref()
        .get_inner();
    let output_intent = dict(&[
        ("Type", Primitive::Name("OutputIntent".into())),
        ("S", Primitive::Name("GTS_PDFA1".into())),
        (
            "OutputConditionIdentifier",
            Primitive::String(PdfString::new("sRGB IEC61966-2.1".as_bytes().to_vec().into())),
        ),
        ("Info", Primitive::String(PdfString::new("sRGB".as_bytes().to_vec().into()))),
        ("DestOutputProfile", Primitive::Reference(profile)),
    ]);
    cat.insert(
        "OutputIntents",
        Primitive::Array(vec![Primitive::Dictionary(output_intent)]),
    );

    // 3. PDF/A-2 is PDF 1.7; a catalog /Version can only lower it.
    if cat.get("Version").is_some() && !opts.keep_version {
        cat.insert("Version", Primitive::Name("1.7".into()));
    }

    // In place: a catalog that lives in an object stream would otherwise be
    // written at a new number, with the trailer still naming the old one and
    // every new entry orphaned.
    file.update_with(
        root,
        Primitive::Dictionary(cat),
        UpdateOptions { in_place: true, ..Default::default() },
    )
    .map_err(|e| format!("update catalog: {e}"))?;

    // 4. 6.3.2 and 6.3.3: an annotation states that it is printed and does not
    // hide itself, and one that marks up text carries the appearance a viewer
    // would otherwise invent. /Annots can hold inline dictionaries as well as
    // references — both are handled, and a page whose array changed is written
    // back in place.
    let pages: Vec<PlainRef> = file
        .pages()
        .map(|p| p.map(|p| p.get_ref().clone()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("page: {e}"))?;
    let mut annotated = 0;
    let mut undrawn: Vec<String> = Vec::new();
    for (index, page_ref) in pages.iter().enumerate() {
        let page_no = index + 1;
        let Ok(Primitive::Dictionary(mut page_dict)) = file.resolve(*page_ref) else {
            continue;
        };
        let Some(Primitive::Array(annots)) = page_dict
            .get("Annots")
            .and_then(|p| p.clone().resolve(&file).ok())
        else {
            continue;
        };
        let mut array = Vec::with_capacity(annots.len());
        let mut array_changed = false;
        let mut writes: Vec<(PlainRef, Dictionary)> = Vec::new();
        for annot in annots {
            let dict_of = match &annot {
                Primitive::Reference(target) => match file.resolve(*target) {
                    Ok(Primitive::Dictionary(d)) => Some(d),
                    _ => None,
                },
                Primitive::Dictionary(d) => Some(d.clone()),
                _ => None,
            };
            let Some(mut d) = dict_of else {
                array.push(annot);
                continue;
            };
            let Some(fix) = annotation_fix(&d) else {
                array.push(annot);
                continue;
            };
            if let Some(flags) = fix.flags {
                d.insert("F", Primitive::Integer(flags));
            }
            let mut touched = fix.flags.is_some();
            if let Some(spec) = &fix.ap {
                match markup_appearance(&mut file, spec) {
                    Ok(appearance) => {
                        d.insert(
                            "AP",
                            Primitive::Dictionary(dict(&[(
                                "N",
                                Primitive::Reference(appearance),
                            )])),
                        );
                        touched = true;
                    }
                    Err(e) => undrawn.push(format!(
                        "page {page_no}: {} — {e}",
                        spec.subtype
                    )),
                }
            } else if fix.undrawable {
                let subtype = match d.get("Subtype") {
                    Some(Primitive::Name(n)) => n.to_string(),
                    _ => String::from("?"),
                };
                undrawn.push(format!(
                    "page {page_no}: {subtype} has no /AP and none can be drawn for it here"
                ));
            }
            if !touched {
                array.push(annot);
                continue;
            }
            annotated += 1;
            match annot {
                Primitive::Reference(target) => {
                    writes.push((target, d));
                    array.push(Primitive::Reference(target));
                }
                _ => {
                    array.push(Primitive::Dictionary(d));
                    array_changed = true;
                }
            }
        }
        for (target, d) in writes {
            file.update_with(
                target,
                Primitive::Dictionary(d),
                UpdateOptions { in_place: true, ..Default::default() },
            )
            .map_err(|e| format!("annotation on page {page_no}: {e}"))?;
        }
        if array_changed {
            page_dict.insert("Annots", Primitive::Array(array));
            file.update_with(
                *page_ref,
                Primitive::Dictionary(page_dict),
                UpdateOptions { in_place: true, ..Default::default() },
            )
            .map_err(|e| format!("annotations of page {page_no}: {e}"))?;
        }
    }
    if annotated > 0 {
        println!("gave {annotated} annotation(s) the /F and /AP they were missing");
    }
    for line in &undrawn {
        println!("  no appearance drawn for {line}");
    }

    // 5. 6.2.5: an ExtGState shall not carry a transfer function; the device
    // that renders has one of its own.
    let mut gstates = Vec::new();
    for (index, page) in file.pages().enumerate() {
        let page = page.map_err(|e| format!("page {}: {e}", index + 1))?;
        let Ok(Primitive::Dictionary(page_dict)) = file.resolve(page.get_ref().clone()) else {
            continue;
        };
        for resources in resource_dicts(&file, &page_dict) {
            let Some(Primitive::Dictionary(states)) = resources
                .get("ExtGState")
                .and_then(|p| p.clone().resolve(&file).ok())
            else {
                continue;
            };
            for (_, entry) in states.iter() {
                if let Primitive::Reference(target) = entry {
                    gstates.push(*target);
                }
            }
        }
    }
    let mut dropped = 0;
    for target in gstates {
        let Ok(Primitive::Dictionary(mut d)) = file.resolve(target) else {
            continue;
        };
        let had_tr = d.remove("TR").is_some();
        let had_tr2 = d.remove("TR2").is_some();
        if had_tr || had_tr2 {
            file.update_with(
                target,
                Primitive::Dictionary(d),
                UpdateOptions { in_place: true, ..Default::default() },
            )
            .map_err(|e| format!("extgstate: {e}"))?;
            dropped += 1;
        }
    }
    if dropped > 0 {
        println!("removed a transfer function from {dropped} ExtGState(s)");
    }

    // 6. 6.2.11.6: the last word on this is in the font scan above — a symbolic
    // TrueType font that carries a /Differences encoding is outside what a
    // font dictionary may say, and its program (post 3.0, no glyph names)
    // cannot be reinterpreted in place. It goes down the substitution path
    // with the fonts the file leaves out, so nothing is left to do here.
    let bytes = file.rebuild().map_err(|e| format!("rebuild: {e}"))?;
    std::fs::write(output, &bytes).map_err(|e| format!("write: {e}"))?;
    println!(
        "{} bytes -> {} bytes, written to {output}",
        data.len(),
        bytes.len()
    );
    Ok(())
}

struct Loose {
    page: usize,
    pages: usize,
    name: String,
    base: String,
    target: PlainRef,
    subtype: FontType,
    /// Why it cannot stay as it is.
    why: &'static str,
}

/// Why a font cannot stand as it is in a PDF/A file, if it cannot: it has no
/// program, or it has one but its dictionary says something the format does
/// not allow.
fn loose_reason(file: &impl Resolve, font: &Font, raw: &Dictionary) -> Option<&'static str> {
    if !embedded(font) {
        return Some("not embedded");
    }
    // 6.2.11.6: a symbolic TrueType font may not name an /Encoding, and a
    // non-symbolic one may only name WinAnsi or MacRoman. A symbolic font with
    // a /Differences of its own fits neither: its codes are the producer's, and
    // a program without glyph names (post 3.0) cannot be given a cmap that
    // answers them. Ghostscript 8.5 wrote such fonts.
    let is_truetype = matches!(
        raw.get("Subtype"),
        Some(Primitive::Name(n)) if n.to_string().trim_start_matches('/') == "TrueType"
    );
    if !is_truetype {
        return None;
    }
    let flags = raw
        .get("FontDescriptor")
        .and_then(|p| p.clone().resolve(file).ok())
        .and_then(as_dict)
        .and_then(|d| match d.get("Flags") {
            Some(Primitive::Integer(i)) => Some(*i),
            _ => None,
        })
        .unwrap_or(0);
    if flags & 4 != 0 && !differences(file, raw).is_empty() {
        return Some("symbolic, but its codes come from a /Differences encoding");
    }
    None
}

/// What an annotation needs that its dictionary does not give it.
struct AnnotFix {
    /// The /F value it should carry, when that differs from what it says.
    flags: Option<i64>,
    /// The appearance to draw, when it has none.
    ap: Option<ApSpec>,
    /// It has no appearance, and not one this repair can draw.
    undrawable: bool,
}

/// A text-markup appearance, drawn from what the annotation itself says.
struct ApSpec {
    subtype: String,
    /// `/C`, or the colour a viewer would use when the file names none.
    colour: [f32; 3],
    /// `/Width` in default user space units: 0 is a hairline, so 1 when absent.
    width: f32,
    /// Eight numbers per quad: upper left, upper right, lower left, lower right.
    quads: Vec<[f32; 8]>,
}

/// `/C` wants one grey or three components; anything else is taken as unset.
fn colour_of(d: &Dictionary, fallback: [f32; 3]) -> [f32; 3] {
    let Some(Primitive::Array(items)) = d.get("C") else {
        return fallback;
    };
    let v: Vec<f32> = items
        .iter()
        .filter_map(|p| match p {
            Primitive::Integer(i) => Some(*i as f32),
            Primitive::Number(n) => Some(*n),
            _ => None,
        })
        .collect();
    match v.len() {
        1 => [v[0]; 3],
        3 => [v[0], v[1], v[2]],
        _ => fallback,
    }
}

fn number_of(p: Option<&Primitive>) -> Option<f32> {
    match p {
        Some(Primitive::Integer(i)) => Some(*i as f32),
        Some(Primitive::Number(n)) => Some(*n),
        _ => None,
    }
}

fn annotation_fix(d: &Dictionary) -> Option<AnnotFix> {
    // 12.5.1: an annotation dictionary has a /Subtype.
    let subtype = match d.get("Subtype") {
        Some(Primitive::Name(n)) => n.to_string().trim_start_matches('/').to_string(),
        _ => return None,
    };
    // Print on, Hidden, Invisible and NoView off.
    let flags = match d.get("F") {
        Some(Primitive::Integer(i)) => {
            let fixed = (*i | 4) & !(1 | 2 | 32);
            (fixed != *i).then_some(fixed)
        }
        Some(_) => None,
        None => Some(4),
    };
    let mut fix = AnnotFix { flags, ap: None, undrawable: false };
    if d.get("AP").is_none() {
        match appearance_spec(&subtype, d) {
            Some(spec) => fix.ap = Some(spec),
            None => fix.undrawable = true,
        }
    }
    if fix.flags.is_none() && fix.ap.is_none() && !fix.undrawable {
        return None;
    }
    Some(fix)
}

/// The appearance for a text-markup annotation, from its /QuadPoints. None for
/// every other kind: an empty form would erase what the original drew.
fn appearance_spec(subtype: &str, d: &Dictionary) -> Option<ApSpec> {
    if !matches!(subtype, "Highlight" | "Underline" | "StrikeOut") {
        return None;
    }
    let Primitive::Array(items) = d.get("QuadPoints")? else {
        return None;
    };
    let numbers: Vec<f32> = items
        .iter()
        .filter_map(|p| match p {
            Primitive::Integer(i) => Some(*i as f32),
            Primitive::Number(n) => Some(*n),
            _ => None,
        })
        .collect();
    let quads: Vec<[f32; 8]> = numbers
        .chunks_exact(8)
        .map(|q| {
            let mut out = [0.0f32; 8];
            out.copy_from_slice(q);
            out
        })
        .collect();
    if quads.is_empty() {
        return None;
    }
    let fallback = if subtype == "Highlight" { [1.0, 1.0, 0.0] } else { [0.0; 3] };
    let width = number_of(d.get("Width")).unwrap_or(1.0);
    Some(ApSpec {
        subtype: subtype.to_string(),
        colour: colour_of(d, fallback),
        width: if width > 0.0 { width } else { 1.0 },
        quads,
    })
}

/// A number as PDF syntax wants it: no exponent, and no trailing zeroes.
fn num(v: f32) -> String {
    let mut s = format!("{v:.3}");
    while s.contains('.') && s.ends_with('0') {
        s.pop();
    }
    if s.ends_with('.') {
        s.pop();
    }
    if s == "-0" { "0".into() } else { s }
}

/// 6.3.3: draw the appearance a text-markup annotation would otherwise leave to
/// the viewer, from the quads, colour and width the annotation states.
fn markup_appearance(file: &mut impl Updater, spec: &ApSpec) -> Result<PlainRef, String> {
    let mut xs = [f32::MAX, f32::MIN];
    let mut ys = [f32::MAX, f32::MIN];
    let grow = |x: f32, y: f32, xs: &mut [f32; 2], ys: &mut [f32; 2]| {
        xs[0] = xs[0].min(x);
        xs[1] = xs[1].max(x);
        ys[0] = ys[0].min(y);
        ys[1] = ys[1].max(y);
    };
    let mut content = String::from("q\n");
    if spec.subtype == "Highlight" {
        content.push_str(&format!(
            "{} {} {} rg\n/GS0 gs\n",
            num(spec.colour[0]),
            num(spec.colour[1]),
            num(spec.colour[2])
        ));
    } else {
        content.push_str(&format!(
            "{} {} {} RG\n{} w\n",
            num(spec.colour[0]),
            num(spec.colour[1]),
            num(spec.colour[2]),
            num(spec.width)
        ));
    }
    for q in &spec.quads {
        let (ul, ur, ll, lr) = ((q[0], q[1]), (q[2], q[3]), (q[4], q[5]), (q[6], q[7]));
        for (x, y) in [ul, ur, ll, lr] {
            grow(x, y, &mut xs, &mut ys);
        }
        if spec.subtype == "Highlight" {
            content.push_str(&format!(
                "{} {} m {} {} l {} {} l {} {} l h f\n",
                num(ul.0), num(ul.1), num(ur.0), num(ur.1),
                num(lr.0), num(lr.1), num(ll.0), num(ll.1)
            ));
        } else {
            // The bottom edge for an underline; the middle of the band for a
            // strike-out, which sits between the top and bottom edges.
            let (bottom, top) = (ll.1.min(lr.1), ul.1.max(ur.1));
            let y = if spec.subtype == "Underline" {
                bottom
            } else {
                (top + bottom) / 2.0
            };
            content.push_str(&format!(
                "{} {} m {} {} l S\n",
                num(ll.0.min(ul.0)), num(y), num(lr.0.max(ur.0)), num(y)
            ));
            grow(ll.0, y - spec.width / 2.0, &mut xs, &mut ys);
            grow(lr.0, y + spec.width / 2.0, &mut xs, &mut ys);
        }
    }
    content.push_str("Q\n");
    if xs[0] > xs[1] || ys[0] > ys[1] {
        return Err("the quads are empty".into());
    }
    let resources = if spec.subtype == "Highlight" {
        // A highlight goes over the text without hiding it.
        dict(&[(
            "ExtGState",
            Primitive::Dictionary(dict(&[(
                "GS0",
                Primitive::Dictionary(dict(&[
                    ("Type", Primitive::Name("ExtGState".into())),
                    ("BM", Primitive::Name("Multiply".into())),
                ])),
            )])),
        )])
    } else {
        dict(&[])
    };
    let bbox = [
        Primitive::Integer(xs[0].floor() as i64),
        Primitive::Integer(ys[0].floor() as i64),
        Primitive::Integer(xs[1].ceil() as i64),
        Primitive::Integer(ys[1].ceil() as i64),
    ];
    let stream = PdfStream::new_memory(
        dict(&[
            ("Type", Primitive::Name("XObject".into())),
            ("Subtype", Primitive::Name("Form".into())),
            ("FormType", Primitive::Integer(1)),
            ("BBox", Primitive::Array(bbox.to_vec())),
            ("Resources", Primitive::Dictionary(resources)),
        ]),
        content.into_bytes(),
    );
    Ok(file
        .create(Primitive::Stream(stream))
        .map_err(|e| format!("appearance: {e}"))?
        .get_ref()
        .get_inner())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn deflate(data: &[u8]) -> Result<Vec<u8>, String> {
    use std::io::Write;
    let mut encoder =
        libflate::zlib::Encoder::new(Vec::new()).map_err(|e| format!("deflate: {e}"))?;
    encoder.write_all(data).map_err(|e| format!("deflate: {e}"))?;
    encoder
        .finish()
        .into_result()
        .map_err(|e| format!("deflate: {e}"))
}

/// A ToUnicode CMap: one `<code> <utf16>` pair per code that has a character,
/// in blocks of at most 100 as the CMap syntax asks.
fn to_unicode_cmap(pairs: &[(u8, char)]) -> String {
    let mut out = String::from(
        "/CIDInit /ProcSet findresource begin\n\
         12 dict begin\n\
         begincmap\n\
         /CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n\
         /CMapName /Adobe-Identity-UCS def\n\
         /CMapType 2 def\n\
         1 begincodespacerange\n<00> <FF>\nendcodespacerange\n",
    );
    for block in pairs.chunks(100) {
        out.push_str(&format!("{} beginbfchar\n", block.len()));
        for (code, c) in block {
            // Above the BMP a character is two code units, which bfchar cannot
            // state; such a glyph keeps its name and is left unmapped.
            if (*c as u32) > 0xFFFF {
                continue;
            }
            out.push_str(&format!("<{code:02X}> <{:04X}>\n", *c as u32));
        }
        out.push_str("endbfchar\n");
    }
    out.push_str("endcmap\nCMapName currentdict /CMap defineresource pop\nend\nend\n");
    out
}

fn as_dict(p: Primitive) -> Option<Dictionary> {
    match p {
        Primitive::Dictionary(d) => Some(d),
        _ => None,
    }
}

/// A page's /Resources, following /Parent when the page inherits them.
fn resources_of(file: &impl Resolve, page: &Dictionary) -> Option<Dictionary> {
    let mut current = page.clone();
    for _ in 0..32 {
        if let Some(r) = current.get("Resources") {
            return as_dict(r.clone().resolve(file).ok()?);
        }
        let parent = as_dict(current.get("Parent")?.clone().resolve(file).ok()?)?;
        current = parent;
    }
    None
}

/// A page's resources and those of every Form XObject it can draw, depth first:
/// a font or a graphics state can be named inside a form and the rules apply to
/// it just as they do to one the page names itself.
fn resource_dicts(file: &impl Resolve, page: &Dictionary) -> Vec<Dictionary> {
    fn walk(
        file: &impl Resolve,
        resources: &Dictionary,
        depth: usize,
        seen: &mut Vec<u64>,
        out: &mut Vec<Dictionary>,
    ) {
        out.push(resources.clone());
        if depth >= 8 {
            return;
        }
        let Some(Primitive::Dictionary(xobjects)) = resources
            .get("XObject")
            .and_then(|p| p.clone().resolve(file).ok())
        else {
            return;
        };
        for (_, entry) in xobjects.iter() {
            let Primitive::Reference(target) = entry else {
                continue;
            };
            if seen.contains(&(target.id as u64)) {
                continue;
            }
            seen.push(target.id as u64);
            let Ok(Primitive::Stream(stream)) = file.resolve(*target) else {
                continue;
            };
            // 8.8: only a form carries resources; an image is a leaf.
            let is_form = matches!(
                stream.info.get("Subtype"),
                Some(Primitive::Name(n)) if n.to_string().trim_start_matches('/') == "Form"
            );
            if !is_form {
                continue;
            }
            let Some(inner) = stream
                .info
                .get("Resources")
                .and_then(|p| as_dict(p.clone().resolve(file).ok()?))
            else {
                continue;
            };
            walk(file, &inner, depth + 1, seen, out);
        }
    }
    let mut out = Vec::new();
    let Some(resources) = resources_of(file, page) else {
        return out;
    };
    walk(file, &resources, 0, &mut Vec::new(), &mut out);
    out
}

fn main() {
    let mut opts = ConvertOptions {
        keep_version: std::env::var_os("PDFA_KEEP_VERSION").is_some(),
        fontmap: Some(FontMap::bundled()),
        ..Default::default()
    };
    let mut positional = Vec::new();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--with-id" => opts.with_id = true,
            "--keep-version" | "keep-version" => opts.keep_version = true,
            "--no-fonts" => opts.fontmap = None,
            "--fonts" => match args.next() {
                Some(dir) => std::env::set_var("PDFA_FONTS", dir),
                None => {
                    eprintln!("--fonts needs a directory");
                    std::process::exit(2);
                }
            },
            "--fontmap" => match args.next() {
                Some(path) => match FontMap::load(Path::new(&path)) {
                    Ok(map) => opts.fontmap = Some(map),
                    Err(e) => {
                        eprintln!("{e}");
                        std::process::exit(2);
                    }
                },
                None => {
                    eprintln!("--fontmap needs a file");
                    std::process::exit(2);
                }
            },
            other => positional.push(other.to_string()),
        }
    }
    let (Some(input), Some(output)) = (positional.first(), positional.get(1)) else {
        eprintln!(
            "usage: pdfa_convert in.pdf out.pdf [srgb.icc] [--with-id] \
             [--fontmap map.txt] [--fonts dir] [--no-fonts] [--keep-version]"
        );
        std::process::exit(2);
    };
    let icc = positional
        .get(2)
        .cloned()
        .unwrap_or_else(|| DEFAULT_ICC.to_string());
    if let Err(e) = convert(input, output, &icc, &opts) {
        eprintln!("{input}: {e}");
        std::process::exit(1);
    }
}
