//! pdf-rs/pdf#312: an `/Encrypt` dictionary written straight into the trailer
//! instead of as a reference.
//!
//! ISO 32000-1 7.5.5 allows both, `/Encrypt 12 0 R` and
//! `/Encrypt <</Filter/Standard/R 6/V 5 ...>>` name the same thing. MuPDF
//! (`mutool clean -E aes-256`, PyMuPDF) writes the second, and it used to fail
//! in `Trailer::from_primitive`, which read the entry as an `RcRef<CryptDict>`
//! and asked for a reference:
//!
//! ```text
//! FromPrimitive { typ: "Option < RcRef < CryptDict > >", field: "encrypt_dict",
//!                 source: UnexpectedPrimitive { expected: "Reference", found: "Dictionary" } }
//! ```
//!
//! The fixture is one page of text, AES-256 (`/V 5`, `/R 6`), user password
//! empty — so a reader that asks for no password has to decrypt it. It was
//! written by PyMuPDF 1.28:
//!
//! ```python
//! doc = pymupdf.open()
//! page = doc.new_page()
//! page.insert_text((72, 72), "encrypted by MuPDF, direct /Encrypt", fontsize=12)
//! doc.save("direct-encrypt-312.pdf",
//!          encryption=pymupdf.PDF_ENCRYPT_AES_256, owner_pw="owner", user_pw="")
//! ```

use pdf::file::FileOptions;
use pdf::object::MaybeRef;

const PDF: &[u8] = include_bytes!("resources/direct-encrypt-312.pdf");

#[test]
fn direct_encrypt_dictionary_in_trailer() {
    let file = FileOptions::cached()
        .load(PDF)
        .expect("a direct /Encrypt dictionary must load like an indirect one");

    // The entry is kept as it was written: inline, not wrapped in a reference.
    match &file.trailer.encrypt_dict {
        Some(MaybeRef::Direct(_)) => {}
        Some(MaybeRef::Indirect(_)) => panic!("/Encrypt is inline in this file"),
        None => panic!("the file is encrypted"),
    }

    // The point of reading it: a page decrypts. A wrong key gives bytes that
    // fail to inflate or parse, so decoding the content stream is the check.
    assert_eq!(file.num_pages(), 1);
    let page = file.get_page(0).expect("page 0");
    let resolver = file.resolver();
    let contents = page.contents.as_ref().expect("page contents");
    let ops = contents.operations(&resolver).expect("content stream decrypts and parses");
    assert!(!ops.is_empty(), "the page holds a text object");

    let resources = page.resources().expect("page resources");
    assert!(!resources.fonts.is_empty(), "the page names a font");
}
