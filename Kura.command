#!/bin/sh
# Double-click to start Kura: builds it the first time, then opens it in your browser.
# Close this Terminal window (or press Ctrl+C) to stop Kura.
cd "$(dirname "$0")" || exit 1
if [ ! -x target/release/kura ]; then
  echo "Building Kura for the first time…"
  cargo build --release || { echo "Build failed"; read -r _; exit 1; }
fi
exec ./target/release/kura "$@"
