//! Avatars: a coloured circle with the first letter of a name.

use adw::prelude::*;

/// Number of colours in the palette (`avatar-0` … `avatar-9` in the style).
pub const COLORS: usize = 10;

/// The palette colour for a name; the same for every spelling case.
pub fn color_index(name: &str) -> usize {
    // 32-bit FNV-1a, so the colour never changes between releases.
    let hash = name
        .to_lowercase()
        .bytes()
        .fold(0x811c_9dc5_u32, |hash, byte| {
            (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193)
        });
    hash as usize % COLORS
}

/// A round avatar of `size` pixels for `name`.
pub fn avatar(name: &str, size: i32) -> gtk::Widget {
    let initial: String = name
        .chars()
        .find(|c| !c.is_whitespace())
        .map(|c| c.to_uppercase().take(1).collect())
        .unwrap_or_else(|| "?".to_string());
    let attributes = gtk::pango::AttrList::new();
    attributes.insert(gtk::pango::AttrSize::new_size_absolute(
        size * 9 / 20 * gtk::pango::SCALE,
    ));
    gtk::Label::builder()
        .label(initial)
        .attributes(&attributes)
        .width_request(size)
        .height_request(size)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .css_classes(["avatar", &format!("avatar-{}", color_index(name))])
        .build()
        .upcast()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn avatar_colors_are_stable() {
        assert_eq!(color_index("sam"), color_index("SAM"));
        assert_eq!(color_index("sam"), 6);
        assert_eq!(color_index("alice"), 9);
        assert_eq!(color_index("küche"), 7);
        for name in ["", "a", "bob", "Ünïcödé", "🦀"] {
            assert!(color_index(name) < COLORS);
        }
    }
}
