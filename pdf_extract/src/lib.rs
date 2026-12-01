//! High level image extraction for the [`pdf`] crate.
//!
//! [`pdf`] stops where the PDF format stops: it hands out the sample bytes of
//! an image ([`ImageXObject::raw_image_data`](pdf::object::ImageXObject::raw_image_data))
//! and the container filter that is still applied (`DCTDecode`, `JPXDecode`,
//! `JBIG2Decode`, `CCITTFaxDecode`). Anything a caller actually wants — which
//! images a document has, an image that outlives the borrow of the file, its
//! pixels in a format everyone understands — is this crate.
//!
//! ```no_run
//! use pdf::file::FileOptions;
//!
//! # fn main() -> Result<(), pdf::error::PdfError> {
//! let file = FileOptions::cached().open("input.pdf")?;
//! let images = pdf_extract::document_images(&file.resolver(), file.pages())?;
//!
//! for (i, image) in images.iter().enumerate() {
//!     println!("{}: {}x{} {:?}", image.file_name(i), image.width, image.height, image.format());
//!     image.write_to(&file.resolver(), format!("out/{}", image.file_name(i)))?;
//! }
//! # Ok(())
//! # }
//! ```
//!
//! An image is returned as stored. Placement, clipping and the current
//! transformation matrix in the content stream are not applied, and a stencil
//! `/Mask` is ignored.
use std::path::Path;
use std::sync::Arc;

use pdf::enc::{
    dct_decode, fax_decode, flate_decode, jbig2_decode, jpx_decode, StreamFilter,
};
use pdf::error::{PdfError, Result};
use pdf::object::{ColorSpace, Resolve};
use pdf::primitive::Name;

mod extract;
mod pixels;

pub use extract::{document_images, page_images};

/// Shorthand for `PdfError::Other`.
pub(crate) fn fail(msg: impl Into<String>) -> PdfError {
    PdfError::Other { msg: msg.into() }
}

/// The container an image is stored in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    /// `DCTDecode` — a complete JPEG file.
    Jpeg,
    /// `JPXDecode` — JPEG 2000.
    Jpeg2000,
    /// `JBIG2Decode` — needs the decoder `pdf` may have to be given.
    Jbig2,
    /// `CCITTFaxDecode` — group 4 fax data, one bit per pixel.
    CcittFax,
    /// Not a container: the samples themselves, one or more components each,
    /// packed tightly and padded to a byte boundary per row.
    Raw,
}

impl Format {
    pub fn mime(self) -> &'static str {
        match self {
            Format::Jpeg => "image/jpeg",
            Format::Jpeg2000 => "image/jp2",
            Format::Jbig2 => "image/x-jbig2",
            Format::CcittFax => "image/g4",
            // `to_png` is the only way such an image ever leaves this crate.
            Format::Raw => "image/png",
        }
    }

    /// The extension matching [`Format::mime`].
    pub fn extension(self) -> &'static str {
        match self {
            Format::Jpeg => "jpg",
            Format::Jpeg2000 => "jp2",
            Format::Jbig2 => "jbig2",
            Format::CcittFax => "g4",
            Format::Raw => "png",
        }
    }

    /// `true` when the bytes are a file of this format, as opposed to samples
    /// that still have to be turned into one.
    pub fn is_container(self) -> bool {
        self != Format::Raw
    }
}

/// Where an image's bytes stand between the file and the screen.
#[derive(Debug, Clone)]
pub enum ImageData {
    /// The container is untouched; `filter` is what turns it into samples.
    Encoded {
        format: Format,
        filter: StreamFilter,
        bytes: Arc<[u8]>,
    },
    /// Samples: `width * height * components` values of
    /// `bits_per_component` bits, most significant bit first, each row padded
    /// to a whole byte.
    Samples(Arc<[u8]>),
}

/// One image of a document, owned and independent of the file it came from.
#[derive(Debug, Clone)]
pub struct ExtractedImage {
    /// The 0-based index of the page the image was found on.
    pub page: u32,
    /// The name in the page's (or form's) `/XObject` dictionary; `None` for an
    /// inline image.
    pub name: Option<Name>,
    pub width: u32,
    pub height: u32,
    /// Bits per sample and component, as the image dict says. Meaningless for
    /// data that is still encoded; `to_rgba8` knows what a decoder produces.
    pub bits_per_component: u8,
    /// The colour space of the samples. Stencil image masks (see
    /// [`ExtractedImage::image_mask`]) are `DeviceGray`.
    pub color_space: ColorSpace,
    /// `/ImageMask`: the samples are a stencil (1 bit per pixel, 0 paints).
    pub image_mask: bool,
    /// `/Decode`, applied by `to_rgba8`.
    pub decode: Option<Vec<f32>>,
    pub data: ImageData,
    /// `/SMask`: the soft mask of this image, if it had one.
    pub soft_mask: Option<Box<ExtractedImage>>,
}

/// Straight (non-premultiplied) RGBA8 pixels, top row first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RgbaImage {
    pub width: u32,
    pub height: u32,
    /// `width * height * 4` bytes.
    pub data: Vec<u8>,
}

impl RgbaImage {
    pub fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
        let i = (y as usize * self.width as usize + x as usize) * 4;
        match self.data.get(i..i + 4) {
            Some(p) => [p[0], p[1], p[2], p[3]],
            None => [0, 0, 0, 0],
        }
    }
}

impl ExtractedImage {
    pub fn format(&self) -> Format {
        match self.data {
            ImageData::Encoded { format, .. } => format,
            ImageData::Samples(_) => Format::Raw,
        }
    }

    pub fn mime(&self) -> &'static str {
        self.format().mime()
    }

    pub fn extension(&self) -> &'static str {
        self.format().extension()
    }

    /// `true` when the bytes are a complete file already and [`Self::write_to`]
    /// copies them out verbatim instead of re-encoding.
    pub fn is_encoded(&self) -> bool {
        self.format().is_container()
    }

    /// The number of samples per pixel.
    pub fn components(&self) -> Result<usize> {
        if self.image_mask {
            Ok(1)
        } else {
            pixels::components(&self.color_space)
        }
    }

    /// The size the samples should have, in bytes (rows padded to a byte).
    pub fn expected_sample_len(&self) -> Result<usize> {
        let components = self.components()?;
        let row_bits = self.width as usize * components * self.bits_per_component as usize;
        Ok(row_bits.div_ceil(8) * self.height as usize)
    }

    /// The sample bytes, decoding the container if there is one.
    pub fn samples(&self, resolve: &impl Resolve) -> Result<Arc<[u8]>> {
        match self.data {
            ImageData::Samples(ref samples) => Ok(samples.clone()),
            ImageData::Encoded {
                ref filter,
                ref bytes,
                ..
            } => Ok(decode_filter(filter, bytes, resolve)?.into()),
        }
    }

    /// Decode to 8 bits per channel RGBA, honouring `/Decode`, indexed
    /// palettes, image masks and (when it is the same size) the soft mask.
    pub fn to_rgba8(&self, resolve: &impl Resolve) -> Result<RgbaImage> {
        let samples = self.samples(resolve)?;
        let layout = pixels::Layout {
            width: self.width,
            height: self.height,
            bits: self.bits_per_component,
            color_space: &self.color_space,
            image_mask: self.image_mask,
            decode: self.decode.as_deref(),
        };
        let data = pixels::to_rgba8(&layout, &samples)?;
        let mut image = RgbaImage {
            width: self.width,
            height: self.height,
            data,
        };

        if let Some(mask) = self.soft_mask.as_deref() {
            if mask.width == image.width && mask.height == image.height {
                let mask = mask.to_rgba8(resolve)?;
                // a soft mask is a single channel: the gray level is coverage.
                for (px, m) in image
                    .data
                    .chunks_exact_mut(4)
                    .zip(mask.data.chunks_exact(4))
                {
                    px[3] = ((px[3] as u32 * m[0] as u32) / 255) as u8;
                }
            } else {
                log::warn!(
                    "soft mask {}x{} does not match image {}x{}; ignoring it",
                    mask.width,
                    mask.height,
                    image.width,
                    image.height
                );
            }
        }
        Ok(image)
    }

    /// Encode to PNG (RGBA8).
    pub fn to_png(&self, resolve: &impl Resolve) -> Result<Vec<u8>> {
        let image = self.to_rgba8(resolve)?;
        encode_png(&image)
    }

    /// Write the image: containers are copied out untouched (a JPEG stays a
    /// JPEG), samples are written as PNG.
    pub fn write_to(&self, resolve: &impl Resolve, path: impl AsRef<Path>) -> Result<()> {
        let path = path.as_ref();
        let data = match self.data {
            ImageData::Encoded { ref bytes, .. } => bytes.to_vec(),
            ImageData::Samples(_) => self.to_png(resolve)?,
        };
        std::fs::write(path, &data)
            .map_err(|e| fail(format!("could not write {}: {}", path.display(), e)))
    }

    /// A stable suggested file name: `page0007-03-Im1.jpg`.
    ///
    /// `seq` is the 1-based position within the page, so a caller that walks
    /// the images of a page in order gets distinct names.
    pub fn file_name(&self, seq: usize) -> String {
        let name: String = match self.name {
            Some(ref n) => n
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
                .collect(),
            None => "inline".to_string(),
        };
        format!(
            "page{:04}-{:02}-{}.{}",
            self.page + 1,
            seq,
            name,
            self.extension()
        )
    }
}

fn decode_filter(filter: &StreamFilter, data: &[u8], resolve: &impl Resolve) -> Result<Vec<u8>> {
    match filter {
        StreamFilter::DCTDecode(params) => dct_decode(data, params, resolve.options()),
        StreamFilter::JPXDecode => jpx_decode(data),
        StreamFilter::JBIG2Decode(params) => {
            let globals = match params.globals {
                Some(ref stream) => stream.data(resolve)?,
                None => Arc::<[u8]>::from(&[][..]),
            };
            jbig2_decode(data, &globals)
        }
        StreamFilter::CCITTFaxDecode(params) => fax_decode(data, params, resolve.options()),
        StreamFilter::FlateDecode(params) => flate_decode(data, params, resolve.options()),
        other => Err(fail(format!(
            "cannot decode a {:?} filter, only containers",
            other
        ))),
    }
}

fn encode_png(image: &RgbaImage) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, image.width, image.height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder
            .write_header()
            .map_err(|e| fail(format!("png: {}", e)))?;
        writer
            .write_image_data(&image.data)
            .map_err(|e| fail(format!("png: {}", e)))?;
    }
    Ok(out)
}
