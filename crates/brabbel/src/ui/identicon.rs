//! Identicons: the certificate fingerprint as a small mirrored picture.

use adw::prelude::*;

use super::avatar::COLORS;

/// A 5x5 pattern, mirrored left to right, and two palette indices.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Identicon {
    pub cells: [[bool; 5]; 5],
    /// Cell colour and background colour, as indices into the avatar palette.
    pub colors: [u8; 2],
}

/// The fingerprint in blocks of four hex digits, eight blocks to a line with
/// a dot in the middle.
pub fn group_fingerprint(hex: &str) -> String {
    let blocks: Vec<String> = hex
        .as_bytes()
        .chunks(4)
        .map(|c| String::from_utf8_lossy(c).into_owned())
        .collect();
    blocks
        .chunks(8)
        .map(|line| {
            line.chunks(4)
                .map(|half| half.join(" "))
                .collect::<Vec<_>>()
                .join(" · ")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The pattern for a fingerprint: 15 bits fill the left three columns, which
/// are mirrored onto the right two.
pub fn pattern(fingerprint_hex: &str) -> Identicon {
    let bytes = hex::decode(fingerprint_hex).unwrap_or_default();
    let byte = |i: usize| bytes.get(i).copied().unwrap_or(0);
    let bits = u32::from(byte(0)) | u32::from(byte(1)) << 8;
    let mut cells = [[false; 5]; 5];
    for (row, line) in cells.iter_mut().enumerate() {
        for col in 0..3 {
            let on = bits >> (row * 3 + col) & 1 == 1;
            line[col] = on;
            line[4 - col] = on;
        }
    }
    let colors = COLORS as u8;
    let cell = byte(2) % colors;
    let background = (cell + 1 + byte(3) % (colors - 1)) % colors;
    Identicon {
        cells,
        colors: [cell, background],
    }
}

/// RGB of the avatar palette (`avatar-0` … `avatar-9` in the style).
const PALETTE: [[u8; 3]; COLORS] = [
    [0x35, 0x84, 0xe4],
    [0x21, 0x90, 0xa4],
    [0x26, 0xa2, 0x69],
    [0xc8, 0x88, 0x00],
    [0xe6, 0x61, 0x00],
    [0xc0, 0x1c, 0x28],
    [0xc0, 0x61, 0xcb],
    [0x81, 0x3d, 0x9c],
    [0x98, 0x6a, 0x44],
    [0x6f, 0x83, 0x96],
];

/// A square drawing of the identicon of `fingerprint_hex`.
pub fn widget(fingerprint_hex: &str, size: i32) -> gtk::Widget {
    let identicon = pattern(fingerprint_hex);
    let area = gtk::DrawingArea::builder()
        .content_width(size)
        .content_height(size)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .css_classes(["identicon"])
        .build();
    area.set_draw_func(move |_, cr, width, height| {
        let side = f64::from(width.min(height));
        let rgb = |index: u8, alpha: f64| {
            let [r, g, b] = PALETTE[usize::from(index) % COLORS].map(|c| f64::from(c) / 255.0);
            cr.set_source_rgba(r, g, b, alpha);
        };
        rgb(identicon.colors[1], 0.3);
        let _ = cr.paint();
        let margin = side / 10.0;
        let cell = (side - 2.0 * margin) / 5.0;
        rgb(identicon.colors[0], 1.0);
        for (row, line) in identicon.cells.iter().enumerate() {
            for (col, on) in line.iter().enumerate() {
                if *on {
                    cr.rectangle(
                        margin + col as f64 * cell,
                        margin + row as f64 * cell,
                        cell,
                        cell,
                    );
                }
            }
        }
        let _ = cr.fill();
    });
    area.upcast()
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "a3f19c0e77b2d4105e8a0c339f12be071d6c2a90e4f833ab6c01f9d27e458b19";
    const B: &str = "0e1f2a3b4c5d6e7f8091a2b3c4d5e6f708192a3b4c5d6e7f8091a2b3c4d5e6f7";

    #[test]
    fn identicon_is_mirrored_and_stable() {
        let a = pattern(A);
        for row in a.cells {
            assert_eq!(row[0], row[4]);
            assert_eq!(row[1], row[3]);
        }
        assert_eq!(a, pattern(A));
        assert_ne!(a, pattern(B));
        assert_ne!(a.colors[0], a.colors[1]);
        assert!(a.colors.iter().all(|&c| usize::from(c) < COLORS));
    }

    #[test]
    fn short_or_invalid_fingerprints_do_not_panic() {
        for text in ["", "zz", "a"] {
            let _ = pattern(text);
        }
    }

    #[test]
    fn fingerprint_is_grouped_in_blocks_of_four() {
        assert_eq!(
            group_fingerprint(A),
            "a3f1 9c0e 77b2 d410 · 5e8a 0c33 9f12 be07\n1d6c 2a90 e4f8 33ab · 6c01 f9d2 7e45 8b19"
        );
        assert_eq!(group_fingerprint("abcde"), "abcd e");
    }
}
