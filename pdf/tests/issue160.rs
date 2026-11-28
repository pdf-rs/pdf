//! pdf-rs/pdf#160: an xref stream whose `/Size` is smaller than the highest
//! object number its own `/Index` describes.
//!
//! The attached file (`xref-size-160.pdf`, encrypted, user password
//! `userpassword`) has `/Size 27` but `/Index [0 4 5 2 8 5 14 13 28 2]`, so the
//! last subsection names objects 28 and 29 — the `/Encrypt` dictionary and the
//! xref stream itself. Object 29 is therefore at index 29 of a table that used
//! to be allocated from `/Size` and had 27 slots, and loading failed with
//! `UnspecifiedXRefEntry { id: 28 }`.

use pdf::file::FileOptions;
use pdf::object::{PlainRef, Resolve};
use pdf::primitive::Primitive;

const PDF: &[u8] = include_bytes!("resources/xref-size-160.pdf");

#[test]
fn xref_stream_size_too_small() {
    let file = FileOptions::cached()
        .password(b"userpassword")
        .load(PDF)
        .expect("xref stream with /Size < last /Index entry must load");

    assert_eq!(file.num_pages(), 1);
    assert!(file.trailer.encrypt_dict.is_some(), "file is encrypted");

    // 28: the /Encrypt dictionary, past the declared /Size. (Object 29, the
    // xref stream itself, has to be read without decryption — 7.5.8.3 — which
    // is a separate matter, so it is not resolved here.)
    assert!(
        matches!(
            file.resolver().resolve(PlainRef { id: 28, gen: 0 }),
            Ok(Primitive::Dictionary(_))
        ),
        "object 28 should be the /Encrypt dictionary"
    );

    // A page still draws: its resources and fonts resolve.
    let page = file.get_page(0).expect("page 0");
    let res = page.resources().expect("page resources");
    assert!(!res.fonts.is_empty(), "page has fonts");
}
