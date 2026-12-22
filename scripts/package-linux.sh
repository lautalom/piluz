#!/usr/bin/env bash
# Package a built piluz binary for Linux x86_64: AppDir, tarballs, optional AppImage, checksums.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

die() {
    echo "package-linux: $*" >&2
    exit 1
}

usage() {
    echo "usage: package-linux.sh [--bin <path>] [--version <ver>] [--out <dir>]"
}

check_path() {
    local safe='^[A-Za-z0-9_./ +@~-]+$'
    [[ -n "$2" ]] || die "$1 must not be empty"
    [[ "$2" != -* ]] || die "$1 must not start with '-'"
    [[ "$2" =~ $safe ]] || die "$1 has a newline or unsafe character"
}

bin="$root/target/release/piluz"
version=""
out="$root/dist/linux"

while (($#)); do
    case "$1" in
    --bin | --version | --out)
        (($# >= 2)) || die "$1 needs a value"
        [[ -n "$2" ]] || die "$1 must not be empty"
        case "$1" in
        --bin) bin="$2" ;;
        --version) version="$2" ;;
        --out) out="$2" ;;
        esac
        shift 2
        ;;
    -h | --help)
        usage
        exit 0
        ;;
    *) die "unknown argument: $1" ;;
    esac
done

if [[ -z "$version" ]]; then
    version="$(sed -n '/^\[workspace\.package\]/,/^\[workspace\.dependencies\]/s/^version *= *"\(.*\)"$/\1/p' "$root/Cargo.toml")"
fi
version_re='^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$'
[[ "$version" =~ $version_re ]] || die "invalid version: $version"
check_path --bin "$bin"
check_path --out "$out"
[[ -f "$bin" && -x "$bin" ]] || die "not an executable file: $bin"

mkdir -p "$out"
out="$(cd "$out" && pwd)"
appdir="${out:?}/Piluz.AppDir"
rm -rf "${out:?}/Piluz.AppDir"

icons="$root/packaging/icons"
linux="$root/packaging/linux"

install -Dm755 "$bin" "$appdir/usr/bin/piluz"
install -Dm644 "$linux/io.piluz.client.desktop" "$appdir/usr/share/applications/io.piluz.client.desktop"
install -Dm644 "$linux/io.piluz.client.metainfo.xml" "$appdir/usr/share/metainfo/io.piluz.client.metainfo.xml"
for size in 128 256 512; do
    install -Dm644 "$icons/io.piluz.client-$size.png" \
        "$appdir/usr/share/icons/hicolor/${size}x${size}/apps/io.piluz.client.png"
done
install -Dm644 "$icons/io.piluz.client.svg" "$appdir/usr/share/icons/hicolor/scalable/apps/io.piluz.client.svg"
install -Dm644 "$root/LICENSE" "$appdir/LICENSE"
install -Dm644 "$root/THIRD_PARTY_NOTICES.md" "$appdir/THIRD_PARTY_NOTICES.md"

# AppImage expects the desktop entry and icon at the AppDir root.
install -m644 "$linux/io.piluz.client.desktop" "$appdir/io.piluz.client.desktop"
install -m644 "$linux/io.piluz.client.metainfo.xml" "$appdir/io.piluz.client.metainfo.xml"
install -m644 "$icons/io.piluz.client-256.png" "$appdir/io.piluz.client.png"
install -m644 "$icons/io.piluz.client-256.png" "$appdir/.DirIcon"
cat >"$appdir/AppRun" <<'APPRUN'
#!/bin/sh
here="$(dirname "$(readlink -f "$0")")"
exec "$here/usr/bin/piluz" "$@"
APPRUN
chmod 755 "$appdir/AppRun"

base="piluz-$version-linux-x86_64"
artifacts=("$base.tar.gz")
# Drop outputs of an earlier run so a skipped step cannot leave a stale file behind.
rm -f "${out:?}/${base:?}.tar.gz" "${out:?}/${base:?}.tar.zst" \
    "${out:?}/${base:?}.AppImage" "${out:?}/SHA256SUMS.txt"

# Fixed order, owner and mtime so the same inputs give the same archive.
tar_args=(--sort=name --owner=0 --group=0 --numeric-owner --format=gnu
    "--mtime=@${SOURCE_DATE_EPOCH:-0}" -C "$out" -cf - Piluz.AppDir)
tar "${tar_args[@]}" | gzip -n -9 >"$out/$base.tar.gz"
if command -v zstd >/dev/null 2>&1; then
    tar "${tar_args[@]}" | zstd -q -19 -o "$out/$base.tar.zst"
    artifacts+=("$base.tar.zst")
fi
if command -v appimagetool >/dev/null 2>&1; then
    ARCH=x86_64 appimagetool "$appdir" "$out/$base.AppImage"
    artifacts+=("$base.AppImage")
fi

(cd "$out" && sha256sum "${artifacts[@]}" >SHA256SUMS.txt)
echo "package-linux: wrote ${artifacts[*]} and SHA256SUMS.txt to $out"
