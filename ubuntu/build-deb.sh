#!/usr/bin/env bash
set -euo pipefail

root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
cd -- "$root"

shopt -s nullglob
catalogs=(ubuntu/po/*.po)
if ((${#catalogs[@]} > 0)) && ! command -v msgfmt >/dev/null 2>&1; then
    printf '%s\n' 'error: msgfmt is required; install GNU gettext' >&2
    exit 1
fi

maintainer=${DEB_MAINTAINER-Samir Kamerkar <samir.kamerkar@gmail.com>}
if [[ "$maintainer" != *[![:space:]]* || "$maintainer" == *[[:cntrl:]]* ]]; then
    printf '%s\n' 'error: DEB_MAINTAINER must be a non-empty single line without control characters' >&2
    exit 1
fi

app_id=io.github.samkamer.EasyTZ
version=$(cargo metadata --locked --no-deps --format-version=1 | python3 -c '
import json, sys
print(next(pkg["version"] for pkg in json.load(sys.stdin)["packages"] if pkg["name"] == "easytz"))
')
arch=$(dpkg --print-architecture)
host=$(rustc -vV | awk '$1 == "host:" {print $2}')

cargo build --locked --release --package easytz --target "$host" --target-dir "$root/target"

work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
pkg=$work/debian/easytz
install -Dm755 "target/$host/release/easytz" "$pkg/usr/bin/easytz"
install -Dm644 "ubuntu/$app_id.desktop" "$pkg/usr/share/applications/$app_id.desktop"
install -Dm644 "ubuntu/$app_id.svg" "$pkg/usr/share/icons/hicolor/scalable/apps/$app_id.svg"

for po in "${catalogs[@]}"; do
    locale=${po##*/}
    locale=${locale%.po}
    locale_lower=${locale,,}
    if [[ -z "$locale" || "$locale" == *[!A-Za-z0-9_.@-]* || "$locale_lower" == zz || "$locale_lower" == zz[_@.-]* || "$locale_lower" == qps || "$locale_lower" == qps[_@.-]* ]]; then
        printf 'error: invalid or test-only locale in %s\n' "$po" >&2
        exit 1
    fi
    mo="$pkg/usr/share/locale/$locale/LC_MESSAGES/easytz.mo"
    install -d "${mo%/*}"
    msgfmt --check --check-format --output-file="$mo" "$po"
    chmod 644 "$mo"
done

mkdir -p "$work/debian" "$pkg/DEBIAN" target/deb
cat > "$work/debian/control" <<EOF
Source: easytz
Section: utils
Priority: optional
Maintainer: $maintainer

Package: easytz
Architecture: any
Description: Time zone meeting planner for distributed teams
EOF
shlibs=$(cd -- "$work" && dpkg-shlibdeps -O -edebian/easytz/usr/bin/easytz)
shlibs=${shlibs#shlibs:Depends=}
size=$(du -sk "$pkg/usr" | cut -f1)
cat > "$pkg/DEBIAN/control" <<EOF
Package: easytz
Version: $version
Architecture: $arch
Section: utils
Priority: optional
Maintainer: $maintainer
Installed-Size: $size
Depends: $shlibs, hicolor-icon-theme
Recommends: tzdata
Suggests: gnome-shell-ubuntu-extensions | gnome-shell-extension-appindicator
Description: Time zone meeting planner for distributed teams
 EasyTZ ranks meeting windows by working-hour fit and shows the impact on
 individual teammates and squads. It works offline and provides a quick view
 on desktops with StatusNotifierItem support.
EOF

dpkg-deb --root-owner-group --build "$pkg" "target/deb/easytz_${version}_${arch}.deb"
