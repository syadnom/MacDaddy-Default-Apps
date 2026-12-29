#!/bin/sh
# Builds "dist/MacDaddy Default Apps.app" and a .dmg to install it from.
#   scripts/build-app.sh              for this Mac's processor
#   scripts/build-app.sh --universal  for Apple silicon and Intel
# Set CODESIGN_IDENTITY to sign with a Developer ID instead of ad hoc.
set -eu
cd "$(dirname "$0")/.."

name="MacDaddy Default Apps"
bin=macdaddy-defaultapps
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
app="dist/$name.app"

if [ "${1:-}" = "--universal" ]; then
    triples="aarch64-apple-darwin x86_64-apple-darwin"
    rustup target add $triples
else
    triples=$(rustc -vV | sed -n 's/^host: //p')
fi

rm -rf "$app" dist/dmg
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" dist/dmg

set --
for triple in $triples; do
    cargo build --release --locked --target "$triple"
    set -- "$@" "target/$triple/release/$bin"
done
lipo -create "$@" -output "$app/Contents/MacOS/$bin"

sed "s/@VERSION@/$version/" assets/Info.plist > "$app/Contents/Info.plist"
mkdir -p target/AppIcon.iconset
cargo run --quiet --locked --example make-icon -- target/AppIcon.iconset
iconutil -c icns target/AppIcon.iconset -o "$app/Contents/Resources/AppIcon.icns"

if [ -n "${CODESIGN_IDENTITY:-}" ]; then
    codesign --force --options runtime --timestamp --sign "$CODESIGN_IDENTITY" "$app"
else
    codesign --force --sign - "$app"
fi
codesign --verify --strict "$app"

cp -R "$app" dist/dmg/
ln -s /Applications dist/dmg/Applications
hdiutil create -quiet -ov -volname "$name" -srcfolder dist/dmg -format UDZO "dist/MacDaddy-Default-Apps-$version.dmg"
rm -rf dist/dmg
echo "Built $app and dist/MacDaddy-Default-Apps-$version.dmg"
