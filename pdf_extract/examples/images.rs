//! List the images of a PDF, and write them out when given a directory.
//!
//! ```text
//! cargo run -p pdf_extract --example images -- file.pdf [out-dir]
//! ```

use std::path::PathBuf;

fn main() -> Result<(), pdf::error::PdfError> {
    let mut args = std::env::args().skip(1);
    let input = match args.next() {
        Some(path) => PathBuf::from(path),
        None => {
            eprintln!("usage: images <file.pdf> [out-dir]");
            std::process::exit(2);
        }
    };
    let out_dir = args.next().map(PathBuf::from);

    let file = pdf::file::FileOptions::cached().open(&input)?;
    let images = pdf_extract::document_images(&file.resolver(), file.pages())?;
    println!("{} pages, {} images", file.num_pages(), images.len());

    if let Some(ref dir) = out_dir {
        std::fs::create_dir_all(dir).unwrap_or_else(|e| panic!("{}: {}", dir.display(), e));
    }

    for (i, image) in images.iter().enumerate() {
        println!(
            "{}  {}x{}  {:?} ({})",
            image.file_name(i + 1),
            image.width,
            image.height,
            image.format(),
            image.mime()
        );
        if let Some(ref dir) = out_dir {
            let path = dir.join(image.file_name(i + 1));
            image.write_to(&file.resolver(), &path)?;
        }
    }
    Ok(())
}
