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
not committed.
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

rshellcheck follows its own semantic version. `rshellcheck --version` reports it
and the version of ShellCheck that it is compatible with. The upstream pin in
[tools/oracle.json](../../tools/oracle.json) selects that version and the moving
aliases described below.

1. After the readiness changes land on `master`, start the `rshellcheck` stream
   with the port version:

   ```sh
   gh workflow run start-release.yml --repo kjanat/shellcheck-rs --ref master -f stream=rshellcheck -f version=VERSION
   ```

   Before a new major version, move both Go modules to the new `/vN` in a pull request
   of its own. Beepboop reads their paths before it changes a file, and the first release
   of a path needs the version itself, not `major`. `Plan release` fails without the move.

2. Beepboop selects the source commit and dispatches [prepare-release.yml](../workflows/prepare-release.yml).
   Its preparation action applies the stream version to the managed manifests and to
   the `versionFiles` of [beepboop.json](../beepboop.json): the changelog, the platform
   packages of npm and the versions in the documentation.
   The workflow refreshes the Cargo, npm and uv locks, runs the locked Rust
   workspace tests and submits a version PR. Review the versions, dependency
   pins, lockfiles and packaging checks in that PR before merging it.
3. Merging the version PR starts [release-rshellcheck.yml](../workflows/release-rshellcheck.yml).
   Beepboop settles on the release commit, and [build-release.yml](../workflows/build-release.yml)
   builds it. That workflow verifies the signature of the commit, runs Rust tests and the behavior
   snapshot, builds and smoke-tests the 15 [native targets](release.sh), and tests the installable
   bindings. The builds use `Cargo.lock`, the Rust toolchain of `rust-toolchain.toml`,
   pinned cross, Zig and Android toolchains, and at most six concurrent target jobs.
   It then assembles the archives and distribution packages, scans the source with Syft
   for its SPDX SBOM and license inventory, generates SHA-256 checksums, and tries
   the container images and the wheels of each OS.
4. When all of that succeeds, Beepboop creates the release refs at the commit that was built:
   the release tag `rshellcheck-vVERSION`, the installer module tag `go/vVERSION` and
   the WASM binding tag `bindings/wasm/go/vVERSION`. A failed build leaves no tag.
5. The release tag triggers [release.yml](../workflows/release.yml), which builds nothing.
   It checks the release tag against the manifest versions and verifies that both Go module
   tags point to the release commit. It takes the files of the release run and stops
   when they belong to another commit. The publication job signs them with GitHub
   artifact attestations and verifies its workflow identity and source commit.
   Beepboop's
   [publish-tagged-release](https://github.com/kjanat/beepboop/tree/master/packages/actions/actions/publish-tagged-release)
   then uploads that payload to a draft of the GitHub release, with the section of the
   version in [CHANGELOG.md](../../CHANGELOG.md) as its notes. After that, the registry
   jobs publish the npm packages, PyPI distributions and GHCR images. When all of them
   succeeded, the draft becomes the public, immutable release.
6. Beepboop also dispatches [publish-crates.yml](../workflows/publish-crates.yml)
   once the tags exist. The Cargo publisher sends
   `rshellcheck-core` before `rshellcheck`. The [stream configuration](../beepboop.json)
   records the required publications and their dependencies.

Pull requests and manual runs of `build-release.yml`
build downloadable artifacts with the commit SHA in the archive names. Use
`start-release.yml` to initiate a new release. For an existing immutable
release, see [Resume registry publication](#resume-registry-publication).

Every binary receives clean-script and diagnostic smoke tests, including
version and exit status. Windows and x86 Linux binaries run natively.
`cargo-zigbuild` builds the macOS binaries on Linux, and one Apple Silicon
runner runs both, the Intel one through Rosetta 2. ARM Linux binaries run under
QEMU from their cross image. Each Android binary runs under QEMU user mode with
the Android 9 system libraries from its own cross image. FreeBSD binaries run
in a FreeBSD 15.1 VM, the x86 one through its 32-bit compatibility libraries.
The Rust release gate runs local behavior snapshots; the separate conformance
workflow compares against the Haskell oracle.

The release steps are the commands of `release.sh`, each run from this checkout
as `.github/release/release.sh COMMAND`; the comment above each function says
what it does. `smoke.sh` is the smoke test of every binary, also in the FreeBSD
VM. The release targets are the `target` values of
`bindings/native/npm/platforms.json`. The steps need `jq`, `file`, `zip`, `uv`,
`node`, `gh` and `openssl`. A step that fails from a GitHub outage runs again
when its job is rerun.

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
hardened isolated builder. Signing occurs in the publication job of `release.yml`, after the
`release-rshellcheck.yml` run built and assembled the files; it is not an independent observation of each compiler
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
Release checksums and tagged-release provenance attestations cover the packages.
Tagged releases publish `@kjanat/rshellcheck-wasm` and the native CLI package
`@kjanat/rshellcheck` to npm once the draft of the GitHub release holds all files. The WASM wheel and source distribution publish to PyPI as
`rshellcheck-wasm` and require Python 3.12 or newer.

The native Python CLI publishes separately as `rshellcheck` for Python 3.9
or newer. Its wheels bundle the verified release binaries for Windows, macOS
and Linux; one wheel carries both the `manylinux` and the `musllinux` tag. The
workflow smoke-tests an offline wheel install on each OS.

The native CLI has one optional platform package per entry of
`bindings/native/npm/platforms.json`, holding the same verified binary as the
release archive of that target. Installation requires no scripts or compiler.
`release.sh packages` packs them and the launcher, and runs the CLI from an
offline install. All npm archives are part of the signed GitHub release payload;
`release.sh npm_publish` publishes those that npm lacks, the launcher last.

## Follow an upstream version

After the npm, PyPI and GHCR jobs succeed, a stable release advances aliases
derived from `tools/oracle.json`:

- npm: `@kjanat/rshellcheck@upstream-0.12.0`, with the same dist-tag on WASM
  and all platform packages.
- Docker: `ghcr.io/kjanat/shellcheck-rs:upstream-0.12.0` and
  `ghcr.io/kjanat/shellcheck-rs/binaries:upstream-0.12.0-TARGET`.
- Beepboop signs the Git alias `upstream-0.12.0` at our immutable release
  commit. It reads `tools/oracle.json` there and checks the approved
  `rshellcheck-v*` tag object before moving the alias. Only a successful
  full promotion or full resume requests this update. A failed Git update
  fails the job and can be retried without rebuilding the release.

These aliases track our latest stable release based on that upstream version,
including the upstream changes identified by the exact revision in
`tools/oracle.json`. Prereleases do not advance them. Promotion checks the
version that each npm alias names, requires a verified release commit, and
moves an alias only forward.

PyPI consumers pin the port version, for example
`pip install rshellcheck==3.1.0` for the native CLI or
`pip install rshellcheck-wasm==3.1.0` for the binding.

## Roll out signed Git aliases

Deploy Beepboop’s server-side ref publisher and publish the matching Actions
release to `v1` before using the updated release workflows. Merge the workflow
and policy together **before starting a release**. Beepboop records the policy
with the approved release. A full resume uses that same policy and the workflow
on the release tag.

For example, `rshellcheck-v3.0.0` predates this policy. Rerunning that workflow
cannot create a signed Git alias under the new policy. To publish
`upstream-0.12.0`, make a new stable patch with the same upstream version in
`tools/oracle.json` and complete all registry promotions. The alias will point
to that patch. Leave the historical tag and approval unchanged.

## Repair the release tags

Beepboop publishes all three version tags in one transaction. If a request
fails, inspect the tags and their peeled commit IDs:

```sh
git ls-remote --tags origin "rshellcheck-v$version*" "go/v$version*" "bindings/wasm/go/v$version*"
```

Retry the approved release through Beepboop if publication failed or the
response was lost. Beepboop checks the existing objects before retrying.
Do not push missing tags by hand. If an existing version tag conflicts with
the approved release or the commit signature cannot be verified, investigate
and publish a new patch. Moving an existing tag cannot correct a version
already cached by the Go module proxy.

## Resume registry publication

When a registry job fails, the GitHub release stays a draft. Rerun the failed jobs of
that `release.yml` run: once they succeed, the same run publishes the release.

When an alias job fails, the GitHub release is already published.
Dispatch the workflow on the tag of the release.
Set `release_tag` to the published tag (`rshellcheck-vVERSION`) and
`original_run_id` to the run that built its payload: the `release-rshellcheck.yml` run,
or through 3.1.0 the `release.yml` run of the tag. The workflow reuses that payload and checks its integrity:

```sh
gh workflow run release.yml --repo kjanat/shellcheck-rs --ref "$release_tag" \
  -f publish_existing="$release_tag" -f registry=all -f artifact_run_id="$original_run_id"
```

With `registry=all` the release must be published and immutable. Its commit signature
must always be verified. For a Git alias retry, the repository owner must dispatch the full
workflow on that tag with `registry=all`. Beepboop checks the successful
“Promote all stable registry aliases” job on the same run attempt. Rerunning
only failed jobs can omit that proof. A partial dispatch with `registry=npm`
or `registry=pypi` cannot move the Git alias.

A job that fails because of a mistake in `release.sh` fails again on the tag, which
holds the same script. Merge the fix, then dispatch on `master` with `registry=npm`
or `registry=pypi`: the packages still come from the release run, and only the
script is new. Afterwards rerun the failed jobs of the run of the tag, which skip the
packages that are published. When the release was already published, dispatch the full
workflow on the release tag as above. If the tagged script still cannot complete a full promotion, fix the
problem in a new patch release.

GitHub deletes the payload of a run after 14 days. After that, leave out
`artifact_run_id`: the workflow then downloads the published release, verifies its
attestation and checksums, and builds the npm and Python packages from its files.

```sh
gh workflow run release.yml --repo kjanat/shellcheck-rs --ref "$release_tag" \
  -f publish_existing="$release_tag" -f registry=all
```

This needs a published release. When a registry job failed and the release is still a draft,
rerunning the failed jobs no longer works either. Check the draft and publish it first:

```sh
gh release edit "$release_tag" --repo kjanat/shellcheck-rs --draft=false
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
docker run --rm -v "${PWD}:/w:ro" ghcr.io/kjanat/shellcheck-rs:3.1.0 script.sh
```

The minimal image contains the static CLI and license, with no shell or package
manager. BuildKit includes SBOM and provenance attestations; GitHub also records
an attestation for the published image digest.

### Copy a binary without installing an archive tool

Every release target also has a copy-only image tagged
`ghcr.io/kjanat/shellcheck-rs/binaries:VERSION-TARGET`. These contain the exact
release binary, `/LICENSE.txt` and `/BUILD.json`.

```sh
id=$(docker create ghcr.io/kjanat/shellcheck-rs/binaries:3.1.0-x86_64-apple-darwin)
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
COPY --from=ghcr.io/kjanat/shellcheck-rs/binaries:3.1.0-x86_64-unknown-linux-musl /rshellcheck /usr/local/bin/rshellcheck
```

## PyPI setup

Register a trusted publisher for both `rshellcheck-wasm` and `rshellcheck` in PyPI:
owner `kjanat`, repository `shellcheck-rs`, workflow `release.yml`, environment
`pypi`. PyPI can create the project on the first OIDC publication; no initial
manual upload or permanent token is needed.

The PyPI job runs once the draft of the GitHub release holds all files, and uploads the verified
WASM wheel, source distribution and native wheels. A retry uses
`uv publish --check-url` to skip files PyPI already holds with the same contents.
GitHub release attestations cover these files.
