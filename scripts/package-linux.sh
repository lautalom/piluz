#!/usr/bin/env bash
# Package a built piluz binary for Linux x86_64: tarballs, AppDir, optional AppImage, checksums.
# The tarballs hold bin/ and share/ at the root, the layout rune-update installs from. The AppDir
# feeds appimagetool and the Flatpak manifest.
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
# Every artifact is named x86_64. Bytes 0-3 of an ELF header are the magic number, byte 4 is the
# class (02 is 64-bit; x32 binaries have 01), byte 5 is the byte order (01 is little-endian), and
# bytes 18-19 are e_machine: 3e 00 is EM_X86_64 in little-endian order.
header="$(od -An -v -tx1 -N20 -- "$bin" | tr -d '[:space:]')"
[[ "${header:0:8}" == 7f454c46 ]] || die "not an ELF binary: $bin"
[[ "${header:8:4}" == 0201 ]] || die "not a 64-bit little-endian binary (class and byte order '${header:8:4}', expected '0201'): $bin"
[[ "${header:36:4}" == 3e00 ]] || die "not an x86_64 binary (e_machine bytes '${header:36:4}', expected '3e00'): $bin"

mkdir -p "$out"
out="$(cd "$out" && pwd)"
# Everything is built in $stage, on the same filesystem as $out, and moved at the end.
# A failed run leaves earlier outputs as they were.
stage="$(mktemp -d "$out/.staging.XXXXXX")"
trap 'rm -rf "${stage:?}"' EXIT
unpacked="$stage/unpacked"
appdir="$stage/Piluz.AppDir"

icons="$root/packaging/icons"
linux="$root/packaging/linux"

# Directory modes in the tarballs must not depend on the caller's umask.
umask 022
for prefix in "$unpacked" "$appdir/usr"; do
    install -Dm755 "$bin" "$prefix/bin/piluz"
    install -Dm644 "$linux/app.piluz.client.desktop" "$prefix/share/applications/app.piluz.client.desktop"
    install -Dm644 "$linux/app.piluz.client.metainfo.xml" "$prefix/share/metainfo/app.piluz.client.metainfo.xml"
    for size in 128 256 512; do
        # The packaged desktop entry names app.piluz.client. The one that
        # `piluz --install-linux` writes comes from rune-update and says Icon=piluz.
        for name in app.piluz.client piluz; do
            install -Dm644 "$icons/app.piluz.client-$size.png" \
                "$prefix/share/icons/hicolor/${size}x${size}/apps/$name.png"
        done
    done
    install -Dm644 "$icons/app.piluz.client.svg" "$prefix/share/icons/hicolor/scalable/apps/app.piluz.client.svg"
done
for dir in "$unpacked" "$appdir"; do
    install -m644 "$root/LICENSE" "$root/THIRD_PARTY_NOTICES.md" "$dir/"
done

# AppImage expects the desktop entry and icon at the AppDir root.
install -m644 "$linux/app.piluz.client.desktop" "$appdir/app.piluz.client.desktop"
install -m644 "$linux/app.piluz.client.metainfo.xml" "$appdir/app.piluz.client.metainfo.xml"
install -m644 "$icons/app.piluz.client-256.png" "$appdir/app.piluz.client.png"
install -m644 "$icons/app.piluz.client-256.png" "$appdir/.DirIcon"
cat >"$appdir/AppRun" <<'APPRUN'
#!/bin/sh
here="$(dirname "$(readlink -f "$0")")"
exec "$here/usr/bin/piluz" "$@"
APPRUN
chmod 755 "$appdir/AppRun"

base="piluz-$version-linux-x86_64"
artifacts=("$base.tar.gz")
# Fixed order, owner and mtime so the same inputs give the same archive.
tar_args=(--sort=name --owner=0 --group=0 --numeric-owner --format=gnu
    "--mtime=@${SOURCE_DATE_EPOCH:-0}" -C "$unpacked" -cf -
    bin share LICENSE THIRD_PARTY_NOTICES.md)
tar "${tar_args[@]}" | gzip -n -9 >"$stage/$base.tar.gz"
if command -v zstd >/dev/null 2>&1; then
    tar "${tar_args[@]}" | zstd -q -19 -o "$stage/$base.tar.zst"
    artifacts+=("$base.tar.zst")
fi
if command -v appimagetool >/dev/null 2>&1; then
    ARCH=x86_64 appimagetool "$appdir" "$stage/$base.AppImage"
    artifacts+=("$base.AppImage")
fi

(cd "$stage" && sha256sum "${artifacts[@]}" >SHA256SUMS.txt)
# Every step succeeded. Replace the earlier outputs, checksums last. Removing the optional
# outputs first keeps a skipped step from leaving a stale file behind.
rm -f "${out:?}/SHA256SUMS.txt" "${out:?}/${base:?}.tar.zst" "${out:?}/${base:?}.AppImage"
rm -rf "${out:?}/Piluz.AppDir"
mv "$appdir" "$out/Piluz.AppDir"
for artifact in "${artifacts[@]}"; do
    mv -f "$stage/$artifact" "$out/$artifact"
done
mv "$stage/SHA256SUMS.txt" "$out/SHA256SUMS.txt"
echo "package-linux: wrote ${artifacts[*]} and SHA256SUMS.txt to $out"
