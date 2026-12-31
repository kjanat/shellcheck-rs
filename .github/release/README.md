# rshellcheck

`rshellcheck` is ShellCheck in Rust. Extract the archive, put `rshellcheck` (or
`rshellcheck.exe`) on your PATH and run `rshellcheck --version`.

The archive also has:

- `completions/`: tab completion for Bash, Zsh, Fish and PowerShell.
  `rshellcheck --completions=SHELL` prints the same scripts.
- `LICENSE.txt`: GPL-3.0-or-later.
- `BUILD.json`: the commit, the Rust version and the SHA-256 of the binary.

The rest of this page is about checking a download, installing it in other ways, and
making a release.

## Platforms

| OS      | Architectures                       | Needs                                    |
| ------- | ----------------------------------- | ---------------------------------------- |
| Windows | x86, x64, ARM64                     | Windows 10 or newer                      |
| Linux   | x86, x64, ARMv7 hard-float, ARM64   | Nothing; the binaries are static         |
| macOS   | Intel, Apple Silicon                | macOS 11 or newer                        |
| FreeBSD | x86, x64                            | FreeBSD 12.3 or newer                    |
| Android | armeabi-v7a, arm64-v8a, x86, x86_64 | API 23 or newer, and a shell like Termux |

The Android files are command-line programs, not APKs. There is no build for FreeBSD
ARM64, because `cross` has no image for it.

The Windows and macOS binaries have no Microsoft or Apple signature, so those systems
can warn you about them.

## Verify a release

Every release has a signed statement that says which workflow built each file, from
which commit. Download your archive and `provenance.sigstore.json`, then run this with
your version:

```sh
gh attestation verify rshellcheck-VERSION-x86_64-unknown-linux-musl.tar.gz \
  --repo kjanat/shellcheck-rs \
  --signer-workflow kjanat/shellcheck-rs/.github/workflows/release.yml \
  --source-ref refs/tags/rshellcheck-vVERSION \
  --bundle provenance.sigstore.json
```

Add `--source-digest COMMIT_SHA` to accept one commit only. Without `--bundle`, `gh`
downloads the statement from GitHub. `SHA256SUMS` has the checksum of every file except
the two `.sigstore.json` files.

The release also lists the dependencies of the source: `source.spdx.json`, and their
licenses in `DEPENDENCY-LICENSES.md`. `NOASSERTION` there means that the scanner found no
license. The list includes packages that only development uses, and leaves out system
libraries. To check it:

```sh
gh attestation verify rshellcheck-VERSION-source.tar.gz \
  --repo kjanat/shellcheck-rs \
  --signer-workflow kjanat/shellcheck-rs/.github/workflows/release.yml \
  --source-ref refs/tags/rshellcheck-vVERSION \
  --predicate-type https://spdx.dev/Document/v2.3 \
  --bundle source-sbom.sigstore.json
```

The statement uses the [SLSA](https://slsa.dev/spec/v1.0/provenance) format. We claim no
SLSA level, and building the same commit twice can give different files.

## npm and Python

| Package                    | Where | What                                                           |
| -------------------------- | ----- | -------------------------------------------------------------- |
| `@kjanat/rshellcheck`      | npm   | The command, for every platform above                          |
| `@kjanat/rshellcheck-wasm` | npm   | The library, for Node and browsers                             |
| `rshellcheck`              | PyPI  | The command, for Windows, macOS and Linux; Python 3.9 or newer |
| `rshellcheck-wasm`         | PyPI  | The library; Python 3.12 or newer                              |

The commands are the same binaries as in the archives. Installing runs no scripts and
needs no compiler.

The library is `await createChecker()` in JavaScript and `Checker()` in Python. Both
bring their own WASM file; you can also pass your own bytes. In a browser, that file has
to stay next to `shellcheck.mjs`. Bundlers can find it as
`@kjanat/rshellcheck-wasm/wasm`.

You can also install the library from the files of a GitHub release:

- `npm install ./kjanat-rshellcheck-wasm-VERSION.tgz`
- `pip install ./rshellcheck_wasm-VERSION-py3-none-any.whl`

## Install by ShellCheck version

Every stable release moves these to itself. The version is the one in
`tools/oracle.json`; prereleases and older releases move nothing.

- npm: `@kjanat/rshellcheck@upstream-0.12.0`, also on the WASM and platform packages.
- Docker: `ghcr.io/kjanat/shellcheck-rs:upstream-0.12.0` and
  `ghcr.io/kjanat/shellcheck-rs/binaries:upstream-0.12.0-TARGET`.
- Git: the unsigned tag `upstream-0.12.0`. Beepboop moves it after `release.yml`
  succeeds. If that fails, retry `aliases` in Beepboop.

PyPI has no such names. Pin our own version there: `pip install rshellcheck==3.1.0`
or `pip install rshellcheck-wasm==3.1.0`.

## Docker

`ghcr.io/kjanat/shellcheck-rs:VERSION` runs on Linux amd64, arm64, 386 and arm/v7.
`latest` is the newest stable release. The image starts in `/w`, so mount your files
there:

```sh
docker run --rm -v "${PWD}:/w:ro" ghcr.io/kjanat/shellcheck-rs:3.1.0 script.sh
```

The image has the binary and the license, and no shell.

### Copy a binary without installing an archive tool

`ghcr.io/kjanat/shellcheck-rs/binaries:VERSION-TARGET` has the binary of one platform,
with `/LICENSE.txt` and `/BUILD.json`. You copy from it and never start it:

```sh
id=$(docker create ghcr.io/kjanat/shellcheck-rs/binaries:3.1.0-x86_64-apple-darwin)
docker cp "$id:/rshellcheck" ./rshellcheck
docker rm "$id"
chmod +x ./rshellcheck
```

For Windows the file is `/rshellcheck.exe`. If your computer is not amd64, add
`--platform linux/amd64` to `docker create`; Docker sees every one of these images as
amd64.

In a Dockerfile:

```dockerfile
COPY --from=ghcr.io/kjanat/shellcheck-rs/binaries:3.1.0-x86_64-unknown-linux-musl /rshellcheck /usr/local/bin/rshellcheck
```

## Release flow

rshellcheck has its own version. `rshellcheck --version` prints it, and the ShellCheck
version that it follows, which is set in
[tools/oracle.json](../../tools/oracle.json).

1. Start the release:

   ```sh
   gh workflow run start-release.yml --repo kjanat/shellcheck-rs --ref master -f stream=rshellcheck -f version=VERSION
   ```

   For a new major version, first move both Go modules to the new `/vN` in their own pull
   request. `Plan release` fails without it. For the first release of such a path, give
   the version itself, not `major`.

2. Beepboop runs [prepare-release.yml](../workflows/prepare-release.yml). It writes the
   new version everywhere, updates the lockfiles, runs the Rust tests and opens the
   version PR. [beepboop.json](../beepboop.json) says which files have a version in them.
3. Review and merge that PR. Beepboop then runs
   [release-rshellcheck.yml](../workflows/release-rshellcheck.yml), which pushes three
   tags: `rshellcheck-vVERSION`, `go/vVERSION` and `bindings/wasm/go/vVERSION`.
4. Beepboop starts [release.yml](../workflows/release.yml) on the first tag. It stops if
   the tags are not all on this commit, or if GitHub does not show the commit as
   verified. Then it runs the tests, and builds and tries every binary and package.
5. It signs the files and publishes the GitHub release, with the text for this version
   from [CHANGELOG.md](../../CHANGELOG.md). After that come npm, PyPI and Docker.
6. Beepboop runs [publish-crates.yml](../workflows/publish-crates.yml) for crates.io:
   `rshellcheck-core` first, then `rshellcheck`.

Pull requests also run `release.yml`. They build everything and publish nothing. If a
release stopped halfway, see [Resume registry publication](#resume-registry-publication).

### How the binaries are built and tried

Every binary has to print its version, accept a clean script and report a problem in a
bad one. `smoke.sh` does that:

| Binary         | Built on | Tried on                                      |
| -------------- | -------- | --------------------------------------------- |
| Windows        | Windows  | Windows                                       |
| Linux x86, x64 | Linux    | Linux                                         |
| Linux ARM      | Linux    | QEMU                                          |
| macOS          | Linux    | An Apple Silicon Mac; Intel through Rosetta 2 |
| FreeBSD        | Linux    | A FreeBSD virtual machine                     |
| Android        | Linux    | QEMU, with Android's system libraries         |

Each step is a command of [release.sh](release.sh), and the comment above its function
says what it does. Run one as `.github/release/release.sh COMMAND`. You need `jq`, `file`,
`zip`, `uv`, `node`, `gh` and `openssl`. The list of platforms is
`bindings/native/npm/platforms.json`. A build stops if `Cargo.toml`, `Cargo.lock`,
`.cargo` or `crates` has changes that you did not commit.

If GitHub was down, rerun the failed job.

## A release tag is missing

Beepboop pushes the three version tags together. See which ones exist:

```sh
git ls-remote --tags origin "rshellcheck-v$version*" "go/v$version*" "bindings/wasm/go/v$version*"
```

Retry the release in Beepboop. Do not push the tags by hand. If a tag is on the
wrong commit, or GitHub does not show that commit as verified, release a new patch.
Moving the tag does not help: the Go module proxy remembers the old one.

## Resume registry publication

If npm, PyPI or Docker fails after the GitHub release is out, run the workflow
again on the release tag. `release_tag` is that tag (`rshellcheck-vVERSION`) and
`original_run_id` is the run that built the release:

```sh
gh workflow run release.yml --repo kjanat/shellcheck-rs --ref "$release_tag" \
  -f publish_existing="$release_tag" -f registry=all -f artifact_run_id="$original_run_id"
```

This uses the files of that run again and checks them first. It only works for a
published, immutable release whose commit GitHub shows as verified.

GitHub deletes those files after 14 days. Then leave out `artifact_run_id`. The
workflow downloads the binaries from the GitHub release, checks them, and builds the
npm and Python packages again:

```sh
gh workflow run release.yml --repo kjanat/shellcheck-rs --ref "$release_tag" \
  -f publish_existing="$release_tag" -f registry=all
```

A package that is built again can differ from the first one; the wheel and source
distribution of `rshellcheck-wasm` do. If the registry already has the first one,
the job fails and overwrites nothing. The `upstream-` names then stay where they
are. If only npm lacks files, use `registry=npm`: it does not wait for PyPI.

If the mistake is in `release.sh` itself, running it on the tag fails again, because
the tag has the old script. Merge the fix and run the workflow on `master` with
`registry=npm` or `registry=pypi`. Then run it on the release tag with
`registry=all`. If that still fails, release a new patch.

When you resume an older release:

- Releases through 2.1.0 always move the Docker tag `latest`. Use `registry=npm`
  or `registry=pypi` for those. Newer ones leave `latest` alone.
- An npm package that was still missing gets the npm tag `latest`, also when it is
  older. Put it back with `npm dist-tag add NAME@NEWEST latest`.

## PyPI setup

Add a trusted publisher for `rshellcheck` and one for `rshellcheck-wasm` on PyPI: owner
`kjanat`, repository `shellcheck-rs`, workflow `release.yml`, environment `pypi`. PyPI
makes the project on the first upload, so you need no token and no upload by hand.
