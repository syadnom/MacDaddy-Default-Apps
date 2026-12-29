#!/bin/sh
# Redraws assets/AppIcon.icns. Only needed after changing examples/make-icon.rs.
set -eu
cd "$(dirname "$0")/.."
mkdir -p target/AppIcon.iconset
cargo run --example make-icon -- target/AppIcon.iconset
iconutil -c icns target/AppIcon.iconset -o assets/AppIcon.icns
