use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;

use image::codecs::png::PngEncoder;
use image::{ExtendedColorType, ImageEncoder, ImageReader};

use crate::error::ClipboardError;

/// Maximum decoded pixel count (8K UHD: 7680 × 4320) accepted for clipboard images.
pub const MAX_DIB_PIXELS: u64 = 33_177_600;

const BITMAPINFOHEADER_SIZE: usize = 40;
const BI_RGB: u32 = 0;
const BI_BITFIELDS: u32 = 3;

fn read_u16_le(bytes: &[u8], offset: usize) -> Option<u16> {
    let slice = bytes.get(offset..offset + 2)?;
    Some(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_u32_le(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice = bytes.get(offset..offset + 4)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_i32_le(bytes: &[u8], offset: usize) -> Option<i32> {
    let slice = bytes.get(offset..offset + 4)?;
    Some(i32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

/// Validates dimensions against 0, `MAX_DIB_PIXELS`, and `usize` RGBA buffer limits.
fn validate_image_dimensions(width: u32, height: u32) -> Result<usize, ClipboardError> {
    if width == 0 || height == 0 {
        return Err(ClipboardError::InvalidImage(
            "image width and height must be non-zero".to_owned(),
        ));
    }

    let pixel_count = u64::from(width)
        .checked_mul(u64::from(height))
        .ok_or_else(|| ClipboardError::InvalidImage("image dimensions overflowed".to_owned()))?;
    if pixel_count > MAX_DIB_PIXELS {
        return Err(ClipboardError::InvalidImage(format!(
            "image pixel count {pixel_count} exceeds 8K safety limit ({MAX_DIB_PIXELS})"
        )));
    }

    let rgba_bytes = usize::try_from(pixel_count)
        .ok()
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| ClipboardError::InvalidImage("RGBA buffer size overflowed".to_owned()))?;
    Ok(rgba_bytes)
}

fn extract_channel(pixel: u32, mask: u32) -> u8 {
    if mask == 0 {
        return 0;
    }
    let shift = mask.trailing_zeros();
    let masked_shifted = (pixel & mask) >> shift;
    let width_bits = masked_shifted_bit_width(mask >> shift);
    if width_bits == 0 {
        return 0;
    }
    if width_bits == 8 && (mask >> shift) == 0xFF {
        return (masked_shifted & 0xFF) as u8;
    }
    let max_val = (1_u64 << width_bits.min(32)) - 1;
    if max_val == 0 {
        return 0;
    }
    let scaled = ((u64::from(masked_shifted) * 255) + (max_val / 2)) / max_val;
    scaled.min(255) as u8
}

fn masked_shifted_bit_width(shifted_mask: u32) -> u32 {
    32 - shifted_mask.leading_zeros()
}

/// Decodes a Windows `CF_DIB` (`BITMAPINFOHEADER`, 40-byte) or `CF_DIBV5` (`BITMAPV5HEADER`,
/// 124-byte) buffer into top-down `RGBA8` pixel bytes `(width, height, rgba)`.
///
/// Supports 32-bit (`BI_RGB` and `BI_BITFIELDS`) and 24-bit (`BI_RGB`, 4-byte padded rows),
/// handles both bottom-up (`biHeight > 0`) and top-down (`biHeight < 0`) scans, and fixes
/// all-zero alpha channels to opaque (`255`) when Windows sources omit alpha.
pub fn decode_dib_to_rgba(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), ClipboardError> {
    if bytes.len() < BITMAPINFOHEADER_SIZE {
        return Err(ClipboardError::InvalidImage(format!(
            "DIB buffer too short ({} bytes < {BITMAPINFOHEADER_SIZE})",
            bytes.len()
        )));
    }

    let bi_size_u32 = read_u32_le(bytes, 0)
        .ok_or_else(|| ClipboardError::InvalidImage("missing biSize header field".to_owned()))?;
    let bi_size = usize::try_from(bi_size_u32)
        .map_err(|_| ClipboardError::InvalidImage("biSize overflowed usize".to_owned()))?;
    if bi_size < BITMAPINFOHEADER_SIZE || bi_size > bytes.len() {
        return Err(ClipboardError::InvalidImage(format!(
            "invalid biSize {bi_size} for buffer of {} bytes",
            bytes.len()
        )));
    }

    let bi_width = read_i32_le(bytes, 4)
        .ok_or_else(|| ClipboardError::InvalidImage("missing biWidth".to_owned()))?;
    let bi_height = read_i32_le(bytes, 8)
        .ok_or_else(|| ClipboardError::InvalidImage("missing biHeight".to_owned()))?;
    if bi_width <= 0 || bi_height == 0 || bi_height == i32::MIN {
        return Err(ClipboardError::InvalidImage(format!(
            "invalid DIB dimensions {bi_width}×{bi_height}"
        )));
    }

    let width = u32::try_from(bi_width)
        .map_err(|_| ClipboardError::InvalidImage("negative biWidth".to_owned()))?;
    let height = bi_height.unsigned_abs();
    let top_down = bi_height < 0;
    let rgba_len = validate_image_dimensions(width, height)?;

    let bit_count = read_u16_le(bytes, 14)
        .ok_or_else(|| ClipboardError::InvalidImage("missing biBitCount".to_owned()))?;
    let compression = read_u32_le(bytes, 16)
        .ok_or_else(|| ClipboardError::InvalidImage("missing biCompression".to_owned()))?;
    let clr_used = read_u32_le(bytes, 32)
        .ok_or_else(|| ClipboardError::InvalidImage("missing biClrUsed".to_owned()))?;

    match (bit_count, compression) {
        (24, BI_RGB) | (32, BI_RGB) | (32, BI_BITFIELDS) => {}
        _ => {
            return Err(ClipboardError::InvalidImage(format!(
                "unsupported DIB format: bpp={bit_count}, compression={compression}"
            )));
        }
    }

    let mut pixel_offset = bi_size;
    let mut masks: Option<(u32, u32, u32, u32)> = None;

    if compression == BI_BITFIELDS {
        if bi_size == BITMAPINFOHEADER_SIZE {
            let mask_end = BITMAPINFOHEADER_SIZE + 12;
            if bytes.len() < mask_end {
                return Err(ClipboardError::InvalidImage(
                    "truncated BI_BITFIELDS color masks after 40-byte header".to_owned(),
                ));
            }
            let r_mask = read_u32_le(bytes, 40).ok_or_else(|| {
                ClipboardError::InvalidImage("missing red channel mask".to_owned())
            })?;
            let g_mask = read_u32_le(bytes, 44).ok_or_else(|| {
                ClipboardError::InvalidImage("missing green channel mask".to_owned())
            })?;
            let b_mask = read_u32_le(bytes, 48).ok_or_else(|| {
                ClipboardError::InvalidImage("missing blue channel mask".to_owned())
            })?;
            masks = Some((r_mask, g_mask, b_mask, 0));
            pixel_offset = pixel_offset
                .checked_add(12)
                .ok_or_else(|| ClipboardError::InvalidImage("pixel offset overflow".to_owned()))?;
        } else if bi_size >= 52 {
            let r_mask = read_u32_le(bytes, 40).ok_or_else(|| {
                ClipboardError::InvalidImage("missing V4/V5 red mask".to_owned())
            })?;
            let g_mask = read_u32_le(bytes, 44).ok_or_else(|| {
                ClipboardError::InvalidImage("missing V4/V5 green mask".to_owned())
            })?;
            let b_mask = read_u32_le(bytes, 48).ok_or_else(|| {
                ClipboardError::InvalidImage("missing V4/V5 blue mask".to_owned())
            })?;
            let a_mask = if bi_size >= 56 {
                read_u32_le(bytes, 52).unwrap_or(0)
            } else {
                0
            };
            masks = Some((r_mask, g_mask, b_mask, a_mask));
        } else {
            return Err(ClipboardError::InvalidImage(format!(
                "invalid BI_BITFIELDS header size {bi_size}"
            )));
        }
    }

    if clr_used > 0 {
        let palette_bytes = usize::try_from(clr_used)
            .ok()
            .and_then(|n| n.checked_mul(4))
            .ok_or_else(|| ClipboardError::InvalidImage("palette size overflow".to_owned()))?;
        pixel_offset = pixel_offset
            .checked_add(palette_bytes)
            .ok_or_else(|| ClipboardError::InvalidImage("pixel offset overflow".to_owned()))?;
    }

    let row_bits = u64::from(width)
        .checked_mul(u64::from(bit_count))
        .ok_or_else(|| ClipboardError::InvalidImage("row bit width overflow".to_owned()))?;
    let row_stride_u64 = row_bits.div_ceil(32) * 4;
    let row_stride = usize::try_from(row_stride_u64)
        .map_err(|_| ClipboardError::InvalidImage("row stride overflowed usize".to_owned()))?;
    let height_usize = usize::try_from(height)
        .map_err(|_| ClipboardError::InvalidImage("height overflowed usize".to_owned()))?;
    let width_usize = usize::try_from(width)
        .map_err(|_| ClipboardError::InvalidImage("width overflowed usize".to_owned()))?;

    let required_pixel_bytes = row_stride
        .checked_mul(height_usize)
        .ok_or_else(|| ClipboardError::InvalidImage("DIB pixel payload overflow".to_owned()))?;
    let required_total = pixel_offset
        .checked_add(required_pixel_bytes)
        .ok_or_else(|| ClipboardError::InvalidImage("DIB total size overflow".to_owned()))?;
    if required_total > bytes.len() {
        return Err(ClipboardError::InvalidImage(format!(
            "truncated DIB pixel payload: need {required_total} bytes, got {}",
            bytes.len()
        )));
    }

    let mut rgba = vec![0_u8; rgba_len];
    let mut has_nonzero_alpha = bit_count == 24;

    for dst_y in 0..height_usize {
        let src_y = if top_down {
            dst_y
        } else {
            height_usize - 1 - dst_y
        };
        let src_row_start = pixel_offset + src_y * row_stride;
        let src_row = &bytes[src_row_start..src_row_start + row_stride];
        let dst_row_start = dst_y * width_usize * 4;
        let dst_row = &mut rgba[dst_row_start..dst_row_start + width_usize * 4];

        match (bit_count, masks) {
            (24, _) => {
                for x in 0..width_usize {
                    let s = x * 3;
                    let d = x * 4;
                    dst_row[d] = src_row[s + 2];
                    dst_row[d + 1] = src_row[s + 1];
                    dst_row[d + 2] = src_row[s];
                    dst_row[d + 3] = 255;
                }
            }
            (32, None) => {
                for x in 0..width_usize {
                    let s = x * 4;
                    let d = x * 4;
                    let a = src_row[s + 3];
                    if a != 0 {
                        has_nonzero_alpha = true;
                    }
                    dst_row[d] = src_row[s + 2];
                    dst_row[d + 1] = src_row[s + 1];
                    dst_row[d + 2] = src_row[s];
                    dst_row[d + 3] = a;
                }
            }
            (32, Some((r_mask, g_mask, b_mask, a_mask))) => {
                for x in 0..width_usize {
                    let s = x * 4;
                    let pixel = u32::from_le_bytes([
                        src_row[s],
                        src_row[s + 1],
                        src_row[s + 2],
                        src_row[s + 3],
                    ]);
                    let r = extract_channel(pixel, r_mask);
                    let g = extract_channel(pixel, g_mask);
                    let b = extract_channel(pixel, b_mask);
                    let a = if a_mask == 0 {
                        0
                    } else {
                        extract_channel(pixel, a_mask)
                    };
                    if a != 0 {
                        has_nonzero_alpha = true;
                    }
                    let d = x * 4;
                    dst_row[d] = r;
                    dst_row[d + 1] = g;
                    dst_row[d + 2] = b;
                    dst_row[d + 3] = a;
                }
            }
            _ => unreachable!("bit_count validated above"),
        }
    }

    if !has_nonzero_alpha {
        for px in rgba.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }
    }

    Ok((width, height, rgba))
}

/// Encodes top-down `RGBA8` pixels as a standard 32-bit bottom-up `BI_RGB` `CF_DIB` buffer
/// (`40`-byte `BITMAPINFOHEADER` + BGRA rows) ready for `SetClipboardData(CF_DIB, ...)`.
pub fn encode_rgba_to_dib(
    width: u32,
    height: u32,
    rgba: &[u8],
) -> Result<Vec<u8>, ClipboardError> {
    let expected_len = validate_image_dimensions(width, height)?;
    if rgba.len() != expected_len {
        return Err(ClipboardError::InvalidImage(format!(
            "RGBA length mismatch: expected {expected_len} bytes for {width}×{height}, got {}",
            rgba.len()
        )));
    }

    let bi_width = i32::try_from(width)
        .map_err(|_| ClipboardError::InvalidImage("width exceeds i32::MAX".to_owned()))?;
    let bi_height = i32::try_from(height)
        .map_err(|_| ClipboardError::InvalidImage("height exceeds i32::MAX".to_owned()))?;
    let image_size_u32 = u32::try_from(expected_len)
        .map_err(|_| ClipboardError::InvalidImage("DIB pixel size exceeds u32::MAX".to_owned()))?;

    let total_len = BITMAPINFOHEADER_SIZE
        .checked_add(expected_len)
        .ok_or_else(|| ClipboardError::InvalidImage("DIB output buffer size overflow".to_owned()))?;
    let mut out = Vec::with_capacity(total_len);

    // 40-byte BITMAPINFOHEADER (little-endian).
    out.extend_from_slice(&(BITMAPINFOHEADER_SIZE as u32).to_le_bytes()); // biSize
    out.extend_from_slice(&bi_width.to_le_bytes()); // biWidth
    out.extend_from_slice(&bi_height.to_le_bytes()); // biHeight (>0 = bottom-up)
    out.extend_from_slice(&1_u16.to_le_bytes()); // biPlanes
    out.extend_from_slice(&32_u16.to_le_bytes()); // biBitCount
    out.extend_from_slice(&BI_RGB.to_le_bytes()); // biCompression
    out.extend_from_slice(&image_size_u32.to_le_bytes()); // biSizeImage
    out.extend_from_slice(&0_i32.to_le_bytes()); // biXPelsPerMeter
    out.extend_from_slice(&0_i32.to_le_bytes()); // biYPelsPerMeter
    out.extend_from_slice(&0_u32.to_le_bytes()); // biClrUsed
    out.extend_from_slice(&0_u32.to_le_bytes()); // biClrImportant

    let row_bytes = usize::try_from(width)
        .ok()
        .and_then(|w| w.checked_mul(4))
        .ok_or_else(|| ClipboardError::InvalidImage("row byte length overflow".to_owned()))?;
    let height_usize = usize::try_from(height)
        .map_err(|_| ClipboardError::InvalidImage("height overflow".to_owned()))?;

    for src_y in (0..height_usize).rev() {
        let start = src_y * row_bytes;
        let row = &rgba[start..start + row_bytes];
        for px in row.as_chunks::<4>().0 {
            out.push(px[2]); // B
            out.push(px[1]); // G
            out.push(px[0]); // R
            out.push(px[3]); // A
        }
    }

    Ok(out)
}

/// Encodes `RGBA8` pixels as a PNG file on disk cleanly using buffered I/O.
pub fn save_rgba_as_png(
    path: &Path,
    width: u32,
    height: u32,
    rgba: &[u8],
) -> Result<(), ClipboardError> {
    let expected_len = validate_image_dimensions(width, height)?;
    if rgba.len() != expected_len {
        return Err(ClipboardError::InvalidImage(format!(
            "RGBA length mismatch while writing PNG: expected {expected_len}, got {}",
            rgba.len()
        )));
    }

    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }

    let file = File::create(path)?;
    let mut writer = BufWriter::new(file);
    let encoder = PngEncoder::new(&mut writer);
    encoder
        .write_image(rgba, width, height, ExtendedColorType::Rgba8)
        .map_err(|err| ClipboardError::ImageCodec(err.to_string()))?;
    writer.flush()?;
    Ok(())
}

/// Decodes a PNG file from disk into `(width, height, rgba8)` within [`MAX_DIB_PIXELS`].
pub fn load_png_as_rgba(path: &Path) -> Result<(u32, u32, Vec<u8>), ClipboardError> {
    let reader = ImageReader::open(path)?
        .with_guessed_format()
        .map_err(ClipboardError::Io)?;
    let img = reader
        .decode()
        .map_err(|err| ClipboardError::ImageCodec(err.to_string()))?;
    let rgba = img.to_rgba8();
    let width = rgba.width();
    let height = rgba.height();
    let _ = validate_image_dimensions(width, height)?;
    Ok((width, height, rgba.into_raw()))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

    fn unique_temp_file(name: &str) -> PathBuf {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "opennotch_clip_dib_{}_{}_{name}",
            std::process::id(),
            seq
        ))
    }

    fn build_header(
        bi_size: u32,
        width: i32,
        height: i32,
        bit_count: u16,
        compression: u32,
    ) -> Vec<u8> {
        let mut hdr = vec![0_u8; bi_size as usize];
        hdr[0..4].copy_from_slice(&bi_size.to_le_bytes());
        hdr[4..8].copy_from_slice(&width.to_le_bytes());
        hdr[8..12].copy_from_slice(&height.to_le_bytes());
        hdr[12..14].copy_from_slice(&1_u16.to_le_bytes());
        hdr[14..16].copy_from_slice(&bit_count.to_le_bytes());
        hdr[16..20].copy_from_slice(&compression.to_le_bytes());
        hdr
    }

    #[test]
    fn decodes_24bit_bottom_up_with_4byte_row_padding() -> Result<(), ClipboardError> {
        // 3×2 24-bit DIB: each row is 3*3 = 9 bytes + 3 padding bytes = 12-byte stride.
        // Bottom-up => row 0 in DIB is y = 1 (bottom), row 1 in DIB is y = 0 (top).
        let mut dib = build_header(40, 3, 2, 24, BI_RGB);
        // Bottom row (y = 1): [Yellow(255,255,0), Cyan(0,255,255), White(255,255,255)] in BGR + 3 padding
        dib.extend_from_slice(&[
            0, 255, 255, // (0,1) RGB(255,255,0)
            255, 255, 0, // (1,1) RGB(0,255,255)
            255, 255, 255, // (2,1) RGB(255,255,255)
            0xAA, 0xBB, 0xCC, // padding
        ]);
        // Top row (y = 0): [Red(255,0,0), Green(0,255,0), Blue(0,0,255)] in BGR + 3 padding
        dib.extend_from_slice(&[
            0, 0, 255, // (0,0) RGB(255,0,0)
            0, 255, 0, // (1,0) RGB(0,255,0)
            255, 0, 0, // (2,0) RGB(0,0,255)
            0x11, 0x22, 0x33, // padding
        ]);

        let (w, h, rgba) = decode_dib_to_rgba(&dib)?;
        assert_eq!((w, h), (3, 2));
        assert_eq!(
            rgba,
            vec![
                255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, // top row
                255, 255, 0, 255, 0, 255, 255, 255, 255, 255, 255, 255, // bottom row
            ]
        );
        Ok(())
    }

    #[test]
    fn decodes_32bit_bitfields_40byte_header_and_fixes_all_zero_alpha(
    ) -> Result<(), ClipboardError> {
        // 2×1 32-bit BI_BITFIELDS with biSize == 40 => 12 bytes of RGB masks immediately after header.
        let mut dib = build_header(40, 2, 1, 32, BI_BITFIELDS);
        dib.extend_from_slice(&0x00FF_0000_u32.to_le_bytes()); // R mask
        dib.extend_from_slice(&0x0000_FF00_u32.to_le_bytes()); // G mask
        dib.extend_from_slice(&0x0000_00FF_u32.to_le_bytes()); // B mask
        // Two pixels with alpha byte explicitly 0 (common Windows GDI behavior).
        dib.extend_from_slice(&0x0010_2030_u32.to_le_bytes());
        dib.extend_from_slice(&0x00AA_BBCC_u32.to_le_bytes());

        let (w, h, rgba) = decode_dib_to_rgba(&dib)?;
        assert_eq!((w, h), (2, 1));
        assert_eq!(rgba, vec![0x10, 0x20, 0x30, 255, 0xAA, 0xBB, 0xCC, 255]);
        Ok(())
    }

    #[test]
    fn decodes_124byte_v5_top_down_dib_preserving_nonzero_alpha() -> Result<(), ClipboardError> {
        // Negative height => top-down BITMAPV5HEADER with custom RGBA bitmasks inside header.
        let mut dib = build_header(124, 2, -2, 32, BI_BITFIELDS);
        dib[40..44].copy_from_slice(&0x00FF_0000_u32.to_le_bytes()); // bV5RedMask
        dib[44..48].copy_from_slice(&0x0000_FF00_u32.to_le_bytes()); // bV5GreenMask
        dib[48..52].copy_from_slice(&0x0000_00FF_u32.to_le_bytes()); // bV5BlueMask
        dib[52..56].copy_from_slice(&0xFF00_0000_u32.to_le_bytes()); // bV5AlphaMask

        // Row 0 (top): (10,20,30,128), (40,50,60,255)
        dib.extend_from_slice(&0x800A_141E_u32.to_le_bytes());
        dib.extend_from_slice(&0xFF28_323C_u32.to_le_bytes());
        // Row 1 (bottom): (1,2,3,0), (4,5,6,64)
        dib.extend_from_slice(&0x0001_0203_u32.to_le_bytes());
        dib.extend_from_slice(&0x4004_0506_u32.to_le_bytes());

        let (w, h, rgba) = decode_dib_to_rgba(&dib)?;
        assert_eq!((w, h), (2, 2));
        assert_eq!(
            rgba,
            vec![
                10, 20, 30, 128, 40, 50, 60, 255, // top
                1, 2, 3, 0, 4, 5, 6, 64, // bottom (non-zero alpha present elsewhere => preserved)
            ]
        );
        Ok(())
    }

    #[test]
    fn roundtrip_encode_rgba_to_dib_and_png_disk() -> Result<(), ClipboardError> {
        let width = 3;
        let height = 2;
        let rgba = vec![
            12, 34, 56, 200, 78, 90, 123, 255, 255, 0, 128, 64, // row 0
            9, 8, 7, 255, 240, 220, 200, 180, 1, 2, 3, 255, // row 1
        ];

        let dib = encode_rgba_to_dib(width, height, &rgba)?;
        let (dw, dh, decoded) = decode_dib_to_rgba(&dib)?;
        assert_eq!((dw, dh), (width, height));
        assert_eq!(decoded, rgba);

        let png_path = unique_temp_file("roundtrip.png");
        save_rgba_as_png(&png_path, width, height, &rgba)?;
        let (pw, ph, png_rgba) = load_png_as_rgba(&png_path)?;
        assert_eq!((pw, ph), (width, height));
        assert_eq!(png_rgba, rgba);

        let _ = std::fs::remove_file(&png_path);
        Ok(())
    }

    #[test]
    fn rejects_invalid_dimensions_oversized_and_truncated_dibs() {
        assert!(decode_dib_to_rgba(&[0_u8; 16]).is_err());

        let zero_w = build_header(40, 0, 10, 32, BI_RGB);
        assert!(decode_dib_to_rgba(&zero_w).is_err());

        let huge = build_header(40, 8000, 5000, 32, BI_RGB); // 40M px > MAX_DIB_PIXELS
        assert!(decode_dib_to_rgba(&huge).is_err());

        let min_height = build_header(40, 4, i32::MIN, 32, BI_RGB);
        assert!(decode_dib_to_rgba(&min_height).is_err());

        let truncated = build_header(40, 2, 2, 32, BI_RGB); // missing 16 pixel bytes
        assert!(decode_dib_to_rgba(&truncated).is_err());
    }
}
