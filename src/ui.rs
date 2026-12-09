//! Terminal styling based on the RemoteLink palette (true-color ANSI escapes).

use std::io::IsTerminal;

/// RemoteLink palette (shared with the Android app).
pub const TEAL: (u8, u8, u8) = (11, 122, 105); // #0B7A69 - primary
pub const RED: (u8, u8, u8) = (217, 28, 36); // #D91C24 - danger / accent
pub const GREEN: (u8, u8, u8) = (74, 124, 44); // #4A7C2C - success
pub const NIGHT: (u8, u8, u8) = (26, 43, 76); // #1A2B4C - dark background / badges
pub const BEIGE: (u8, u8, u8) = (197, 178, 158); // #C5B29E - secondary text
pub const WHITE: (u8, u8, u8) = (244, 245, 246); // #F4F5F6 - main text

fn colors_enabled() -> bool {
    std::env::var_os("NO_COLOR").is_none() && std::io::stdout().is_terminal()
}

/// Foreground color.
pub fn fg(text: &str, (r, g, b): (u8, u8, u8)) -> String {
    if colors_enabled() {
        format!("\x1b[38;2;{r};{g};{b}m{text}\x1b[0m")
    } else {
        text.to_string()
    }
}

/// Bold foreground color.
pub fn bold(text: &str, (r, g, b): (u8, u8, u8)) -> String {
    if colors_enabled() {
        format!("\x1b[1;38;2;{r};{g};{b}m{text}\x1b[0m")
    } else {
        text.to_string()
    }
}

/// Badge: light text on a colored background.
pub fn badge(text: &str, (r, g, b): (u8, u8, u8)) -> String {
    if colors_enabled() {
        let (wr, wg, wb) = WHITE;
        format!("\x1b[1;38;2;{wr};{wg};{wb};48;2;{r};{g};{b}m {text} \x1b[0m")
    } else {
        format!("[{text}]")
    }
}

pub fn banner() {
    println!();
    println!("{}  {}", badge("RemoteLink", TEAL), fg("Linux <-> Android", BEIGE));
    println!();
}

pub fn ok(msg: &str) {
    println!("{} {}", bold("✔", GREEN), fg(msg, WHITE));
}

pub fn warn(msg: &str) {
    println!("{} {}", bold("!", RED), fg(msg, WHITE));
}

pub fn kv(key: &str, value: &str) {
    println!("  {:<14} {}", fg(key, BEIGE), bold(value, WHITE));
}

/// Groups a hex fingerprint as AB:CD:... for human comparison.
pub fn pretty_fingerprint(fp: &str) -> String {
    fp.as_bytes()
        .chunks(2)
        .map(|c| String::from_utf8_lossy(c).to_uppercase())
        .collect::<Vec<_>>()
        .join(":")
}

/// Renders a QR code for the terminal. With colors enabled it forces black modules on a
/// white background (works on dark and light terminal themes alike).
pub fn render_qr(data: &str) -> anyhow::Result<String> {
    use qrcode::{Color, EcLevel, QrCode};
    let code = QrCode::with_error_correction_level(data.as_bytes(), EcLevel::M)?;

    if !colors_enabled() {
        use qrcode::render::unicode::Dense1x2;
        return Ok(code.render::<Dense1x2>().quiet_zone(true).build());
    }

    const QUIET: usize = 3;
    let width = code.width();
    let colors = code.to_colors();
    let size = width + QUIET * 2;
    let is_dark = |x: usize, y: usize| -> bool {
        if x < QUIET || y < QUIET || x >= width + QUIET || y >= width + QUIET {
            return false;
        }
        colors[(y - QUIET) * width + (x - QUIET)] == Color::Dark
    };

    let mut out = String::new();
    let mut y = 0;
    while y < size {
        for x in 0..size {
            let top = is_dark(x, y);
            let bottom = y + 1 < size && is_dark(x, y + 1);
            let fg = if top { "30" } else { "97" };
            let bg = if bottom { "40" } else { "107" };
            out.push_str(&format!("\x1b[{fg};{bg}m▀"));
        }
        out.push_str("\x1b[0m\n");
        y += 2;
    }
    Ok(out)
}
