//! Removes empty Huffman table segments from a JPEG, which Rune's decoder refuses.

use std::ops::Range;

/// `bytes` without its empty DHT segments (`FF C4 00 02`), which some encoders write. libjpeg
/// skips them, while Rune fails the whole image (`docs/rune-gaps.md`, Gap 19).
///
/// A file that is not a JPEG, has no such segment, or whose segments do not add up comes back as
/// it is, without a copy.
pub(super) fn sanitize_jpeg_empty_dht(mut bytes: Vec<u8>) -> Vec<u8> {
    let Some(empty) = empty_dht_segments(&bytes) else {
        return bytes;
    };
    let Some(first) = empty.first() else {
        return bytes;
    };
    let mut kept = first.start;
    for (i, segment) in empty.iter().enumerate() {
        let next = empty.get(i + 1).map_or(bytes.len(), |s| s.start);
        bytes.copy_within(segment.end..next, kept);
        kept += next - segment.end;
    }
    bytes.truncate(kept);
    bytes
}

/// Where the empty DHT segments of a JPEG are, in order, each with the fill bytes before it.
/// `None` for anything that does not read as a JPEG up to its last marker.
fn empty_dht_segments(bytes: &[u8]) -> Option<Vec<Range<usize>>> {
    if bytes.len() < 4 || !bytes.starts_with(&[0xff, 0xd8]) {
        return None;
    }
    let mut found = Vec::new();
    let mut at = 2;
    loop {
        let start = at;
        while bytes.get(at) == Some(&0xff) {
            at += 1;
        }
        let Some(&marker) = bytes.get(at) else {
            // The file ends without an end marker, which decoders may forgive.
            return Some(found);
        };
        if at == start {
            return None;
        }
        at += 1;
        match marker {
            // A stuffed byte belongs in a scan.
            0x00 => return None,
            // What follows the end of the image is left alone.
            0xd9 => return Some(found),
            // These stand alone, without a length.
            0x01 | 0xd0..=0xd8 => {}
            _ => {
                let len = bytes.get(at..)?.first_chunk().copied();
                let len = usize::from(u16::from_be_bytes(len?));
                let end = at.checked_add(len)?;
                if len < 2 || end > bytes.len() {
                    return None;
                }
                at = end;
                match marker {
                    0xc4 if len == 2 => found.push(start..end),
                    0xda => at = scan_end(bytes, at),
                    _ => {}
                }
            }
        }
    }
}

/// The marker that ends the entropy-coded data starting at `at`, or the end of the file. Stuffed
/// bytes, restart markers, and fill bytes are part of the data.
fn scan_end(bytes: &[u8], mut at: usize) -> usize {
    loop {
        let rest = bytes.get(at..).unwrap_or_default();
        let Some(marker) = rest.iter().position(|b| *b == 0xff) else {
            return bytes.len();
        };
        at += marker;
        match bytes.get(at + 1) {
            None => return bytes.len(),
            Some(0x00 | 0xd0..=0xd7) => at += 2,
            Some(0xff) => at += 1,
            Some(_) => return at,
        }
    }
}

/// 16x16 test images made with libjpeg-turbo's `cjpeg -quality 75 -sample 1x1 -restart 1B`.
#[cfg(test)]
pub(super) mod samples {
    /// One scan, with stuffed bytes and restart markers in it.
    pub(in crate::host) const BASELINE: &[u8] =
        include_bytes!("../../../../fixtures/jpeg/baseline.jpg");
    /// Ten scans with Huffman tables between them.
    pub(in crate::host) const PROGRESSIVE: &[u8] =
        include_bytes!("../../../../fixtures/jpeg/progressive.jpg");
    pub(in crate::host) const EMPTY_DHT: &[u8] = &[0xff, 0xc4, 0x00, 0x02];

    /// `jpeg` with `segment` before every start of scan.
    pub(in crate::host) fn before_every_scan(jpeg: &[u8], segment: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut rest = jpeg;
        while let Some(at) = rest.windows(2).position(|w| w == [0xff, 0xda]) {
            out.extend(&rest[..at]);
            out.extend(segment);
            out.extend(&rest[at..at + 2]);
            rest = &rest[at + 2..];
        }
        out.extend(rest);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::samples::{BASELINE, EMPTY_DHT, PROGRESSIVE, before_every_scan};
    use super::*;

    /// Checks that `bytes` comes back unchanged and in the same allocation.
    fn assert_untouched(bytes: Vec<u8>) {
        let (copy, at) = (bytes.clone(), bytes.as_ptr());
        let out = sanitize_jpeg_empty_dht(bytes);
        assert!(out == copy, "{copy:02x?} became {out:02x?}");
        assert_eq!(out.as_ptr(), at, "copied {copy:02x?}");
    }

    fn count(bytes: &[u8], pattern: &[u8]) -> usize {
        bytes
            .windows(pattern.len())
            .filter(|w| *w == pattern)
            .count()
    }

    #[test]
    fn files_that_are_not_jpegs_are_untouched() {
        for bytes in [
            Vec::new(),
            vec![0xff],
            vec![0xff, 0xd8],
            vec![0xff, 0xd8, 0xff],
            EMPTY_DHT.to_vec(),
            [b"\x89PNG\r\n\x1a\n", EMPTY_DHT].concat(),
            [b"GIF89a", EMPTY_DHT, EMPTY_DHT].concat(),
        ] {
            assert_untouched(bytes);
        }
    }

    #[test]
    fn jpegs_without_empty_tables_are_untouched() {
        assert_untouched(BASELINE.to_vec());
        assert_untouched(PROGRESSIVE.to_vec());
        // The four bytes inside another segment, inside a scan, and after the end of the image.
        let comment = [&[0xff, 0xfe, 0, 6], EMPTY_DHT].concat();
        assert_untouched(before_every_scan(BASELINE, &comment));
        assert_untouched([BASELINE, EMPTY_DHT].concat());
    }

    #[test]
    fn an_empty_table_before_the_scan_is_removed() {
        let empty = before_every_scan(BASELINE, EMPTY_DHT);
        assert_eq!(empty.len(), BASELINE.len() + 4);
        assert_eq!(sanitize_jpeg_empty_dht(empty), BASELINE);
        // Fill bytes before the marker go with it, and several in a row go at once.
        let filled = [&[0xff, 0xff, 0xff], EMPTY_DHT, EMPTY_DHT].concat();
        let filled = before_every_scan(BASELINE, &filled);
        assert_eq!(sanitize_jpeg_empty_dht(filled), BASELINE);
        // Without an end marker, and right at the end.
        let cut = &BASELINE[..BASELINE.len() - 2];
        let trailing = [cut, EMPTY_DHT].concat();
        assert_eq!(sanitize_jpeg_empty_dht(trailing), cut);
    }

    #[test]
    fn empty_tables_between_scans_are_removed_and_scan_data_is_kept() {
        assert_eq!(count(PROGRESSIVE, &[0xff, 0xda]), 10);
        assert!(count(PROGRESSIVE, &[0xff, 0x00]) > 0, "no stuffed byte");
        assert!(count(PROGRESSIVE, &[0xff, 0xd0]) > 0, "no restart marker");
        let empty = before_every_scan(PROGRESSIVE, EMPTY_DHT);
        assert_eq!(empty.len(), PROGRESSIVE.len() + 40);
        assert_eq!(sanitize_jpeg_empty_dht(empty), PROGRESSIVE);

        // Every restart marker, and fill bytes before one of them and before the next segment.
        let sos = [0xff, 0xda, 0, 3, 1];
        let mut data = vec![0x12, 0xff, 0x00, 0xc4, 0x00, 0x02];
        for rst in 0xd0..=0xd7 {
            data.extend([0xff, rst, 0x34]);
        }
        data.extend([0xff, 0xff, 0xd0, 0x56, 0xff, 0xff]);
        let start = [&[0xff, 0xd8], &sos[..], &data].concat();
        let end = [&sos[..], &data, &[0xff, 0xd9]].concat();
        let with_empty = [&start[..], EMPTY_DHT, &end].concat();
        assert_eq!(
            sanitize_jpeg_empty_dht(with_empty),
            [&start[..], &end].concat()
        );
    }

    #[test]
    fn malformed_files_are_untouched() {
        let start = [&[0xff, 0xd8], EMPTY_DHT].concat();
        for rest in [
            // Lengths that are too short, too long, and cut off.
            &[0xff, 0xe0, 0, 0][..],
            &[0xff, 0xe0, 0, 1, 0, 0],
            &[0xff, 0xe0, 0xff, 0xff, 0],
            &[0xff, 0xda, 0, 8, 0],
            &[0xff, 0xc4, 0],
            &[0xff, 0xc4],
            // Data where a marker should be.
            &[0x00, 0xff, 0xd9],
            &[0xff, 0x00, 0xff, 0xd9],
        ] {
            assert_untouched([&start[..], rest].concat());
        }
    }

    #[test]
    fn no_input_panics() {
        for jpeg in [BASELINE, PROGRESSIVE] {
            let empty = before_every_scan(jpeg, EMPTY_DHT);
            for end in 0..=empty.len() {
                assert!(sanitize_jpeg_empty_dht(empty[..end].to_vec()).len() <= end);
            }
            for at in 0..empty.len() {
                for byte in [0x00, 0x02, 0xc4, 0xd9, 0xda, 0xff] {
                    let mut broken = empty.clone();
                    broken[at] = byte;
                    let len = broken.len();
                    assert!(sanitize_jpeg_empty_dht(broken).len() <= len);
                }
            }
        }
    }
}
