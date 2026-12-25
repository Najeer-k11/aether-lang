#!/bin/sh
# Builds the editor and adds it to the apps of the desktop, for this user.
set -e
cd "$(dirname "$0")"
(cd ../../compiler && cargo build --release)
mkdir -p ~/.local/bin ~/.local/share/applications ~/.local/share/icons/hicolor/scalable/apps
# A new file, because the old one may be running
../../compiler/target/release/aetherc build . -o ~/.local/bin/aether-editor.new
mv ~/.local/bin/aether-editor.new ~/.local/bin/aether-editor
cp icon.svg ~/.local/share/icons/hicolor/scalable/apps/aether-editor.svg
sed "s|HOME|$HOME|" aether-editor.desktop > ~/.local/share/applications/aether-editor.desktop
echo "Installed: ~/.local/bin/aether-editor"
