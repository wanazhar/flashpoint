# Release verification

Run `./blood/ci.sh` from the repository root with Blood 0.0.23, Clang,
Python 3, Git, ripgrep, Bash, Zsh, Fish, GNU coreutils and util-linux
available. Linux aarch64 is the verified local target.

The suite checks and tests the sources, runs `blood/release.sh` and
exercises the resulting binary with the integration tests. The release
script can also run independently. It checks the binary version against
`package.blood`, packages the host build, verifies the checksum and installs
the extracted archive into a temporary prefix containing a space. It
compares the installed binary, manual and three shell completions and
runs a filter query before moving the artifacts into `blood/dist/`.

To verify and install the Linux aarch64 package locally, run

```sh
cd blood/dist
sha256sum -c fpt-0.1.0-linux-aarch64.sha256
mkdir -p unpacked
tar -xzf fpt-0.1.0-linux-aarch64.tar.gz -C unpacked
PREFIX="$HOME/.local" ./unpacked/install.sh
"$HOME/.local/bin/fpt" --version
```

Publication is separate. Attach the verified archive and checksum together
when cutting a tagged release.
