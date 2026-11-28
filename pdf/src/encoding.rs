use crate as pdf;
use crate::error::Result;
use crate::object::{DeepClone, Object, ObjectWrite, Resolve};
use crate::primitive::{Dictionary, Primitive};
use datasize::DataSize;
use istring::SmallString;
use std::collections::HashMap;

#[derive(Debug, Clone, DataSize)]
pub struct Encoding {
    pub base: BaseEncoding,
    pub differences: HashMap<u32, SmallString>,
}

#[derive(Object, ObjectWrite, Debug, Clone, Eq, PartialEq, DataSize)]
pub enum BaseEncoding {
    StandardEncoding,
    SymbolEncoding,
    MacRomanEncoding,
    WinAnsiEncoding,
    MacExpertEncoding,
    #[pdf(name = "Identity-H")]
    IdentityH,
    None,

    #[pdf(other)]
    Other(String),
}
impl Object for Encoding {
    fn from_primitive(p: Primitive, resolve: &impl Resolve) -> Result<Self> {
        match p {
            name @ Primitive::Name(_) => Ok(Encoding {
                base: BaseEncoding::from_primitive(name, resolve)?,
                differences: HashMap::new(),
            }),
            Primitive::Dictionary(mut dict) => {
                let base = match dict.remove("BaseEncoding") {
                    Some(p) => BaseEncoding::from_primitive(p, resolve)?,
                    None => BaseEncoding::None,
                };
                let mut gid = 0u32;
                let mut differences = HashMap::new();
                if let Some(p) = dict.remove("Differences") {
                    let mut valid = true;
                    for part in p.resolve(resolve)?.into_array()? {
                        match part {
                            Primitive::Integer(code) => {
                                // A differences code is a character code, 0..=255 in every
                                // real-world encoding, but tolerate larger values. A negative one
                                // is nonsense; it used to wrap around and overflow `gid` on the
                                // next name, which panicked (issue #189).
                                match u32::try_from(code) {
                                    Ok(code) => gid = code,
                                    Err(_) => {
                                        valid = false;
                                        break;
                                    }
                                }
                            }
                            Primitive::Name(name) => match gid.checked_add(1) {
                                Some(next) => {
                                    differences.insert(gid, name);
                                    gid = next;
                                }
                                None => {
                                    valid = false;
                                    break;
                                }
                            },
                            _ => bail!("Unknown part primitive in dictionary: {:?}", part),
                        }
                    }
                    if !valid {
                        // Malformed code sequence: rather than refusing the whole font, fall
                        // back to the base encoding alone.
                        differences.clear();
                    }
                }
                Ok(Encoding { base, differences })
            }
            Primitive::Reference(r) => Self::from_primitive(resolve.resolve(r)?, resolve),
            Primitive::Stream(s) => Self::from_primitive(Primitive::Dictionary(s.info), resolve),
            _ => bail!("Unknown element: {:?}", p),
        }
    }
}
impl ObjectWrite for Encoding {
    fn to_primitive(&self, update: &mut impl pdf::object::Updater) -> Result<Primitive> {
        let base = self.base.to_primitive(update)?;
        if self.differences.len() == 0 {
            Ok(base)
        } else {
            let mut list = vec![];

            let mut diff_list: Vec<_> = self.differences.iter().collect();
            diff_list.sort();
            let mut last = None;

            for &(&gid, name) in diff_list.iter() {
                if !last.map(|n| n + 1 == gid).unwrap_or(false) {
                    list.push(Primitive::Integer(gid as i64));
                }

                list.push(Primitive::Name(name.clone()));

                last = Some(gid);
            }

            let mut dict = Dictionary::new();
            dict.insert("BaseEncoding", base);
            dict.insert("Differences", Primitive::Array(list));
            Ok(Primitive::Dictionary(dict))
        }
    }
}
impl BaseEncoding {
    /// Whether this is one of the predefined CMaps in which every character
    /// code is two bytes, big-endian (9.7.5.2, Table 118, and Adobe's
    /// *Predefined CMap* list): the identity CMaps and the UCS-2 and UTF-16
    /// flavours of Adobe's Unicode CMaps, `UniJIS-UCS2-H`,
    /// `UniGB-UTF16-V`, `UniJIS2004-UTF16-HW` and friends.
    ///
    /// The UTF-8 and UTF-32 flavours (`UniJIS-UTF8-H`,
    /// `UniJISX0213-UTF32-V`) are deliberately *not* included: their codes are
    /// not two bytes long, so a two-bytes-per-code reader must not take that
    /// path for them.
    pub fn is_unicode_cmap(&self) -> bool {
        match self {
            BaseEncoding::IdentityH => true,
            BaseEncoding::Other(name) => is_unicode_cmap_name(name),
            _ => false,
        }
    }
}

/// The name test behind [`BaseEncoding::is_unicode_cmap`]: `Identity-H`,
/// `Identity-V` (9.7.5.2) or a `Uni*` CMap with a UCS-2 or UTF-16 encoding.
pub fn is_unicode_cmap_name(name: &str) -> bool {
    if name == "Identity-H" || name == "Identity-V" {
        return true;
    }
    if !name.starts_with("Uni") {
        return false;
    }
    // Uni<registry>[-<ordering>]-<encoding>-[HV] — e.g. UniJIS-UCS2-H,
    // UniCNS-UTF16-V, UniJIS2004-UTF16-HW, UniKS-UCS2-V.
    let mut parts = name.rsplit('-');
    parts.next(); // the writing mode: H, V, HW, VW
    match parts.next() {
        Some("UCS2") | Some("UTF16") => true,
        _ => false,
    }
}

impl Encoding {
    pub fn standard() -> Encoding {
        Encoding {
            base: BaseEncoding::StandardEncoding,
            differences: HashMap::new(),
        }
    }
}
impl DeepClone for Encoding {
    fn deep_clone(&self, _cloner: &mut impl pdf::object::Cloner) -> Result<Self> {
        Ok(self.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_byte_cmaps() {
        for name in [
            "Identity-H",
            "Identity-V",
            "UniJIS-UCS2-H",
            "UniGB-UCS2-V",
            "UniCNS-UTF16-H",
            "UniKS-UTF16-V",
            "UniJIS2004-UTF16-HW",
        ] {
            let enc = BaseEncoding::Other(name.to_owned());
            assert!(enc.is_unicode_cmap(), "{name} should be a two-byte CMap");
        }
    }

    #[test]
    fn variable_length_cmaps_are_not_two_byte() {
        for name in ["UniJIS-UTF8-H", "UniGB-UTF8-V", "UniJISX0213-UTF32-H"] {
            let enc = BaseEncoding::Other(name.to_owned());
            assert!(!enc.is_unicode_cmap(), "{name} is not two bytes per code");
        }
    }

    #[test]
    fn single_byte_encodings_are_not_cmaps() {
        for base in [
            BaseEncoding::StandardEncoding,
            BaseEncoding::WinAnsiEncoding,
            BaseEncoding::MacRomanEncoding,
            BaseEncoding::SymbolEncoding,
            BaseEncoding::MacExpertEncoding,
            BaseEncoding::None,
            BaseEncoding::Other("Uni".to_owned()),
            BaseEncoding::Other("Nonsense-H".to_owned()),
        ] {
            assert!(!base.is_unicode_cmap(), "{base:?} is single byte");
        }
    }
}

/// The PDFDocEncoding character set, Table D.2 (ISO 32000-1) / D.3 (ISO 32000-2).
///
/// Text strings (7.9.2.2) are either UTF-16BE with a `FE FF` byte order mark or,
/// with no mark, PDFDocEncoding. The code points it leaves undefined (0x7f, 0x9f)
/// are mapped to U+FFFD. Note that this is *not* Windows-1252, which differs in
/// 0x18..=0x1f and throughout 0x80..=0x9f.
pub const PDF_DOC_ENCODING: [char; 256] = [
    '\u{0}', '\u{1}', '\u{2}', '\u{3}', '\u{4}', '\u{5}', '\u{6}', '\u{7}',
    '\u{8}', '\u{9}', '\u{a}', '\u{b}', '\u{c}', '\u{d}', '\u{e}', '\u{f}',
    '\u{10}', '\u{11}', '\u{12}', '\u{13}', '\u{14}', '\u{15}', '\u{16}', '\u{17}',
    '\u{2d8}', '\u{2c7}', '\u{2c6}', '\u{2d9}', '\u{2dd}', '\u{2db}', '\u{2da}', '\u{2dc}',
    ' ', '!', '"', '#', '$', '%', '&', '\'',
    '(', ')', '*', '+', ',', '-', '.', '/',
    '0', '1', '2', '3', '4', '5', '6', '7',
    '8', '9', ':', ';', '<', '=', '>', '?',
    '@', 'A', 'B', 'C', 'D', 'E', 'F', 'G',
    'H', 'I', 'J', 'K', 'L', 'M', 'N', 'O',
    'P', 'Q', 'R', 'S', 'T', 'U', 'V', 'W',
    'X', 'Y', 'Z', '[', '\'', ']', '^', '_',
    '`', 'a', 'b', 'c', 'd', 'e', 'f', 'g',
    'h', 'i', 'j', 'k', 'l', 'm', 'n', 'o',
    'p', 'q', 'r', 's', 't', 'u', 'v', 'w',
    'x', 'y', 'z', '{', '|', '}', '~', '\u{fffd}',
    '\u{2022}', '\u{2020}', '\u{2021}', '\u{2026}', '\u{2014}', '\u{2013}', '\u{192}', '\u{2044}',
    '\u{2039}', '\u{203a}', '\u{2212}', '\u{2030}', '\u{201e}', '\u{201c}', '\u{201d}', '\u{2018}',
    '\u{2019}', '\u{201a}', '\u{2122}', '\u{fb01}', '\u{fb02}', '\u{141}', '\u{152}', '\u{160}',
    '\u{178}', '\u{17d}', '\u{131}', '\u{142}', '\u{153}', '\u{161}', '\u{17e}', '\u{fffd}',
    '\u{20ac}', '\u{a1}', '\u{a2}', '\u{a3}', '\u{a4}', '\u{a5}', '\u{a6}', '\u{a7}',
    '\u{a8}', '\u{a9}', '\u{aa}', '\u{ab}', '\u{ac}', '\u{ad}', '\u{ae}', '\u{af}',
    '\u{b0}', '\u{b1}', '\u{b2}', '\u{b3}', '\u{b4}', '\u{b5}', '\u{b6}', '\u{b7}',
    '\u{b8}', '\u{b9}', '\u{ba}', '\u{bb}', '\u{bc}', '\u{bd}', '\u{be}', '\u{bf}',
    '\u{c0}', '\u{c1}', '\u{c2}', '\u{c3}', '\u{c4}', '\u{c5}', '\u{c6}', '\u{c7}',
    '\u{c8}', '\u{c9}', '\u{ca}', '\u{cb}', '\u{cc}', '\u{cd}', '\u{ce}', '\u{cf}',
    '\u{d0}', '\u{d1}', '\u{d2}', '\u{d3}', '\u{d4}', '\u{d5}', '\u{d6}', '\u{d7}',
    '\u{d8}', '\u{d9}', '\u{da}', '\u{db}', '\u{dc}', '\u{dd}', '\u{de}', '\u{df}',
    '\u{e0}', '\u{e1}', '\u{e2}', '\u{e3}', '\u{e4}', '\u{e5}', '\u{e6}', '\u{e7}',
    '\u{e8}', '\u{e9}', '\u{ea}', '\u{eb}', '\u{ec}', '\u{ed}', '\u{ee}', '\u{ef}',
    '\u{f0}', '\u{f1}', '\u{f2}', '\u{f3}', '\u{f4}', '\u{f5}', '\u{f6}', '\u{f7}',
    '\u{f8}', '\u{f9}', '\u{fa}', '\u{fb}', '\u{fc}', '\u{fd}', '\u{fe}', '\u{ff}',
];

/// Decode a text string that carries no byte order mark, i.e. one in PDFDocEncoding.
pub fn pdf_doc_encoding_string(data: &[u8]) -> String {
    data.iter().map(|&b| PDF_DOC_ENCODING[b as usize]).collect()
}
