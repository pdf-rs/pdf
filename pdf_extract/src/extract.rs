//! Walking a document for its images.

use pdf::content::{FormXObject, Op};
use pdf::enc::StreamFilter;
use pdf::error::Result;
use pdf::object::{
    ColorSpace, ImageDict, ImageXObject, Page, PageRc, PlainRef, Resolve, Resources, XObject,
};
use pdf::primitive::Name;

use crate::{fail, ExtractedImage, Format, ImageData};

/// How deep form XObjects may nest before we call it a cycle.
const MAX_FORM_DEPTH: u32 = 8;

/// Every image of every page, in document order.
///
/// An image that is used on several pages is reported once per page: what a
/// page shows is what a caller of this function wants to write out.
///
/// ```no_run
/// # fn main() -> Result<(), pdf::error::PdfError> {
/// let file = pdf::file::FileOptions::cached().open("input.pdf")?;
/// let images = pdf_extract::document_images(&file.resolver(), file.pages())?;
/// # let _ = images;
/// # Ok(())
/// # }
/// ```
pub fn document_images<R: Resolve>(
    resolve: &R,
    pages: impl Iterator<Item = Result<PageRc>>,
) -> Result<Vec<ExtractedImage>> {
    let mut walker = Walker::new(resolve);
    for (index, page) in pages.enumerate() {
        let page = page?;
        walker.page(&page, index as u32)?;
    }
    Ok(walker.images)
}

/// Every image of one page, in a stable order (by resource name, then inline
/// images in content stream order).
pub fn page_images<R: Resolve>(
    resolve: &R,
    page: &Page,
    page_index: u32,
) -> Result<Vec<ExtractedImage>> {
    let mut walker = Walker::new(resolve);
    walker.page(page, page_index)?;
    Ok(walker.images)
}

struct Walker<'a, R: Resolve> {
    resolve: &'a R,
    page: u32,
    images: Vec<ExtractedImage>,
    /// forms we are inside of right now, to stop a self-referencing form
    form_stack: Vec<PlainRef>,
}

impl<'a, R: Resolve> Walker<'a, R> {
    fn new(resolve: &'a R) -> Self {
        Walker {
            resolve,
            page: 0,
            images: Vec::new(),
            form_stack: Vec::new(),
        }
    }

    fn page(&mut self, page: &Page, index: u32) -> Result<()> {
        self.page = index;
        let resources = page.resources()?.data().clone();
        self.resources(&resources, 0)?;
        if let Some(ref contents) = page.contents {
            let ops = contents.operations(self.resolve)?;
            self.ops(&ops, &resources)?;
        }
        Ok(())
    }

    /// The images of a resource dictionary, in name order.
    fn resources(&mut self, resources: &Resources, depth: u32) -> Result<()> {
        let mut names: Vec<Name> = resources.xobjects.keys().cloned().collect();
        names.sort();
        for name in names {
            let reference = match resources.xobjects.get(&name) {
                Some(r) => *r,
                None => continue,
            };
            let xobject = self.resolve.get(reference)?;
            match &*xobject {
                XObject::Image(image) => {
                    let extracted = self.image(Some(name), image, resources)?;
                    self.images.push(extracted);
                }
                XObject::Form(form) => {
                    let id = reference.get_inner();
                    if self.form_stack.contains(&id) {
                        log::warn!("form XObject used inside itself: {:?}", id);
                        continue;
                    }
                    self.form(id, form, resources, depth)?;
                }
                XObject::Postscript(_) => {}
            }
        }
        Ok(())
    }

    fn form(
        &mut self,
        id: PlainRef,
        form: &FormXObject,
        parent: &Resources,
        depth: u32,
    ) -> Result<()> {
        if depth >= MAX_FORM_DEPTH {
            log::warn!("form XObjects nested deeper than {}; giving up", MAX_FORM_DEPTH);
            return Ok(());
        }
        self.form_stack.push(id);
        let result = (|| {
            let own = form.stream.info.info.resources.as_ref().map(|r| r.data().clone());
            let resources = own.as_deref().unwrap_or(parent);
            let ops = form.operations(self.resolve)?;
            self.ops(&ops, resources)?;
            // a form's own resources are walked in addition to what its
            // content stream references: an unused image is still an image.
            if own.is_some() {
                self.resources(resources, depth + 1)?;
            }
            Ok(())
        })();
        self.form_stack.pop();
        result
    }

    fn ops(&mut self, ops: &[Op], resources: &Resources) -> Result<()> {
        for op in ops {
            if let Op::InlineImage { ref image } = *op {
                let extracted = self.image(None, image, resources)?;
                self.images.push(extracted);
            }
        }
        Ok(())
    }

    fn image(
        &mut self,
        name: Option<Name>,
        image: &ImageXObject,
        resources: &Resources,
    ) -> Result<ExtractedImage> {
        let dict: &ImageDict = image;
        let (raw, filter) = image.raw_image_data(self.resolve)?;

        let data = match filter {
            None => ImageData::Samples(raw),
            // flate is not a container: it is only how the samples were stored.
            Some(StreamFilter::FlateDecode(_)) => {
                ImageData::Samples(image.image_data(self.resolve)?)
            }
            Some(f) => {
                let format = match f {
                    StreamFilter::DCTDecode(_) => Format::Jpeg,
                    StreamFilter::JPXDecode => Format::Jpeg2000,
                    StreamFilter::JBIG2Decode(_) => Format::Jbig2,
                    StreamFilter::CCITTFaxDecode(_) => Format::CcittFax,
                    other => {
                        return Err(fail(format!(
                            "image stream ends in an unexpected filter: {:?}",
                            other
                        )));
                    }
                };
                ImageData::Encoded {
                    format,
                    filter: f.clone(),
                    bytes: raw,
                }
            }
        };

        let color_space = match dict.color_space {
            Some(ref cs) => colorspace(cs, resources, 0)?,
            None => ColorSpace::DeviceGray,
        };
        let bits_per_component = dict
            .bits_per_component
            .unwrap_or(if dict.image_mask { 1 } else { 8 })
            .clamp(1, 16) as u8;

        let soft_mask = match dict.smask {
            Some(reference) => {
                let stream = self.resolve.get(reference)?;
                let mask = ImageXObject {
                    inner: (*stream).clone(),
                };
                Some(Box::new(self.image(None, &mask, resources)?))
            }
            None => None,
        };

        Ok(ExtractedImage {
            page: self.page,
            name,
            width: dict.width,
            height: dict.height,
            bits_per_component,
            color_space,
            image_mask: dict.image_mask,
            decode: dict.decode.clone(),
            data,
            soft_mask,
        })
    }
}

/// `/ColorSpace` is allowed to name an entry of the resource dictionary.
fn colorspace(cs: &ColorSpace, resources: &Resources, depth: u32) -> Result<ColorSpace> {
    match cs {
        ColorSpace::Named(name) if depth < 4 => match resources.color_spaces.get(name) {
            Some(cs) => colorspace(cs, resources, depth + 1),
            None => Err(fail(format!(
                "colour space /{} is not in the resources dictionary",
                name
            ))),
        },
        other => Ok(other.clone()),
    }
}
