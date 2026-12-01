# pdf_extract

High level image extraction for the [`pdf`](../pdf) crate.

`pdf` stops where the PDF format stops: it hands out the sample bytes of an
image (`ImageXObject::raw_image_data` / `image_data`) and the container filter
that is still applied (`DCTDecode`, `JPXDecode`, `JBIG2Decode`,
`CCITTFaxDecode`). Everything above that — finding the images of a document,
keeping them alive past the borrow of the file, turning packed samples into
pixels, writing a file — is this crate.

```rust
use pdf::file::FileOptions;

let file = FileOptions::cached().open("input.pdf")?;
let images = pdf_extract::document_images(&file.resolver(), file.pages())?;

for (i, image) in images.iter().enumerate() {
    println!("{}: {}x{} {:?}", image.file_name(i), image.width, image.height, image.format());
    image.write_to(&file.resolver(), format!("out/{}", image.file_name(i)))?;
}
```

## What it does

* walks the pages of a document, following form XObjects (recursively,
  depth-limited) and inline images in content streams;
* returns an owned [`ExtractedImage`] per image, holding either the untouched
  container bytes (JPEG, JPEG 2000, JBIG2, CCITT G4 — no re-encoding, no
  quality loss) or the decoded samples;
* decodes on demand: `to_rgba8` for any supported colour space, `to_png` /
  `write_to` for a file.

## What it does not do

* colour management: ICC profiles are treated as (Gray|RGB|CMYK) by component
  count, `CalRGB`/`CalGray`/`CalCMYK` like their device counterparts, and
  `Lab` is rejected. `Separation`/`DeviceN` go through their tint transform to
  the alternate space.
* JPEG 2000 / JBIG2 decoding needs a decoder installed into `pdf` via
  `pdf::enc::set_jpx_decoder` / `set_jbig2_decoder`; without one, `to_rgba8`
  on such an image is an error, but the container bytes are still extractable.
* rendering: there is no page rasterisation here, and an image is returned as
  stored — its placement, clipping and the transformation matrix in the
  content stream are not applied.
