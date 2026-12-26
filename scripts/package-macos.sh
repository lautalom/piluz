#!/usr/bin/env bash
# Build, sign and archive Piluz.app. Runs on macOS with the system bash 3.2.
#   PILUZ_CODESIGN_IDENTITY  Developer ID identity; unset signs ad hoc.
#   PILUZ_NOTARY_PROFILE     notarytool keychain profile; needs the identity above.
#   PILUZ_NOTARY_KEYCHAIN    keychain that holds the profile; unset uses the default.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

die() {
    echo "package-macos: $*" >&2
    exit 1
}

usage() {
    echo "usage: package-macos.sh [--bin <path>] [--version <ver>] [--out <dir>]"
}

check_path() {
    local safe='^[A-Za-z0-9_./ +@~-]+$'
    [[ -n "$2" ]] || die "$1 must not be empty"
    [[ "$2" != -* ]] || die "$1 must not start with '-'"
    [[ "$2" =~ $safe ]] || die "$1 has a newline or unsafe character"
}

bin="$root/target/release/piluz"
version=""
out="$root/dist/macos"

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

[[ "$(uname -s)" == Darwin ]] || die "this script needs macOS (iconutil, codesign, hdiutil)"
if [[ -z "$version" ]]; then
    version="$(sed -n '/^\[workspace\.package\]/,/^\[workspace\.dependencies\]/s/^version *= *"\(.*\)"$/\1/p' "$root/Cargo.toml")"
fi
version_re='^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$'
[[ "$version" =~ $version_re ]] || die "invalid version: $version"
check_path --bin "$bin"
check_path --out "$out"
[[ -f "$bin" && -x "$bin" ]] || die "not an executable file: $bin"

identity="${PILUZ_CODESIGN_IDENTITY:-}"
profile="${PILUZ_NOTARY_PROFILE:-}"
[[ -z "$profile" || -n "$identity" ]] || die "PILUZ_NOTARY_PROFILE needs PILUZ_CODESIGN_IDENTITY"

arch="$(lipo -archs "$bin")"
[[ "$arch" == arm64 || "$arch" == x86_64 ]] || die "expected a single-architecture binary, got: $arch"

mkdir -p "$out"
out="$(cd "$out" && pwd)"
# Everything is built in $stage, on the same filesystem as $out, and moved at the end.
# A failed run leaves earlier outputs as they were.
stage="$(mktemp -d "$out/.staging.XXXXXX")"
trap 'rm -rf "${stage:?}"' EXIT
tmp="$(mktemp -d)"
trap 'rm -rf "${stage:?}" "${tmp:?}"' EXIT
app="$stage/Piluz.app"
notary_args=(--keychain-profile "$profile")
if [[ -n "${PILUZ_NOTARY_KEYCHAIN:-}" ]]; then
    notary_args+=(--keychain "$PILUZ_NOTARY_KEYCHAIN")
fi

mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
install -m755 "$bin" "$app/Contents/MacOS/piluz"
# rune-update compares CFBundleShortVersionString with the manifest version, so it keeps the
# prerelease suffix. CFBundleVersion accepts digits and dots only.
sed -e "s/@VERSION@/$version/g" -e "s/@BUNDLE_VERSION@/${version%%-*}/g" "$root/packaging/macos/Info.plist.in" >"$app/Contents/Info.plist"
plutil -lint "$app/Contents/Info.plist" >/dev/null
install -m644 "$root/LICENSE" "$app/Contents/Resources/LICENSE"
install -m644 "$root/THIRD_PARTY_NOTICES.md" "$app/Contents/Resources/THIRD_PARTY_NOTICES.md"

python3 "$root/packaging/icons/generate_icons.py" --out-dir "$tmp/png" \
    --sizes 16,32,64,128,256,512,1024 >/dev/null
iconset="$tmp/Piluz.iconset"
mkdir "$iconset"
for size in 16 32 128 256 512; do
    cp "$tmp/png/app.piluz.client-$size.png" "$iconset/icon_${size}x${size}.png"
    cp "$tmp/png/app.piluz.client-$((size * 2)).png" "$iconset/icon_${size}x${size}@2x.png"
done
iconutil -c icns "$iconset" -o "$app/Contents/Resources/Piluz.icns"

if [[ -n "$identity" ]]; then
    codesign --force --deep --options runtime --timestamp \
        --entitlements "$root/packaging/macos/entitlements.plist" --sign "$identity" "$app"
else
    codesign --force --deep --sign - "$app"
fi
codesign --verify --deep --strict "$app"

if [[ -n "$profile" ]]; then
    ditto -c -k --keepParent "$app" "$tmp/Piluz.zip"
    xcrun notarytool submit "$tmp/Piluz.zip" "${notary_args[@]}" --wait
    xcrun stapler staple "$app"
fi

base="Piluz-$version-macos-$arch"
artifacts=("$base.dmg" "$base.app.tar.gz")
mkdir "$tmp/dmg"
ditto "$app" "$tmp/dmg/Piluz.app"
ln -s /Applications "$tmp/dmg/Applications"
hdiutil create -quiet -volname Piluz -srcfolder "$tmp/dmg" -format UDZO "$stage/$base.dmg"
if [[ -n "$identity" ]]; then
    codesign --force --timestamp --sign "$identity" "$stage/$base.dmg"
fi
if [[ -n "$profile" ]]; then
    xcrun notarytool submit "$stage/$base.dmg" "${notary_args[@]}" --wait
    xcrun stapler staple "$stage/$base.dmg"
fi

# COPYFILE_DISABLE keeps AppleDouble "._" files out of the archives.
COPYFILE_DISABLE=1 tar -C "$stage" -czf "$stage/$base.app.tar.gz" Piluz.app
# rune-update unpacks .tar.zst, so the update manifest needs this one.
if command -v zstd >/dev/null 2>&1; then
    COPYFILE_DISABLE=1 tar -C "$stage" --format=ustar -cf - Piluz.app |
        zstd -q -19 -o "$stage/$base.app.tar.zst"
    artifacts+=("$base.app.tar.zst")
fi

(cd "$stage" && shasum -a 256 "${artifacts[@]}" >SHA256SUMS.txt)
# Every step succeeded. Replace the earlier outputs, checksums last.
rm -f "${out:?}/SHA256SUMS.txt" "${out:?}/${base:?}.app.tar.zst"
rm -rf "${out:?}/Piluz.app"
mv "$app" "$out/Piluz.app"
for artifact in "${artifacts[@]}"; do
    mv -f "$stage/$artifact" "$out/$artifact"
done
mv "$stage/SHA256SUMS.txt" "$out/SHA256SUMS.txt"
echo "package-macos: wrote ${artifacts[*]} and SHA256SUMS.txt to $out"
