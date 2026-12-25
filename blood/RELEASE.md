# Release checklist

Target scope for now is the current Linux aarch64 host only.

1. From `blood/`: run `blood check`, `blood test`, and
   `blood build --release --opt 3 --lto thin -o fpt`.
2. Run `./ci.sh` (or the individual `bench/grep_diff.py` and
   `bench/picker_pty.py` harnesses from the repository root).
3. Run `./release.sh` to produce `dist/fpt-0.1.0-linux-aarch64.tar.gz` and its
   SHA-256 file.
4. Confirm the archive contains `fpt`, `README.md`, `PERFORMANCE.md`,
   `COMPATIBILITY.md`, `fpt.1`, and `integrations/`.
5. Tag the release and attach the archive plus checksum.

`install.sh` installs the binary, man page, and completions under
`$PREFIX` (default `~/.local`).
