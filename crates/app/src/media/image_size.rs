//! Reads the size of an image from its header, without decoding it.

use rune::ImageLimits;

/// Sources above this many pixels are decoded one at a time.
const LARGE_SOURCE_PIXELS: u64 = 2_000_000;

/// Whether decoding `bytes` may take enough memory that it should not run next to another large
/// decode. An image whose size cannot be read here counts as large.
pub(super) fn is_large_image_source(bytes: &[u8]) -> bool {
    match dimensions(bytes) {
        Some((width, height)) if width > 0 && height > 0 => {
            u64::from(width) * u64::from(height) > LARGE_SOURCE_PIXELS
        }
        _ => true,
    }
}

/// Width and height of the picture in `bytes` as it will be drawn, read from its header under
/// `limits`. A photo that its EXIF data turns by 90 degrees has them swapped. `None` when they
/// cannot be read, there are no pixels, or Rune refuses the header.
pub(super) fn upright_dimensions(bytes: &[u8], limits: ImageLimits) -> Option<(u32, u32)> {
    let (width, height) = dimensions(bytes).filter(|(w, h)| *w > 0 && *h > 0)?;
    // `None` for a format whose orientation Rune only learns by decoding it.
    match rune::probe_raster(bytes, limits).ok()?.upright_size {
        Some([w, h]) if (w, h) == (height, width) => Some((height, width)),
        _ => Some((width, height)),
    }
}

/// Width and height as the header of a PNG, JPEG, GIF, WebP, or BMP file states them.
fn dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        (bytes.get(12..16)? == b"IHDR").then_some(())?;
        Some((
            u32::from_be_bytes(array(bytes, 16)?),
            u32::from_be_bytes(array(bytes, 20)?),
        ))
    } else if bytes.starts_with(&[0xff, 0xd8]) {
        jpeg_dimensions(bytes)
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some((le16(bytes, 6)?, le16(bytes, 8)?))
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12)? == b"WEBP" {
        webp_dimensions(bytes)
    } else if bytes.starts_with(b"BM") {
        bmp_dimensions(bytes)
    } else {
        None
    }
}

/// `N` bytes from `at` on, or `None` past the end.
fn array<const N: usize>(bytes: &[u8], at: usize) -> Option<[u8; N]> {
    bytes.get(at..)?.first_chunk().copied()
}

fn le16(bytes: &[u8], at: usize) -> Option<u32> {
    array(bytes, at).map(|b| u32::from(u16::from_le_bytes(b)))
}

fn le24(bytes: &[u8], at: usize) -> Option<u32> {
    array(bytes, at).map(|[a, b, c]| u32::from_le_bytes([a, b, c, 0]))
}

fn be16(bytes: &[u8], at: usize) -> Option<u32> {
    array(bytes, at).map(|b| u32::from(u16::from_be_bytes(b)))
}

/// Walks the segments up to the frame header. A height of 0, which a later segment would
/// correct, is returned as it is.
fn jpeg_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    let mut at = 2;
    loop {
        (*bytes.get(at)? == 0xff).then_some(())?;
        let marker = *bytes.get(at + 1)?;
        match marker {
            // Padding before a marker.
            0xff => at += 1,
            // These stand alone, without a length.
            0x01 | 0xd0..=0xd7 => at += 2,
            0xc0..=0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf => {
                // Length and sample precision come first, then height and width.
                return Some((be16(bytes, at + 7)?, be16(bytes, at + 5)?));
            }
            // The scan or the end of the file, with no frame header before it.
            0xd8..=0xda => return None,
            _ => at = at.checked_add(2 + be16(bytes, at + 2)? as usize)?,
        }
    }
}

fn webp_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    match bytes.get(12..16)? {
        b"VP8 " => {
            // A key frame has this start code after its three byte tag.
            (bytes.get(23..26)? == [0x9d, 0x01, 0x2a]).then_some(())?;
            // The two highest bits are a scaling hint.
            Some((le16(bytes, 26)? & 0x3fff, le16(bytes, 28)? & 0x3fff))
        }
        b"VP8L" => {
            (*bytes.get(20)? == 0x2f).then_some(())?;
            let bits = u32::from_le_bytes(array(bytes, 21)?);
            Some(((bits & 0x3fff) + 1, ((bits >> 14) & 0x3fff) + 1))
        }
        b"VP8X" => Some((le24(bytes, 24)? + 1, le24(bytes, 27)? + 1)),
        _ => None,
    }
}

fn bmp_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    match u32::from_le_bytes(array(bytes, 14)?) {
        // The header of OS/2 1.x.
        12 => Some((le16(bytes, 18)?, le16(bytes, 20)?)),
        40.. => Some((
            i32::from_le_bytes(array(bytes, 18)?).unsigned_abs(),
            // Negative when the rows go from top to bottom.
            i32::from_le_bytes(array(bytes, 22)?).unsigned_abs(),
        )),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut out = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
        out.extend(width.to_be_bytes());
        out.extend(height.to_be_bytes());
        out.extend([8, 2, 0, 0, 0]);
        out
    }

    /// A JPEG up to its frame header `sof`, after an APP1 segment whose thumbnail has a frame
    /// header of its own.
    fn jpeg(sof: u8, width: u16, height: u16) -> Vec<u8> {
        let mut out = vec![0xff, 0xd8, 0xff, 0xe1, 0, 13];
        out.extend([0xff, 0xd8, 0xff, 0xc0, 0, 17, 8, 0, 1, 0, 1]);
        // A Huffman table, which is not a frame header, and padding.
        out.extend([0xff, 0xc4, 0, 3, 0, 0xff, 0xff, 0xff, sof, 0, 17, 8]);
        out.extend(height.to_be_bytes());
        out.extend(width.to_be_bytes());
        out.extend([3, 1, 0x22, 0, 2, 0x11, 1, 3, 0x11, 1]);
        out
    }

    fn gif(version: &[u8; 6], width: u16, height: u16) -> Vec<u8> {
        let mut out = version.to_vec();
        out.extend(width.to_le_bytes());
        out.extend(height.to_le_bytes());
        out.extend([0, 0, 0]);
        out
    }

    fn webp(kind: &[u8; 4], width: u32, height: u32) -> Vec<u8> {
        let mut out = b"RIFF\0\0\0\0WEBP".to_vec();
        out.extend(kind);
        out.extend([0; 4]);
        match kind {
            b"VP8 " => {
                out.extend([0, 0, 0, 0x9d, 0x01, 0x2a]);
                // With both scaling hints set.
                out.extend((width as u16 | 0xc000).to_le_bytes());
                out.extend((height as u16 | 0xc000).to_le_bytes());
            }
            b"VP8L" => {
                out.push(0x2f);
                out.extend(((width - 1) | (height - 1) << 14 | 1 << 28).to_le_bytes());
            }
            _ => {
                out.extend([0; 4]);
                out.extend(&(width - 1).to_le_bytes()[..3]);
                out.extend(&(height - 1).to_le_bytes()[..3]);
            }
        }
        out
    }

    fn bmp(header: u32, width: i32, height: i32) -> Vec<u8> {
        let mut out = b"BM".to_vec();
        out.extend([0; 12]);
        out.extend(header.to_le_bytes());
        if header == 12 {
            out.extend((width as u16).to_le_bytes());
            out.extend((height as u16).to_le_bytes());
        } else {
            out.extend(width.to_le_bytes());
            out.extend(height.to_le_bytes());
        }
        out
    }

    const SOF: [u8; 13] = [
        0xc0, 0xc1, 0xc2, 0xc3, 0xc5, 0xc6, 0xc7, 0xc9, 0xca, 0xcb, 0xcd, 0xce, 0xcf,
    ];

    /// Every kind of header there is, for an image of `width` by `height`.
    fn headers(width: u16, height: u16) -> Vec<Vec<u8>> {
        let (w, h) = (u32::from(width), u32::from(height));
        let (x, y) = (i32::from(width), i32::from(height));
        let mut out = vec![
            png(w, h),
            gif(b"GIF87a", width, height),
            gif(b"GIF89a", width, height),
            webp(b"VP8 ", w, h),
            webp(b"VP8L", w, h),
            webp(b"VP8X", w, h),
            bmp(12, x, y),
            bmp(40, x, y),
            bmp(124, x, -y),
        ];
        out.extend(SOF.map(|sof| jpeg(sof, width, height)));
        out
    }

    #[test]
    fn reads_the_size_from_every_kind_of_header() {
        for (width, height) in [(1, 1), (100, 20), (6000, 4000), (4000, 6000)] {
            for header in headers(width, height) {
                assert_eq!(
                    dimensions(&header),
                    Some((u32::from(width), u32::from(height))),
                    "{header:?}"
                );
            }
        }
    }

    #[test]
    fn only_images_over_two_megapixels_are_large() {
        for (width, height, large) in [
            (1, 1, false),
            (100, 100, false),
            (2000, 1000, false),
            (2000, 1001, true),
            (6000, 4000, true),
        ] {
            for header in headers(width, height) {
                assert_eq!(is_large_image_source(&header), large, "{header:?}");
            }
        }
        // The largest sizes the headers can state do not overflow.
        assert!(is_large_image_source(&png(u32::MAX, u32::MAX)));
        assert!(is_large_image_source(&bmp(40, i32::MIN, i32::MIN)));
        assert!(is_large_image_source(&webp(b"VP8X", 1 << 24, 1 << 24)));
    }

    #[test]
    fn what_cannot_be_read_counts_as_large() {
        let mut unknown = vec![
            Vec::new(),
            b"<svg xmlns='http://www.w3.org/2000/svg'/>".to_vec(),
            vec![0; 64],
            vec![0xff; 64],
            webp(b"ALPH", 1, 1),
            bmp(16, 1, 1),
            // No pixels: a JPEG may state its height after the scan.
            png(0, 100),
            jpeg(0xc0, 100, 0),
            // A scan, or the end, before any frame header.
            vec![
                0xff, 0xd8, 0xff, 0xda, 0, 2, 0xff, 0xc0, 0, 17, 8, 0, 1, 0, 1,
            ],
            vec![0xff, 0xd8, 0xff, 0xd9],
            // A segment length that points past the end, and one that is too short to be true.
            vec![0xff, 0xd8, 0xff, 0xe0, 0xff, 0xff],
            vec![0xff, 0xd8, 0xff, 0xe0, 0, 0, 0, 0],
        ];
        // A header cut short, in each place before the end of the size.
        for header in headers(1, 1) {
            let end = (0..=header.len()).find(|n| dimensions(&header[..*n]).is_some());
            unknown.extend((0..end.unwrap_or(0)).map(|n| header[..n].to_vec()));
        }
        assert!(unknown.len() > 200, "{}", unknown.len());
        for bytes in unknown {
            assert!(is_large_image_source(&bytes), "{bytes:?}");
        }
    }

    /// `jpeg` with an EXIF segment that states `orientation`.
    fn turned(jpeg: &[u8], orientation: u8) -> Vec<u8> {
        let mut out = vec![0xff, 0xd8, 0xff, 0xe1, 0, 34];
        out.extend(b"Exif\0\0MM\0*\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0");
        out.extend([orientation, 0, 0, 0, 0, 0, 0]);
        out.extend(&jpeg[2..]);
        out
    }

    #[test]
    fn a_picture_is_measured_as_it_is_drawn() {
        let limits = ImageLimits::new();
        let photo = jpeg(0xc0, 400, 300);
        assert_eq!(upright_dimensions(&photo, limits), Some((400, 300)));
        assert_eq!(upright_dimensions(&png(400, 300), limits), Some((400, 300)));
        for (orientation, size) in [
            (1, (400, 300)),
            (3, (400, 300)),
            (6, (300, 400)),
            (8, (300, 400)),
        ] {
            let photo = turned(&photo, orientation);
            assert_eq!(dimensions(&photo), Some((400, 300)));
            assert_eq!(
                upright_dimensions(&photo, limits),
                Some(size),
                "{orientation}"
            );
        }
        for bytes in [
            Vec::new(),
            b"not an image".to_vec(),
            png(0, 100),
            png(100, 0),
        ] {
            assert_eq!(upright_dimensions(&bytes, limits), None, "{bytes:?}");
        }
    }
}
