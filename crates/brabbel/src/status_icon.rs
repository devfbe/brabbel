//! The tray icon: brabbel's speech bubble on a disc whose color tells
//! whether the microphone sends. It is drawn with cairo and handed to the
//! tray as pixels, so it needs no installed icon theme.

use std::f64::consts::{FRAC_PI_2, PI};

use gtk::cairo;

/// What the icon shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Look {
    /// Connected, the microphone is open but nobody is talking.
    Idle,
    Sending,
    Muted,
    Deafened,
    Reconnecting,
}

/// Pixel sizes handed to the tray; hosts pick the closest one.
const SIZES: [i32; 6] = [16, 22, 24, 32, 48, 64];

type Rgb = (f64, f64, f64);

const GREEN: Rgb = (
    0x2e as f64 / 255.0,
    0xc2 as f64 / 255.0,
    0x7e as f64 / 255.0,
);
const RED: Rgb = (
    0xe0 as f64 / 255.0,
    0x1b as f64 / 255.0,
    0x24 as f64 / 255.0,
);
/// Readable on light and dark panels alike.
const GREY: Rgb = (
    0x77 as f64 / 255.0,
    0x76 as f64 / 255.0,
    0x7b as f64 / 255.0,
);
const BLUE: Rgb = (
    0x35 as f64 / 255.0,
    0x84 as f64 / 255.0,
    0xe4 as f64 / 255.0,
);
const WHITE: Rgb = (1.0, 1.0, 1.0);

/// The icon in all sizes, as ARGB32 in network byte order. `attention`
/// adds a dot for unread private messages.
pub fn pixmaps(look: Look, attention: bool) -> Vec<ksni::Icon> {
    SIZES
        .iter()
        .filter_map(|&size| render(look, attention, size))
        .collect()
}

fn render(look: Look, attention: bool, size: i32) -> Option<ksni::Icon> {
    let mut surface = cairo::ImageSurface::create(cairo::Format::ARgb32, size, size).ok()?;
    {
        let cr = cairo::Context::new(&surface).ok()?;
        // Drawn on a 24×24 grid.
        cr.scale(f64::from(size) / 24.0, f64::from(size) / 24.0);
        draw(&cr, look, attention).ok()?;
    }
    surface.flush();
    let stride = usize::try_from(surface.stride()).ok()?;
    let side = usize::try_from(size).ok()?;
    let data = surface.data().ok()?;
    let mut argb = Vec::with_capacity(side * side * 4);
    for row in data.chunks(stride).take(side) {
        for px in row[..side * 4].chunks_exact(4) {
            // Cairo stores premultiplied native-endian words.
            let word = u32::from_ne_bytes([px[0], px[1], px[2], px[3]]);
            let [a, r, g, b] = word.to_be_bytes();
            argb.extend([
                a,
                unpremultiply(r, a),
                unpremultiply(g, a),
                unpremultiply(b, a),
            ]);
        }
    }
    Some(ksni::Icon {
        width: size,
        height: size,
        data: argb,
    })
}

fn unpremultiply(channel: u8, alpha: u8) -> u8 {
    if alpha == 0 {
        return 0;
    }
    let value = (u32::from(channel) * 255 + u32::from(alpha) / 2) / u32::from(alpha);
    u8::try_from(value.min(255)).unwrap_or(u8::MAX)
}

fn draw(cr: &cairo::Context, look: Look, attention: bool) -> Result<(), cairo::Error> {
    let disc = match look {
        Look::Sending => GREEN,
        Look::Muted | Look::Deafened => RED,
        Look::Idle | Look::Reconnecting => GREY,
    };
    if look == Look::Reconnecting {
        cr.push_group();
    }
    set(cr, disc);
    cr.arc(12.0, 12.0, 11.5, 0.0, 2.0 * PI);
    cr.fill()?;
    bubble(cr, disc)?;
    if matches!(look, Look::Muted | Look::Deafened) {
        slash(cr, disc)?;
    }
    if look == Look::Deafened {
        headphones_badge(cr)?;
    }
    if look == Look::Reconnecting {
        cr.pop_group_to_source()?;
        cr.paint_with_alpha(0.5)?;
    }
    if attention {
        set(cr, WHITE);
        cr.arc(19.5, 4.5, 4.8, 0.0, 2.0 * PI);
        cr.fill()?;
        set(cr, BLUE);
        cr.arc(19.5, 4.5, 4.0, 0.0, 2.0 * PI);
        cr.fill()?;
    }
    Ok(())
}

/// The speech bubble of the app icon, white, with level bars cut out in
/// the disc color.
fn bubble(cr: &cairo::Context, disc: Rgb) -> Result<(), cairo::Error> {
    cr.save()?;
    cr.translate(4.6, 4.8);
    cr.scale(0.62, 0.62);
    // Rounded box from (2, 3) to (22, 17), radius 3.5, tail at the bottom left.
    let r = 3.5;
    cr.new_path();
    cr.arc(2.0 + r, 3.0 + r, r, PI, 3.0 * FRAC_PI_2);
    cr.arc(22.0 - r, 3.0 + r, r, 3.0 * FRAC_PI_2, 0.0);
    cr.arc(22.0 - r, 17.0 - r, r, 0.0, FRAC_PI_2);
    cr.line_to(11.0, 17.0);
    cr.line_to(6.0, 21.0);
    cr.line_to(6.0, 17.0);
    cr.arc(2.0 + r, 17.0 - r, r, FRAC_PI_2, PI);
    cr.close_path();
    set(cr, WHITE);
    cr.fill()?;
    set(cr, disc);
    cr.set_line_width(1.7);
    cr.set_line_cap(cairo::LineCap::Round);
    for (x, top, bottom) in [
        (7.5, 8.5, 11.5),
        (10.5, 7.0, 13.0),
        (13.5, 8.0, 12.0),
        (16.5, 9.0, 11.0),
    ] {
        cr.move_to(x, top);
        cr.line_to(x, bottom);
    }
    cr.stroke()?;
    cr.restore()
}

fn slash(cr: &cairo::Context, disc: Rgb) -> Result<(), cairo::Error> {
    cr.set_line_cap(cairo::LineCap::Round);
    for (color, width) in [(disc, 4.0), (WHITE, 1.9)] {
        set(cr, color);
        cr.set_line_width(width);
        cr.move_to(5.2, 5.2);
        cr.line_to(18.8, 18.8);
        cr.stroke()?;
    }
    Ok(())
}

fn headphones_badge(cr: &cairo::Context) -> Result<(), cairo::Error> {
    set(cr, WHITE);
    cr.arc(18.3, 18.3, 5.6, 0.0, 2.0 * PI);
    cr.fill()?;
    set(cr, RED);
    cr.arc(18.3, 18.3, 4.8, 0.0, 2.0 * PI);
    cr.fill()?;
    set(cr, WHITE);
    cr.set_line_width(1.0);
    cr.new_path();
    cr.arc(18.3, 18.6, 2.6, PI, 0.0);
    cr.stroke()?;
    cr.rectangle(15.3, 18.4, 1.5, 2.4);
    cr.rectangle(19.8, 18.4, 1.5, 2.4);
    cr.fill()
}

fn set(cr: &cairo::Context, (r, g, b): Rgb) {
    cr.set_source_rgb(r, g, b);
}

#[cfg(test)]
mod tests {
    use super::{Look, pixmaps};

    /// The ARGB pixel at (`x`, `y`) of the 48 px icon.
    fn pixel(look: Look, attention: bool, x: usize, y: usize) -> [u8; 4] {
        let icons = pixmaps(look, attention);
        let icon = icons.iter().find(|i| i.width == 48).expect("48 px icon");
        let at = (y * 48 + x) * 4;
        icon.data[at..at + 4].try_into().expect("four bytes")
    }

    #[test]
    fn all_sizes_are_square_argb() {
        let icons = pixmaps(Look::Idle, false);
        let sizes: Vec<i32> = icons.iter().map(|i| i.width).collect();
        assert_eq!(sizes, [16, 22, 24, 32, 48, 64]);
        for icon in &icons {
            assert_eq!(icon.width, icon.height);
            assert_eq!(icon.data.len(), (icon.width * icon.height * 4) as usize);
        }
    }

    #[test]
    fn disc_color_tells_the_state() {
        // Inside the disc, left of the bubble.
        assert_eq!(pixel(Look::Sending, false, 4, 24), [255, 0x2e, 0xc2, 0x7e]);
        assert_eq!(pixel(Look::Muted, false, 4, 24), [255, 0xe0, 0x1b, 0x24]);
        assert_eq!(pixel(Look::Deafened, false, 4, 24), [255, 0xe0, 0x1b, 0x24]);
        assert_eq!(pixel(Look::Idle, false, 4, 24), [255, 0x77, 0x76, 0x7b]);
    }

    #[test]
    fn corners_are_transparent_and_the_bubble_is_white() {
        assert_eq!(pixel(Look::Sending, false, 0, 47)[0], 0);
        assert_eq!(pixel(Look::Sending, false, 24, 15), [255, 255, 255, 255]);
    }

    #[test]
    fn reconnecting_is_faded() {
        let [alpha, r, g, b] = pixel(Look::Reconnecting, false, 4, 24);
        assert!((120..=135).contains(&alpha), "alpha {alpha}");
        assert!(r.abs_diff(0x77) <= 2 && g.abs_diff(0x76) <= 2 && b.abs_diff(0x7b) <= 2);
    }

    #[test]
    fn attention_adds_a_blue_dot() {
        assert_eq!(pixel(Look::Idle, true, 39, 9), [255, 0x35, 0x84, 0xe4]);
        assert_ne!(pixel(Look::Idle, false, 39, 9), [255, 0x35, 0x84, 0xe4]);
    }
}
