#!/bin/sh
# Double-click to start Kura's terminal UI in this Terminal window (rebuilds when the code changed).
# Quit with q or Ctrl+C.
cd "$(dirname "$0")" || exit 1
cargo build --release --quiet || { echo "Build failed"; read -r _; exit 1; }
exec ./target/release/kura "$@"
