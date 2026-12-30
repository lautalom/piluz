#!/usr/bin/env bash
# Installs mold and the libraries the tests need on an Ubuntu CI runner, from the .deb files in
# ~/.cache/linux-test-libs when they fit this image, otherwise from the Ubuntu mirror. Leaves the
# downloaded .deb files in that directory and the exit status in $RUNNER_TEMP/apt-status, where
# scripts/wait-linux-test-libs.sh reads it.
set -uo pipefail

packages=(libxkbcommon0 libwayland-client0 libxkbcommon-x11-0 mesa-vulkan-drivers mold)
debs="$HOME/.cache/linux-test-libs"
status_file="${RUNNER_TEMP:?}/apt-status"
rm -f "$status_file"

from_cache() {
    compgen -G "$debs/*.deb" >/dev/null || return 1
    sudo apt-get install -y --no-install-recommends "$debs"/*.deb
}

from_mirror() {
    local options=(
        -o Acquire::Languages=none
        -o Acquire::IndexTargets::deb::DEP-11::DefaultEnabled=false
        -o Acquire::IndexTargets::deb::CNF::DefaultEnabled=false
        -o Acquire::http::Timeout=30
        -o Acquire::Retries=3
        # Some images delete the .deb files in apt's own directory after an install.
        -o "Dir::Cache::Archives=$debs"
        -o APT::Keep-Downloaded-Packages=true
    )
    sudo rm -rf "$debs"
    mkdir -p "$debs/partial"
    sudo apt-get "${options[@]}" update || return
    sudo apt-get "${options[@]}" install -y --no-install-recommends --fix-missing "${packages[@]}" || return
    # The cache action runs as the runner user, which cannot read apt's lock and partial downloads.
    sudo rm -rf "$debs/partial" "$debs/lock"
    sudo chown -R "$(id -u):$(id -g)" "$debs"
}

install() {
    from_cache && return
    local attempt
    for attempt in 1 2 3; do
        from_mirror && return
        echo "attempt $attempt of 3 failed"
        sleep 5
    done
    return 1
}

install
status=$?
echo "$status" >"$status_file.tmp"
mv "$status_file.tmp" "$status_file"
exit "$status"
