#!/bin/sh
# Builds the terminal and adds it to the apps of the desktop, for this user.
set -e
cd "$(dirname "$0")"
(cd ../../compiler && cargo build --release)
mkdir -p ~/.local/bin ~/.local/share/applications ~/.local/share/icons/hicolor/scalable/apps
# A new file, because the old one may be running
../../compiler/target/release/aetherc build . -o ~/.local/bin/aether-terminal.new
mv ~/.local/bin/aether-terminal.new ~/.local/bin/aether-terminal
cp icon.svg ~/.local/share/icons/hicolor/scalable/apps/aether-terminal.svg
sed "s|HOME|$HOME|" aether-terminal.desktop > ~/.local/share/applications/aether-terminal.desktop
echo "Installed: ~/.local/bin/aether-terminal"
