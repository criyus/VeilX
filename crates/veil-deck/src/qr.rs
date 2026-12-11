use qrcode::render::{svg, unicode};
use qrcode::{EcLevel, QrCode};

use crate::error::DeckError;

/// Renders `content` as a crisp inline SVG QR code.
pub fn render_qr_svg(content: &str) -> Result<String, DeckError> {
    let code = QrCode::with_error_correction_level(content.as_bytes(), EcLevel::M)
        .map_err(|err| DeckError::QrGeneration(err.to_string()))?;

    let svg_xml = code
        .render::<svg::Color<'_>>()
        .min_dimensions(220, 220)
        .dark_color(svg::Color("#0f172a"))
        .light_color(svg::Color("#ffffff"))
        .build();

    Ok(svg_xml)
}

/// Renders `content` as a compact UTF-8 half-block QR code for dark terminals.
pub fn render_qr_ascii(content: &str) -> Result<String, DeckError> {
    let code = QrCode::with_error_correction_level(content.as_bytes(), EcLevel::M)
        .map_err(|err| DeckError::QrGeneration(err.to_string()))?;

    let rendered = code
        .render::<unicode::Dense1x2>()
        .dark_color(unicode::Dense1x2::Light)
        .light_color(unicode::Dense1x2::Dark)
        .quiet_zone(true)
        .build();

    Ok(rendered)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_valid_svg_and_ascii_qr_codes() -> Result<(), DeckError> {
        let url = "http://192.168.1.50:54321/?token=0123456789abcdef";
        let svg = render_qr_svg(url)?;
        assert!(svg.contains("<svg"));
        assert!(svg.contains("</svg>"));

        let ascii = render_qr_ascii(url)?;
        assert!(ascii.lines().count() > 8);
        assert!(ascii.contains('\u{2588}') || ascii.contains('\u{2580}'));
        Ok(())
    }
}
