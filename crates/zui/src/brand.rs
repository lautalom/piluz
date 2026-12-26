//! Piluz's 6B-0 Signal Overlap mark and monochrome tray glyph.
//!
//! Geometry matches `packaging/icons/app.piluz.client.svg` on the `512x512` grid.

use rune::Icon;

/// Full-color 6B-0 mark cropped to the rounded tile (`viewBox="32 32 448 448"`) so it fills a
/// 40x40 rail slot without extra margin.
pub(crate) static PILUZ_MARK: Icon = Icon::svg(
    "piluz-mark",
    concat!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="32 32 448 448">"##,
        r##"<rect x="32" y="32" width="448" height="448" rx="100" fill="#232A38"/>"##,
        r##"<rect x="38" y="38" width="436" height="436" rx="94" fill="#0D1017"/>"##,
        r##"<rect x="130" y="116" width="105" height="280" rx="52.5" fill="#5C7CFA"/>"##,
        r##"<path fill="#38D9A9" d="M256 123H298A84 84 0 0 1 298 291H276L235 326L235 288.3327A84 84 0 0 1 256 123Z"/>"##,
        r##"<path fill="#A5F3FC" d="M219.5612 131.3151A52.5 52.5 0 0 1 235 168.5L235 288.3327A84 84 0 0 1 219.5612 131.3151Z"/>"##,
        r#"</svg>"#,
    ),
);

/// Single-color silhouette of the 6B-0 mark for system trays and menu bars.
#[allow(dead_code)]
pub(crate) static PILUZ_TRAY_MARK: Icon = Icon {
    name: "piluz-tray-mark",
    view: 24.0,
    body: concat!(
        r#"<rect x="4" y="3" width="6" height="18" rx="3" fill="currentColor"/>"#,
        r#"<path fill="currentColor" opacity="0.68" d="M12.5 3.5h2a5.2 5.2 0 0 1 0 10.4h-2.3l-2.2 2.1v-2.4A5.2 5.2 0 0 1 12.5 3.5Z"/>"#,
    ),
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn brand_marks_compile_and_paint_in_rune() {
        for (icon, expect_vb) in [
            (&PILUZ_MARK, [32.0, 32.0, 448.0, 448.0]),
            (&PILUZ_TRAY_MARK, [0.0, 0.0, 24.0, 24.0]),
        ] {
            assert_eq!(icon.view_box(), Some(expect_vb), "{}", icon.name);
            let svg = if icon.view == 0.0 {
                icon.body.to_owned()
            } else {
                format!(
                    r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {0} {0}" width="{0}" height="{0}">{1}</svg>"#,
                    icon.view, icon.body
                )
            };
            let options = rune::SvgRasterOptions::new(64);
            let (w, h, rgba) = rune::svg_rgba_with_options(svg.as_bytes(), &options)
                .unwrap_or_else(|e| panic!("{}: {e:?}", icon.name));
            assert_eq!((w, h), (64, 64), "{}", icon.name);
            let opaque = rgba
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|p| p[3] > 128)
                .count();
            assert!(opaque > 64 * 64 / 6, "{}: {opaque} opaque px", icon.name);
        }
    }
}
