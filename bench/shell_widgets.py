#!/usr/bin/env python3
"""Source generated widgets in clean shells and exercise them with the real binary."""
import argparse
import os
from pathlib import Path
import subprocess
import tempfile

CASES = {
    "bash": (["--norc", "--noprofile"], """
source "$HOME/init"
READLINE_LINE=unique
_fpt_pick_path <<<1
printf '%s\\n' "$READLINE_LINE"
COMP_WORDS=(fpt unique)
COMP_CWORD=1
_fpt_complete_path
printf '%s\\n' "${COMPREPLY[0]}"
READLINE_LINE=hmarker
set -o history
history -s 'echo hmarker'
_fpt_pick_history <<<1
printf '%s\\n' "$READLINE_LINE"
"""),
    "zsh": (["-f"], """
source "$HOME/init"
BUFFER=unique
_fpt_pick_path <<<1
print -r -- "$BUFFER"
print -s 'echo hmarker'
BUFFER=hmarker
_fpt_pick_history <<<1
print -r -- "$BUFFER"
"""),
    # Fish only exposes commandline inside its interactive reader.
    "fish": (["-N"], """
source "$HOME/init"
function commandline
    if test (count $argv) -eq 0
        echo $query
    else
        echo $argv[-1]
    end
end
function history
    echo 'echo hmarker'
end
set -g query unique
_fpt_pick_path
set query hmarker
_fpt_pick_history
"""),
}


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--blood", type=Path, required=True)
    binary = parser.parse_args().blood.resolve()
    with tempfile.TemporaryDirectory() as tmp:
        home = Path(tmp)
        (home / "fpt").symlink_to(binary)
        root = home / "repo"
        root.mkdir()
        (root / "unique file.txt").touch()
        (root / "another.txt").touch()
        env = dict(os.environ, HOME=tmp, XDG_CACHE_HOME=tmp, XDG_CONFIG_HOME=tmp,
                   PATH=tmp + os.pathsep + os.environ["PATH"])
        for shell, (flags, script) in CASES.items():
            init = subprocess.check_output([binary, "--init", shell], env=env, timeout=10)
            (home / "init").write_bytes(init)
            run = subprocess.run([shell, *flags, "-c", script], cwd=root, env=env,
                                 capture_output=True, text=True, timeout=15)
            expected = ["unique file.txt"] * (2 if shell == "bash" else 1) + ["echo hmarker"]
            assert run.returncode == 0 and run.stdout.splitlines() == expected, run
            print(f"PASS {shell} path and history widgets")


if __name__ == "__main__":
    main()
