//! Mumble's 64-bit version format: `major << 48 | minor << 32 | patch << 16`.

/// Protocol version announced by brabbel and the minimum accepted from servers.
pub const PROTOCOL_VERSION: u64 = from_components(1, 5, 0);

pub const fn from_components(major: u16, minor: u16, patch: u16) -> u64 {
    ((major as u64) << 48) | ((minor as u64) << 32) | ((patch as u64) << 16)
}

pub const fn components(version: u64) -> (u16, u16, u16) {
    (
        (version >> 48) as u16,
        (version >> 32) as u16,
        (version >> 16) as u16,
    )
}

/// Converts the legacy 32-bit format (`major << 16 | minor << 8 | patch`).
pub const fn from_legacy(version: u32) -> u64 {
    from_components(
        (version >> 16) as u16,
        ((version >> 8) & 0xff) as u16,
        (version & 0xff) as u16,
    )
}

pub const fn to_legacy(version: u64) -> u32 {
    let (major, minor, patch) = components(version);
    ((major as u32) << 16) | (((minor as u32) & 0xff) << 8) | ((patch as u32) & 0xff)
}

/// Formats a version as `major.minor.patch`.
pub fn to_string(version: u64) -> String {
    let (major, minor, patch) = components(version);
    format!("{major}.{minor}.{patch}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn components_roundtrip() {
        assert_eq!(components(from_components(1, 5, 735)), (1, 5, 735));
        assert_eq!(PROTOCOL_VERSION, 0x0001_0005_0000_0000);
    }

    #[test]
    fn legacy_conversion() {
        assert_eq!(from_legacy(0x0001_0204), from_components(1, 2, 4));
        assert_eq!(to_legacy(from_components(1, 5, 0)), 0x0001_0500);
        assert_eq!(to_string(from_legacy(0x0001_0403)), "1.4.3");
    }
}
