#!/usr/bin/env bash
set -euo pipefail
version="${1:?version required}"
binary="${2:?binary path required}"
out="${3:-dist}"
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]
mkdir -p "$out"; out="$(realpath "$out")"
root="$(mktemp -d)"; trap 'rm -rf "$root"' EXIT
install -Dm755 "$binary" "$root/usr/bin/creatora-codex-switch"
install -Dm644 "$(dirname "$0")/creatora-codex-switch.desktop" "$root/usr/share/applications/creatora-codex-switch.desktop"
install -Dm644 "$(dirname "$0")/icons/app.png" "$root/usr/share/icons/hicolor/256x256/apps/creatora-codex-switch.png"
mkdir -p "$root/DEBIAN"
cat > "$root/DEBIAN/control" <<CONTROL
Package: creatora-codex-switch
Version: $version
Section: utils
Priority: optional
Architecture: amd64
Maintainer: Creatora
Depends: libc6 (>= 2.35), libgl1, libegl1, libx11-6, libxkbcommon0, libwayland-client0
Description: Native local Codex account switcher
CONTROL
dpkg-deb --root-owner-group --build "$root" "$out/Creatora-Codex-Switch-$version-ubuntu-x64.deb"
rm -rf "$root/DEBIAN"
cat > "$root/.PKGINFO" <<PKG
pkgname = creatora-codex-switch
pkgbase = creatora-codex-switch
pkgver = $version-1
pkgdesc = Native local Codex account switcher
url = https://github.com/Creatora-org/Creatora-Codex-Switch
builddate = $(date +%s)
packager = Creatora
size = $(du -sb "$root/usr" | cut -f1)
arch = x86_64
depend = glibc
depend = libglvnd
depend = libx11
depend = libxkbcommon
depend = wayland
PKG
tar --zstd --owner=0 --group=0 -cf "$out/Creatora-Codex-Switch-$version-cachyos-x64.pkg.tar.zst" -C "$root" .PKGINFO usr
