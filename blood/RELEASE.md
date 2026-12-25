# Release checklist

There are no published release binaries yet. This checklist describes how to
build and package a local artifact for the verified Linux aarch64 host.

1. From `blood/`, run:

   ```sh
   blood check
   blood test
   blood build --release --opt 3 --lto thin -o fpt
   ```

2. Run `./ci.sh` from `blood/`. It runs checks, tests, the release build, and
   the differential and PTY harnesses.

3. Run `./release.sh`. It produces
   `dist/fpt-0.1.0-linux-aarch64.tar.gz` and a matching `.sha256` file.

4. Confirm the archive contains `fpt`, `README.md`, `PERFORMANCE.md`,
   `COMPATIBILITY.md`, `CHANGELOG.md`, `fpt.1`, `install.sh`, and
   `integrations/`.

5. If publishing later, attach the archive and checksum to a tagged release.
   No release has been published yet.

`install.sh` installs the built binary, man page, and shell completions under
`$PREFIX` (default `~/.local`).
