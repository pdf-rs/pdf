//! pdf-rs/pdf#117: a text string with no byte order mark is PDFDocEncoding,
//! not UTF-8 (7.9.2.2, Annex D), so bytes above 0x7f must not come back as
//! U+FFFD and must not be read as Windows-1252 either.
//!
//! `pdfdoc-117.pdf` is a 476-byte document whose `/Info` is
//! `/Title (Gr\344\337e aus K\366ln) /Author (M\374ller \223zitat\224)`:
//! 0xe4, 0xdf, 0xf6 are Latin-1 in PDFDocEncoding, while 0x93/0x94 are the fi
//! and fl ligatures there — Windows-1252 would make them curly quotes.

use pdf::file::FileOptions;
use pdf::primitive::PdfString;

const PDF: &[u8] = include_bytes!("resources/pdfdoc-117.pdf");

#[test]
fn pdfdocencoding_info_strings() {
    let file = FileOptions::cached().load(PDF).expect("parse");
    let info = file.trailer.info_dict.as_ref().expect("info");

    let title = info.title.as_ref().expect("title");
    assert_eq!(title.as_bytes(), b"Gr\xe4\xdfe aus K\xf6ln");
    assert_eq!(title.to_string().unwrap(), "Gr\u{00e4}\u{00df}e aus K\u{00f6}ln");
    assert_eq!(title.to_string_lossy(), "Gr\u{00e4}\u{00df}e aus K\u{00f6}ln");

    let author = info.author.as_ref().expect("author");
    assert_eq!(author.to_string().unwrap(), "M\u{00fc}ller \u{fb01}zitat\u{fb02}");
    assert_eq!(author.to_string_lossy(), "M\u{00fc}ller \u{fb01}zitat\u{fb02}");
}

#[test]
fn pdfdocencoding_special_code_points() {
    // 0x80..=0x9f are PDFDocEncoding's own block, not Windows-1252's.
    let cases: &[(u8, char)] = &[
        (0x80, '\u{2022}'), // bullet
        (0x84, '\u{2014}'), // emdash
        (0x8d, '\u{201c}'), // quotedblleft
        (0x8e, '\u{201d}'), // quotedblright
        (0x92, '\u{2122}'), // trademark
        (0x95, '\u{0141}'), // Lslash
        (0x9a, '\u{0131}'), // dotlessi
        (0xa0, '\u{20ac}'), // Euro
        (0xe4, '\u{00e4}'), // adieresis
    ];
    for &(byte, expect) in cases {
        let s = PdfString::new([b'x', byte].as_slice().into());
        assert_eq!(s.to_string().unwrap(), format!("x{expect}"), "byte {byte:#04x}");
    }
    // 0x7f and 0x9f are undefined: U+FFFD, never a panic or a silent drop.
    for byte in [0x7f, 0x9f] {
        let s = PdfString::new([byte].as_slice().into());
        assert_eq!(s.to_string_lossy(), "\u{fffd}", "byte {byte:#04x}");
    }
}

#[test]
fn utf16be_and_utf8_byte_order_marks() {
    let utf16 = PdfString::new([0xfe, 0xff, 0x00, 0x47, 0x00, 0x72, 0x00, 0xfc].as_slice().into());
    assert_eq!(utf16.to_string().unwrap(), "Gr\u{00fc}");

    let utf8 = PdfString::new([0xef, 0xbb, 0xbf, b'G', b'r', 0xc3, 0xbc].as_slice().into());
    assert_eq!(utf8.to_string().unwrap(), "Gr\u{00fc}");
    assert_eq!(utf8.to_string_lossy(), "Gr\u{00fc}");
}
