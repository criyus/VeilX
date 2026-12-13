use image::imageops::FilterType;
use qrcode::{Color, EcLevel, QrCode};
use slint::{Color as SlintColor, Image, Rgba8Pixel, SharedPixelBuffer};

/// Soft silver-white fallback accent (`#D4D4D8`) used when no artwork or vivid hue is present.
pub const DEFAULT_ACCENT_RGB: [u8; 3] = [0xD4, 0xD4, 0xD8];

/// Decoded RGBA8 pixel buffer safe to transport across threads before building a Slint [`Image`].
#[derive(Debug, Clone)]
pub struct DecodedRgba {
    pub width: u32,
    pub height: u32,
    pub bytes: Vec<u8>,
}

/// Anisotropic `6×28` ambient backdrop plus exact top-left and top-right pixel colors for
/// seamless `Notch` ear blending.
#[derive(Debug, Clone)]
pub struct AmbientMediaBackdrop {
    pub texture: DecodedRgba,
    pub left_ear_rgb: [u8; 3],
    pub right_ear_rgb: [u8; 3],
}

impl DecodedRgba {
    /// Converts decoded RGBA8 bytes into a Slint [`Image`] on the UI thread.
    pub fn into_slint_image(self) -> Image {
        let buffer =
            SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(&self.bytes, self.width, self.height);
        Image::from_rgba8(buffer)
    }
}

/// Converts an `[R, G, B]` accent triple and opacity (`0.0..=1.0`) into a Slint [`SlintColor`].
pub fn accent_rgba_to_slint_color(rgb: [u8; 3], alpha: f32) -> SlintColor {
    let clamped = if alpha.is_finite() {
        alpha.clamp(0.0, 1.0)
    } else {
        1.0
    };
    let a = (clamped * 255.0).round().clamp(0.0, 255.0) as u8;
    SlintColor::from_argb_u8(a, rgb[0], rgb[1], rgb[2])
}

/// Extracts a dominant, vivid, dark-surface-legible accent color (`[R, G, B]`) from an
/// album artwork RGBA8 pixel buffer.
///
/// Guarantees a minimum perceived brightness on `#0A0A0CF7` deep black surfaces, and
/// returns [`DEFAULT_ACCENT_RGB`] (`#D4D4D8`) when artwork is empty or monochromatic.
pub fn extract_accent_rgb(rgba: &[u8], width: u32, height: u32) -> [u8; 3] {
    let pixel_count = usize::try_from(width)
        .ok()
        .and_then(|w| usize::try_from(height).ok().and_then(|h| w.checked_mul(h)))
        .unwrap_or(0);
    if pixel_count == 0 || rgba.len() < pixel_count.saturating_mul(4) {
        return DEFAULT_ACCENT_RGB;
    }

    const HUE_BUCKETS: usize = 24;
    let mut bucket_weight = [0.0_f64; HUE_BUCKETS];
    let mut bucket_r = [0.0_f64; HUE_BUCKETS];
    let mut bucket_g = [0.0_f64; HUE_BUCKETS];
    let mut bucket_b = [0.0_f64; HUE_BUCKETS];

    let step = (pixel_count / 2048).max(1);
    let mut idx = 0;
    while idx < pixel_count {
        let off = idx * 4;
        let a = rgba[off + 3];
        if a >= 128 {
            let r = f64::from(rgba[off]) / 255.0;
            let g = f64::from(rgba[off + 1]) / 255.0;
            let b = f64::from(rgba[off + 2]) / 255.0;
            let (h, s, l) = rgb_to_hsl(r, g, b);

            if s >= 0.18 && (0.10..=0.92).contains(&l) {
                let vividness = s * s * (1.0 - (l - 0.52).abs()).max(0.25);
                let bucket = ((h / 360.0) * HUE_BUCKETS as f64).floor() as usize % HUE_BUCKETS;
                bucket_weight[bucket] += vividness;
                bucket_r[bucket] += r * vividness;
                bucket_g[bucket] += g * vividness;
                bucket_b[bucket] += b * vividness;
            }
        }
        idx += step;
    }

    let mut best_bucket = None;
    let mut best_weight = 0.0_f64;
    for (i, &w) in bucket_weight.iter().enumerate() {
        if w > best_weight {
            best_weight = w;
            best_bucket = Some(i);
        }
    }

    let Some(winner) = best_bucket else {
        return DEFAULT_ACCENT_RGB;
    };
    if best_weight < 0.05 {
        return DEFAULT_ACCENT_RGB;
    }

    let avg_r = bucket_r[winner] / best_weight;
    let avg_g = bucket_g[winner] / best_weight;
    let avg_b = bucket_b[winner] / best_weight;

    let (h, s, l) = rgb_to_hsl(avg_r, avg_g, avg_b);
    let lifted_s = s.clamp(0.46, 0.88);
    let lifted_l = l.clamp(0.58, 0.74);
    let (out_r, out_g, out_b) = hsl_to_rgb(h, lifted_s, lifted_l);

    [
        (out_r * 255.0).round().clamp(0.0, 255.0) as u8,
        (out_g * 255.0).round().clamp(0.0, 255.0) as u8,
        (out_b * 255.0).round().clamp(0.0, 255.0) as u8,
    ]
}

fn rgb_to_hsl(r: f64, g: f64, b: f64) -> (f64, f64, f64) {
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let delta = max - min;
    let l = (max + min) * 0.5;

    if delta <= 1e-6 {
        return (0.0, 0.0, l);
    }

    let s = if l > 0.5 {
        delta / (2.0 - max - min)
    } else {
        delta / (max + min)
    };

    let mut h = if (max - r).abs() <= 1e-6 {
        (g - b) / delta + if g < b { 6.0 } else { 0.0 }
    } else if (max - g).abs() <= 1e-6 {
        (b - r) / delta + 2.0
    } else {
        (r - g) / delta + 4.0
    };
    h *= 60.0;
    if h < 0.0 {
        h += 360.0;
    }
    (h % 360.0, s.clamp(0.0, 1.0), l.clamp(0.0, 1.0))
}

fn hsl_to_rgb(h: f64, s: f64, l: f64) -> (f64, f64, f64) {
    if s <= 1e-6 {
        return (l, l, l);
    }

    let q = if l < 0.5 {
        l * (1.0 + s)
    } else {
        l + s - l * s
    };
    let p = 2.0 * l - q;
    let hk = (h % 360.0) / 360.0;

    (
        hue_to_channel(p, q, hk + 1.0 / 3.0),
        hue_to_channel(p, q, hk),
        hue_to_channel(p, q, hk - 1.0 / 3.0),
    )
}

fn hue_to_channel(p: f64, q: f64, t_raw: f64) -> f64 {
    let t = if t_raw < 0.0 {
        t_raw + 1.0
    } else if t_raw > 1.0 {
        t_raw - 1.0
    } else {
        t_raw
    };

    if t < 1.0 / 6.0 {
        p + (q - p) * 6.0 * t
    } else if t < 0.5 {
        q
    } else if t < 2.0 / 3.0 {
        p + (q - p) * (2.0 / 3.0 - t) * 6.0
    } else {
        p
    }
}

/// Formats elapsed media milliseconds as `m:ss` (or `h:mm:ss` when >= 1 hour).
pub fn format_elapsed_ms(ms: u64) -> String {
    let total_secs = ms / 1000;
    let hours = total_secs / 3600;
    let mins = (total_secs % 3600) / 60;
    let secs = total_secs % 60;
    if hours > 0 {
        format!("{hours}:{mins:02}:{secs:02}")
    } else {
        format!("{mins}:{secs:02}")
    }
}

/// Formats remaining media time as `-m:ss` (or `-h:mm:ss`), returning `-0:00` if unknown.
pub fn format_remaining_ms(position_ms: u64, duration_ms: u64) -> String {
    let remaining = duration_ms.saturating_sub(position_ms);
    format!("-{}", format_elapsed_ms(remaining))
}

/// Decodes raw SMTC thumbnail bytes (PNG/JPEG/WebP/BMP/GIF) into RGBA8 pixels.
pub fn decode_thumbnail_rgba(raw_bytes: &[u8]) -> Option<DecodedRgba> {
    let dynamic = image::load_from_memory(raw_bytes).ok()?;
    let rgba = dynamic.into_rgba8();
    let (width, height) = rgba.dimensions();
    if width == 0 || height == 0 {
        return None;
    }
    Some(DecodedRgba {
        width,
        height,
        bytes: rgba.into_raw(),
    })
}

fn smoothstep(edge0: f64, edge1: f64, x: f64) -> f64 {
    let span = edge1 - edge0;
    if span <= 1e-6 {
        return 1.0;
    }
    let t = ((x - edge0) / span).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Produces an anisotropic `6×28` horizontal-band RGBA8 texture with embedded saturation boost
/// (`1.25×`), readability brightness scaling (`0.52×`), and vertical top/bottom vignette, along
/// with exact top-left `(0, 0)` and top-right `(w - 1, 0)` RGB colors for `Notch` ears.
pub fn generate_ambient_backdrop(raw_bytes: &[u8]) -> Option<AmbientMediaBackdrop> {
    let dynamic = image::load_from_memory(raw_bytes).ok()?;
    generate_ambient_backdrop_from_dynamic(&dynamic)
}

/// Core anisotropic `6×28` ambient backdrop generator shared by both live SMTC covers and
/// the Settings preview fallback artwork so visuals match 1:1.
pub fn generate_ambient_backdrop_from_dynamic(
    dynamic: &image::DynamicImage,
) -> Option<AmbientMediaBackdrop> {
    if dynamic.width() == 0 || dynamic.height() == 0 {
        return None;
    }

    const TEX_W: u32 = 6;
    const TEX_H: u32 = 28;
    let tiny = dynamic.resize_exact(TEX_W, TEX_H, FilterType::Triangle);
    let mut rgba = tiny.blur(0.6).into_rgba8();
    let w = rgba.width();
    let h = rgba.height();
    let denom_y = f64::from(h.saturating_sub(1).max(1));

    for (y, row) in rgba.rows_mut().enumerate() {
        let yn = (y as f64) / denom_y;
        let top_factor = if yn < 0.18 {
            0.22 + 0.78 * smoothstep(0.0, 0.18, yn)
        } else {
            1.0
        };
        let bottom_factor = if yn > 0.78 {
            0.18 + 0.82 * (1.0 - smoothstep(0.78, 1.0, yn))
        } else {
            1.0
        };
        let vignette = top_factor.min(bottom_factor);

        for px in row {
            let r = f64::from(px[0]) / 255.0;
            let g = f64::from(px[1]) / 255.0;
            let b = f64::from(px[2]) / 255.0;
            let (hue, sat, lit) = rgb_to_hsl(r, g, b);
            let adj_sat = (sat * 1.25).clamp(0.0, 1.0);
            let adj_lit = (lit * 0.52 * vignette).clamp(0.0, 1.0);
            let (out_r, out_g, out_b) = hsl_to_rgb(hue, adj_sat, adj_lit);

            px[0] = (out_r * 255.0).round().clamp(0.0, 255.0) as u8;
            px[1] = (out_g * 255.0).round().clamp(0.0, 255.0) as u8;
            px[2] = (out_b * 255.0).round().clamp(0.0, 255.0) as u8;
            px[3] = 255;
        }
    }

    let left_px = rgba.get_pixel(0, 0);
    let right_px = rgba.get_pixel(w.saturating_sub(1), 0);
    let left_ear_rgb = [left_px[0], left_px[1], left_px[2]];
    let right_ear_rgb = [right_px[0], right_px[1], right_px[2]];

    Some(AmbientMediaBackdrop {
        texture: DecodedRgba {
            width: w,
            height: h,
            bytes: rgba.into_raw(),
        },
        left_ear_rgb,
        right_ear_rgb,
    })
}

/// Procedural multi-layered album cover plus its production-pipeline ambient backdrop and
/// extracted accent RGB, used by `SettingsWindow`'s live preview when no real SMTC media is active.
#[derive(Debug, Clone)]
pub struct SamplePreviewMediaArt {
    pub cover: DecodedRgba,
    pub ambient: Option<AmbientMediaBackdrop>,
    pub accent_rgb: [u8; 3],
}

/// Generates a crisp `128×128` multi-layered sunset/horizon artwork and runs it through the
/// exact production [`extract_accent_rgb`] and [`generate_ambient_backdrop_from_dynamic`]
/// pipeline (zero disk I/O, zero `unsafe`).
pub fn generate_sample_preview_media_art() -> SamplePreviewMediaArt {
    const SIDE: u32 = 128;
    let mut img = image::RgbaImage::new(SIDE, SIDE);
    let side_f = f64::from(SIDE);

    for y in 0..SIDE {
        let v = (f64::from(y) + 0.5) / side_f;
        for x in 0..SIDE {
            let u = (f64::from(x) + 0.5) / side_f;

            // Layered twilight sky: deep indigo top -> violet mid -> warm coral horizon
            let sky_r = if v < 0.56 {
                let t = v / 0.56;
                0.08 + 0.44 * t * t + 0.08 * (1.0 - u)
            } else {
                let t = (v - 0.56) / 0.44;
                0.52 * (1.0 - t * 0.72) + 0.14 * (1.0 - (u - 0.5).abs() * 2.0).max(0.0)
            };
            let sky_g = if v < 0.56 {
                let t = v / 0.56;
                0.10 + 0.16 * t + 0.12 * t * t
            } else {
                let t = (v - 0.56) / 0.44;
                0.24 * (1.0 - t * 0.75) + 0.06 * u
            };
            let sky_b = if v < 0.56 {
                let t = v / 0.56;
                0.28 + 0.30 * (1.0 - (t - 0.35).abs()).clamp(0.0, 1.0)
            } else {
                let t = (v - 0.56) / 0.44;
                0.38 * (1.0 - t * 0.65) + 0.10 * (1.0 - u)
            };

            let mut r = sky_r;
            let mut g = sky_g;
            let mut b = sky_b;

            // Warm glowing sunset orb & atmospheric halo centered above the horizon
            let dx = u - 0.52;
            let dy = v - 0.44;
            let dist = (dx * dx + dy * dy).sqrt();
            let halo = (-dist * 4.2).exp() * 0.58;
            r += halo * 1.05;
            g += halo * 0.42;
            b += halo * 0.55;

            if dist < 0.21 {
                let orb_t = 1.0 - smoothstep(0.185, 0.21, dist);
                let grad = ((v - 0.23) / 0.42).clamp(0.0, 1.0);
                // Subtle retro horizontal bands across lower sun disc
                let stripe = if v > 0.45 && ((y / 4) % 2 == 0) {
                    0.55
                } else {
                    1.0
                };
                let orb_r = (1.00 - grad * 0.08) * stripe;
                let orb_g = (0.78 - grad * 0.48) * stripe;
                let orb_b = (0.42 + grad * 0.18) * stripe;
                r = r * (1.0 - orb_t) + orb_r * orb_t;
                g = g * (1.0 - orb_t) + orb_g * orb_t;
                b = b * (1.0 - orb_t) + orb_b * orb_t;
            }

            // Layered dark geometric mountain ridges along horizon (v >= 0.57)
            let ridge_far = 0.59 + 0.045 * (u * 9.5 + 0.6).sin() + 0.025 * (u * 21.0).cos();
            if v > ridge_far {
                let t = smoothstep(ridge_far, ridge_far + 0.015, v);
                r = r * (1.0 - t) + 0.16 * t;
                g = g * (1.0 - t) + 0.09 * t;
                b = b * (1.0 - t) + 0.24 * t;
            }

            let ridge_near = 0.69 + 0.055 * (u * 7.2 + 2.4).sin() + 0.02 * (u * 17.0).cos();
            if v > ridge_near {
                let t = smoothstep(ridge_near, ridge_near + 0.015, v);
                let shimmer = 0.08 * (1.0 - (u - 0.52).abs() * 2.2).max(0.0);
                r = r * (1.0 - t) + (0.06 + shimmer * 1.4) * t;
                g = g * (1.0 - t) + (0.04 + shimmer * 0.5) * t;
                b = b * (1.0 - t) + (0.11 + shimmer * 0.9) * t;
            }

            // Subtle crisp starlight accents in upper sky
            if v < 0.34 {
                let hash = (x.wrapping_mul(374_761_393) ^ y.wrapping_mul(668_265_263))
                    .wrapping_mul(1_274_126_177);
                if hash % 229 == 0 {
                    r = (r + 0.62).min(1.0);
                    g = (g + 0.64).min(1.0);
                    b = (b + 0.72).min(1.0);
                }
            }

            img.put_pixel(
                x,
                y,
                image::Rgba([
                    (r.clamp(0.0, 1.0) * 255.0).round() as u8,
                    (g.clamp(0.0, 1.0) * 255.0).round() as u8,
                    (b.clamp(0.0, 1.0) * 255.0).round() as u8,
                    255,
                ]),
            );
        }
    }

    let raw = img.as_raw().clone();
    let accent_rgb = extract_accent_rgb(&raw, SIDE, SIDE);
    let dynamic = image::DynamicImage::ImageRgba8(img);
    let ambient = generate_ambient_backdrop_from_dynamic(&dynamic);

    SamplePreviewMediaArt {
        cover: DecodedRgba {
            width: SIDE,
            height: SIDE,
            bytes: raw,
        },
        ambient,
        accent_rgb,
    }
}

/// Rasterizes a QR code for `url` into a crisp monochrome RGBA8 buffer with quiet zone.
pub fn render_qr_rgba(url: &str) -> Option<DecodedRgba> {
    let code = QrCode::with_error_correction_level(url.as_bytes(), EcLevel::M).ok()?;
    let modules = code.width();
    if modules == 0 {
        return None;
    }

    let quiet: usize = 2;
    let total_modules = modules.checked_add(quiet.checked_mul(2)?)?;
    let scale: usize = (200 / total_modules).max(2);
    let side = total_modules.checked_mul(scale)?;
    let side_u32 = u32::try_from(side).ok()?;

    let total_bytes = side.checked_mul(side)?.checked_mul(4)?;
    let mut pixels = vec![255u8; total_bytes];

    for my in 0..modules {
        for mx in 0..modules {
            if code[(mx, my)] == Color::Dark {
                let start_x = (mx + quiet) * scale;
                let start_y = (my + quiet) * scale;
                for dy in 0..scale {
                    let row_offset = (start_y + dy) * side;
                    for dx in 0..scale {
                        let idx = (row_offset + start_x + dx) * 4;
                        if idx + 3 < pixels.len() {
                            pixels[idx] = 10;
                            pixels[idx + 1] = 10;
                            pixels[idx + 2] = 12;
                            pixels[idx + 3] = 255;
                        }
                    }
                }
            }
        }
    }

    Some(DecodedRgba {
        width: side_u32,
        height: side_u32,
        bytes: pixels,
    })
}

/// Formats a byte count into a compact human-readable label.
pub fn format_byte_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;

    let value = bytes as f64;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if value < MB {
        format!("{:.1} KB", value / KB)
    } else if value < GB {
        format!("{:.2} MB", value / MB)
    } else {
        format!("{:.2} GB", value / GB)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_non_empty_qr_rgba_buffer() {
        let decoded = render_qr_rgba("http://192.168.1.20:54321/?token=abcdef123456");
        assert!(decoded.is_some());
        if let Some(buf) = decoded {
            assert_eq!(buf.width, buf.height);
            assert!(buf.width >= 60);
            assert_eq!(
                buf.bytes.len(),
                usize::try_from(buf.width).unwrap_or(0)
                    * usize::try_from(buf.height).unwrap_or(0)
                    * 4
            );
        }
    }

    #[test]
    fn formats_byte_sizes_cleanly() {
        assert_eq!(format_byte_size(512), "512 B");
        assert_eq!(format_byte_size(2048), "2.0 KB");
        assert_eq!(format_byte_size(5 * 1024 * 1024), "5.00 MB");
    }

    #[test]
    fn extract_accent_falls_back_on_empty_or_gray_and_lifts_dark_vivid_hues() {
        assert_eq!(extract_accent_rgb(&[], 0, 0), DEFAULT_ACCENT_RGB);

        // Monochromatic gray image returns default silver-white accent.
        let gray = [90u8, 90, 90, 255].repeat(64);
        assert_eq!(extract_accent_rgb(&gray, 8, 8), DEFAULT_ACCENT_RGB);

        // Dark crimson artwork must stay reddish AND lift brightness for dark-mode readability.
        let crimson = [110u8, 20, 35, 255].repeat(64);
        let accent = extract_accent_rgb(&crimson, 8, 8);
        assert!(accent[0] > accent[1] && accent[0] > accent[2]);
        assert!(accent[0] >= 170);
    }

    #[test]
    fn formats_media_elapsed_and_remaining_timestamps() {
        assert_eq!(format_elapsed_ms(0), "0:00");
        assert_eq!(format_elapsed_ms(98_000), "1:38");
        assert_eq!(format_elapsed_ms(3_725_000), "1:02:05");
        assert_eq!(format_remaining_ms(98_000, 186_000), "-1:28");
        assert_eq!(format_remaining_ms(200_000, 186_000), "-0:00");
    }

    #[test]
    fn generates_anisotropic_6x28_ambient_backdrop_with_vignette_and_ear_colors() {
        let img = image::RgbaImage::from_fn(32, 32, |x, _| {
            if x < 16 {
                image::Rgba([220, 40, 60, 255])
            } else {
                image::Rgba([40, 120, 220, 255])
            }
        });
        let mut png_bytes = std::io::Cursor::new(Vec::new());
        let ok = image::DynamicImage::ImageRgba8(img)
            .write_to(&mut png_bytes, image::ImageFormat::Png)
            .is_ok();
        assert!(ok);

        let ambient = generate_ambient_backdrop(png_bytes.get_ref());
        assert!(ambient.is_some());
        if let Some(bd) = ambient {
            assert_eq!(bd.texture.width, 6);
            assert_eq!(bd.texture.height, 28);
            assert_eq!(bd.texture.bytes.len(), 6 * 28 * 4);

            // Exact top-left (0, 0) and top-right (5, 0) RGB extraction.
            let b = &bd.texture.bytes;
            assert_eq!(bd.left_ear_rgb, [b[0], b[1], b[2]]);
            let tr_off = 5 * 4;
            assert_eq!(bd.right_ear_rgb, [b[tr_off], b[tr_off + 1], b[tr_off + 2]]);

            // Top row (y=0) is vignette-darkened relative to middle band (y=14).
            let mid_off = (14 * 6) * 4;
            let top_sum = u16::from(b[0]) + u16::from(b[1]) + u16::from(b[2]);
            let mid_sum =
                u16::from(b[mid_off]) + u16::from(b[mid_off + 1]) + u16::from(b[mid_off + 2]);
            assert!(top_sum < mid_sum);
        }
    }

    #[test]
    fn generates_sample_preview_media_art_with_ambient_and_vivid_accent() {
        let sample = generate_sample_preview_media_art();
        assert_eq!((sample.cover.width, sample.cover.height), (128, 128));
        assert_eq!(sample.cover.bytes.len(), 128 * 128 * 4);
        assert_ne!(sample.accent_rgb, DEFAULT_ACCENT_RGB);
        let ambient = sample.ambient;
        assert!(ambient.is_some());
        if let Some(bd) = ambient {
            assert_eq!((bd.texture.width, bd.texture.height), (6, 28));
        }
    }
}
