# rshellcheck binary releases

`rshellcheck` is the Rust ShellCheck port. Extract the archive, put `rshellcheck`
(or `rshellcheck.exe`) on your PATH, and run `rshellcheck --version`.

`completions/` holds the completion scripts for Bash (`rshellcheck.bash`), Zsh
(`_rshellcheck`), Fish (`rshellcheck.fish`) and PowerShell (`rshellcheck.ps1`);
`rshellcheck --completions=SHELL` prints the same scripts.
`build.rs` writes the scripts and their bundle, `release-assets.json`, into its
Cargo-owned `OUT_DIR`. The release
builder reads Cargo's messages for the final binary build, including cached
builds, and copies that build's asset bundle next to the binary as
`rshellcheck.assets.json`. The packager archives the files that bundle lists.

The binary is GPL-3.0-or-later; see `LICENSE.txt`. `BUILD.json` records the source
commit, Cargo version, Rust toolchain and binary SHA-256. The release builder
stops when `Cargo.toml`, `Cargo.lock`, `.cargo` or `crates` have changes that are
not committed, or when `rustc` is not the version the workspace declares.
Each GitHub release also includes the corresponding source archive,
`source.spdx.json`, `DEPENDENCY-LICENSES.md`, `SHA256SUMS`, and Sigstore
attestation bundles.

## Platforms

| OS      | Architectures                       | Runtime / compatibility                                     |
| ------- | ----------------------------------- | ----------------------------------------------------------- |
| Windows | x86, x64, ARM64                     | MSVC, static C runtime; Windows 10+                         |
| Linux   | x86, x64, ARMv7 hard-float, ARM64   | Static musl binaries; no glibc dependency                   |
| macOS   | Intel x64, Apple Silicon            | macOS 11+; separate native binaries                         |
| FreeBSD | x86, x64                            | FreeBSD 12.3+ sysroot via cross 0.2.5; system libc required |
| Android | armeabi-v7a, arm64-v8a, x86, x86_64 | NDK r30, API 23+; command-line executables, not APKs        |

There are no 32-bit macOS builds. Windows ARM32 and obsolete ARMv5/ARMv6 variants
are omitted. FreeBSD ARM64 is not in this matrix because the pinned cross
release does not ship that image. Android binaries require an Android shell
(such as adb or Termux); they are not ordinary Linux executables.

Windows and macOS assets are not Authenticode-signed or Apple-notarized.

## Release flow

rshellcheck follows its own semantic version. The 2.0.0 release changes CLI
and Rust APIs and targets **ShellCheck 0.12.0**. `rshellcheck --version`
reports both versions. The upstream pin in [tools/oracle.json](../../tools/oracle.json)
selects the compatibility version and the moving aliases described below.

1. After the readiness changes land on `master`, start the `rshellcheck` stream
   with the port version:

   ```sh
   gh workflow run start-release.yml --repo kjanat/shellcheck-rs --ref master -f stream=rshellcheck -f version=2.0.0
   ```

2. Beepboop selects the source commit and dispatches [prepare-release.yml](../workflows/prepare-release.yml).
   Its preparation action applies the stream version to the managed manifests.
   The workflow refreshes the Cargo, npm and uv locks, runs the locked Rust
   workspace tests and submits a version PR. Review the versions, dependency
   pins, lockfiles and packaging checks in that PR before merging it.
3. Merging the version PR starts [release-rshellcheck.yml](../workflows/release-rshellcheck.yml).
   Beepboop creates the release refs from the approved version commit. For
   2.0.0 the release tag is `rshellcheck-v2.0.0`, the installer module tag is
   `go/v2.0.0` and the WASM binding tag is `bindings/wasm/go/v2.0.0`.
4. The port tag triggers [release.yml](../workflows/release.yml).
   The planner checks the port tag against the manifest versions and verifies
   that both Go module tags point to the release commit and that GitHub shows the
   signature of that commit as verified. The workflow runs Rust tests and the
   behavior snapshot, builds and smoke-tests the 15 [native targets](release-binary-build-and-packaging-pipeline.ts),
   and tests the installable bindings. The builds use `Cargo.lock`, the
   workspace minimum Rust version, pinned cross and Android toolchains, and at
   most six concurrent target jobs.
5. The workflow assembles the archives and distribution packages, scans the
   source with Syft for its SPDX SBOM and license inventory, and generates
   SHA-256 checksums. The publication job signs the payload with GitHub
   artifact attestations, verifies its workflow identity and source commit,
   and uploads it to a draft before publishing the GitHub release. After
   that, the registry jobs publish the npm packages, PyPI distributions and
   GHCR images.
6. Beepboop observes the tagged workflow and dispatches [publish-crates.yml](../workflows/publish-crates.yml)
   when the configured prerequisite jobs finish. The Cargo publisher sends
   `rshellcheck-core` before `rshellcheck`. The [stream configuration](../beepboop.json)
   records the required publications and their dependencies.

Pull requests and manual runs of `release.yml` with a blank `publish_existing`
build downloadable artifacts with the commit SHA in the archive names. Use
`start-release.yml` to initiate a new release. For an existing immutable
release, see [Resume registry publication](#resume-registry-publication).

Every binary receives clean-script and diagnostic smoke tests, including version
and exit status. Windows, macOS and x86 Linux binaries run natively. ARM Linux
binaries run under QEMU from their cross image. Each Android binary runs under
QEMU user mode with the Android 9 system libraries from its own cross image.
FreeBSD binaries run in a FreeBSD 15.1 VM, the x86 one through its 32-bit
compatibility libraries. The Rust release gate
runs local behavior snapshots; the separate conformance workflow compares
against the Haskell oracle.

The release tooling is TypeScript that Node 24.2 or newer runs directly. Each
command is one file in this directory, run from this checkout with
`node .github/release/<file>.ts`, and prints its commands and flags with
`--help`. `package.json` pins the three runtime dependencies, `@kjanat/dreamcli`,
`github-up` and `smol-toml`, and the type checker. A call to GitHub that fails
is checked with `github-up`: it is repeated while GitHub has trouble, and its
third failure with GitHub up is final. Building and installing the Python
packages needs `uv`.

For local release-tooling checks:

```sh
npm ci --prefix .github/release
rustup toolchain install "$(node .github/release/release-binary-build-and-packaging-pipeline.ts plan | jq -r .rust)"
npm run --prefix .github/release typecheck
npm test --prefix .github/release
```

The tests run the archive, wheel, checksum and target-check code on real files.
They need `rustup` with that toolchain, `tar`, `zip`, `unzip` and `sha256sum`,
and the toolchain line above needs `jq`.

The platform choices follow [Rust's supported targets](https://doc.rust-lang.org/rustc/platform-support.html),
[GitHub's hosted runner labels](https://docs.github.com/en/actions/reference/runners/github-hosted-runners),
and the [Android NDK LTS](https://developer.android.com/ndk/downloads).

## Verify a release

Download your archive, `SHA256SUMS`, and `provenance.sigstore.json`. Verify the
archive against the release workflow identity (replace the example version):

```sh
gh attestation verify rshellcheck-VERSION-x86_64-unknown-linux-musl.tar.gz \
  --repo kjanat/shellcheck-rs \
  --signer-workflow kjanat/shellcheck-rs/.github/workflows/release.yml \
  --source-ref refs/tags/rshellcheck-vVERSION \
  --bundle provenance.sigstore.json
```

Supply `--source-digest COMMIT_SHA` to require a particular reviewed commit.
Omit `--bundle` to retrieve the attestation from GitHub instead. The bundle
contains a signed statement binding each subject's digest to the workflow;
this authenticates the bytes without separate `.asc` signatures. Bundles are
published after checksumming, so `SHA256SUMS` does not list the bundles themselves.
The checksum file is itself a signed provenance subject.

To verify the source SBOM attestation:

```sh
gh attestation verify rshellcheck-VERSION-source.tar.gz \
  --repo kjanat/shellcheck-rs \
  --signer-workflow kjanat/shellcheck-rs/.github/workflows/release.yml \
  --source-ref refs/tags/rshellcheck-vVERSION \
  --predicate-type https://spdx.dev/Document/v2.3 \
  --bundle source-sbom.sigstore.json
```

`source.spdx.json` inventories dependencies discoverable from the released source
and lockfiles, including workspace and development dependencies. It is **not** a
per-target inventory of linked binary code, system libraries, SDKs or cross images.
It is attested against the source archive only. `DEPENDENCY-LICENSES.md` lists
scanner-reported license expressions; `NOASSERTION` remains explicit. It does not
replace dependency license texts or establish license compliance. The project's
full license remains in every binary archive.

## SLSA scope

[SLSA provenance v1](https://slsa.dev/spec/v1.0/provenance) is the signed statement
format. It records the GitHub Actions build identity and source revision.
[Build levels](https://slsa.dev/spec/v1.1/levels) describe broader guarantees about
the builder and its isolation; using the format alone does not establish a level.
This project does not claim a certified SLSA level, reproducible builds, or a
hardened isolated builder. Signing occurs in the publication job after the build
and assembly jobs complete; it is not an independent observation of each compiler
invocation. Build caches and cross-compilation images remain part of the trust
boundary. Authenticode signing and Apple notarization are not provided.

See [GitHub artifact attestations](https://docs.github.com/en/actions/how-tos/secure-your-work/use-artifact-attestations/use-artifact-attestations)
for the signing and verification model.

## JavaScript and Python distributions

The shared WASM core ships in three installable assets:

- `kjanat-rshellcheck-wasm-VERSION.tgz`: install with `npm install ./FILE.tgz`.
- `rshellcheck_wasm-VERSION-py3-none-any.whl`: install with `pip install ./FILE.whl`.
- `rshellcheck_wasm-VERSION.tar.gz`: Python source distribution; installation
  builds a wheel without requiring Rust, because the WASM module is included.

All three contain the same core WASM binary and the project license. Installed
JavaScript callers can use `await createChecker()` and Python callers can use
`Checker()` without supplying WASM bytes. Passing explicit bytes remains supported.
Browsers fetch the WASM next to `shellcheck.mjs`; bundlers must preserve that asset,
which is also exported as `@kjanat/rshellcheck-wasm/wasm`.

CI builds the WASM with the release Rust toolchain, builds the npm tarball and both
Python formats, then installs each into a separate temporary environment and
checks clean and diagnostic-producing scripts.
`binding-packages.json` records their source identity and hashes. Packages and the
manifest are covered by release checksums and tagged-release provenance attestations.
The manual/PR workflow exposes separate npm, wheel and sdist artifacts as well.
Tagged releases publish `@kjanat/rshellcheck-wasm` and the native CLI package
`@kjanat/rshellcheck` to npm after GitHub release publication succeeds. The WASM wheel and source distribution publish to PyPI as
`rshellcheck-wasm` and require Python 3.12 or newer.

The native Python CLI publishes separately as `rshellcheck` for Python 3.9
or newer. Its wheels bundle the verified release binaries for Windows, macOS
and Linux. The workflow smoke-tests an offline wheel install on each OS.
`native-wheels.json` records the wheel filenames, targets and SHA-256 hashes.

The native CLI has 15 optional platform packages containing the same verified
binaries as the native release archives. Installation requires no scripts or
compiler. `native-packages.json` records their checksums and source identity;
all npm archives are included in the signed GitHub release payload.

For the first publication, each npm package needs to be created by an authorized
npm account. For this bootstrap run, store a short-lived granular token as
`NPM_TOKEN` in the GitHub `npm` environment, with publish access to both
`@kjanat` and `@rshellcheck`. Remove the token after configuring trusted publishing.
Then configure its trusted publisher for repository
`kjanat/shellcheck-rs`, workflow `release.yml`, environment `npm`, with direct publishing enabled:

```sh
npm trust github @kjanat/rshellcheck --repo kjanat/shellcheck-rs --file release.yml --environment npm --allow-publish
```

Repeat for `@kjanat/rshellcheck-wasm` and each `@rshellcheck/rshellcheck-<os>-<arch>`
package listed in `bindings/native/npm/platforms.json`. The workflow uses OIDC
and npm provenance; it does not need a permanent npm token. Existing versions
are skipped only when their registry integrity matches the release archive.
A partial npm publication can be resumed by rerunning its failed job.
Prerelease versions use the `next` dist-tag; stable versions use `latest`.

## Follow an upstream version

After the npm, PyPI and GHCR jobs succeed, a stable release advances aliases
derived from `tools/oracle.json`:

- npm: `@kjanat/rshellcheck@upstream-0.12.0`, with the same dist-tag on WASM
  and all platform packages.
- Docker: `ghcr.io/kjanat/shellcheck-rs:upstream-0.12.0` and
  `ghcr.io/kjanat/shellcheck-rs/binaries:upstream-0.12.0-TARGET`.
- Git: the moving tag `upstream-0.12.0` points to our release commit, not the
  original upstream commit. Existing `rshellcheck-v*` release tags stay fixed.

These aliases track our latest stable release based on that upstream version,
including the upstream changes identified by the exact revision in
`tools/oracle.json`. Prereleases do not advance them. Promotion checks the
previous Git alias version, requires a verified release commit, and moves an
alias only forward.

PyPI consumers pin the port version, for example
`pip install rshellcheck==2.0.0` for the native CLI or
`pip install rshellcheck-wasm==2.0.0` for the binding.

## Repair the release tags

The maintainer who started the release repairs it when it stops halfway. Do it
soon: once `go/vVERSION` exists, `go install` finds the version, and the installed
command fails on its first run until the GitHub release is published.

A release has three tags on one commit. List them and the commits they point to:

```sh
git ls-remote --tags origin "rshellcheck-v$version*" "go/v$version*"
```

- **A tag is missing.** Rerun the failed job of
  [release-rshellcheck.yml](../workflows/release-rshellcheck.yml). If that does not
  make the tag, push it by hand on the commit that the other tags point to. Push
  `rshellcheck-vVERSION` last, because it starts [release.yml](../workflows/release.yml).
- **The `Plan release` job failed because a Go tag was missing.** Add the tag and
  then rerun the original run with `gh run rerun "$run_id" --failed`. A new Go tag
  does not start the workflow, and a manual dispatch only publishes a release that
  exists.
- **A tag points to the wrong commit, or the signature of the commit is not
  verified.** Release a new patch version. Do not move the tag: the Go module proxy
  keeps the commit it saw first.

## Resume registry publication

When a registry or alias job fails after the GitHub release is published,
dispatch the workflow from a ref whose package version matches the release.
Set `release_tag` to the published tag (for example
`rshellcheck-v2.0.0`) and `original_run_id` to the release workflow run that
built its payload. The workflow reuses that payload and checks its integrity:

```sh
gh workflow run release.yml --repo kjanat/shellcheck-rs --ref "$release_tag" \
  -f publish_existing="$release_tag" -f registry=all -f artifact_run_id="$original_run_id"
```

The release must be published and immutable, and its commit signature
verified. `registry` limits the dispatch to `npm` or `pypi`.

GitHub deletes the payload of a run after 14 days. After that, leave out
`artifact_run_id`: the workflow then downloads the published release, verifies its
attestation and checksums, and builds the npm and Python packages from its files.

```sh
gh workflow run release.yml --repo kjanat/shellcheck-rs --ref "$release_tag" \
  -f publish_existing="$release_tag" -f registry=all
```

A package that is built again can differ from the first one, as the wheel and the
source distribution of `rshellcheck-wasm` do. A registry job fails when the
registry already holds such a file with other contents. It overwrites nothing.
With `registry=all` the aliases then stay where they are. When only npm lacks
files, use `registry=npm`: it publishes those and moves the npm aliases without
waiting for PyPI.

Resuming an older release leaves the image tag `latest` alone when a newer stable
release is published. Two things still need care:

- The dispatch runs the workflow of the release tag. In releases through 2.1.0
  that workflow always moves the image tag `latest`. When a newer release exists,
  resume those with `registry=npm` or `registry=pypi`.
- An npm package that was still missing gets the npm tag `latest`, also when it is
  older. Put the tag back with `npm dist-tag add NAME@NEWEST latest`.

## Docker

Releases publish `ghcr.io/kjanat/shellcheck-rs:VERSION` for Linux amd64,
arm64, 386 and arm/v7. A stable release also updates `latest`, unless a newer
one is published.
The image runs `rshellcheck` directly and defaults to `/w`, so mounted files
can be passed by relative path:

```sh
docker run --rm -v "${PWD}:/w:ro" ghcr.io/kjanat/shellcheck-rs:1.0.0 script.sh
```

The minimal image contains the static CLI and license, with no shell or package
manager. BuildKit includes SBOM and provenance attestations; GitHub also records
an attestation for the published image digest.

### Copy a binary without installing an archive tool

Every release target also has a copy-only image tagged
`ghcr.io/kjanat/shellcheck-rs/binaries:VERSION-TARGET`. These contain the exact
release binary, `/LICENSE.txt` and `/BUILD.json`.

```sh
id=$(docker create ghcr.io/kjanat/shellcheck-rs/binaries:1.0.0-x86_64-apple-darwin)
docker cp "$id:/rshellcheck" ./rshellcheck
docker rm "$id"
chmod +x ./rshellcheck
```

Windows targets contain `/rshellcheck.exe` instead. The image is never started:
its Linux/amd64 container metadata is only an extraction envelope, while the
tag and `BUILD.json` identify the binary's actual target. On other Docker host
architectures, pass `--platform linux/amd64` to `docker create`.

Linux applications can copy the matching binary directly:

```dockerfile
COPY --from=ghcr.io/kjanat/shellcheck-rs/binaries:1.0.0-x86_64-unknown-linux-musl /rshellcheck /usr/local/bin/rshellcheck
```

## PyPI setup

Register a trusted publisher for both `rshellcheck-wasm` and `rshellcheck` in PyPI:
owner `kjanat`, repository `shellcheck-rs`, workflow `release.yml`, environment
`pypi`. PyPI can create the project on the first OIDC publication; no initial
manual upload or permanent token is needed.

The PyPI jobs run after GitHub release publication and upload the verified
WASM wheel, source distribution and native wheels. A retry uses
`uv publish --check-url` to skip files PyPI already holds with the same contents.
GitHub release attestations cover these files.
