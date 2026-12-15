#!/usr/bin/env bash
# Rebuilds web/src/lib/theme/fonts/AdwaitaSans-LatinExt.woff2 from the GNOME
# release the desktop ships. The desktop Shell prefers Inter, then Adwaita
# Sans; enzimOS installs Adwaita Sans, so the web UI bundles that.
# Requires curl, sha256sum, tar and fonttools with brotli (pyftsubset).
# usage: tools/font-subset.sh WORKDIR
set -euo pipefail
VERSION=51.0
SHA256=fa104ae2c1b96580d322f563ffe8b2dfca5296b0eca4971efd2d8011405123d2
work=${1:?usage: tools/font-subset.sh WORKDIR}
repo=$(cd -- "$(dirname -- "$0")/.." && pwd)
mkdir -p -- "$work"
cd -- "$work"
curl -fsSLO "https://download.gnome.org/sources/adwaita-fonts/${VERSION%%.*}/adwaita-fonts-$VERSION.tar.xz"
echo "$SHA256  adwaita-fonts-$VERSION.tar.xz" | sha256sum -c -
tar -xJf "adwaita-fonts-$VERSION.tar.xz"
# Latin, Latin Extended-A and -B (Hungarian, German, Polish and most European
# languages), spacing modifiers, general punctuation and a few symbols.
pyftsubset "adwaita-fonts-$VERSION/sans/AdwaitaSans-Regular.ttf" \
    --unicodes="U+0000-024F,U+02C6,U+02C7,U+02D8-02DD,U+2000-206F,U+20AC,U+2122,U+2190-2193,U+2212,U+2215,U+2713" \
    --layout-features="kern,liga,calt,tnum,case,ccmp,locl,mark,mkmk" \
    --flavor=woff2 \
    --output-file="$repo/web/src/lib/theme/fonts/AdwaitaSans-LatinExt.woff2"
cp "adwaita-fonts-$VERSION/LICENSE" "$repo/web/src/lib/theme/fonts/AdwaitaSans-LICENSE.txt"
