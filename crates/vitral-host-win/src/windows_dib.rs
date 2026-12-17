//! Bounded, platform-independent Windows packed-DIB codecs.
use vitral_core::error::VitralError;
use image::{DynamicImage, ImageFormat, ImageReader, RgbaImage};
use std::io::Cursor;

/// Microsoft HTML Format uses UTF-8 byte offsets, excluding the trailing NUL.
pub fn build_cf_html(html_fragment: &str, source_url: Option<&str>) -> Vec<u8> {
    let source = source_url
        .filter(|url| !url.contains(['\r', '\n', '\0']))
        .map(|url| format!("SourceURL:{url}\r\n"))
        .unwrap_or_default();
    let header = |start, end, fragment_start, fragment_end| {
        format!(
        "Version:0.9\r\nStartHTML:{start:010}\r\nEndHTML:{end:010}\r\nStartFragment:{fragment_start:010}\r\nEndFragment:{fragment_end:010}\r\n{source}"
    )
    };
    let prefix = "<html><body><!--StartFragment-->";
    let suffix = "<!--EndFragment--></body></html>";
    let start = header(0, 0, 0, 0).len();
    let fragment_start = start + prefix.len();
    let fragment_end = fragment_start + html_fragment.len();
    let end = fragment_end + suffix.len();
    let mut bytes = format!(
        "{}{prefix}{html_fragment}{suffix}",
        header(start, end, fragment_start, fragment_end)
    )
    .into_bytes();
    bytes.push(0);
    bytes
}

pub fn extract_cf_html_fragment(cf_html: &[u8]) -> Option<String> {
    let data = cf_html.split(|byte| *byte == 0).next()?;
    // Parse only the header; HTML content cannot spoof offset lines.
    let header_end = data
        .iter()
        .position(|byte| *byte == b'<')
        .unwrap_or(data.len());
    let header = std::str::from_utf8(data.get(..header_end)?).ok()?;
    let offset = |key: &str| -> Option<Option<usize>> {
        let mut values = header
            .split(['\r', '\n'])
            .filter_map(|line| line.strip_prefix(key));
        let Some(value) = values.next() else {
            return Some(None);
        };
        if values.next().is_some() {
            return None;
        }
        let value = value.trim();
        if value == "-1" {
            return matches!(key, "StartHTML:" | "EndHTML:").then_some(None);
        }
        if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        Some(Some(value.parse().ok()?))
    };
    let fragment_start = offset("StartFragment:")?;
    let fragment_end = offset("EndFragment:")?;
    let html_start = offset("StartHTML:")?;
    let html_end = offset("EndHTML:")?;
    let slice = |start: usize, end: usize| -> Option<&str> {
        if start < header_end || end < start || end - start > vitral_core::clip::MAX_HTML_BYTES + 65536 {
            return None;
        }
        let text = std::str::from_utf8(data.get(start..end)?).ok()?;
        (!text.trim().is_empty()).then_some(text)
    };
    // Explicit malformed bounds are rejected, never replaced by a permissive fallback.
    let context = match (html_start, html_end) {
        (Some(start), Some(end)) => Some((start, end, slice(start, end)?)),
        (None, None) => None,
        _ => return None,
    };
    match (fragment_start, fragment_end) {
        (Some(start), Some(end)) => {
            if context.is_some_and(|(html_start, html_end, _)| start < html_start || end > html_end)
            {
                return None;
            }
            let fragment = slice(start, end)?;
            (fragment.len() <= vitral_core::clip::MAX_HTML_BYTES).then(|| fragment.to_owned())
        }
        (None, None) => {
            let text = context
                .map(|(_, _, text)| text)
                .unwrap_or(std::str::from_utf8(data).ok()?);
            if let Some(start) = text.find("<!--StartFragment-->") {
                let tail = &text[start + "<!--StartFragment-->".len()..];
                let end = tail.find("<!--EndFragment-->")?;
                let fragment = &tail[..end];
                return (!fragment.trim().is_empty()
                    && fragment.len() <= vitral_core::clip::MAX_HTML_BYTES)
                    .then(|| fragment.to_owned());
            }
            if header.starts_with("Version:") && context.is_none() {
                return None;
            }
            (!text.trim().is_empty() && text.len() <= vitral_core::clip::MAX_HTML_BYTES)
                .then(|| text.to_owned())
        }
        _ => None,
    }
}

const MAX_BYTES: usize = 128 * 1024 * 1024;
fn invalid(message: &str) -> VitralError {
    VitralError::InvalidArgument(format!("Windows clipboard image: {message}"))
}
fn word(data: &[u8], at: usize) -> Result<u16, VitralError> {
    Ok(u16::from_le_bytes(
        data.get(at..at + 2)
            .ok_or_else(|| invalid("truncated DIB"))?
            .try_into()
            .unwrap(),
    ))
}
fn dword(data: &[u8], at: usize) -> Result<u32, VitralError> {
    Ok(u32::from_le_bytes(
        data.get(at..at + 4)
            .ok_or_else(|| invalid("truncated DIB"))?
            .try_into()
            .unwrap(),
    ))
}
fn dimensions(width: i32, height: i32) -> Result<(usize, usize), VitralError> {
    let height = height
        .checked_abs()
        .ok_or_else(|| invalid("invalid height"))?;
    if !(1..=16384).contains(&width)
        || !(1..=16384).contains(&height)
        || (width as u64) * (height as u64) * 4 > MAX_BYTES as u64
    {
        return Err(invalid("dimensions exceed memory limit"));
    }
    Ok((width as usize, height as usize))
}
fn encode(image: RgbaImage) -> Result<Vec<u8>, VitralError> {
    let mut out = Cursor::new(Vec::new());
    DynamicImage::ImageRgba8(image)
        .write_to(&mut out, ImageFormat::Png)
        .map_err(|e| invalid(&e.to_string()))?;
    Ok(out.into_inner())
}
fn decode_png(png: &[u8]) -> Result<RgbaImage, VitralError> {
    let mut reader = ImageReader::with_format(Cursor::new(png), ImageFormat::Png);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(16384);
    limits.max_image_height = Some(16384);
    limits.max_alloc = Some(MAX_BYTES as u64);
    reader.limits(limits);
    let (w, h) = ImageReader::with_format(Cursor::new(png), ImageFormat::Png)
        .into_dimensions()
        .map_err(|e| invalid(&e.to_string()))?;
    dimensions(w as i32, h as i32)?;
    Ok(reader
        .decode()
        .map_err(|e| invalid(&e.to_string()))?
        .to_rgba8())
}
fn channel(value: u32, mask: u32) -> u8 {
    if mask == 0 {
        return 0;
    }
    let shift = mask.trailing_zeros();
    let max = (mask >> shift) as u64;
    ((((value & mask) >> shift) as u64 * 255 + max / 2) / max) as u8
}

pub(crate) fn dib_to_png(dib: &[u8]) -> Result<Vec<u8>, VitralError> {
    let header = dword(dib, 0)? as usize;
    if !matches!(header, 40 | 108 | 124) || dib.len() < header {
        return Err(invalid("unsupported or truncated header"));
    }
    let signed_height = dword(dib, 8)? as i32;
    let (width, height) = dimensions(dword(dib, 4)? as i32, signed_height)?;
    let bits = word(dib, 14)? as usize;
    let compression = dword(dib, 16)?;
    if word(dib, 12)? != 1
        || !matches!(bits, 1 | 4 | 8 | 16 | 24 | 32)
        || !matches!(compression, 0 | 3 | 6)
        || (compression != 0 && !matches!(bits, 16 | 32))
    {
        return Err(invalid("unsupported pixel format"));
    }
    let stride = (width * bits).div_ceil(32) * 4;
    let pixel_bytes = stride
        .checked_mul(height)
        .ok_or_else(|| invalid("size overflow"))?;
    let mut offset = header;
    let mut masks = if bits == 16 {
        [0x7c00, 0x03e0, 0x001f, 0]
    } else {
        [0x00ff0000, 0x0000ff00, 0x000000ff, 0xff000000]
    };
    if compression != 0 {
        let mask_at = 40; // External INFO masks or embedded V4/V5 masks.
        let count = if header > 40 || compression == 6 {
            4
        } else {
            3
        };
        masks = [0; 4];
        for (i, mask) in masks.iter_mut().enumerate().take(count) {
            *mask = dword(dib, mask_at + i * 4)?;
        }
        if header == 40 {
            offset += count * 4;
        }
        let mut used = 0;
        for (i, &mask) in masks.iter().enumerate() {
            let shifted = mask.checked_shr(mask.trailing_zeros()).unwrap_or(0);
            if (i < 3 && mask == 0)
                || (bits == 16 && mask > 0xffff)
                || mask & used != 0
                || shifted & shifted.wrapping_add(1) != 0
            {
                return Err(invalid("invalid channel masks"));
            }
            used |= mask;
        }
    }
    let colors = dword(dib, 32)? as usize;
    let palette_len = if bits <= 8 {
        if colors > (1 << bits) {
            return Err(invalid("invalid palette size"));
        }
        if colors == 0 {
            1 << bits
        } else {
            colors
        }
    } else {
        colors
    };
    let palette_at = offset;
    offset = offset
        .checked_add(
            palette_len
                .checked_mul(4)
                .ok_or_else(|| invalid("palette overflow"))?,
        )
        .ok_or_else(|| invalid("palette overflow"))?;
    // A V5 packed DIB may carry an embedded color profile before the pixels.
    if header == 124 {
        let profile_at = dword(dib, 112)? as usize;
        let profile_len = dword(dib, 116)? as usize;
        if profile_len != 0 {
            let end = profile_at
                .checked_add(profile_len)
                .ok_or_else(|| invalid("profile overflow"))?;
            if profile_at < offset || end > dib.len() {
                return Err(invalid("invalid profile bounds"));
            }
            if profile_at == offset {
                offset = end;
            } else if profile_at < offset + pixel_bytes {
                return Err(invalid("profile overlaps pixels"));
            }
        }
    }
    let end = offset
        .checked_add(pixel_bytes)
        .ok_or_else(|| invalid("size overflow"))?;
    if end > dib.len() {
        return Err(invalid("truncated pixels"));
    }
    let declared_size = dword(dib, 20)? as usize;
    if declared_size != 0 && declared_size < pixel_bytes {
        return Err(invalid("invalid pixel size"));
    }
    let mut rgba = vec![0; width * height * 4];
    let mut any_alpha = false;
    for y in 0..height {
        let row = offset + if signed_height > 0 { height - 1 - y } else { y } * stride;
        for x in 0..width {
            let out = &mut rgba[(y * width + x) * 4..][..4];
            if bits <= 8 {
                let index = match bits {
                    1 => ((dib[row + x / 8] >> (7 - x % 8)) & 1) as usize,
                    4 => ((dib[row + x / 2] >> (4 * (1 - x % 2))) & 15) as usize,
                    _ => dib[row + x] as usize,
                };
                if index >= palette_len {
                    return Err(invalid("palette index out of bounds"));
                }
                let color = &dib[palette_at + index * 4..][..4];
                out.copy_from_slice(&[color[2], color[1], color[0], 255]);
            } else if bits == 24 {
                let color = &dib[row + x * 3..][..3];
                out.copy_from_slice(&[color[2], color[1], color[0], 255]);
            } else {
                let value = if bits == 16 {
                    word(dib, row + x * 2)? as u32
                } else {
                    dword(dib, row + x * 4)?
                };
                for c in 0..4 {
                    out[c] = channel(value, masks[c]);
                }
                any_alpha |= out[3] != 0;
            }
        }
    }
    // Explicit alpha masks describe real transparency, including an entirely transparent image.
    let explicit_alpha = if compression != 0 {
        masks[3] != 0
    } else {
        header >= 108 && dword(dib, 52)? != 0
    };
    // Only legacy BGRX/absent masks receive the all-zero-alpha compatibility treatment.
    if matches!(bits, 16 | 32) && !explicit_alpha && !any_alpha {
        for pixel in rgba.chunks_exact_mut(4) {
            pixel[3] = 255;
        }
    }
    encode(
        RgbaImage::from_raw(width as u32, height as u32, rgba)
            .ok_or_else(|| invalid("invalid pixel buffer"))?,
    )
}
fn put32(data: &mut [u8], at: usize, value: u32) {
    data[at..at + 4].copy_from_slice(&value.to_le_bytes());
}
fn header(width: u32, height: u32, size: usize, bits: u16, stride: usize) -> Vec<u8> {
    let mut out = vec![0; size + stride * height as usize];
    put32(&mut out, 0, size as u32);
    put32(&mut out, 4, width);
    put32(&mut out, 8, height);
    out[12..14].copy_from_slice(&1u16.to_le_bytes());
    out[14..16].copy_from_slice(&bits.to_le_bytes());
    put32(&mut out, 20, (stride * height as usize) as u32);
    out
}
pub(crate) fn png_to_dibv5(png: &[u8]) -> Result<Vec<u8>, VitralError> {
    let image = decode_png(png)?;
    let stride = image.width() as usize * 4;
    let mut out = header(image.width(), image.height(), 124, 32, stride);
    put32(&mut out, 16, 3);
    for (i, mask) in [0x00ff0000, 0x0000ff00, 0x000000ff, 0xff000000]
        .into_iter()
        .enumerate()
    {
        put32(&mut out, 40 + i * 4, mask);
    }
    put32(&mut out, 56, 0x73524742); // LCS_sRGB
    put32(&mut out, 108, 4); // LCS_GM_IMAGES
    for (x, y, pixel) in image.enumerate_pixels() {
        let at = 124 + (image.height() - 1 - y) as usize * stride + x as usize * 4;
        let [r, g, b, a] = pixel.0;
        out[at..at + 4].copy_from_slice(&[b, g, r, a]);
    }
    Ok(out)
}
pub(crate) fn png_to_dib_opaque(png: &[u8]) -> Result<Vec<u8>, VitralError> {
    let image = decode_png(png)?;
    let stride = (image.width() as usize * 3).div_ceil(4) * 4;
    let mut out = header(image.width(), image.height(), 40, 24, stride);
    for (x, y, pixel) in image.enumerate_pixels() {
        let at = 40 + (image.height() - 1 - y) as usize * stride + x as usize * 3;
        let [r, g, b, a] = pixel.0;
        for (i, value) in [b, g, r].into_iter().enumerate() {
            out[at + i] = ((value as u32 * a as u32 + 255 * (255 - a as u32) + 127) / 255) as u8;
        }
    }
    Ok(out)
}
pub(crate) fn extract_html_source_url(cf_html: &[u8]) -> Option<String> {
    // Only header lines count: do not interpret page content as clipboard metadata.
    for line in cf_html.split(|&b| b == b'\n') {
        let line = std::str::from_utf8(line).ok()?.trim_matches(['\r', '\0']);
        if line.starts_with('<') {
            break;
        }
        if let Some(url) = line.strip_prefix("SourceURL:") {
            let url = url.trim();
            return (url.starts_with("http://") || url.starts_with("https://"))
                .then(|| url.to_owned());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    fn png() -> Vec<u8> {
        encode(RgbaImage::from_raw(1, 2, vec![12, 34, 56, 128, 78, 90, 123, 0]).unwrap()).unwrap()
    }
    fn pixels(png: &[u8]) -> Vec<u8> {
        decode_png(png).unwrap().into_raw()
    }
    #[test]
    fn alpha_roundtrip_and_white_matte_alignment() {
        let png = png();
        let v5 = png_to_dibv5(&png).unwrap();
        assert_eq!(dword(&v5, 56).unwrap(), 0x73524742);
        assert_eq!(pixels(&dib_to_png(&v5).unwrap()), pixels(&png));
        let dib = png_to_dib_opaque(&png).unwrap();
        assert_eq!(dib.len(), 48);
        assert_eq!(&dib[40..44], &[255, 255, 255, 0]);
        assert_eq!(
            pixels(&dib_to_png(&dib).unwrap()),
            vec![133, 144, 155, 255, 255, 255, 255, 255]
        );
    }
    #[test]
    fn legacy_zero_alpha_and_row_orientation() {
        let mut dib = header(1, 2, 40, 32, 4);
        dib[40..48].copy_from_slice(&[3, 2, 1, 0, 6, 5, 4, 0]);
        assert_eq!(
            pixels(&dib_to_png(&dib).unwrap()),
            vec![4, 5, 6, 255, 1, 2, 3, 255]
        );
        put32(&mut dib, 8, (-2i32) as u32);
        assert_eq!(
            pixels(&dib_to_png(&dib).unwrap()),
            vec![1, 2, 3, 255, 4, 5, 6, 255]
        );
        dib[43] = 128;
        assert_eq!(pixels(&dib_to_png(&dib).unwrap())[3], 128);
    }
    #[test]
    fn indexed_and_16_bit_masks() {
        for bits in [1, 4, 8] {
            let mut dib = header(1, 1, 40, bits, 4);
            put32(&mut dib, 32, 2);
            dib.splice(40..40, [0, 0, 0, 0, 3, 2, 1, 0]);
            dib[48] = match bits {
                1 => 128,
                4 => 16,
                _ => 1,
            };
            assert_eq!(pixels(&dib_to_png(&dib).unwrap()), vec![1, 2, 3, 255]);
        }
        let mut dib = header(1, 1, 40, 16, 4);
        put32(&mut dib, 16, 3);
        dib.splice(40..40, [0u32; 3].into_iter().flat_map(u32::to_le_bytes));
        for (i, mask) in [0xf800, 0x07e0, 0x001f].into_iter().enumerate() {
            put32(&mut dib, 40 + i * 4, mask);
        }
        dib[52..54].copy_from_slice(&0xf800u16.to_le_bytes());
        assert_eq!(pixels(&dib_to_png(&dib).unwrap()), vec![255, 0, 0, 255]);
        put32(&mut dib, 44, 0xf800);
        assert!(dib_to_png(&dib).is_err());
    }
    #[test]
    fn v4_and_16_bit_alpha_masks() {
        let mut v4 = header(1, 1, 108, 32, 4);
        put32(&mut v4, 16, 3);
        // Deliberately swap red and blue masks to exercise mask-based decoding.
        for (i, mask) in [0xff, 0xff00, 0xff0000, 0xff000000].into_iter().enumerate() {
            put32(&mut v4, 40 + i * 4, mask);
        }
        v4[108..112].copy_from_slice(&[1, 2, 3, 128]);
        assert_eq!(pixels(&dib_to_png(&v4).unwrap()), vec![1, 2, 3, 128]);
        v4[111] = 0;
        assert_eq!(pixels(&dib_to_png(&v4).unwrap()), vec![1, 2, 3, 0]);
        put32(&mut v4, 52, 0);
        assert_eq!(pixels(&dib_to_png(&v4).unwrap()), vec![1, 2, 3, 255]);
        let mut dib = header(1, 1, 40, 16, 4);
        put32(&mut dib, 16, 6); // BI_ALPHABITFIELDS: four external masks.
        dib.splice(
            40..40,
            [0xf00u32, 0xf0, 0xf, 0xf000]
                .into_iter()
                .flat_map(u32::to_le_bytes),
        );
        dib[56..58].copy_from_slice(&0x8f00u16.to_le_bytes());
        assert_eq!(pixels(&dib_to_png(&dib).unwrap()), vec![255, 0, 0, 136]);
        let mut rgb = header(1, 1, 40, 16, 4);
        rgb[40..42].copy_from_slice(&0x03e0u16.to_le_bytes());
        assert_eq!(pixels(&dib_to_png(&rgb).unwrap()), vec![0, 255, 0, 255]);
    }
    #[test]
    fn explicit_alpha_keeps_fully_transparent_images() {
        let transparent =
            encode(RgbaImage::from_raw(1, 2, vec![12, 34, 56, 0, 78, 90, 123, 0]).unwrap())
                .unwrap();
        let v5 = png_to_dibv5(&transparent).unwrap();
        assert_eq!(pixels(&dib_to_png(&v5).unwrap()), pixels(&transparent));
        let mut v4 = header(1, 1, 108, 32, 4);
        // An explicit V4 BI_RGB alpha mask also distinguishes transparent BGRA from BGRX.
        put32(&mut v4, 52, 0xff000000);
        v4[108..112].copy_from_slice(&[3, 2, 1, 0]);
        assert_eq!(pixels(&dib_to_png(&v4).unwrap()), vec![1, 2, 3, 0]);
        let mut dib = header(1, 1, 40, 16, 4);
        put32(&mut dib, 16, 6);
        dib.splice(
            40..40,
            [0xf00u32, 0xf0, 0xf, 0xf000]
                .into_iter()
                .flat_map(u32::to_le_bytes),
        );
        dib[56..58].copy_from_slice(&0x0f00u16.to_le_bytes());
        assert_eq!(pixels(&dib_to_png(&dib).unwrap()), vec![255, 0, 0, 0]);
    }
    #[test]
    fn rgb24_padding_and_top_down() {
        let mut dib = header(2, 2, 40, 24, 8);
        dib[40..56].copy_from_slice(&[3, 2, 1, 6, 5, 4, 99, 99, 9, 8, 7, 12, 11, 10, 99, 99]);
        assert_eq!(
            pixels(&dib_to_png(&dib).unwrap()),
            vec![7, 8, 9, 255, 10, 11, 12, 255, 1, 2, 3, 255, 4, 5, 6, 255]
        );
        put32(&mut dib, 8, (-2i32) as u32);
        assert_eq!(
            pixels(&dib_to_png(&dib).unwrap()),
            vec![1, 2, 3, 255, 4, 5, 6, 255, 7, 8, 9, 255, 10, 11, 12, 255]
        );
    }
    #[test]
    fn malformed_inputs_never_panic() {
        let valid = png_to_dibv5(&png()).unwrap();
        for size in 0..valid.len() {
            assert!(dib_to_png(&valid[..size]).is_err(), "size {size}");
        }
        for (at, value) in [
            (0, 41),
            (4, 0),
            (4, 16385),
            (4, u32::MAX),
            (8, 0x80000000),
            (8, 16385),
            (16, 1),
            (20, 1),
            (32, u32::MAX),
            (112, u32::MAX),
        ] {
            let mut bad = valid.clone();
            put32(&mut bad, at, value);
            if at == 112 {
                put32(&mut bad, 116, 1);
            }
            assert!(dib_to_png(&bad).is_err(), "field {at}");
        }
        assert!(dimensions(8192, 8192).is_err());
        assert!(png_to_dibv5(b"bad").is_err());
        assert!(png_to_dib_opaque(b"bad").is_err());
    }
    #[test]
    fn html_source_url_is_public_web_only() {
        assert_eq!(
            extract_html_source_url(
                b"Version:1.0\r\nSourceURL:https://example.com/a.png\r\n<html>"
            ),
            Some("https://example.com/a.png".into())
        );
        assert_eq!(
            extract_html_source_url(b"SourceURL:file:///private.png\r\n"),
            None
        );
        assert_eq!(
            extract_html_source_url(b"<html>\nSourceURL:https://fake.test\n"),
            None
        );
        assert_eq!(extract_html_source_url(b"Version:1.0\r\n"), None);
    }
}

#[cfg(test)]
mod html_tests {
    use super::*;
    #[test]
    fn windows_dib_cf_html_utf8_offsets_and_source_url() {
        let fragment = "<b>中文 🌍</b><i>héllo</i>";
        let bytes = build_cf_html(fragment, Some("https://example.com/中文"));
        let header = std::str::from_utf8(&bytes).unwrap();
        let offset = |name| {
            header
                .lines()
                .find_map(|line| line.strip_prefix(name))
                .unwrap()
                .parse::<usize>()
                .unwrap()
        };
        let start = offset("StartHTML:");
        let end = offset("EndHTML:");
        let fragment_start = offset("StartFragment:");
        let fragment_end = offset("EndFragment:");
        assert_eq!(&bytes[start..start + 6], b"<html>");
        assert_eq!(end, bytes.len() - 1);
        assert_eq!(&bytes[fragment_start..fragment_end], fragment.as_bytes());
        assert_eq!(fragment_end - fragment_start, fragment.len());
        assert_eq!(extract_cf_html_fragment(&bytes).as_deref(), Some(fragment));
        assert_eq!(
            extract_html_source_url(&bytes).as_deref(),
            Some("https://example.com/中文")
        );
        assert!(
            !String::from_utf8(build_cf_html(fragment, Some("url\r\nStartHTML:1")))
                .unwrap()
                .contains("SourceURL:")
        );
    }
    #[test]
    fn windows_dib_cf_html_fallback_and_rejects_bad_bounds() {
        for bytes in [
            b"<b>plain</b>".as_slice(),
            b"<html><!--StartFragment--><b>plain</b><!--EndFragment--></html>",
        ] {
            assert_eq!(
                extract_cf_html_fragment(bytes).as_deref(),
                Some("<b>plain</b>")
            );
        }
        let text = "<b>中文</b>";
        let header = format!(
            "Version:0.9\r\nStartHTML:{:010}\r\nEndHTML:{:010}\r\n",
            55,
            55 + text.len()
        );
        assert_eq!(header.len(), 55);
        assert_eq!(
            extract_cf_html_fragment(format!("{header}{text}").as_bytes()).as_deref(),
            Some(text)
        );
        for bytes in [
            b"Version:0.9\r\nStartFragment:9999999999\r\nEndFragment:9999999999\r\n<b>x</b>"
                .as_slice(),
            b"Version:0.9\r\nStartFragment:-2\r\nEndFragment:9\r\n<b>x</b>",
            b"Version:0.9\r\nStartFragment:9\r\n<b>x</b>",
            b"Version:0.9\r\nStartFragment:1\r\nEndFragment:0\r\n<b>x</b>",
            b"Version:0.9\r\nStartFragment:0\r\nStartFragment:0\r\nEndFragment:1\r\n<b>x</b>",
            b"<b>\xff</b>",
            b"",
            b"<!--StartFragment-->broken",
        ] {
            assert!(extract_cf_html_fragment(bytes).is_none(), "{bytes:?}");
        }
        let mut bytes = build_cf_html("中", None);
        let header = std::str::from_utf8(&bytes).unwrap();
        let start = header
            .lines()
            .find_map(|line| line.strip_prefix("StartFragment:"))
            .unwrap()
            .parse::<usize>()
            .unwrap();
        let field = header.find("StartFragment:").unwrap() + "StartFragment:".len();
        bytes[field..field + 10].copy_from_slice(format!("{:010}", start + 1).as_bytes());
        assert!(extract_cf_html_fragment(&bytes).is_none());
        let fragment = "a".repeat(vitral_core::clip::MAX_HTML_BYTES);
        assert_eq!(
            extract_cf_html_fragment(&build_cf_html(&fragment, None)).as_deref(),
            Some(fragment.as_str())
        );
        assert!(extract_cf_html_fragment(&build_cf_html(&(fragment + "a"), None)).is_none());
    }
}
