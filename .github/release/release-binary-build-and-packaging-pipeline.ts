/**
 * Plan, build, smoke-test, package and assemble the rshellcheck release
 * binaries.
 *
 * Command line: `node release-binary-build-and-packaging-pipeline.ts --help`.
 */
import { arg, cli, command, flag } from '@kjanat/dreamcli';
import { createHash } from 'node:crypto';
import { appendFileSync, mkdirSync, readdirSync, readFileSync, statSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { parse as parseTomlDocument } from 'smol-toml';

import {
	repositoryRootDirectory,
	runCommandAndCaptureOutput,
	runCommandAndRequireSuccess,
	runCommandWithInheritedStandardErrorAndReturnStandardOutput,
	runGitHubCommandAndRequireSuccess,
} from './external-process-execution.ts';
import {
	isJsonArray,
	isJsonObject,
	parseJsonText,
	requireJsonObject,
	requireStringField,
} from './parsed-json-guards.ts';
import {
	type ArchiveFileToWrite,
	readFilesOfReleaseArchive,
	requireArchiveMember,
	writeTarGzArchive,
	writeZipArchive,
} from './tar-gzip-and-zip-archive-formats.ts';

export const releaseTagPrefix = 'rshellcheck-v';
export const releaseLabelPattern = /^\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?$/u;
export const gitHubRepositoryPattern = /^[^/\s]+\/[^/\s]+$/u;
const pinnedCrossToolVersion = '0.2.5';
const pinnedAndroidNdkVersion = '30.0.16248370';
const androidApiLevel = 23;

export type ReleaseBuildBackend = 'cargo' | 'cross' | 'android';

// One source of truth for the workflow matrix, archives and completeness gate.
export const releaseTargetTriples = [
	'x86_64-pc-windows-msvc',
	'i686-pc-windows-msvc',
	'aarch64-pc-windows-msvc',
	'x86_64-unknown-linux-musl',
	'i686-unknown-linux-musl',
	'aarch64-unknown-linux-musl',
	'armv7-unknown-linux-musleabihf',
	'x86_64-apple-darwin',
	'aarch64-apple-darwin',
	'x86_64-unknown-freebsd',
	'i686-unknown-freebsd',
	'aarch64-linux-android',
	'armv7-linux-androideabi',
	'x86_64-linux-android',
	'i686-linux-android',
] as const;

export type ReleaseTargetTriple = (typeof releaseTargetTriples)[number];

export interface ReleaseBuildSettings {
	readonly runner: string;
	readonly backend: ReleaseBuildBackend;
}

const releaseBuildSettingsByTarget: Readonly<Record<ReleaseTargetTriple, ReleaseBuildSettings>> = {
	'x86_64-pc-windows-msvc': { runner: 'windows-2025-vs2026', backend: 'cargo' },
	'i686-pc-windows-msvc': { runner: 'windows-2025-vs2026', backend: 'cargo' },
	'aarch64-pc-windows-msvc': { runner: 'windows-11-vs2026-arm', backend: 'cargo' },
	'x86_64-unknown-linux-musl': { runner: 'ubuntu-26.04', backend: 'cross' },
	'i686-unknown-linux-musl': { runner: 'ubuntu-26.04', backend: 'cross' },
	'aarch64-unknown-linux-musl': { runner: 'ubuntu-26.04', backend: 'cross' },
	'armv7-unknown-linux-musleabihf': { runner: 'ubuntu-26.04', backend: 'cross' },
	'x86_64-apple-darwin': { runner: 'macos-26-intel', backend: 'cargo' },
	'aarch64-apple-darwin': { runner: 'macos-26', backend: 'cargo' },
	'x86_64-unknown-freebsd': { runner: 'ubuntu-26.04', backend: 'cross' },
	'i686-unknown-freebsd': { runner: 'ubuntu-26.04', backend: 'cross' },
	'aarch64-linux-android': { runner: 'ubuntu-26.04', backend: 'android' },
	'armv7-linux-androideabi': { runner: 'ubuntu-26.04', backend: 'android' },
	'x86_64-linux-android': { runner: 'ubuntu-26.04', backend: 'android' },
	'i686-linux-android': { runner: 'ubuntu-26.04', backend: 'android' },
};

export interface ReleaseBuildTarget extends ReleaseBuildSettings {
	readonly target: ReleaseTargetTriple;
}

export const releaseBuildTargets: readonly ReleaseBuildTarget[] = releaseTargetTriples.map((target) => ({
	target,
	...releaseBuildSettingsByTarget[target],
}));

export interface ReleaseSourceMetadata {
	readonly version: string;
	readonly commit: string;
	readonly rust: string;
}

export function sha256HexDigest(data: Uint8Array | string): string {
	return createHash('sha256').update(data).digest('hex');
}

function releaseSourceCommitFromEnvironment(): string | undefined {
	const commit = process.env['RELEASE_SOURCE_COMMIT'] ?? '';
	if (commit === '') {
		return undefined;
	}
	if (!/^[0-9a-f]{40}$/u.test(commit)) {
		throw new Error('Release source must be a full commit SHA');
	}
	return commit;
}

/**
 * A repository file as the commit in `RELEASE_SOURCE_COMMIT` holds it, or the
 * checkout's copy. Registry jobs set that commit to the published tag's.
 */
export function readReleaseSourceFile(repositoryRelativePath: string): string {
	const commit = releaseSourceCommitFromEnvironment();
	return commit === undefined
		? readFileSync(path.join(repositoryRootDirectory, repositoryRelativePath), 'utf8')
		: runCommandAndRequireSuccess(['git', 'show', `${commit}:${repositoryRelativePath}`]);
}

export function readStringAtTomlKeyPath(tomlText: string, keyPath: readonly string[], description: string): string {
	let value: unknown = parseTomlDocument(tomlText);
	for (const key of keyPath) {
		value = isJsonObject(value) ? value[key] : undefined;
	}
	if (typeof value !== 'string') {
		throw new TypeError(`${description}: ${keyPath.join('.')} is not a string`);
	}
	return value;
}

function crateManifestOfFirstPresentCrate(crateDirectoryNames: readonly string[]): string {
	const commit = releaseSourceCommitFromEnvironment();
	const present = commit === undefined
		? readdirSync(path.join(repositoryRootDirectory, 'crates'))
		: runCommandAndRequireSuccess(['git', 'ls-tree', '--name-only', `${commit}:crates`]).split('\n');
	const crate = crateDirectoryNames.find((name) => present.includes(name));
	if (crate === undefined) {
		throw new Error(`The release source holds none of the crates ${crateDirectoryNames.join(', ')}`);
	}
	return `crates/${crate}/Cargo.toml`;
}

/** The version both the CLI and library crates carry; releases through 1.2.0 name them `shellcheck-cli` and `shellcheck-rs`. */
export function readReleaseCargoVersion(): string {
	const [cliVersion, libraryVersion] = [['rshellcheck', 'shellcheck-cli'], ['rshellcheck-core', 'shellcheck-rs']].map(
		(names) => {
			const manifest = crateManifestOfFirstPresentCrate(names);
			return readStringAtTomlKeyPath(readReleaseSourceFile(manifest), ['package', 'version'], manifest);
		},
	);
	if (cliVersion === undefined || cliVersion !== libraryVersion) {
		throw new Error('CLI and library versions must agree');
	}
	if (!releaseLabelPattern.test(cliVersion)) {
		throw new Error(`Unsupported release version: ${cliVersion}`);
	}
	return cliVersion;
}

export function readReleaseSourceMetadata(): ReleaseSourceMetadata {
	const version = readReleaseCargoVersion();
	let rust = readStringAtTomlKeyPath(
		readReleaseSourceFile('Cargo.toml'),
		['workspace', 'package', 'rust-version'],
		'Cargo.toml',
	);
	if (rust.split('.').length === 2) {
		rust += '.0';
	}
	const commit = releaseSourceCommitFromEnvironment() ?? runCommandAndRequireSuccess(['git', 'rev-parse', 'HEAD']);
	return { version, commit, rust };
}

export function readPinnedUpstreamShellCheckRelease(): { readonly version: string; readonly revision: string } {
	const pin = requireJsonObject(parseJsonText(readReleaseSourceFile('tools/oracle.json')), 'tools/oracle.json');
	const version = requireStringField(pin, 'version', 'tools/oracle.json');
	const revision = requireStringField(pin, 'revision', 'tools/oracle.json');
	if (!/^\d+\.\d+\.\d+$/u.test(version) || !/^[0-9a-f]{40}$/u.test(revision)) {
		throw new Error('tools/oracle.json must pin a stable upstream version and a full commit SHA');
	}
	return { version, revision };
}

/** Both Go module tags must resolve to the commit that supplies their native binary and WASM module. */
export function requireGoModuleTagsOnReleaseCommit(
	version: string,
	commit: string,
	listRemoteReferences = runGitHubCommandAndRequireSuccess,
): void {
	const moduleTags = [`go/v${version}`, `bindings/wasm/go/v${version}`];
	const listing = listRemoteReferences([
		'git',
		'ls-remote',
		'--tags',
		'origin',
		...moduleTags.flatMap((tag) => [`refs/tags/${tag}`, `refs/tags/${tag}^{}`]),
	]);
	const objectByReference = new Map(
		listing.split('\n').filter((line) => line !== '').map((line) => {
			const [sha = '', reference = ''] = line.split('\t');
			return [reference, sha] as const;
		}),
	);
	for (const tag of moduleTags) {
		const reference = `refs/tags/${tag}`;
		const pointsAt = objectByReference.get(`${reference}^{}`) ?? objectByReference.get(reference);
		if (pointsAt !== commit) {
			throw new Error(
				`Tag ${tag} must point at the release commit ${commit.slice(0, 12)}, not ${pointsAt ?? 'nothing'}`,
			);
		}
	}
}

/** GitHub must show the commit's signature as verified. A release, its resumption and its aliases all need this. */
export function requireVerifiedCommitSignature(
	repository: string,
	commit: string,
	runGitHubCommand = runGitHubCommandAndRequireSuccess,
): void {
	const verified = runGitHubCommand([
		'gh',
		'api',
		`repos/${repository}/commits/${commit}`,
		'--jq',
		'.commit.verification.verified',
	]);
	if (verified !== 'true') {
		throw new Error(`The signature of release commit ${commit.slice(0, 12)} is not verified`);
	}
}

export const releaseWorkflowEvents = ['push', 'pull_request', 'workflow_dispatch'] as const;
export type ReleaseWorkflowEvent = (typeof releaseWorkflowEvents)[number];

/** Resolves the version, commit, label and matrix once for every later job. */
export function planRelease(
	{ gitReference, eventName, existingRelease, repository }: {
		readonly gitReference: string;
		readonly eventName: ReleaseWorkflowEvent | undefined;
		readonly existingRelease: string;
		readonly repository: string | undefined;
	},
	runGitHubCommand = runGitHubCommandAndRequireSuccess,
): Record<string, string | boolean | object> {
	if (existingRelease !== '') {
		if (eventName !== 'workflow_dispatch' || existingRelease !== releaseTagPrefix + readReleaseCargoVersion()) {
			throw new Error('Existing release dispatch must match the package version');
		}
		const state = requireJsonObject(
			parseJsonText(
				runGitHubCommand(['gh', 'release', 'view', existingRelease, '--json', 'isDraft,isImmutable']),
			),
			'gh release view',
		);
		if (state['isDraft'] !== false || state['isImmutable'] !== true) {
			throw new Error('Registry publication requires an immutable published release');
		}
		const commit = runCommandAndRequireSuccess(['git', 'rev-parse', `refs/tags/${existingRelease}^{commit}`]);
		process.env['RELEASE_SOURCE_COMMIT'] = commit;
	}
	const metadata = readReleaseSourceMetadata();
	const publishing = existingRelease !== '' || (eventName === 'push' && gitReference.startsWith('refs/tags/'));
	const tag = releaseTagPrefix + metadata.version;
	if (publishing && existingRelease === '') {
		if (gitReference !== `refs/tags/${tag}`) {
			throw new Error(`Tag must be ${tag}, matching both Cargo package versions`);
		}
		requireGoModuleTagsOnReleaseCommit(metadata.version, metadata.commit, runGitHubCommand);
	}
	if (publishing) {
		if (repository === undefined) {
			throw new Error('A release needs --repository or GITHUB_REPOSITORY');
		}
		requireVerifiedCommitSignature(repository, metadata.commit, runGitHubCommand);
	}
	return {
		version: metadata.version,
		commit: metadata.commit,
		rust: metadata.rust,
		label: publishing ? metadata.version : `${metadata.version}-dev.${metadata.commit.slice(0, 12)}`,
		tag,
		publish: publishing,
		registry_only: existingRelease !== '',
		cross: pinnedCrossToolVersion,
		ndk: pinnedAndroidNdkVersion,
		matrix: { include: releaseBuildTargets },
	};
}

export function composeReleaseArchiveFileName(label: string, target: string): string {
	return `rshellcheck-${label}-${target}${target.includes('windows') ? '.zip' : '.tar.gz'}`;
}

export function releaseBinaryFileName(target: string): string {
	return target.includes('windows') ? 'rshellcheck.exe' : 'rshellcheck';
}

function builtReleaseBinaryPath(target: string): string {
	return path.join(repositoryRootDirectory, 'target', target, 'release', releaseBinaryFileName(target));
}

function buildAssetsSidecarPath(binaryPath: string): string {
	const parsed = path.parse(binaryPath);
	return path.join(parsed.dir, `${parsed.name}.assets.json`);
}

function importedLibraryNamesOfPortableExecutable(data: Buffer, peHeader: number): string[] {
	const optionalHeader = peHeader + 24;
	const dataDirectories = optionalHeader + (data.readUInt16LE(optionalHeader) === 0x20b ? 112 : 96);
	if (data.readUInt32LE(dataDirectories - 4) < 2 || data.readUInt32LE(dataDirectories + 8) === 0) {
		return [];
	}
	const sections = optionalHeader + data.readUInt16LE(peHeader + 20);
	const fileOffset = (relativeVirtualAddress: number): number => {
		for (let header = sections; header < sections + 40 * data.readUInt16LE(peHeader + 6); header += 40) {
			const start = data.readUInt32LE(header + 12);
			const size = Math.max(data.readUInt32LE(header + 8), data.readUInt32LE(header + 16));
			if (start <= relativeVirtualAddress && relativeVirtualAddress < start + size) {
				return relativeVirtualAddress - start + data.readUInt32LE(header + 20);
			}
		}
		throw new Error(`PE address 0x${relativeVirtualAddress.toString(16)} lies outside every section`);
	};
	const names: string[] = [];
	for (
		let descriptor = fileOffset(data.readUInt32LE(dataDirectories + 8));
		data.subarray(descriptor, descriptor + 20).some((byte) => byte !== 0);
		descriptor += 20
	) {
		const name = fileOffset(data.readUInt32LE(descriptor + 12));
		names.push(data.toString('ascii', name, data.indexOf(0, name)));
	}
	return names;
}

function elfProgramInterpreter(data: Buffer, wide: boolean): string | undefined {
	const programHeaders = wide ? Number(data.readBigUInt64LE(32)) : data.readUInt32LE(28);
	const entrySize = data.readUInt16LE(wide ? 54 : 42);
	for (let index = 0; index < data.readUInt16LE(wide ? 56 : 44); index += 1) {
		const header = programHeaders + index * entrySize;
		if (data.readUInt32LE(header) === 3) {
			const start = wide ? Number(data.readBigUInt64LE(header + 8)) : data.readUInt32LE(header + 4);
			const size = wide ? Number(data.readBigUInt64LE(header + 32)) : data.readUInt32LE(header + 16);
			return data.toString('latin1', start, start + size).replace(/\0+$/u, '');
		}
	}
	return undefined;
}

/**
 * Rejects a binary whose header does not match `target`, a Linux binary with
 * a dynamic loader, an Android binary without the bionic linker and a Windows
 * binary importing the dynamic C runtime.
 */
export function verifyBinaryMatchesReleaseTarget(data: Buffer, target: string): void {
	const architecture = target.split('-', 1)[0] ?? '';
	const wide = architecture === 'x86_64' || architecture === 'aarch64';
	if (target.includes('windows')) {
		const peHeader = data.readUInt32LE(0x3c);
		const machine = new Map([['x86_64', 0x8664], ['i686', 0x14c], ['aarch64', 0xaa64]]).get(architecture);
		if (
			data.toString('latin1', 0, 2) !== 'MZ' || data.toString('latin1', peHeader, peHeader + 4) !== 'PE\0\0'
			|| data.readUInt16LE(peHeader + 4) !== machine || data.readUInt16LE(peHeader + 24) !== (wide ? 0x20b : 0x10b)
		) {
			throw new Error(`Binary is not a ${target} PE executable`);
		}
		const dynamicRuntime = importedLibraryNamesOfPortableExecutable(data, peHeader).filter((name) =>
			/^((vcruntime|msvcp|msvcr)\w*|ucrtbased?|api-ms-win-crt-[\w-]+)\.dll$/iu.test(name)
		);
		if (dynamicRuntime.length > 0) {
			throw new Error(`${target} binary imports the dynamic C runtime: ${dynamicRuntime.join(', ')}`);
		}
	} else if (target.includes('darwin')) {
		const machine = new Map([['x86_64', 0x1000007], ['aarch64', 0x100000c]]).get(architecture);
		if (data.readUInt32LE(0) !== 0xfeedfacf || data.readUInt32LE(4) !== machine) {
			throw new Error(`Binary is not a ${target} Mach-O executable`);
		}
	} else {
		const machine = new Map([['x86_64', 62], ['i686', 3], ['aarch64', 183], ['armv7', 40]]).get(architecture);
		const operatingSystemAbi = data[7] ?? -1;
		if (
			data.toString('latin1', 0, 4) !== '\u007fELF' || data[4] !== (wide ? 2 : 1) || data[5] !== 1
			|| data.readUInt16LE(18) !== machine
			|| !(target.includes('freebsd') ? [9] : [0, 3]).includes(operatingSystemAbi)
		) {
			throw new Error(`Binary is not a ${target} ELF executable`);
		}
		const interpreter = elfProgramInterpreter(data, wide);
		// Static binaries must not depend on a host ELF interpreter.
		if (target.includes('musl') && interpreter !== undefined) {
			throw new Error(`${target} binary is not static: ${interpreter}`);
		}
		const bionicLinker = wide ? '/system/bin/linker64' : '/system/bin/linker';
		if (target.includes('android') && interpreter !== bionicLinker) {
			throw new Error(`${target} binary needs ${bionicLinker}, has ${interpreter ?? 'none'}`);
		}
	}
}

/** Runs the binary for its version and on a clean and a dirty script, as `json1`. */
export function smokeTestReleaseBinaryCommand(
	commandArguments: readonly [string, ...string[]],
	expectedVersion: string,
): void {
	const environment = { ...process.env };
	delete environment['SHELLCHECK_OPTS'];
	const banner = runCommandAndRequireSuccess([...commandArguments, '--version'], { environment });
	if (!`${banner}\n`.includes(`version: ${expectedVersion}\n`)) {
		throw new Error('Binary version differs from Cargo version');
	}
	for (
		const [script, expectedExitCode] of [
			["#!/bin/sh\nprintf '%s\\n' hello\n", 0],
			['#!/bin/sh\necho $release_probe\n', 1],
		] as const
	) {
		// Bytes on stdin: a text-mode pipe on Windows turns LF into CRLF and adds SC1017.
		const completed = runCommandAndCaptureOutput([...commandArguments, '--norc', '-s', 'sh', '-f', 'json1', '-'], {
			environment,
			standardInput: Buffer.from(script, 'utf8'),
		});
		if (completed.exitCode !== expectedExitCode || completed.standardError !== '') {
			throw new Error(
				`Smoke test failed: expected ${expectedExitCode}, got ${completed.exitCode ?? 'a signal'}; stdout=${
					JSON.stringify(completed.standardOutput)
				}; stderr=${JSON.stringify(completed.standardError)}`,
			);
		}
		const report = parseJsonText(completed.standardOutput);
		const comments = isJsonObject(report) ? report['comments'] : undefined;
		if (!isJsonArray(comments)) {
			throw new TypeError('Smoke output lacks a comments array');
		}
		const codes = comments.map((comment) => (isJsonObject(comment) ? comment['code'] : undefined));
		if ((expectedExitCode === 0 && comments.length > 0) || (expectedExitCode === 1 && !codes.includes(2086))) {
			throw new Error('Smoke diagnostic mismatch');
		}
	}
}

// What Cargo compiles into the binary.
const compiledSourcePaths = ['Cargo.toml', 'Cargo.lock', '.cargo', 'crates'];

/**
 * `BUILD.json` names a commit and a compiler. Fails when the compiled source
 * has changes that are not in the commit, or when `rustc` is another version.
 */
export function requireCommittedSourceAndDeclaredCompiler(
	declaredRustVersion: string,
	runCommand: (commandArguments: readonly [string, ...string[]]) => string = runCommandAndRequireSuccess,
): void {
	const changes = runCommand(['git', 'status', '--porcelain', '--', ...compiledSourcePaths]);
	if (changes !== '') {
		throw new Error(`Commit these changes before a release build:\n${changes}`);
	}
	const compiler = runCommand(['rustc', '--version']);
	if (compiler.split(' ')[1] !== declaredRustVersion) {
		throw new Error(`A release build needs rustc ${declaredRustVersion}, not ${compiler}`);
	}
}

/** The digest `build.rs` reads from `RSHELLCHECK_BUILD_IDENTITY` to name the release source. */
function releaseBuildIdentityDigest(metadata: ReleaseSourceMetadata): string {
	return sha256HexDigest(JSON.stringify([metadata.commit, metadata.rust, metadata.version]));
}

/**
 * Writes the `release-assets.json` that `build.rs` wrote for this build's
 * final binary next to the binary, with the binary's SHA-256. Fails unless
 * the binary holds the marker `build.rs` links in for exactly that payload,
 * build identity, target and feature set.
 */
function exportBuildAssetsOfFinalCargoBuild(
	cargoMessages: string,
	binaryPath: string,
	target: ReleaseTargetTriple,
	metadata: ReleaseSourceMetadata,
): void {
	const events = cargoMessages.split('\n').filter((line) => line.startsWith('{')).map((line) =>
		requireJsonObject(parseJsonText(line), 'Cargo message')
	);
	const artifacts = events.filter((event) => {
		const target = event['target'];
		const kinds = isJsonObject(target) ? target['kind'] : undefined;
		return event['reason'] === 'compiler-artifact' && isJsonObject(target) && target['name'] === 'rshellcheck'
			&& isJsonArray(kinds) && kinds.length === 1 && kinds[0] === 'bin' && typeof event['executable'] === 'string';
	});
	const [artifact] = artifacts;
	if (artifact === undefined || artifacts.length !== 1) {
		throw new Error('Expected exactly one final rshellcheck binary artifact');
	}
	const outputDirectories = events.filter((event) =>
		event['reason'] === 'build-script-executed' && event['package_id'] === artifact['package_id']
	).map((event) => event['out_dir']);
	const [outputDirectory] = outputDirectories;
	if (typeof outputDirectory !== 'string' || outputDirectories.length !== 1) {
		throw new Error('Expected exactly one matching asset producer');
	}
	// Relative paths also work when cross reports paths inside its container.
	const relative = path.relative(
		path.dirname(requireStringField(artifact, 'executable', 'Cargo artifact')),
		outputDirectory,
	);
	const payload = readFileSync(path.join(path.dirname(binaryPath), relative, 'release-assets.json'));
	const features = artifact['features'];
	if (!isJsonArray(features) || !features.every((feature) => typeof feature === 'string')) {
		throw new TypeError('Cargo artifact lacks its feature list');
	}
	// `build.rs` reads the features from its `CARGO_FEATURE_<NAME>` variables.
	const enabledFeatures = features.map((feature) => feature.toUpperCase().replaceAll('-', '_')).sort().join(',');
	const marker = Buffer.from(
		`RSHELLCHECK-BUILD-SHA256:${
			sha256HexDigest(
				Buffer.concat(
					[
						payload,
						Buffer.from(releaseBuildIdentityDigest(metadata)),
						Buffer.from(target),
						Buffer.from(enabledFeatures),
					].flatMap(
						(part) => [part, Buffer.from('\n')],
					),
				),
			)
		}:END`,
		'latin1',
	);
	const binary = readFileSync(binaryPath);
	const firstMarker = binary.indexOf(marker);
	if (firstMarker < 0 || binary.indexOf(marker, firstMarker + 1) >= 0) {
		throw new Error('Build asset producer does not match the linked binary');
	}
	const sidecar = {
		binary_sha256: sha256HexDigest(binary),
		build: { ...metadata, target },
		files: requireJsonObject(parseJsonText(payload.toString('utf8')), 'build assets'),
	};
	writeFileSync(buildAssetsSidecarPath(binaryPath), `${JSON.stringify(sidecar)}\n`);
}

function emulatedSmokeTestCommand(
	target: string,
	binaryPath: string,
	...entrypoint: [string, ...string[]]
): [string, ...string[]] {
	const [program, ...programArguments] = entrypoint;
	return [
		'docker',
		'run',
		'--rm',
		'--interactive',
		// 32-bit bionic calls personality(2), which Docker's seccomp profile denies.
		'--security-opt',
		'seccomp=unconfined',
		'--volume',
		`${path.dirname(binaryPath)}:/work:ro`,
		'--entrypoint',
		program,
		`ghcr.io/cross-rs/${target}:${pinnedCrossToolVersion}`,
		...programArguments,
		'/work/rshellcheck',
	];
}

export function buildVerifyAndSmokeTestReleaseBinary(
	target: ReleaseTargetTriple,
	androidSdkDirectory: string | undefined,
): void {
	const { backend } = releaseBuildSettingsByTarget[target];
	const environment: Record<string, string | undefined> = { ...process.env };
	const environmentKey = target.toUpperCase().replaceAll('-', '_');
	if (backend === 'cross') {
		environment[`CROSS_TARGET_${environmentKey}_IMAGE`] = `ghcr.io/cross-rs/${target}:${pinnedCrossToolVersion}`;
		environment['CROSS_BUILD_ENV_PASSTHROUGH'] = 'RSHELLCHECK_BUILD_IDENTITY';
	}
	if (backend === 'android') {
		if (androidSdkDirectory === undefined) {
			throw new Error('An Android target needs --android-home or ANDROID_HOME');
		}
		const clangTarget = target.replace('armv7-linux-androideabi', 'armv7a-linux-androideabi');
		const linker = path.join(
			androidSdkDirectory,
			'ndk',
			pinnedAndroidNdkVersion,
			'toolchains/llvm/prebuilt/linux-x86_64/bin',
			`${clangTarget}${androidApiLevel}-clang`,
		);
		if (!statSync(linker, { throwIfNoEntry: false })?.isFile()) {
			throw new Error(`Missing pinned NDK linker: ${linker}`);
		}
		environment[`CARGO_TARGET_${environmentKey}_LINKER`] = linker;
	}
	if (target.includes('windows')) {
		environment['RUSTFLAGS'] = '-Dwarnings -C target-feature=+crt-static';
	}
	if (target.includes('darwin')) {
		environment['MACOSX_DEPLOYMENT_TARGET'] = '11.0';
	}
	const metadata = readReleaseSourceMetadata();
	requireCommittedSourceAndDeclaredCompiler(metadata.rust);
	environment['RSHELLCHECK_BUILD_IDENTITY'] = releaseBuildIdentityDigest(metadata);
	// Cargo prints its JSON messages on stdout and the rendered diagnostics on stderr.
	const cargoMessages = runCommandWithInheritedStandardErrorAndReturnStandardOutput(
		[
			backend === 'cross' ? 'cross' : 'cargo',
			'build',
			'--message-format=json-render-diagnostics',
			'--release',
			'--locked',
			'-p',
			'rshellcheck',
			'--bin',
			'rshellcheck',
			'--target',
			target,
		],
		{ environment },
	);
	const binaryPath = builtReleaseBinaryPath(target);
	verifyBinaryMatchesReleaseTarget(readFileSync(binaryPath), target);
	exportBuildAssetsOfFinalCargoBuild(cargoMessages, binaryPath, target, metadata);
	const architecture = target.split('-', 1)[0];
	if (backend === 'cargo' || target === 'x86_64-unknown-linux-musl' || target === 'i686-unknown-linux-musl') {
		smokeTestReleaseBinaryCommand([binaryPath], metadata.version);
	} else if (target.includes('musl')) {
		// Invoke QEMU directly: old cross runners can drop CLI arguments on new Cargo.
		const emulator = architecture === 'aarch64' ? '/usr/local/bin/qemu-aarch64' : '/usr/local/bin/qemu-arm';
		smokeTestReleaseBinaryCommand(emulatedSmokeTestCommand(target, binaryPath, emulator), metadata.version);
	} else if (backend === 'android') {
		const emulatorArchitecture = architecture === 'armv7' ? 'arm' : (architecture ?? '');
		smokeTestReleaseBinaryCommand(
			emulatedSmokeTestCommand(target, binaryPath, '/android-runner', emulatorArchitecture),
			metadata.version,
		);
	}
}

/** Writes `rshellcheck-<label>-<target>` with the binary, licence, README, `BUILD.json` and build assets. */
export function packReleaseArchive(target: string, label: string): string {
	const metadata = readReleaseSourceMetadata();
	const binaryPath = builtReleaseBinaryPath(target);
	const binary = readFileSync(binaryPath);
	verifyBinaryMatchesReleaseTarget(binary, target);
	const sourceUrl = `https://github.com/kjanat/shellcheck-rs/blob/${metadata.commit}/.github`;
	const readme = readFileSync(path.join(repositoryRootDirectory, '.github/release/README.md'), 'utf8')
		.replace(/\r\n?/gu, '\n')
		.replaceAll('(../workflows/release.yml)', `(${sourceUrl}/workflows/release.yml)`)
		.replaceAll(
			'(release-binary-build-and-packaging-pipeline.ts)',
			`(${sourceUrl}/release/release-binary-build-and-packaging-pipeline.ts)`,
		);
	const pin = readPinnedUpstreamShellCheckRelease();
	const buildJson = {
		...metadata,
		upstream_version: pin.version,
		upstream_revision: pin.revision,
		target,
		label,
		binary_sha256: sha256HexDigest(binary),
	};
	const files: [string, Buffer, 0o644 | 0o755][] = [
		[releaseBinaryFileName(target), binary, 0o755],
		['LICENSE.txt', readFileSync(path.join(repositoryRootDirectory, 'LICENSE')), 0o644],
		['README.md', Buffer.from(readme, 'utf8'), 0o644],
		['BUILD.json', Buffer.from(`${JSON.stringify(buildJson, null, 2)}\n`, 'utf8'), 0o644],
	];
	const sidecar = requireJsonObject(
		parseJsonText(readFileSync(buildAssetsSidecarPath(binaryPath), 'utf8')),
		'build assets sidecar',
	);
	if (sidecar['binary_sha256'] !== buildJson.binary_sha256) {
		throw new Error('Build assets belong to another binary than the one in target');
	}
	const sidecarBuild = requireJsonObject(sidecar['build'], 'build assets source identity');
	for (const [key, value] of Object.entries({ ...metadata, target })) {
		if (sidecarBuild[key] !== value) {
			throw new Error(`Build assets come from another ${key} than this checkout: ${String(sidecarBuild[key])}`);
		}
	}
	const assets = requireJsonObject(sidecar['files'], 'build assets');
	for (const name of Object.keys(assets)) {
		files.push([name, Buffer.from(requireStringField(assets, name, 'build assets'), 'utf8'), 0o644]);
	}
	const stem = `rshellcheck-${label}-${target}`;
	const archiveFiles: ArchiveFileToWrite[] = files
		.sort(([left], [right]) => (left < right ? -1 : left > right ? 1 : 0))
		.map(([name, contents, permissionMode]) => ({ memberPath: `${stem}/${name}`, contents, permissionMode }));
	const destination = path.join(repositoryRootDirectory, 'dist');
	mkdirSync(destination, { recursive: true });
	const archivePath = path.join(destination, composeReleaseArchiveFileName(label, target));
	const epoch = Number.parseInt(runCommandAndRequireSuccess(['git', 'show', '-s', '--format=%ct', 'HEAD']), 10);
	writeFileSync(
		archivePath,
		target.includes('windows') ? writeZipArchive(archiveFiles) : writeTarGzArchive(archiveFiles, epoch),
	);
	return archivePath;
}

export function writeSha256SumsOfFiles(directory: string, names: readonly string[]): void {
	writeFileSync(
		path.join(directory, 'SHA256SUMS'),
		[...names]
			.sort((left, right) => (left < right ? -1 : left > right ? 1 : 0))
			.map((name) => `${sha256HexDigest(readFileSync(path.join(directory, name)))}  ${name}\n`)
			.join(''),
	);
}

/** Fails unless `dist` holds exactly one archive per target, then adds the source archive and `SHA256SUMS`. */
export function assembleReleasePayload(label: string): void {
	const distribution = path.join(repositoryRootDirectory, 'dist');
	const expected = releaseBuildTargets.map(({ target }) => composeReleaseArchiveFileName(label, target));
	const actual = readdirSync(distribution);
	const missing = expected.filter((name) => !actual.includes(name));
	const unexpected = actual.filter((name) => !expected.includes(name));
	if (missing.length > 0 || unexpected.length > 0) {
		throw new Error(
			`Incomplete release: missing ${missing.join(', ') || 'none'}; unexpected ${unexpected.join(', ') || 'none'}`,
		);
	}
	const metadata = readReleaseSourceMetadata();
	for (const { target } of releaseBuildTargets) {
		const archiveName = composeReleaseArchiveFileName(label, target);
		const files = readFilesOfReleaseArchive(archiveName, readFileSync(path.join(distribution, archiveName)));
		const prefix = `rshellcheck-${label}-${target}/`;
		const binary = requireArchiveMember(files, archiveName, prefix + releaseBinaryFileName(target));
		const buildJson = requireJsonObject(
			parseJsonText(requireArchiveMember(files, archiveName, `${prefix}BUILD.json`).toString('utf8')),
			`${archiveName} BUILD.json`,
		);
		const expectedBuild = { ...metadata, label, target, binary_sha256: sha256HexDigest(binary) };
		for (const [key, value] of Object.entries(expectedBuild)) {
			if (buildJson[key] !== value) {
				throw new Error(`${archiveName}: mismatched ${key}`);
			}
		}
		verifyBinaryMatchesReleaseTarget(binary, target);
	}
	const sourceArchive = `rshellcheck-${label}-source.tar.gz`;
	runCommandAndRequireSuccess([
		'git',
		'archive',
		'--format=tar.gz',
		`--prefix=rshellcheck-${label}/`,
		`--output=${path.join(distribution, sourceArchive)}`,
		'HEAD',
	]);
	writeSha256SumsOfFiles(distribution, [...expected, sourceArchive]);
}

/**
 * Fails unless each manifest in `directory` names the release source's commit
 * and version: a resumed or re-downloaded payload must come from that release.
 */
export function requirePayloadManifestsFromReleaseSource(directory: string, manifestNames: readonly string[]): void {
	const metadata = readReleaseSourceMetadata();
	for (const name of manifestNames) {
		const manifest = requireJsonObject(parseJsonText(readFileSync(path.join(directory, name), 'utf8')), name);
		if (manifest['commit'] !== metadata.commit || manifest['version'] !== metadata.version) {
			throw new Error(`${name} belongs to another release than ${metadata.version} at ${metadata.commit.slice(0, 12)}`);
		}
	}
}

const releaseTargetFlag = flag.enum(releaseTargetTriples).env('TARGET').describe('Release target triple').required();
const releaseLabelFlag = flag.string({ pattern: releaseLabelPattern }).env('LABEL').describe(
	'Release label: the version, or VERSION-dev.COMMIT',
)
	.required();

if (import.meta.main) {
	await cli('release-binary-build-and-packaging-pipeline')
		.description('Plan, build, smoke-test, package and assemble the rshellcheck release binaries')
		.command(
			command('plan')
				.description('Resolve the version, commit, label and build matrix for every later job')
				.flag('ref', flag.string().env('GITHUB_REF').describe('Git reference of the workflow run').default(''))
				.flag('event', flag.enum(releaseWorkflowEvents).env('GITHUB_EVENT_NAME').describe('Event of the workflow run'))
				.flag(
					'publish-existing',
					flag.string().env('PUBLISH_EXISTING').describe('Published release tag whose registries to publish')
						.default(''),
				)
				.flag(
					'repository',
					flag.string({ pattern: gitHubRepositoryPattern }).env('GITHUB_REPOSITORY').describe(
						'OWNER/NAME of the GitHub repository',
					),
				)
				.flag(
					'output',
					flag.path({ type: 'file' }).env('GITHUB_OUTPUT').describe('File that receives the plan as job outputs'),
				)
				.action(({ flags, out }) => {
					const plan = planRelease({
						gitReference: flags.ref,
						eventName: flags.event,
						existingRelease: flags['publish-existing'],
						repository: flags.repository,
					});
					out.log(JSON.stringify(plan, null, 2));
					if (flags.output !== undefined) {
						appendFileSync(
							flags.output,
							Object.entries(plan).map(([key, value]) =>
								`${key}=${typeof value === 'string' ? value : JSON.stringify(value)}\n`
							).join(''),
						);
					}
				}),
		)
		.command(
			command('build')
				.description('Build one target, check its binary header and smoke-test it')
				.flag('target', releaseTargetFlag)
				.flag(
					'android-home',
					flag.path().env('ANDROID_HOME').describe('Android SDK directory with the pinned NDK'),
				)
				.action(({ flags }) => buildVerifyAndSmokeTestReleaseBinary(flags.target, flags['android-home'])),
		)
		.command(
			command('smoke')
				.description('Check the header of a built binary and smoke-test it on this host')
				.flag('target', releaseTargetFlag)
				.action(({ flags }) => {
					const binaryPath = builtReleaseBinaryPath(flags.target);
					verifyBinaryMatchesReleaseTarget(readFileSync(binaryPath), flags.target);
					smokeTestReleaseBinaryCommand([binaryPath], readReleaseCargoVersion());
				}),
		)
		.command(
			command('pack')
				.description('Write the release archive of one built target into dist')
				.flag('target', releaseTargetFlag)
				.flag('label', releaseLabelFlag)
				.action(({ flags }) => {
					packReleaseArchive(flags.target, flags.label);
				}),
		)
		.command(
			command('assemble')
				.description('Require one archive per target in dist, then add the source archive and SHA256SUMS')
				.flag('label', releaseLabelFlag)
				.action(({ flags }) => assembleReleasePayload(flags.label)),
		)
		.command(
			command('verify-identity')
				.description('Require each manifest to name the commit and version of the release source')
				.flag('directory', flag.path({ type: 'directory' }).describe('Payload directory').required())
				.arg(
					'manifests',
					arg.string({ pattern: /\.json$/u }).describe('Manifest file name inside the directory').variadic(),
				)
				.action(({ flags, args }) => requirePayloadManifestsFromReleaseSource(flags.directory, args.manifests)),
		)
		.run();
}
