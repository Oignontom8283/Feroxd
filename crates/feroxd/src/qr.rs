//! QR codes, drawn as small SVG images (an authenticator to scan, a one-time link to send).

/// A QR code as a small SVG image (dark squares as one path), for the interface to show.
///
/// # Errors
/// If the text is too long for a QR code.
pub fn qr_svg(text: &str) -> Result<String, String> {
    use qrcode::{Color, EcLevel, QrCode};
    let code = QrCode::with_error_correction_level(text.as_bytes(), EcLevel::M)
        .map_err(|e| e.to_string())?;
    let width = code.width();
    let border = 4;
    let mut path = String::new();
    for (i, color) in code.to_colors().iter().enumerate() {
        if *color == Color::Dark {
            let (x, y) = (i % width + border, i / width + border);
            path.push_str(&format!("M{x} {y}h1v1h-1z"));
        }
    }
    let size = width + 2 * border;
    Ok(format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {size} {size}\" shape-rendering=\"crispEdges\"><rect width=\"{size}\" height=\"{size}\" fill=\"#fff\"/><path d=\"{path}\" fill=\"#000\"/></svg>"
    ))
}

/// A QR code to print in a terminal: two rows of squares per line, light on dark so that a camera reads it on the
/// usual dark background.
///
/// # Errors
/// If the text is too long for a QR code.
pub fn qr_text(text: &str) -> Result<String, String> {
    use qrcode::{Color, EcLevel, QrCode};
    let code = QrCode::with_error_correction_level(text.as_bytes(), EcLevel::L).map_err(|e| e.to_string())?;
    let (width, border) = (code.width(), 2);
    let colors = code.to_colors();
    let light = |x: usize, y: usize| {
        let inside = (border..width + border).contains(&x) && (border..width + border).contains(&y);
        !inside || colors[(y - border) * width + x - border] == Color::Light
    };
    let size = width + 2 * border;
    let mut out = String::new();
    for y in (0..size).step_by(2) {
        for x in 0..size {
            out.push(match (light(x, y), y + 1 < size && light(x, y + 1)) {
                (true, true) => '█',
                (true, false) => '▀',
                (false, true) => '▄',
                (false, false) => ' ',
            });
        }
        out.push('\n');
    }
    Ok(out)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_qr_code_is_drawn_as_one_path() {
        let svg = qr_svg("otpauth://totp/Feroxd:anna?secret=ABCDEF").unwrap();
        assert!(svg.starts_with("<svg") && svg.ends_with("</svg>"));
        assert!(svg.contains("<path d=\"M"));
        assert!(qr_svg(&"x".repeat(10_000)).is_err());
        let lines = qr_text("hello").unwrap();
        // version 1 is 21 squares wide, and the border 2 on each side
        assert_eq!(lines.lines().count(), 13);
        assert!(lines.lines().all(|l| l.chars().count() == 25));
    }
}
