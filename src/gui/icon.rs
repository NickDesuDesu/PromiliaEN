//! The application icon bundled into the desktop executable.
//!
//! The `.ico` bytes are compiled into the binary. Windows only needs the
//! individual image entries, so [`choose_image`] picks the entry closest to the
//! size the title bar and taskbar ask for; the window converts those bytes to
//! an `HICON` at startup. Keeping the directory parsing in safe Rust makes the
//! selection testable without a window.

/// Icon file compiled into the product.
pub const APP_ICON: &[u8] = include_bytes!("../../assets/promiliaen.ico");

/// One image stored inside an `.ico` file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IconImage {
    /// Offset of the image bytes in the file.
    pub offset: usize,
    /// Length of the image bytes.
    pub length: usize,
    /// Nominal width in pixels.
    pub width: u32,
    /// Nominal height in pixels.
    pub height: u32,
}

/// Pick the stored image closest to `desired` pixels per side.
///
/// Ties prefer the larger image so a small title-bar request still gets a
/// crisp icon. Returns `None` for a truncated or malformed file.
pub fn choose_image(bytes: &[u8], desired: u32) -> Option<IconImage> {
    if bytes.len() < 6 || bytes[0..2] != [0, 0] || bytes[2..4] != [1, 0] {
        return None;
    }
    let count = u16::from_le_bytes([bytes[4], bytes[5]]) as usize;
    if count == 0 {
        return None;
    }
    let mut best: Option<IconImage> = None;
    for index in 0..count {
        let entry = 6 + index * 16;
        let header = bytes.get(entry..entry + 16)?;
        let width = if header[0] == 0 {
            256
        } else {
            u32::from(header[0])
        };
        let height = if header[1] == 0 {
            256
        } else {
            u32::from(header[1])
        };
        let length = u32::from_le_bytes([header[8], header[9], header[10], header[11]]) as usize;
        let offset = u32::from_le_bytes([header[12], header[13], header[14], header[15]]) as usize;
        let end = offset.checked_add(length)?;
        if length == 0 || end > bytes.len() {
            continue;
        }
        let image = IconImage {
            offset,
            length,
            width,
            height,
        };
        best = Some(match best {
            None => image,
            Some(current) => {
                let distance = |candidate: u32| candidate.abs_diff(desired);
                let candidate = (distance(image.width), std::cmp::Reverse(image.width));
                let existing = (distance(current.width), std::cmp::Reverse(current.width));
                if candidate < existing { image } else { current }
            }
        });
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bundled_icon_has_usable_images() {
        let image = choose_image(APP_ICON, 32).expect("an icon image");

        assert!(image.width >= 16, "{image:?}");
        assert_eq!(image.width, image.height);
        assert!(image.offset + image.length <= APP_ICON.len());
    }

    #[test]
    fn a_malformed_icon_is_rejected() {
        assert_eq!(choose_image(b"", 32), None);
        assert_eq!(choose_image(b"\x00\x00\x01\x00", 32), None);
        assert_eq!(choose_image(b"\x00\x00\x01\x00\x00\x00", 32), None);
        assert_eq!(choose_image(b"not an icon at all", 32), None);
    }

    #[test]
    fn an_image_past_the_end_of_the_file_is_skipped() {
        let mut bytes = vec![0, 0, 1, 0, 1, 0];
        bytes.extend_from_slice(&[32, 32, 0, 0, 1, 0, 32, 0, 16, 0, 0, 0, 0xE8, 3, 0, 0]);

        assert_eq!(choose_image(&bytes, 32), None);
    }

    #[test]
    fn the_closest_size_wins_and_ties_prefer_the_larger_image() {
        // Two entries: 16x16 at offset 38 and 32x32 at offset 54.
        let mut bytes = vec![0, 0, 1, 0, 2, 0];
        let mut push_entry = |width: u8, offset: u32, length: u32| {
            bytes.extend_from_slice(&[width, width, 0, 0, 1, 0, 32, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
            let start = bytes.len() - 16;
            bytes[start + 8..start + 12].copy_from_slice(&length.to_le_bytes());
            bytes[start + 12..start + 16].copy_from_slice(&offset.to_le_bytes());
        };
        push_entry(16, 38, 2);
        push_entry(32, 40, 2);
        bytes.extend_from_slice(&[1, 2, 3, 4]);

        let small = choose_image(&bytes, 16).expect("16");
        assert_eq!(small.width, 16);
        let large = choose_image(&bytes, 32).expect("32");
        assert_eq!(large.width, 32);
        let between = choose_image(&bytes, 24).expect("closest");
        assert_eq!(between.width, 32, "the tie prefers the larger image");
    }
}
