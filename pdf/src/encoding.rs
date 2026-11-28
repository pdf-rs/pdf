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
