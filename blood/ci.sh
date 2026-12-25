#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
export PATH="$HOME/.blood/bin:$PATH"
export BLOOD_PKG_ALLOW_LOCAL=1
blood check
blood test
blood build --release --opt 3 --lto thin -o fpt
cd ..
python3 bench/grep_diff.py --blood blood/fpt
python3 bench/picker_pty.py --blood blood/fpt
python3 bench/cache_stress.py --blood blood/fpt --steps 20
