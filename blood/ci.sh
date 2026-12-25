#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
export PATH="$HOME/.blood/bin:$PATH"
export BLOOD_PKG_ALLOW_LOCAL=1
python3 -B ../bench/release_test.py
blood check
blood test
FPT_CHECK_SHELLS=1 ./release.sh
cd ..
python3 bench/grep_diff.py --blood blood/fpt
python3 bench/picker_pty.py --blood blood/fpt
python3 bench/cache_stress.py --blood blood/fpt --steps 20
python3 bench/scale_test.py
python3 bench/scale.py --blood blood/fpt --sizes 100 --rounds 1 --grep-root bench/results > /dev/null
python3 bench/delta_test.py --blood blood/fpt
python3 bench/regex_diff.py --blood blood/fpt --cases 64
python3 bench/regex_limits.py --blood blood/fpt
python3 bench/pcre_diff.py --blood blood/fpt
python3 bench/git_status.py --blood blood/fpt
python3 bench/mcp_smoke.py --blood blood/fpt
python3 bench/mcp_protocol.py --blood blood/fpt
python3 bench/mcp_pages.py --blood blood/fpt
python3 bench/shell_widgets.py --blood blood/fpt
python3 bench/daemon_stress.py --blood blood/fpt --rounds 4
