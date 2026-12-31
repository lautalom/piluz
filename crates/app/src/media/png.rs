//! Cuts off what follows the end of a PNG, which Rune's decoder refuses.

const SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";

/// `bytes` without anything after the `IEND` chunk. Browsers ignore what follows it, while Rune
/// fails the whole image (`docs/rune-gaps.md`, Gap 23).
///
/// A file that is not a PNG, ends with its `IEND` chunk, or whose chunks do not add up comes back
/// as it is. Nothing is copied in any case.
pub(super) fn trim_png_trailing_bytes(mut bytes: Vec<u8>) -> Vec<u8> {
    if let Some(end) = image_end(&bytes) {
        bytes.truncate(end);
    }
    bytes
}

/// Where the `IEND` chunk of a PNG ends. `None` for anything that does not read as a PNG up to
/// there. Checksums are left to the decoder.
fn image_end(bytes: &[u8]) -> Option<usize> {
    if !bytes.starts_with(SIGNATURE) {
        return None;
    }
    let mut at = SIGNATURE.len();
    loop {
        let rest = bytes.get(at..)?;
        let len = usize::try_from(u32::from_be_bytes(*rest.first_chunk()?)).ok()?;
        let kind = rest.get(4..8)?;
        // The length, the type, and the checksum take four bytes each.
        let end = at.checked_add(12)?.checked_add(len)?;
        if end > bytes.len() {
            return None;
        }
        if kind == b"IEND" {
            return (len == 0).then_some(end);
        }
        at = end;
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use rune::ImageCache;

    use super::*;
    use crate::host::tests::PNG;
    use crate::media::{MEDIA_SCALE, scaled_image_limits};

    /// What followed the image in an upload on a real server.
    const TRAILING: usize = 55_250;

    fn with_trailing(len: usize) -> Vec<u8> {
        // Another IEND chunk among it does not move the end of the image.
        let after = b"\0\0\0\0IEND\xaeB`\x82junk".iter().copied().cycle();
        PNG.iter().copied().chain(after.take(len)).collect()
    }

    fn chunk(len: u32, kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
        [&len.to_be_bytes()[..], kind, data, &[0; 4]].concat()
    }

    /// Checks that `bytes` comes back unchanged and in the same allocation.
    fn assert_untouched(bytes: Vec<u8>) {
        let (copy, at) = (bytes.clone(), bytes.as_ptr());
        let out = trim_png_trailing_bytes(bytes);
        assert!(out == copy, "{copy:02x?} became {out:02x?}");
        assert_eq!(out.as_ptr(), at, "copied {copy:02x?}");
    }

    #[test]
    fn files_that_are_not_pngs_are_untouched() {
        let iend = chunk(0, b"IEND", &[]);
        for bytes in [
            vec![0],
            SIGNATURE[..7].to_vec(),
            [&[0xff, 0xd8, 0xff], &iend[..], b"junk"].concat(),
            [b"GIF89a", &iend[..], b"junk"].concat(),
            [b"\x89PNG\r\n\x1a\r", &iend[..], b"junk"].concat(),
        ] {
            assert_untouched(bytes);
        }
        assert!(trim_png_trailing_bytes(Vec::new()).is_empty());
    }

    #[test]
    fn a_png_that_ends_with_its_image_is_untouched() {
        assert_untouched(PNG.to_vec());
    }

    #[test]
    fn bytes_after_the_image_are_cut_off_in_place() {
        for len in [1, TRAILING] {
            let bytes = with_trailing(len);
            assert_eq!(bytes.len(), PNG.len() + len);
            let at = bytes.as_ptr();
            let out = trim_png_trailing_bytes(bytes);
            assert_eq!(out, PNG, "{len} bytes");
            assert_eq!(out.as_ptr(), at, "copied for {len} bytes");
        }
    }

    #[test]
    fn malformed_files_are_untouched() {
        let start = &PNG[..PNG.len() - 12];
        for rest in [
            // Lengths past the end of the file, and as large as they get.
            chunk(100, b"tEXt", b"short"),
            chunk(u32::MAX, b"tEXt", b"short"),
            chunk(u32::MAX, b"IEND", &[]),
            // An end chunk with data in it.
            [chunk(4, b"IEND", b"data"), b"junk".to_vec()].concat(),
            // Cut off inside the checksum, the type, and the length.
            chunk(0, b"IEND", &[])[..11].to_vec(),
            chunk(0, b"IEND", &[])[..6].to_vec(),
            vec![0, 0],
            // No end chunk.
            Vec::new(),
            chunk(4, b"tEXt", b"data"),
        ] {
            assert_untouched([start, &rest].concat());
        }
    }

    #[test]
    fn no_input_panics_or_grows() {
        let whole = with_trailing(40);
        for end in 0..=whole.len() {
            assert!(trim_png_trailing_bytes(whole[..end].to_vec()).len() <= end);
        }
        for at in 0..whole.len() {
            for byte in 0..=u8::MAX {
                let mut broken = whole.clone();
                broken[at] = byte;
                assert!(trim_png_trailing_bytes(broken).len() <= whole.len());
            }
        }
    }

    /// Decodes `bytes` as `AppHost` does and returns the size, or Rune's reason.
    fn decode(bytes: Vec<u8>) -> Result<(u32, u32), String> {
        let cache = ImageCache::new(Arc::new(|| {}));
        let limits = scaled_image_limits();
        let image = cache.load_resized_with_limits(
            bytes,
            zui::MediaSlot::BlockImage.max_pt(),
            MEDIA_SCALE,
            rune::SurfaceFit::Fit,
            limits,
        );
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(err) = image.error() {
                return Err(err.0.to_string());
            }
            if image.is_ready() {
                return Ok(image.pixels().size());
            }
            assert!(Instant::now() < deadline, "the decode did not end");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn rune_decodes_the_image_only_without_the_trailing_bytes() {
        let raw = decode(with_trailing(TRAILING));
        assert!(
            raw.as_ref().is_err_and(|err| err.contains("trailing")),
            "{raw:?}"
        );
        let trimmed = trim_png_trailing_bytes(with_trailing(TRAILING));
        assert_eq!(decode(trimmed), Ok((1, 1)));
    }
}
