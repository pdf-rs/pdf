//! End-to-end tests against the sample files of the workspace.

use pdf::file::FileOptions;
use pdf_extract::{document_images, ExtractedImage, Format, ImageData};

fn path(name: &str) -> String {
    format!("{}/../files/{}", env!("CARGO_MANIFEST_DIR"), name)
}

fn extract(name: &str) -> Vec<ExtractedImage> {
    let file = FileOptions::cached()
        .open(path(name))
        .unwrap_or_else(|e| panic!("{}: {}", name, e));
    let images =
        document_images(&file.resolver(), file.pages()).unwrap_or_else(|e| panic!("{}: {}", name, e));
    images
}

#[test]
fn jpeg_passthrough_keeps_the_file() {
    let images = extract("jpeg.pdf");
    assert!(!images.is_empty(), "no images in jpeg.pdf");
    let jpeg = images
        .iter()
        .find(|i| i.format() == Format::Jpeg)
        .expect("no JPEG image in jpeg.pdf");
    match jpeg.data {
        ImageData::Encoded { ref bytes, .. } => {
            assert_eq!(&bytes[..2], &[0xFF, 0xD8], "not a JPEG");
            assert_eq!(
                &bytes[bytes.len() - 2..],
                &[0xFF, 0xD9],
                "jpeg is cut short"
            );
        }
        _ => panic!("a DCTDecode image should stay encoded"),
    }
    assert_eq!(jpeg.mime(), "image/jpeg");
    assert!(jpeg.file_name(1).ends_with(".jpg"), "{}", jpeg.file_name(1));
}

#[test]
fn every_image_decodes() {
    for name in ["jpeg.pdf", "lossless.pdf", "ep.pdf", "ep2.pdf"] {
        let file = FileOptions::cached().open(path(name)).unwrap();
        let images = document_images(&file.resolver(), file.pages()).unwrap();
        assert!(!images.is_empty(), "{}: no images at all", name);
        for image in &images {
            let rgba = image
                .to_rgba8(&file.resolver())
                .unwrap_or_else(|e| panic!("{}: {}: {}", name, image.file_name(1), e));
            assert_eq!(rgba.width, image.width);
            assert_eq!(rgba.height, image.height);
            assert_eq!(
                rgba.data.len(),
                image.width as usize * image.height as usize * 4
            );
            let transparent = rgba.data.chunks_exact(4).filter(|p| p[3] != 255).count();
            assert!(
                transparent == 0 || image.soft_mask.is_some(),
                "{}: {} has transparency but no soft mask",
                name,
                image.file_name(1)
            );
        }
    }
}

#[test]
fn png_is_a_png() {
    let file = FileOptions::cached().open(path("lossless.pdf")).unwrap();
    let images = document_images(&file.resolver(), file.pages()).unwrap();
    let image = images.first().expect("no images in lossless.pdf");
    let png = image.to_png(&file.resolver()).unwrap();
    assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
    assert!(image.file_name(1).ends_with(".png"));
}

#[test]
fn write_to_disk() {
    let file = FileOptions::cached().open(path("ep.pdf")).unwrap();
    let images = document_images(&file.resolver(), file.pages()).unwrap();
    let image = images.first().expect("no images in ep.pdf");
    let dir = std::env::temp_dir().join("pdf_extract_write_to_disk");
    std::fs::create_dir_all(&dir).unwrap();
    let out = dir.join(image.file_name(1));
    image.write_to(&file.resolver(), &out).unwrap();
    let written = std::fs::read(&out).unwrap();
    assert_eq!(&written[..8], b"\x89PNG\r\n\x1a\n");
    std::fs::remove_file(&out).unwrap();
}

#[test]
fn page_images_match_document_images() {
    let file = FileOptions::cached().open(path("ep.pdf")).unwrap();
    let all = document_images(&file.resolver(), file.pages()).unwrap();
    let mut per_page = Vec::new();
    for (i, page) in file.pages().enumerate() {
        per_page
            .extend(pdf_extract::page_images(&file.resolver(), &page.unwrap(), i as u32).unwrap());
    }
    assert_eq!(all.len(), per_page.len());
    for (a, b) in all.iter().zip(&per_page) {
        assert_eq!(a.page, b.page);
        assert_eq!(a.width, b.width);
    }
}
