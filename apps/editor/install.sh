#!/bin/sh
# Builds the editor and adds it to the apps of the desktop, for this user. The
# compiler goes with it, because it finds the errors in AETHER code.
set -e
cd "$(dirname "$0")"
(cd ../../compiler && cargo build --release)
mkdir -p ~/.local/bin ~/.local/share/applications ~/.local/share/icons/hicolor/scalable/apps
# A new file, because the old one may be running
../../compiler/target/release/aetherc build . -o ~/.local/bin/aether-editor.new
mv ~/.local/bin/aether-editor.new ~/.local/bin/aether-editor
cp ../../compiler/target/release/aetherc ~/.local/bin/aetherc.new
mv ~/.local/bin/aetherc.new ~/.local/bin/aetherc
cp icon.svg ~/.local/share/icons/hicolor/scalable/apps/aether-editor.svg
sed "s|HOME|$HOME|" aether-editor.desktop > ~/.local/share/applications/aether-editor.desktop
echo "Installed: ~/.local/bin/aether-editor and ~/.local/bin/aetherc"
