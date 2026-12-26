#!/bin/sh
# Builds the file explorer and adds it to the apps of the desktop, for this user.
set -e
cd "$(dirname "$0")"
(cd ../../compiler && cargo build --release)
mkdir -p ~/.local/bin ~/.local/share/applications ~/.local/share/icons/hicolor/scalable/apps
# A new file, because the old one may be running
../../compiler/target/release/aetherc build . -o ~/.local/bin/aether-files.new
mv ~/.local/bin/aether-files.new ~/.local/bin/aether-files
cp icon.svg ~/.local/share/icons/hicolor/scalable/apps/aether-files.svg
sed "s|HOME|$HOME|" aether-files.desktop > ~/.local/share/applications/aether-files.desktop
echo "Installed: ~/.local/bin/aether-files"
