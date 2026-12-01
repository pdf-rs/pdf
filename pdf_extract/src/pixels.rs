//! Packed samples to RGBA8.
//!
//! Everything here works on one image at a time and knows nothing about PDF
//! files: the caller has already reduced the image dict to a [`Layout`].

use pdf::error::Result;
use pdf::object::ColorSpace;

use crate::fail;

/// The parts of an image dict that decide how the samples are read.
pub(crate) struct Layout<'a> {
    pub width: u32,
    pub height: u32,
    pub bits: u8,
    pub color_space: &'a ColorSpace,
    pub image_mask: bool,
    pub decode: Option<&'a [f32]>,
}

/// Samples per pixel of `cs`, for the colour spaces we can read.
pub(crate) fn components(cs: &ColorSpace) -> Result<usize> {
    Ok(match cs {
        ColorSpace::DeviceGray | ColorSpace::CalGray(_) => 1,
        ColorSpace::DeviceRGB | ColorSpace::CalRGB(_) => 3,
        ColorSpace::DeviceCMYK | ColorSpace::CalCMYK(_) => 4,
        // one index per pixel, the palette is separate
        ColorSpace::Indexed(..) => 1,
        // one tint value
        ColorSpace::Separation(..) => 1,
        ColorSpace::DeviceN { names, .. } => names.len(),
        ColorSpace::Icc(stream) => stream.info.info.components as usize,
        ColorSpace::Lab(_) => {
            return Err(fail("Lab images are not supported"));
        }
        ColorSpace::Pattern => {
            return Err(fail("an image can not be in a Pattern colour space"));
        }
        ColorSpace::Named(name) => {
            return Err(fail(format!(
                "colour space /{} was not in the resources dictionary",
                name
            )));
        }
        ColorSpace::Other(_) => {
            return Err(fail("unknown colour space"));
        }
    })
}

/// Read one sample of `bits` bits, most significant bit first, starting at bit
/// `pos`. Bits past the end of the data read as zero (truncated images exist).
#[inline]
fn sample_at(data: &[u8], pos: usize, bits: u32) -> u32 {
    if bits == 8 {
        return data.get(pos / 8).copied().unwrap_or(0) as u32;
    }
    let mut value = 0u32;
    let mut taken = 0u32;
    let mut byte = pos / 8;
    let mut offset = (pos % 8) as u32;
    while taken < bits {
        let b = data.get(byte).copied().unwrap_or(0) as u32;
        let take = (8 - offset).min(bits - taken);
        let chunk = (b >> (8 - offset - take)) & ((1u32 << take) - 1);
        value = (value << take) | chunk;
        taken += take;
        offset += take;
        if offset == 8 {
            offset = 0;
            byte += 1;
        }
    }
    value
}

fn decode_range(decode: Option<&[f32]>, component: usize) -> (f32, f32) {
    match decode {
        Some(dec) if dec.len() >= component * 2 + 2 => (dec[component * 2], dec[component * 2 + 1]),
        _ => (0.0, 1.0),
    }
}

/// Convert `data` (see [`Layout`]) into RGBA8.
pub(crate) fn to_rgba8(layout: &Layout, data: &[u8]) -> Result<Vec<u8>> {
    let bits = layout.bits as u32;
    if !(1..=16).contains(&bits) {
        return Err(fail(format!("{} bits per component", bits)));
    }
    if layout.width == 0 || layout.height == 0 {
        return Ok(Vec::new());
    }

    let n_components = if layout.image_mask {
        1
    } else {
        components(layout.color_space)?
    };
    let width = layout.width as usize;
    let height = layout.height as usize;
    let row_bytes = (width * n_components * bits as usize).div_ceil(8);
    let expected = row_bytes * height;
    if data.len() < expected {
        log::warn!(
            "image is {}x{}x{}x{} bits = {} bytes, but only {} bytes of samples",
            layout.width,
            layout.height,
            n_components,
            bits,
            expected,
            data.len()
        );
    }

    // An indexed image's sample is a palette index, not a value to scale by
    // /Decode, so it takes a separate path.
    let palette = match *layout.color_space {
        ColorSpace::Indexed(ref base, hival, ref lookup) => {
            Some((base.as_ref(), hival as usize, lookup.as_ref(), components(base)?))
        }
        _ => None,
    };

    let max = ((1u32 << bits) - 1) as f32;
    let mut out = vec![0u8; width * height * 4];
    let mut values = vec![0f32; n_components];

    for y in 0..height {
        let row_start = y * row_bytes * 8;
        for x in 0..width {
            let pixel_bit = row_start + x * n_components * bits as usize;
            for (c, value) in values.iter_mut().enumerate() {
                let raw = sample_at(data, pixel_bit + c * bits as usize, bits);
                let (min, max_value) = decode_range(layout.decode, c);
                *value = min + (raw as f32 / max) * (max_value - min);
            }

            let at = (y * width + x) * 4;
            if layout.image_mask {
                // a stencil: the sample at the low end of /Decode paints; with
                // the default [0 1] that is sample 0.
                let paints = values[0] <= 0.5;
                out[at] = 0;
                out[at + 1] = 0;
                out[at + 2] = 0;
                out[at + 3] = if paints { 255 } else { 0 };
            } else if let Some((base, hival, lookup, base_components)) = palette {
                // the sample *is* the palette index; /Decode does not apply.
                let index = (sample_at(data, pixel_bit, bits) as usize).min(hival);
                let start = index * base_components;
                let entry = lookup
                    .get(start..start + base_components)
                    .ok_or_else(|| fail("indexed colour space lookup table is too short"))?;
                let base_values: Vec<f32> = entry.iter().map(|b| *b as f32 / 255.0).collect();
                let [r, g, b] = to_rgb(base, &base_values, 1)?;
                out[at] = to_byte(r);
                out[at + 1] = to_byte(g);
                out[at + 2] = to_byte(b);
                out[at + 3] = 255;
            } else {
                let [r, g, b] = to_rgb(layout.color_space, &values, 0)?;
                out[at] = to_byte(r);
                out[at + 1] = to_byte(g);
                out[at + 2] = to_byte(b);
                out[at + 3] = 255;
            }
        }
    }
    Ok(out)
}

#[inline]
fn to_byte(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
}

/// One pixel of components (already scaled into 0..1 by /Decode) to RGB.
fn to_rgb(cs: &ColorSpace, values: &[f32], depth: u32) -> Result<[f32; 3]> {
    if depth > 4 {
        return Err(fail("colour space is nested too deeply"));
    }
    Ok(match cs {
        ColorSpace::DeviceGray | ColorSpace::CalGray(_) => [values[0]; 3],
        ColorSpace::DeviceRGB | ColorSpace::CalRGB(_) => [values[0], values[1], values[2]],
        ColorSpace::DeviceCMYK | ColorSpace::CalCMYK(_) => cmyk_to_rgb(values),
        ColorSpace::Icc(stream) => match stream.info.info.components {
            1 => [values[0]; 3],
            3 => [values[0], values[1], values[2]],
            4 => cmyk_to_rgb(values),
            n => return Err(fail(format!("{}-component ICC profile in an image", n))),
        },
        ColorSpace::Indexed(base, hival, lookup) => {
            let n = components(base)?;
            let index = (values[0].round().max(0.0) as usize).min(*hival as usize);
            let start = index * n;
            let entry = lookup
                .get(start..start + n)
                .ok_or_else(|| fail("indexed colour space lookup table is too short"))?;
            let base_values: Vec<f32> = entry.iter().map(|b| *b as f32 / 255.0).collect();
            to_rgb(base, &base_values, depth + 1)?
        }
        ColorSpace::Separation(_, alternate, tint) => {
            let n = components(alternate)?;
            let mut out = vec![0f32; n];
            tint.apply(&values[..1], &mut out)?;
            to_rgb(alternate, &out, depth + 1)?
        }
        ColorSpace::DeviceN {
            names, alt, tint, ..
        } => {
            let n = components(alt)?;
            let mut out = vec![0f32; n];
            tint.apply(&values[..names.len()], &mut out)?;
            to_rgb(alt, &out, depth + 1)?
        }
        ColorSpace::Lab(_) => return Err(fail("Lab images are not supported")),
        ColorSpace::Pattern => {
            return Err(fail("an image can not be in a Pattern colour space"));
        }
        ColorSpace::Named(name) => {
            return Err(fail(format!("colour space /{} was not resolved", name)));
        }
        ColorSpace::Other(_) => return Err(fail("unknown colour space")),
    })
}

/// The simple, non-colour-managed conversion everyone expects: ink is
/// subtracted, black does not muddle the last channel.
fn cmyk_to_rgb(values: &[f32]) -> [f32; 3] {
    let k = values[3].clamp(0.0, 1.0);
    [
        (1.0 - values[0].clamp(0.0, 1.0)) * (1.0 - k),
        (1.0 - values[1].clamp(0.0, 1.0)) * (1.0 - k),
        (1.0 - values[2].clamp(0.0, 1.0)) * (1.0 - k),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layout<'a>(width: u32, height: u32, bits: u8, cs: &'a ColorSpace) -> Layout<'a> {
        Layout {
            width,
            height,
            bits,
            color_space: cs,
            image_mask: false,
            decode: None,
        }
    }

    #[test]
    fn reads_samples_msb_first() {
        // 0b1010_0100: 1, 0, 1, 0 with 1 bit each, then 2 bits of 01 and 00.
        assert_eq!(sample_at(&[0b1010_0100], 0, 1), 1);
        assert_eq!(sample_at(&[0b1010_0100], 1, 1), 0);
        assert_eq!(sample_at(&[0b1010_0100], 2, 2), 0b10);
        assert_eq!(sample_at(&[0b1010_0100], 4, 2), 0b01);
        assert_eq!(sample_at(&[0b1010_0100], 6, 2), 0b00);
        assert_eq!(sample_at(&[0x12, 0x34], 8, 8), 0x34);
        assert_eq!(sample_at(&[0xff, 0xff], 0, 16), 0xffff);
        assert_eq!(sample_at(&[], 0, 4), 0);
    }

    #[test]
    fn gray_8() {
        let cs = ColorSpace::DeviceGray;
        let rgba = to_rgba8(&layout(2, 1, 8, &cs), &[0, 255]).unwrap();
        assert_eq!(rgba, vec![0, 0, 0, 255, 255, 255, 255, 255]);
    }

    #[test]
    fn rgb_1_bit_rows_pad_to_bytes() {
        // 2x2 image, 3 components, 1 bit: each row is 6 bits -> 1 byte.
        let cs = ColorSpace::DeviceRGB;
        let data = [0b101000_00, 0b010_00000];
        let rgba = to_rgba8(&layout(2, 2, 1, &cs), &data).unwrap();
        assert_eq!(&rgba[0..4], &[255, 0, 255, 255]); // r=1, g=0, b=1
        assert_eq!(&rgba[4..8], &[0, 0, 0, 255]); // 0,0,0
        // row 2 starts in the second byte: 0,1,0
        assert_eq!(&rgba[8..12], &[0, 255, 0, 255]);
    }

    #[test]
    fn decode_inverts() {
        let cs = ColorSpace::DeviceGray;
        let mut l = layout(2, 1, 8, &cs);
        let decode = [1.0, 0.0];
        l.decode = Some(&decode);
        let rgba = to_rgba8(&l, &[0, 255]).unwrap();
        assert_eq!(rgba, vec![255, 255, 255, 255, 0, 0, 0, 255]);
    }

    #[test]
    fn cmyk_8() {
        let cs = ColorSpace::DeviceCMYK;
        let rgba = to_rgba8(&layout(1, 1, 8, &cs), &[0, 0, 0, 0]).unwrap();
        assert_eq!(rgba, vec![255, 255, 255, 255]);
        let rgba = to_rgba8(&layout(1, 1, 8, &cs), &[0, 0, 0, 255]).unwrap();
        assert_eq!(rgba, vec![0, 0, 0, 255]);
    }

    #[test]
    fn indexed_palette() {
        // 2-entry palette, DeviceRGB base, 8 bits per index.
        let cs = ColorSpace::Indexed(
            Box::new(ColorSpace::DeviceRGB),
            1,
            std::sync::Arc::from(&[255u8, 0, 0, 0, 0, 255][..]),
        );
        let rgba = to_rgba8(&layout(2, 1, 8, &cs), &[1, 0]).unwrap();
        assert_eq!(&rgba[0..4], &[0, 0, 255, 255]);
        assert_eq!(&rgba[4..8], &[255, 0, 0, 255]);
    }

    #[test]
    fn image_mask_alpha() {
        let cs = ColorSpace::DeviceGray;
        let mut l = layout(2, 1, 1, &cs);
        l.image_mask = true;
        let rgba = to_rgba8(&l, &[0b0100_0000]).unwrap();
        assert_eq!(&rgba[0..4], &[0, 0, 0, 255]); // sample 0 paints
        assert_eq!(&rgba[4..8], &[0, 0, 0, 0]);
    }

    #[test]
    fn raw_and_16_bit() {
        let cs = ColorSpace::DeviceGray;
        let rgba = to_rgba8(&layout(1, 1, 16, &cs), &[0x80, 0x00]).unwrap();
        assert!(rgba[0] > 126 && rgba[0] < 130, "{:?}", rgba);
    }
}
