#!/usr/bin/env bash
set -euo pipefail

suffix="${1:?Usage: package-linux.sh <suffix> <binary>}"
binary="${2:?Usage: package-linux.sh <suffix> <binary>}"
version="${GITHUB_REF_NAME:-0.1.0}"
version="${version#v}"
dist="dist"
root="$(mktemp -d)"
trap 'rm -rf "$root"' EXIT

mkdir -p "$dist" "$root/usr/bin"
install -m 755 "$binary" "$root/usr/bin/test-gemini-tabs"

tar -czf "$dist/program-linux-${suffix}.tar.gz" -C "$root/usr/bin" test-gemini-tabs

case "$suffix" in
  x86) make_native_packages=false; arch_name=i686 ;;
  x86_64) make_native_packages=true; deb_arch=amd64; rpm_arch=x86_64; arch_name=x86_64 ;;
  aarch64) make_native_packages=true; deb_arch=arm64; rpm_arch=aarch64; arch_name=aarch64 ;;
  riscv64) make_native_packages=true; deb_arch=riscv64; rpm_arch=riscv64; arch_name=riscv64 ;;
  *) echo "Unsupported Linux architecture: $suffix" >&2; exit 1 ;;
esac

if [[ "$make_native_packages" == true ]]; then
  fpm -s dir -t deb -n test-gemini-tabs -v "$version" -a "$deb_arch" \
    --description "test-gemini-tabs desktop application" \
    --package "$dist/program-linux-${suffix}.deb" -C "$root" .
  fpm -s dir -t rpm -n test-gemini-tabs -v "$version" -a "$rpm_arch" \
    --description "test-gemini-tabs desktop application" \
    --package "$dist/program-linux-${suffix}.rpm" -C "$root" .
fi

if [[ "$suffix" == x86_64 || "$suffix" == aarch64 ]]; then
  mkdir -p "$root/arch/usr/bin"
  install -m 755 "$binary" "$root/arch/usr/bin/test-gemini-tabs"
  cat > "$root/arch/.PKGINFO" <<EOF
pkgname = test-gemini-tabs
pkgver = ${version}-1
pkgdesc = test-gemini-tabs desktop application
arch = ${arch_name}
size = $(stat -c %s "$binary")
EOF
  tar --zstd -cf "$dist/program-linux-${suffix}.pkg.tar.zst" -C "$root/arch" .

  app_id="org.example.testgeminitabs"
  app_arch="$suffix"
  flatpak_root="$root/flatpak"
  mkdir -p "$flatpak_root/usr/bin" "$flatpak_root/usr/share/applications"
  install -m 755 "$binary" "$flatpak_root/usr/bin/test-gemini-tabs"
  cat > "$flatpak_root/usr/share/applications/${app_id}.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=test-gemini-tabs
Exec=test-gemini-tabs
Terminal=false
Categories=Utility;
EOF
  cat > "$root/flatpak-manifest.json" <<EOF
{
  "app-id": "${app_id}",
  "runtime": "org.freedesktop.Platform",
  "runtime-version": "24.08",
  "sdk": "org.freedesktop.Sdk",
  "command": "test-gemini-tabs",
  "finish-args": ["--socket=x11", "--socket=wayland", "--share=ipc"],
  "modules": [{
    "name": "test-gemini-tabs",
    "buildsystem": "simple",
    "build-commands": [
      "install -Dm755 usr/bin/test-gemini-tabs /app/bin/test-gemini-tabs",
      "install -Dm644 usr/share/applications/${app_id}.desktop /app/share/applications/${app_id}.desktop"
    ],
    "sources": [{"type": "dir", "path": "flatpak"}]
  }]
}
EOF
  flatpak-builder --force-clean --install-deps-from=flathub \
    --repo="$root/repo" "$root/flatpak-build" "$root/flatpak-manifest.json"
  flatpak build-bundle "$root/repo" "$dist/program-linux-${suffix}.flatpak" "$app_id" stable --arch="$app_arch"

  appdir="$root/AppDir"
  mkdir -p "$appdir/usr/share/applications"
  cp "$flatpak_root/usr/share/applications/${app_id}.desktop" "$appdir/usr/share/applications/"
  curl --fail --location --silent --show-error \
    "https://github.com/linuxdeploy/linuxdeploy/releases/download/continuous/linuxdeploy-${suffix}.AppImage" \
    -o "$root/linuxdeploy.AppImage"
  curl --fail --location --silent --show-error \
    "https://github.com/AppImage/appimagetool/releases/download/continuous/appimagetool-${suffix}.AppImage" \
    -o "$root/appimagetool.AppImage"
  chmod +x "$root/linuxdeploy.AppImage" "$root/appimagetool.AppImage"
  APPIMAGE_EXTRACT_AND_RUN=1 "$root/linuxdeploy.AppImage" --appdir "$appdir" \
    --executable "$binary" \
    --desktop-file "$appdir/usr/share/applications/${app_id}.desktop"
  APPIMAGE_EXTRACT_AND_RUN=1 "$root/appimagetool.AppImage" "$appdir" \
    "$dist/program-linux-${suffix}.AppImage"
fi
