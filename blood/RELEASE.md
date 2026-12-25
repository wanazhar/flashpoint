# Releases

## Install a release

| Platform | Archive suffix |
| --- | --- |
| Linux ARM64 | `linux-aarch64.tar.gz` |
| Linux x86-64 | `linux-x86_64.tar.gz` |
| macOS on Apple Silicon | `macos-arm64.tar.gz` |

Download the archive and matching checksum from the
[latest release](https://github.com/wanazhar/flashpoint/releases/latest)
into an empty directory. From that directory run

```sh
if command -v sha256sum >/dev/null; then
  sha256sum -c fpt-*.sha256 || exit 1
else
  shasum -a 256 -c fpt-*.sha256 || exit 1
fi
mkdir unpacked
tar -xzf fpt-*.tar.gz -C unpacked
PREFIX="$HOME/.local" ./unpacked/install.sh
"$HOME/.local/bin/fpt" --version
```

## Prepare a release

1. Collect changes under `## Unreleased` in [CHANGELOG.md](CHANGELOG.md).
2. Insert a `## MAJOR.MINOR.PATCH` heading above those changes. Leave
   `Unreleased` empty. Use a patch bump for fixes, a minor bump for compatible
   features and a major bump for incompatible changes. Keep releases newest first.
3. Run `python3 blood/version.py --sync` at the repository root. Commit the
   changelog and the generated changes to the Blood manifest and CLI constant.
   MCP shares the CLI version. Other documentation needs no version edit.
4. Merge the changes to `master` after CI passes.

## Publish manually

Open [Actions → Release](https://github.com/wanazhar/flashpoint/actions/workflows/release.yml),
choose **Run workflow** and select `master`. The equivalent CLI command is
`gh workflow run release.yml --ref master`.

The workflow checks the changelog, runs the test suite on all three platforms,
verifies an installation from the archive and publishes all three archives and their
checksums with the newest changelog entry as release notes. It tags the
tested commit with a `v` prefix. Existing or older versions are rejected.
If master advances during the build, review the changes and dispatch again.

Pushes and pull requests run CI without publishing. To verify locally,
run `./blood/ci.sh` with Blood, Clang, Python, Git, ripgrep, Bash, Zsh,
Fish and a SHA-256 utility installed. For packaging alone, run
`./blood/release.sh`. Local artifacts go in `blood/dist/`.
