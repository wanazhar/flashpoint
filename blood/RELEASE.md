# Release checklist

1. Run `blood check`, `blood test`, and `blood build --release --opt 3 --lto thin -o fpt`.
2. Run `python3 ../bench/grep_diff.py --blood fpt` and `python3 ../bench/compete.py --blood fpt --corpus ../bench/corpus/paths-1m.txt`.
3. Run `./release.sh` to produce `dist/fpt-0.1.0-<os>-<arch>.tar.gz` and its SHA-256.
4. Verify the archive contains `fpt`, `README.md`, `PERFORMANCE.md`, and `integrations/`.
5. Tag the release and attach the archive plus checksum.

Current packaging produces the host target. Cross-compilation is intentionally
left to the CI target matrix once toolchains are installed on the runners.
