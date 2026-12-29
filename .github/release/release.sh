#!/usr/bin/env bash
# release.sh COMMAND [ARGUMENT...]: one step of .github/workflows/release.yml. README.md in this directory explains them.
# The steps after `plan` read its outputs $version, $label and $commit from the environment.
set -euo pipefail
shopt -s inherit_errexit
cd "$(dirname "$(realpath "${BASH_SOURCE[0]}")")/../.."
repository=${GITHUB_REPOSITORY:-kjanat/shellcheck-rs}
image=ghcr.io/${repository}
VERSION=${version:-} LABEL=${label:-} COMMIT=${commit:-}
TMPDIR=$(mktemp -d)
export TMPDIR
trap 'rm -rf "${TMPDIR}"' EXIT

fail() { echo "release.sh: $*" >&2 && exit 1; }
targets() { jq -r '.[].target' bindings/native/npm/platforms.json; }
binary() { if [[ $1 == *windows* ]]; then echo rshellcheck.exe; else echo rshellcheck; fi; }
# Whether $1 is a stable version and no older than $2.
stable_after() { [[ $1 != *-* && $(printf '%s\n' "$1" "$2" | sort -V | tail -n 1) == "$1" ]]; }
verified() { [[ $(gh api "repos/${repository}/commits/$1" --jq .commit.verification.verified) == true ]] || fail "the signature of $1 is not verified"; }
# member TARGET FILE: FILE from the release archive of TARGET in dist.
member() {
	local stem=rshellcheck-${LABEL}-$1
	if [[ $1 == *windows* ]]; then unzip -p "dist/${stem}.zip" "${stem}/$2"; else tar -xOzf "dist/${stem}.tar.gz" "${stem}/$2"; fi
}
# The payload in dist belongs to the commit of the release, and SHA256SUMS lists it.
identity() {
	(cd dist && sha256sum --check --quiet SHA256SUMS)
	gzip -dc "dist/rshellcheck-${LABEL}-source.tar.gz" >"${TMPDIR}/source.tar"
	[[ $(git get-tar-commit-id <"${TMPDIR}/source.tar") == "${COMMIT:?}" ]] || fail "dist belongs to another commit"
}
checksums() { (cd dist && find . -maxdepth 1 -type f ! -name SHA256SUMS -printf '%P\0' | LC_ALL=C sort -z | xargs -0 sha256sum >../SHA256SUMS && mv ../SHA256SUMS .); }
# The oldest macOS that the executables run on.
oldest_macos() { yq -p toml -oy '.env.MACOSX_DEPLOYMENT_TARGET' .cargo/config.toml; }
smoke() { .github/release/smoke.sh "${VERSION:?}" "$@"; }

# check FILE TARGET: FILE is an executable of TARGET, static where the target allows it.
check() {
	local kind re arch
	kind=$(file -b "$1")
	case $2 in x86_64*) arch='x86-64|x86_64' ;; i686*) arch='Intel (80|i)386' ;; aarch64*) arch='ARM aarch64|ARM64|arm64' ;; *) arch='ARM, EABI5' ;; esac
	case $2 in
		*windows*) re="^PE32.*\(console\), (${arch})," ;;
		*darwin*) re="^Mach-O 64-bit (${arch}) executable" ;;
		*musl*) re="^ELF .*, (${arch}).* static" ;;
		*freebsd*) re="^ELF .*, (${arch}), version 1 \(FreeBSD\)" ;;
		x86_64*android* | aarch64*android*) re="^ELF .*, (${arch}).* interpreter /system/bin/linker64," ;;
		*) re="^ELF .*, (${arch}).* interpreter /system/bin/linker," ;;
	esac
	[[ ${kind} =~ ${re} ]] || fail "$1 is no release executable of $2: ${kind}"
	if [[ $2 == *windows* ]] && grep -aqiE 'vcruntime|msvcp[0-9]|ucrtbase|api-ms-win-crt' "$1"; then fail "$1 links the C runtime dynamically"; fi
}

plan() {
	local version tag commit label publish=false crate
	version=$(yq -p toml -oy .package.version crates/rshellcheck/Cargo.toml)
	crate=$(yq -p toml -oy .package.version crates/rshellcheck-core/Cargo.toml)
	[[ ${version} == "${crate}" ]] || fail "rshellcheck has version ${version} and rshellcheck-core has ${crate}"
	commit=$(git rev-parse HEAD) tag=rshellcheck-v${version}
	for module in go bindings/wasm/go; do
		(($(sed -n 's|^module .*/v||p' "${module}/go.mod") >= ${version%%.*})) || fail "the module path in ${module}/go.mod must end in /v${version%%.*}"
	done
	if [[ -n ${RELEASE_TAG:-} ]]; then
		tag=${RELEASE_TAG} version=${RELEASE_TAG#rshellcheck-v}
		commit=$(git rev-parse --verify "refs/tags/${tag}^{commit}")
		[[ $(gh release view "${tag}" --json isDraft,isImmutable --jq '.isDraft == false and .isImmutable') == true ]] || fail "${tag} is no immutable published release"
		publish=true
	elif [[ ${GITHUB_EVENT_NAME:-} == push && ${GITHUB_REF:-} == refs/tags/* ]]; then
		[[ ${GITHUB_REF} == "refs/tags/${tag}" ]] || fail "the tag must be ${tag}"
		for module in go bindings/wasm/go; do
			[[ $(git rev-parse "refs/tags/${module}/v${version}^{commit}") == "${commit}" ]] || fail "${module}/v${version} must tag ${commit}"
		done
		publish=true
	fi
	label=${version}
	if [[ ${publish} == true ]]; then verified "${commit}"; else label+=-dev.${commit::12}; fi
	printf '%s\n' "version=${version}" "label=${label}" "commit=${commit}" "publish=${publish}" "registry_only=$([[ -n ${RELEASE_TAG:-} ]] && echo true || echo false)" \
		"matrix=$(jq -c '{include: [.[].target | {target: ., runner: (if test("windows") then (if startswith("aarch64") then "windows-11-vs2026-arm" else "windows-2025-vs2026" end)
			else "ubuntu-26.04" end)}]}' bindings/native/npm/platforms.json)" \
		| tee -a "${GITHUB_OUTPUT:-/dev/null}"
}

# build TARGET: the binary and the completions it embeds in build/TARGET, smoke-tested where this runner can run it.
build() {
	local target=$1 tool=(cargo build) key out bin ndk
	key=${target//-/_} bin=$(binary "${target}")
	[[ -z $(git status --porcelain -- Cargo.toml Cargo.lock .cargo crates) ]] || fail "commit the source before a release build"
	case ${target} in
		*windows*) export RUSTFLAGS='-Dwarnings -C target-feature=+crt-static' ;;
		*android*)
			ndk=("${ANDROID_HOME:?}"/ndk/*)
			[[ ${#ndk[@]} == 1 && -d ${ndk[0]} ]] || fail "${ANDROID_HOME}/ndk must hold one NDK: MISE_ENV=release mise install"
			export "CARGO_TARGET_${key^^}_LINKER=${ndk[0]}/toolchains/llvm/prebuilt/linux-x86_64/bin/${target/armv7/armv7a}23-clang"
			;;
		*darwin*)
			# cargo-zigbuild reads it before Cargo sets it from .cargo/config.toml.
			MACOSX_DEPLOYMENT_TARGET=$(oldest_macos)
			export MACOSX_DEPLOYMENT_TARGET
			tool=(cargo zigbuild)
			;;
		*musl* | *freebsd*) tool=(cross build) ;;
		*) ;;
	esac
	"${tool[@]}" --release --locked -p rshellcheck --bin rshellcheck --target "${target}" --message-format=json-render-diagnostics >cargo.json
	# cross lets rustup print to this file too, so only its JSON lines count.
	out=$(jq -Rr 'fromjson? | select(.reason? == "build-script-executed" and (.package_id | test("/crates/rshellcheck#"))).out_dir' cargo.json)
	out=${out//\\//}
	if [[ ! -d ${out} ]]; then out=target/${target}/release/${out#*/release/}; fi
	mkdir -p "build/${target}"
	cp "target/${target}/release/${bin}" "${out}/release-assets.json" "build/${target}/"
	rustc --version >"build/${target}/rustc.txt"
	rm cargo.json
	local arch=${target%%-*} emulator=(docker run --rm -i --security-opt seccomp=unconfined -v "${PWD}/build/${target}:/work:ro" --entrypoint)
	arch=${arch/armv7/arm}
	case ${target} in
		*windows* | x86_64*musl | i686*musl) smoke "build/${target}/${bin}" ;;
		*musl*) smoke "${emulator[@]}" "/usr/local/bin/qemu-${arch}" "ghcr.io/cross-rs/${target}:$(mise current cross)" /work/rshellcheck ;;
		*android*) smoke "${emulator[@]}" /android-runner "ghcr.io/cross-rs/${target}:$(mise current cross)" "${arch}" /work/rshellcheck ;;
		*) ;;
	esac
}

# assemble: one archive per target from build, the source archive, the npm packages and the Python wheels in dist.
assemble() {
	local commit epoch target bin stage
	commit=$(git rev-parse HEAD) epoch=$(git show -s --format=%ct HEAD)
	mkdir -p dist
	for target in $(targets); do
		bin=$(binary "${target}") stage=$(mktemp -d)/rshellcheck-${LABEL}-${target}
		check "build/${target}/${bin}" "${target}"
		mkdir -p "${stage}"
		install -m 755 "build/${target}/${bin}" "${stage}/"
		cp LICENSE "${stage}/LICENSE.txt"
		sed "s|(\.\./workflows/release\.yml)|(https://github.com/${repository}/blob/${commit}/.github/workflows/release.yml)|; s|(release\.sh)|(https://github.com/${repository}/blob/${commit}/.github/release/release.sh)|" \
			.github/release/README.md >"${stage}/README.md"
		while IFS= read -r -d '' name && IFS= read -r -d '' text; do
			mkdir -p "${stage}/${name%/*}" && printf '%s' "${text}" >"${stage}/${name}"
		done < <(jq -j 'to_entries[] | "\(.key)\u0000\(.value)\u0000"' "build/${target}/release-assets.json")
		jq -n --arg version "${VERSION}" --arg commit "${commit}" --arg rust "$(cut -d ' ' -f 2 "build/${target}/rustc.txt")" --arg target "${target}" --arg label "${LABEL}" \
			--arg binary_sha256 "$(sha256sum "${stage}/${bin}" | cut -d ' ' -f 1)" --slurpfile pin tools/oracle.json \
			'{$version, $commit, $rust, upstream_version: $pin[0].version, upstream_revision: $pin[0].revision, $target, $label, $binary_sha256}' >"${stage}/BUILD.json"
		find "${stage}" -exec touch -d "@${epoch}" {} +
		if [[ ${target} == *windows* ]]; then
			(cd "${stage%/*}" && find "${stage##*/}" -type f | LC_ALL=C sort | TZ=UTC zip -qX "${OLDPWD}/dist/${stage##*/}.zip" -@)
		else
			tar --sort=name --format=ustar --owner=0 --group=0 --numeric-owner --mtime="@${epoch}" -C "${stage%/*}" -c "${stage##*/}" | gzip -9n >"dist/${stage##*/}.tar.gz"
		fi
	done
	git archive --format=tar.gz --prefix="rshellcheck-${LABEL}/" -o "dist/rshellcheck-${LABEL}-source.tar.gz" HEAD
	packages
}

# packages: from the archives in dist, one npm package and one Python wheel per platform and the npm launcher, each run once.
packages() {
	local work name target native os cpu tags arch packed macos install=()
	work=$(mktemp -d) macos=$(oldest_macos)
	read -r os cpu < <(node -p 'process.platform + " " + process.arch')
	while read -r name target native; do
		mkdir -p "${work}/${name}/bin" && cp LICENSE "${work}/${name}/"
		member "${target}" "$(binary "${target}")" >"${work}/${name}/bin/$(binary "${target}")"
		chmod 755 "${work}/${name}/bin/$(binary "${target}")"
		jq --arg name "${name}" --arg bin "./bin/$(binary "${target}")" --slurpfile platforms bindings/native/npm/platforms.json '$platforms[0][$name] as $p
			| {name: $name, version, description: "The rshellcheck executable for \($p.os) on \($p.cpu)", bugs, repository, funding, license,
			os: [$p.os], cpu: [$p.cpu], preferUnplugged: true, main: $bin, exports: $bin, publishConfig}' bindings/native/npm/package.json >"${work}/${name}/package.json"
		packed=$(npm pack --silent --pack-destination dist "${work}/${name}")
		if [[ ${native} == true ]]; then install=("${PWD}/dist/${packed}"); fi
		arch=${target%%-*}
		case ${target} in
			x86_64-pc-windows*) tags=win_amd64 ;;
			i686-pc-windows*) tags=win32 ;;
			aarch64-pc-windows*) tags=win_arm64 ;;
			*darwin*) tags=macosx_${macos/./_}_${arch/aarch64/arm64} ;;
			*linux-musl*) tags=manylinux_2_17_${arch/armv7/armv7l}.musllinux_1_1_${arch/armv7/armv7l} ;;
			*) continue ;;
		esac
		cp -RL bindings/native/python "${work}/${target}"
		cp -Rp "${work}/${name}/bin" "${work}/${target}/rshellcheck/"
		uv build --wheel --out-dir "${work}/wheel-${target}" "${work}/${target}"
		uvx --from wheel wheel tags --remove --platform-tag "${tags}" "${work}/wheel-${target}"/*.whl
		mv "${work}/wheel-${target}"/*.whl dist/
	done < <(jq -r --arg host "${os} ${cpu}" 'to_entries[] | "\(.key) \(.value.target) \("\(.value.os) \(.value.cpu)" == $host)"' bindings/native/npm/platforms.json)
	cp -RL bindings/native/npm "${work}/launcher"
	jq -e --slurpfile platforms bindings/native/npm/platforms.json '(.optionalDependencies | keys) == ($platforms[0] | keys)' bindings/native/npm/package.json \
		|| fail "the optionalDependencies of bindings/native/npm/package.json differ from platforms.json"
	jq '.version as $v | .optionalDependencies |= map_values($v)' bindings/native/npm/package.json >"${work}/launcher/package.json"
	install+=("${PWD}/dist/$(npm pack --silent --pack-destination dist "${work}/launcher")")
	(cd "${work}" && npm install --offline --ignore-scripts --no-audit --no-fund "${install[@]}")
	smoke "${work}/node_modules/.bin/rshellcheck"
	wheel_test
}

# wheel_test: installs this host's wheel from dist without an index and runs it.
wheel_test() {
	local venv scripts exe=
	venv=$(mktemp -d)/venv
	uv venv "${venv}"
	scripts=${venv}/bin
	if [[ -d ${venv}/Scripts ]]; then scripts=${venv}/Scripts exe=.exe; fi
	uv pip install --python "${scripts}/python${exe}" --no-index --no-deps --find-links dist "rshellcheck==${VERSION}"
	smoke "${scripts}/rshellcheck${exe}"
}

# bindings: the WASM module as the npm package and the Python wheel and sdist of the binding in dist, each installed and run.
bindings() {
	local wasm=target/wasm32-unknown-unknown/release/rshellcheck_wasm.wasm work upstream url archive
	work=$(mktemp -d) upstream=$(jq -r .version tools/oracle.json) url=https://github.com/koalaman/shellcheck/commit/$(jq -r .revision tools/oracle.json)
	mkdir -p dist
	cp -RL bindings/wasm/js "${work}/js" && cp "${wasm}" "${work}/js/rshellcheck_wasm.wasm"
	npm pack --silent --pack-destination dist "${work}/js"
	cp -RL bindings/wasm/python "${work}/python" && rm -rf "${work}/python/"{__pycache__,*.egg-info,test_binding.py,rshellcheck_wasm_data/__pycache__}
	cp "${wasm}" "${work}/python/rshellcheck_wasm_data/rshellcheck_wasm.wasm"
	yq -i -p toml -o toml ".project.urls[\"Upstream ShellCheck ${upstream}\"] = \"${url}\"" "${work}/python/pyproject.toml"
	printf '\nTracks ShellCheck %s with upstream changes through [%s](%s).\n' "${upstream}" "${url: -40:12}" "${url}" >>"${work}/python/README.md"
	uv build --no-sources --out-dir dist "${work}/python"
	(cd "${work}" && npm install --ignore-scripts --no-audit --no-fund "${OLDPWD}"/dist/kjanat-rshellcheck-wasm-*.tgz && node --input-type=module -e "
		import assert from 'node:assert/strict';
		const c = await (await import('@kjanat/rshellcheck-wasm')).createChecker();
		assert.equal(c.check({script: '#!/bin/sh\ntrue\n'}).comments.length, 0);
		assert.ok(c.check({script: '#!/bin/sh\necho \$x\n'}).comments.some((x) => x.code === 2086));")
	for archive in dist/rshellcheck_wasm-*.whl dist/rshellcheck_wasm-*.tar.gz; do
		rm -rf "${work}/venv" && uv venv "${work}/venv" && uv pip install --python "${work}/venv/bin/python" "${archive}"
		"${work}/venv/bin/python" -I -c "
from rshellcheck_wasm import Checker
with Checker() as c:
    assert not c.check({'script': '#!/bin/sh\ntrue\n'})['comments']
    assert any(x['code'] == 2086 for x in c.check({'script': '#!/bin/sh\necho \$x\n'})['comments'])"
	done
}

# sums LOCKFILE: the SBOM in dist covers every Cargo.lock dependency; writes DEPENDENCY-LICENSES.md and SHA256SUMS.
sums() {
	local missing
	jq -e '.spdxVersion == "SPDX-2.3" and (.packages | length > 0) and (.documentNamespace | length > 0) and (.creationInfo.creators | length > 0)' \
		dist/source.spdx.json || fail "dist/source.spdx.json is no SPDX 2.3 inventory"
	missing=$(LC_ALL=C comm -23 <(yq -p toml -o tsv '.package[] | select(.source) | [.name, .version]' "$1" | tr '\t' ' ' | LC_ALL=C sort -u) \
		<(jq -r '.packages[] | "\(.name) \(.versionInfo // "")"' dist/source.spdx.json | LC_ALL=C sort -u))
	[[ -z ${missing} ]] || fail "the SBOM lacks ${missing//$'\n'/, }"
	{
		printf '%s\n' '# Declared dependency licenses' '' 'Source inventory from source.spdx.json; includes development dependencies.' \
			'Declared expressions are not bundled license texts or a legal assessment.' 'NOASSERTION means the scanner could not determine a license.' ''
		jq -r '.packages | sort_by(.name, .versionInfo // "")[] | "- \(.name) \(.versionInfo // "unknown"): \(.licenseDeclared // "NOASSERTION")"' dist/source.spdx.json
	} >dist/DEPENDENCY-LICENSES.md
	checksums
}

# resume: the files of the published release in dist, after checking their attestation and checksums.
resume() {
	local tag=rshellcheck-v${LABEL}
	gh release download "${tag}" --repo "${repository}" --dir dist
	gh attestation verify dist/SHA256SUMS --bundle dist/provenance.sigstore.json --repo "${repository}" \
		--signer-workflow "${repository}/.github/workflows/release.yml" --source-ref "refs/tags/${tag}" --source-digest "${COMMIT:?}"
	identity
}

# github_release PROVENANCE SBOM: verifies both bundles, uploads dist to a draft release and publishes it.
github_release() {
	local tag=rshellcheck-v${LABEL} asset draft flags=()
	local who=(--repo "${repository}" --signer-workflow "${repository}/.github/workflows/release.yml" --source-digest "${GITHUB_SHA:?}" --source-ref "${GITHUB_REF:?}")
	for asset in dist/*; do gh attestation verify "${asset}" --bundle "$1" "${who[@]}"; done
	gh attestation verify "dist/rshellcheck-${LABEL}-source.tar.gz" --bundle "$2" --predicate-type https://spdx.dev/Document/v2.3 "${who[@]}"
	cp "$1" dist/provenance.sigstore.json && cp "$2" dist/source-sbom.sigstore.json
	if ! draft=$(gh release view "${tag}" --json isDraft --jq .isDraft 2>&1); then
		[[ ${draft} == *"release not found"* ]] || fail "${draft}"
		if [[ ${LABEL} == *-* ]]; then flags=(--prerelease); fi
		gh release create "${tag}" --verify-tag --draft --title "rshellcheck ${LABEL}" --generate-notes "${flags[@]}"
	elif [[ ${draft} != true ]]; then
		fail "${tag} is published already"
	fi
	gh release upload "${tag}" dist/* --clobber
	diff <(find dist -maxdepth 1 -type f -printf '%f\n' | LC_ALL=C sort) <(gh release view "${tag}" --json assets --jq '.assets[].name' | LC_ALL=C sort) \
		|| fail "the release assets differ from dist: < missing, > extra"
	gh release edit "${tag}" --draft=false
	gh release view "${tag}" --json isDraft,url --jq 'if .isDraft then error("still a draft") else .url end'
}

# images PUSH: the CLI image and one copy-only image per target, smoke-tested, and pushed when PUSH is true.
images() {
	local pair target bin cli context tag file container newest args=() push=()
	cli=$(mktemp -d)
	push=(--output "type=oci,dest=${cli}.tar")
	cp docker/cli/Dockerfile docker/cli/.dockerignore "${cli}/" && cp LICENSE "${cli}/LICENSE.txt"
	for pair in amd64:x86_64-unknown-linux-musl arm64:aarch64-unknown-linux-musl 386:i686-unknown-linux-musl arm:armv7-unknown-linux-musleabihf; do
		mkdir "${cli}/${pair%%:*}" && member "${pair#*:}" rshellcheck >"${cli}/${pair%%:*}/rshellcheck" && chmod 755 "${cli}/${pair%%:*}/rshellcheck"
	done
	docker buildx build --platform linux/amd64 --load -t rshellcheck-test "${cli}"
	smoke docker run --rm -i rshellcheck-test
	if [[ $1 == true ]]; then
		newest=$(gh api --paginate "repos/${repository}/releases?per_page=100" --jq '.[] | select(.draft | not) | .tag_name | capture("^rshellcheck-v(?<v>[0-9.]+)$").v' | sort -V | tail -n 1)
		push=(--push --tag "${image}:${LABEL}")
		if stable_after "${LABEL}" "${newest}"; then push+=(--tag "${image}:latest"); fi
	fi
	docker buildx build --platform linux/amd64,linux/arm64,linux/386,linux/arm/v7 --label "org.opencontainers.image.version=${LABEL}" \
		--label "org.opencontainers.image.revision=${COMMIT:?}" --provenance=mode=max --sbom=true --metadata-file "${cli}.json" "${push[@]}" "${cli}"
	echo "digest=$(jq -er '."containerimage.digest"' "${cli}.json")" | tee -a "${GITHUB_OUTPUT:-/dev/null}"
	for target in $(targets); do
		bin=$(binary "${target}") context=$(mktemp -d) tag=${image}/binaries:${LABEL}-${target}
		cp docker/binaries/Dockerfile docker/binaries/.dockerignore "${context}/" && mkdir "${context}/payload"
		for file in "${bin}" LICENSE.txt BUILD.json; do member "${target}" "${file}" >"${context}/payload/${file}"; done
		chmod 755 "${context}/payload/${bin}"
		args=(--platform linux/amd64 --tag "${tag}" --label "org.opencontainers.image.version=${LABEL}"
			--label "org.opencontainers.image.revision=${COMMIT:?}" --label "io.rshellcheck.target=${target}")
		docker buildx build "${args[@]}" --load "${context}"
		container=$(docker create "${tag}")
		for file in "${bin}" LICENSE.txt BUILD.json; do docker cp "${container}:/${file}" - | tar -xO | cmp - "${context}/payload/${file}"; done
		docker rm "${container}"
		if [[ $1 == true ]]; then docker buildx build "${args[@]}" --push --provenance=mode=max --sbom=true "${context}"; fi
	done
}

# on_npm PACKAGE@VERSION: its integrity on npm, or nothing when npm lacks it.
on_npm() {
	local answer code
	if answer=$(npm view "$1" dist.integrity --json 2>/dev/null); then
		jq -r 'if type == "array" then .[0] else . end' <<<"${answer}"
	else
		code=$(jq -r '.error.code // empty' <<<"${answer}")
		[[ ${code} == E404 ]] || fail "$1: npm did not answer: ${answer}"
	fi
}

# npm_tag PACKAGE TAG: the version that TAG names. `npm view` can answer with the version from before a move.
npm_tag() { npm dist-tag ls "$1" | sed -n "s/^$2: //p"; }

# npm_publish [--dry-run]: publishes each npm archive of dist that npm lacks, the launcher last. A dry run only lets npm read them.
npm_publish() {
	local archive spec integrity published tag
	identity
	# npm takes dist/NAME.tgz for a GitHub repository, so the path starts with a dot.
	for archive in ./dist/*.tgz; do
		tar -xOzf "${archive}" package/package.json | jq -r --arg file "${archive}" '"\(has("optionalDependencies")) \(.name)@\(.version) \($file)"'
	done | sort | while read -r _ spec archive; do
		if [[ ${spec#@} == *@*-* ]]; then tag=next; else tag=latest; fi
		if [[ ${1:-} == --dry-run ]]; then
			npm pack "${archive}" --dry-run --loglevel error
			continue
		fi
		integrity=sha512-$(openssl dgst -sha512 -binary "${archive}" | base64 -w0)
		published=$(on_npm "${spec}")
		if [[ ${published} == "${integrity}" ]]; then echo "${spec}: on npm already" && continue; fi
		[[ -z ${published} ]] || fail "${spec}: npm holds other contents"
		echo "${spec}: not on npm yet, publishing"
		npm publish "${archive}" --provenance --tag "${tag}"
	done
}

# The tag of the upstream version that this release tracks.
upstream_alias() { echo "upstream-$(git show "${COMMIT:?}:tools/oracle.json" | jq -r .version)"; }

# git_alias: moves the Git tag upstream-VERSION to this stable release. GitHub refuses this to a workflow
# once the workflow files of the default branch differ from those of the release, so it runs before the registries.
git_alias() {
	local version=${VERSION:?} commit=${COMMIT:?} alias previous current
	if ! stable_after "${version}" ""; then echo "${version} is a prerelease" && return; fi
	alias=$(upstream_alias)
	previous=$(git rev-parse -q --verify "refs/tags/${alias}^{commit}") || previous=
	if [[ ${previous} == "${commit}" ]]; then echo "${alias} already tags ${commit}" && return; fi
	verified "${commit}"
	if [[ -n ${previous} ]]; then
		current=$(git tag --points-at "${previous}" | sed -n 's/^rshellcheck-v//p' | sort -V | tail -n 1)
		if ! stable_after "${version}" "${current}"; then echo "${alias} tags the newer release ${current}" && return; fi
		gh api --method PATCH "repos/${repository}/git/refs/tags/${alias}" -f "sha=${commit}" -F force=true
	else
		gh api --method POST "repos/${repository}/git/refs" -f "ref=refs/tags/${alias}" -f "sha=${commit}"
	fi
}

# aliases: moves the upstream-VERSION tags on npm and GHCR to this stable release.
aliases() {
	local version=${VERSION:?} alias name current target names=()
	if ! stable_after "${version}" ""; then echo "${version} is a prerelease" && return; fi
	alias=$(upstream_alias)
	identity
	for archive in dist/*.tgz; do names+=("$(tar -xOzf "${archive}" package/package.json | jq -r .name)"); done
	for name in "${names[@]}"; do
		current=$(npm_tag "${name}" "${alias}")
		if ! stable_after "${version}" "${current}"; then echo "${alias} of ${name} names the newer release ${current}" && return; fi
	done
	for name in "${names[@]}"; do
		if [[ $(npm_tag "${name}" "${alias}") != "${version}" ]]; then npm dist-tag add "${name}@${version}" "${alias}"; fi
	done
	for target in "" $(targets); do
		local from=${image}:${version} to=${image}:${alias}
		if [[ -n ${target} ]]; then from=${image}/binaries:${version}-${target} to=${image}/binaries:${alias}-${target}; fi
		docker buildx imagetools create --tag "${to}" "${from%:*}@$(docker buildx imagetools inspect "${from}" --format '{{.Manifest.Digest}}')"
	done
}

case ${1:-} in
	plan | build | assemble | packages | wheel_test | bindings | sums | resume | github_release | images | npm_publish | git_alias | aliases | identity) "$@" ;;
	*) fail "usage: release.sh plan|build|assemble|packages|wheel_test|bindings|sums|resume|github_release|images|npm_publish|git_alias|aliases|identity" ;;
esac
