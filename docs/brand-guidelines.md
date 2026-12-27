# Piluz brand guidelines

## Mark

Piluz uses the `6B-0` Signal Overlap mark: a rounded-square dark tile holding a vertical cobalt pillar overlapped by a mint-teal speech bubble with an aqua-ice intersection.

Master file: [packaging/icons/app.piluz.client.svg](../packaging/icons/app.piluz.client.svg) (`512x512` viewBox).

Geometry on the `512x512` grid:
- Outer rim: `x=32, y=32, width=448, height=448, rx=100` (`#232A38`)
- Inner tile: `x=38, y=38, width=436, height=436, rx=94` (`#0D1017`)
- Cobalt pillar: `x=130, y=116, width=105, height=280, rx=52.5` (`#5C7CFA`)
- Mint speech bubble: capsule `x=172..382, y=123..291, r=84` with tail from `(276, 291)` to `(235, 326)` and up to `(235, 288.3327)` (`#38D9A9`)
- Overlap lens: exact intersection of pillar and speech bubble (`#A5F3FC`)

For monochrome trays and menu bars, use `PILUZ_TRAY_MARK` from `crates/zui/src/brand.rs` (`24x24` viewBox, `currentColor`, bubble at `0.68` opacity).

## Colors

| Token | Hex | Use |
|---|---|---|
| Tile rim | `#232A38` | 6 px rounded bezel separating the dark tile from dark docks |
| Tile background | `#0D1017` | Icon interior fill |
| Pillar | `#5C7CFA` | Left vertical capsule |
| Bubble | `#38D9A9` | Right speech bubble and tail |
| Overlap | `#A5F3FC` | Intersection of pillar and bubble |

## Wordmark

Write the name as `Piluz` (title case) in app chrome, README headers, social cards, and documentation. Leave at least one pillar-width of clear space around the standalone icon tile. Do not recolor the overlap lens to match the background or drop the outer rim on dark backgrounds.

## Assets

- `packaging/icons/app.piluz.client.svg`: master vector icon.
- `packaging/icons/generate_icons.py`: pure-stdlib renderer producing `app.piluz.client-{128,256,512}.png` and `app.piluz.client.ico` (used by `scripts/package-macos.sh` for `.icns` as well).
- `crates/zui/src/brand.rs`: `PILUZ_MARK` (login card, and the sidebar header when no Organization is signed in, cropped to `32 32 448 448`) and `PILUZ_TRAY_MARK`.
- `docs/media/readme-hero-dark.svg` and `docs/media/readme-hero-light.svg`: `1280x320` README headers swapped via `<picture>`.
- `docs/media/github-og.svg` and `docs/media/github-og.png`: `1280x640` GitHub social preview.
- `docs/media/launch-card.svg` and `docs/media/launch-card.png`: `1200x675` release graphic.

## Trademark notice

Piluz is an unofficial native desktop client for Zulip and is not affiliated with, endorsed by, or sponsored by Kandra Labs, Inc. Zulip is a trademark of Kandra Labs, Inc. Do not combine Piluz's mark with Zulip's official Z-ribbon mark.
