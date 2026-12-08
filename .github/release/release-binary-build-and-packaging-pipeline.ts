/**
 * Plan, build, smoke-test and package rshellcheck release binaries.
 *
 * Command line: `node release-binary-build-and-packaging-pipeline.ts
 * plan|build|smoke|pack|assemble [--target TRIPLE] [--label LABEL]`.
 */
import { createHash } from 'node:crypto';
import {
	appendFileSync,
	existsSync,
	mkdirSync,
	readdirSync,
	readFileSync,
	renameSync,
	rmSync,
	statSync,
	writeFileSync,
} from 'node:fs';
import path from 'node:path';
import { parseArgs } from 'node:util';
import { parse as parseTomlDocument } from 'smol-toml';

import {
	createReleaseToolingContextForThisCheckout,
	ExternalProcessFailedError,
	type ReleaseToolingContext,
	runExternalProcessAndRequireSuccessfulExit,
} from './external-process-execution.ts';
import {
	comparePythonStringsByCodePoint,
	isArrayOfUnknownValues,
	isJsonObjectRecord,
	type JsonObject,
	type JsonValue,
	parseJsonTextIntoUnknownValue,
	requireJsonObjectRecord,
	requireStringPropertyOfJsonObject,
	serializeJsonWithPythonJsonDumpsLayout,
} from './json-values-with-python-compatible-serialization.ts';
import {
	compressWithGzipHeaderLikePythonGzipFile,
	createTarArchiveBytesLikePythonTarfile,
	createZipArchiveBytesLikePythonZipfile,
	readNamedMemberOfZipArchive,
	readRegularFileMemberOfTarArchive,
	readTarArchiveMembers,
	readZipArchiveMembers,
} from './tar-gzip-and-zip-archive-formats.ts';

export const releaseTagPrefix = 'rshellcheck-v';
export const goInstallerTagPrefix = 'go/v';
export const pinnedCrossToolVersion = '0.2.5';
export const pinnedAndroidNdkVersion = '30.0.16248370';
export const androidApiLevelOfReleaseBinaries = 23;

const dynamicCRuntimeLibraryNamePattern = /^((vcruntime|msvcp|msvcr)\w*|ucrtbased?|api-ms-win-crt-[\w-]+)\.dll$/iu;

export const supportedReleaseTargetTriples = [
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

export type ReleaseTargetTriple = (typeof supportedReleaseTargetTriples)[number];
export type ReleaseBuildBackend = 'cargo' | 'cross' | 'android';
export type ReleaseBuildRunnerLabel =
	| 'windows-2025-vs2026'
	| 'windows-11-vs2026-arm'
	| 'ubuntu-26.04'
	| 'macos-15-intel'
	| 'macos-15';

export interface ReleaseBuildTarget {
	readonly target: ReleaseTargetTriple;
	readonly runner: ReleaseBuildRunnerLabel;
	readonly backend: ReleaseBuildBackend;
}

// One source of truth for the workflow matrix, archives and completeness gate.
export const releaseBuildTargets: readonly ReleaseBuildTarget[] = [
	{ target: 'x86_64-pc-windows-msvc', runner: 'windows-2025-vs2026', backend: 'cargo' },
	{ target: 'i686-pc-windows-msvc', runner: 'windows-2025-vs2026', backend: 'cargo' },
	{ target: 'aarch64-pc-windows-msvc', runner: 'windows-11-vs2026-arm', backend: 'cargo' },
	{ target: 'x86_64-unknown-linux-musl', runner: 'ubuntu-26.04', backend: 'cross' },
	{ target: 'i686-unknown-linux-musl', runner: 'ubuntu-26.04', backend: 'cross' },
	{ target: 'aarch64-unknown-linux-musl', runner: 'ubuntu-26.04', backend: 'cross' },
	{ target: 'armv7-unknown-linux-musleabihf', runner: 'ubuntu-26.04', backend: 'cross' },
	{ target: 'x86_64-apple-darwin', runner: 'macos-15-intel', backend: 'cargo' },
	{ target: 'aarch64-apple-darwin', runner: 'macos-15', backend: 'cargo' },
	{ target: 'x86_64-unknown-freebsd', runner: 'ubuntu-26.04', backend: 'cross' },
	{ target: 'i686-unknown-freebsd', runner: 'ubuntu-26.04', backend: 'cross' },
	{ target: 'aarch64-linux-android', runner: 'ubuntu-26.04', backend: 'android' },
	{ target: 'armv7-linux-androideabi', runner: 'ubuntu-26.04', backend: 'android' },
	{ target: 'x86_64-linux-android', runner: 'ubuntu-26.04', backend: 'android' },
	{ target: 'i686-linux-android', runner: 'ubuntu-26.04', backend: 'android' },
];

export function isSupportedReleaseTargetTriple(value: string): value is ReleaseTargetTriple {
	return supportedReleaseTargetTriples.some((target) => target === value);
}

export interface ReleaseSourceMetadata {
	readonly version: string;
	readonly commit: string;
	readonly rust: string;
}

export interface PinnedUpstreamShellCheckRelease {
	readonly upstream_version: string;
	readonly upstream_revision: string;
}

export interface ReleaseBuildMatrix {
	readonly include: readonly ReleaseBuildTarget[];
}

export interface ReleasePlan extends ReleaseSourceMetadata {
	readonly label: string;
	readonly tag: string;
	readonly publish: boolean;
	readonly registry_only: boolean;
	readonly cross: string;
	readonly ndk: string;
	readonly matrix: ReleaseBuildMatrix;
}

export function releaseSourceMetadataAsJsonObject(metadata: ReleaseSourceMetadata): JsonObject {
	return { version: metadata.version, commit: metadata.commit, rust: metadata.rust };
}

/** Python's `Path.read_text()` reads `\r\n` and `\r` as `\n` on every platform. */
export function readTextFileWithUniversalNewlinesLikePythonReadText(filePath: string): string {
	return readFileSync(filePath, 'utf8').replace(/\r\n?/gu, '\n');
}

export function sha256HexDigest(data: Uint8Array | string): string {
	return createHash('sha256').update(data).digest('hex');
}

export async function runGitAndCaptureTrimmedOutput(
	context: ReleaseToolingContext,
	gitArguments: readonly string[],
): Promise<string> {
	const { standardOutput } = await runExternalProcessAndRequireSuccessfulExit(
		context.runExternalProcess,
		{
			commandArguments: ['git', ...gitArguments],
			workingDirectory: context.repositoryRootDirectory,
			environmentVariables: context.environmentVariables,
			standardOutputHandling: 'capture',
			standardErrorHandling: 'capture',
		},
	);
	return standardOutput.toString('utf8').trim();
}
export async function resolveReleaseSourceCommit(context: ReleaseToolingContext): Promise<string> {
	const commit = context.environmentVariables['RELEASE_SOURCE_COMMIT'] ?? '';
	if (commit !== '' && !/^[0-9a-f]{40}$/u.test(commit)) {
		throw new Error('Release source must be a full commit SHA');
	}
	return commit !== '' ? commit : runGitAndCaptureTrimmedOutput(context, ['rev-parse', 'HEAD']);
}

/** A repository file as the release source commit holds it, or the checkout's copy. */
export async function readReleaseSourceFileText(
	context: ReleaseToolingContext,
	repositoryRelativePath: string,
): Promise<string> {
	if ((context.environmentVariables['RELEASE_SOURCE_COMMIT'] ?? '') !== '') {
		const commit = await resolveReleaseSourceCommit(context);
		return runGitAndCaptureTrimmedOutput(context, ['show', `${commit}:${repositoryRelativePath}`]);
	}
	return readTextFileWithUniversalNewlinesLikePythonReadText(
		path.join(context.repositoryRootDirectory, repositoryRelativePath),
	);
}

export function readStringAtTomlKeyPath(
	tomlText: string,
	keyPath: readonly string[],
	documentDescription: string,
): string {
	let value: unknown = parseTomlDocument(tomlText);
	for (const key of keyPath) {
		if (!isJsonObjectRecord(value)) {
			throw new TypeError(`${documentDescription}: ${key} is not inside a table`);
		}
		if (!(key in value)) {
			throw new Error(`${documentDescription}: ${key} is missing`);
		}
		value = value[key];
	}
	if (typeof value !== 'string') {
		throw new TypeError(`${documentDescription}: ${keyPath.join('.')} is not a string`);
	}
	return value;
}

/**
 * The manifest of the first of `crateDirectoryNames` the release source holds.
 *
 * Releases through 1.2.0 hold the crates in `shellcheck-cli` and
 * `shellcheck-rs`.
 */
export async function locateFirstPresentCrateManifest(
	context: ReleaseToolingContext,
	crateDirectoryNames: readonly string[],
): Promise<string> {
	let presentCrateDirectories: string[];
	if ((context.environmentVariables['RELEASE_SOURCE_COMMIT'] ?? '') !== '') {
		const commit = await resolveReleaseSourceCommit(context);
		presentCrateDirectories = (
			await runGitAndCaptureTrimmedOutput(context, ['ls-tree', '--name-only', `${commit}:crates`])
		).split(/\r?\n/u);
	} else {
		presentCrateDirectories = readdirSync(path.join(context.repositoryRootDirectory, 'crates'));
	}
	const crate = crateDirectoryNames.find((name) => presentCrateDirectories.includes(name));
	if (crate === undefined) {
		throw new Error(`The release source holds none of the crates ${crateDirectoryNames.join(', ')}`);
	}
	return `crates/${crate}/Cargo.toml`;
}

export async function readAgreedCliAndLibraryCargoVersion(context: ReleaseToolingContext): Promise<string> {
	const versions: string[] = [];
	for (const crateDirectoryNames of [
		['rshellcheck', 'shellcheck-cli'],
		['rshellcheck-core', 'shellcheck-rs'],
	]) {
		const manifest = await locateFirstPresentCrateManifest(context, crateDirectoryNames);
		versions.push(
			readStringAtTomlKeyPath(
				await readReleaseSourceFileText(context, manifest),
				['package', 'version'],
				manifest,
			),
		);
	}
	const [cliVersion, libraryVersion] = versions;
	if (cliVersion === undefined || cliVersion !== libraryVersion) {
		throw new Error('CLI and library versions must agree');
	}
	if (!/^\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?$/u.test(cliVersion)) {
		throw new Error(`Unsupported release version: ${cliVersion}`);
	}
	return cliVersion;
}

export async function readPinnedUpstreamShellCheckRelease(
	context: ReleaseToolingContext,
): Promise<PinnedUpstreamShellCheckRelease> {
	const pin = requireJsonObjectRecord(
		parseJsonTextIntoUnknownValue(await readReleaseSourceFileText(context, 'tools/oracle.json')),
		'tools/oracle.json',
	);
	const version = requireStringPropertyOfJsonObject(pin, 'version', 'tools/oracle.json');
	const revision = requireStringPropertyOfJsonObject(pin, 'revision', 'tools/oracle.json');
	if (!/^\d+\.\d+\.\d+$/u.test(version)) {
		throw new Error('Upstream version must be a stable release version');
	}
	if (!/^[0-9a-f]{40}$/u.test(revision)) {
		throw new Error('Upstream revision must be a full commit SHA');
	}
	return { upstream_version: version, upstream_revision: revision };
}

export async function readReleaseSourceMetadata(context: ReleaseToolingContext): Promise<ReleaseSourceMetadata> {
	const version = await readAgreedCliAndLibraryCargoVersion(context);
	let toolchain = readStringAtTomlKeyPath(
		await readReleaseSourceFileText(context, 'Cargo.toml'),
		['workspace', 'package', 'rust-version'],
		'Cargo.toml',
	);
	if (toolchain.split('.').length - 1 === 1) {
		toolchain += '.0';
	}
	return { version, commit: await resolveReleaseSourceCommit(context), rust: toolchain };
}

/**
 * The Go installer at go/cmd/shellcheck resolves `go/v<version>` to the
 * release `rshellcheck-v<version>`, so both tags must name the same commit.
 */
export async function verifyGoInstallerCompanionTagPointsAtReleaseCommit(
	context: ReleaseToolingContext,
	version: string,
	commit: string,
): Promise<string> {
	const tag = goInstallerTagPrefix + version;
	const listing = await runGitAndCaptureTrimmedOutput(context, [
		'ls-remote',
		'--tags',
		'origin',
		`refs/tags/${tag}`,
		`refs/tags/${tag}^{}`,
	]);
	const objectByReference = new Map<string, string>();
	for (const line of listing.split(/\r?\n/u)) {
		const separator = line.indexOf('\t');
		const sha = separator === -1 ? line : line.slice(0, separator);
		const reference = separator === -1 ? '' : line.slice(separator + 1);
		objectByReference.set(reference, sha);
	}
	const pointsAt = objectByReference.get(`refs/tags/${tag}^{}`) ?? objectByReference.get(`refs/tags/${tag}`);
	if (pointsAt === undefined) {
		throw new Error(`Tag ${tag} is missing; the Go installer needs it on commit ${commit.slice(0, 12)}`);
	}
	if (pointsAt !== commit) {
		throw new Error(`Tag ${tag} points at ${pointsAt.slice(0, 12)}, the release at ${commit.slice(0, 12)}`);
	}
	return tag;
}

export async function planReleaseFromGitReferenceAndEvent(
	context: ReleaseToolingContext,
	gitReference = '',
	eventName = '',
): Promise<ReleasePlan> {
	const existingRelease = context.environmentVariables['PUBLISH_EXISTING'] ?? '';
	let sourceContext = context;
	if (existingRelease !== '') {
		if (
			eventName !== 'workflow_dispatch'
			|| existingRelease !== releaseTagPrefix + (await readAgreedCliAndLibraryCargoVersion(context))
		) {
			throw new Error('Existing release dispatch must match the package version');
		}
		const { standardOutput } = await runExternalProcessAndRequireSuccessfulExit(context.runExternalProcess, {
			commandArguments: ['gh', 'release', 'view', existingRelease, '--json', 'isDraft,isImmutable'],
			workingDirectory: context.repositoryRootDirectory,
			environmentVariables: context.environmentVariables,
			standardOutputHandling: 'capture',
			standardErrorHandling: 'capture',
		});
		const releaseState = requireJsonObjectRecord(
			parseJsonTextIntoUnknownValue(standardOutput.toString('utf8')),
			`gh release view ${existingRelease}`,
		);
		if (releaseState['isDraft'] !== false || releaseState['isImmutable'] !== true) {
			throw new Error('Registry publication requires an immutable published release');
		}
		const commit = await runGitAndCaptureTrimmedOutput(context, ['rev-parse', `refs/tags/${existingRelease}^{commit}`]);
		const repository = context.environmentVariables['GITHUB_REPOSITORY'];
		if (repository === undefined) {
			throw new Error('GITHUB_REPOSITORY is not set');
		}
		const verification = await runExternalProcessAndRequireSuccessfulExit(context.runExternalProcess, {
			commandArguments: ['gh', 'api', `repos/${repository}/commits/${commit}`, '--jq', '.commit.verification.verified'],
			workingDirectory: context.repositoryRootDirectory,
			environmentVariables: context.environmentVariables,
			standardOutputHandling: 'capture',
			standardErrorHandling: 'capture',
		});
		if (verification.standardOutput.toString('utf8').trim() !== 'true') {
			throw new Error('Release commit signature is not verified');
		}
		sourceContext = {
			...context,
			environmentVariables: { ...context.environmentVariables, RELEASE_SOURCE_COMMIT: commit },
		};
	}
	const metadata = await readReleaseSourceMetadata(sourceContext);
	const publishing = existingRelease !== '' || (eventName === 'push' && gitReference.startsWith('refs/tags/'));
	const expectedTag = releaseTagPrefix + metadata.version;
	if (publishing && existingRelease === '' && gitReference !== `refs/tags/${expectedTag}`) {
		throw new Error(`Tag must be ${expectedTag}, matching both Cargo package versions`);
	}
	if (publishing && existingRelease === '') {
		await verifyGoInstallerCompanionTagPointsAtReleaseCommit(sourceContext, metadata.version, metadata.commit);
	}
	return {
		...metadata,
		label: publishing ? metadata.version : `${metadata.version}-dev.${metadata.commit.slice(0, 12)}`,
		tag: expectedTag,
		publish: publishing,
		registry_only: existingRelease !== '',
		cross: pinnedCrossToolVersion,
		ndk: pinnedAndroidNdkVersion,
		matrix: { include: releaseBuildTargets },
	};
}

export function releasePlanAsJsonObject(plan: ReleasePlan): JsonObject {
	return {
		...releaseSourceMetadataAsJsonObject(plan),
		label: plan.label,
		tag: plan.tag,
		publish: plan.publish,
		registry_only: plan.registry_only,
		cross: plan.cross,
		ndk: plan.ndk,
		matrix: {
			include: plan.matrix.include.map((entry) => ({
				target: entry.target,
				runner: entry.runner,
				backend: entry.backend,
			})),
		},
	};
}

/** `key=value` lines for `$GITHUB_OUTPUT`; objects and booleans as compact JSON. */
export function formatReleasePlanAsGitHubStepOutputLines(plan: ReleasePlan): string {
	return Object.entries(releasePlanAsJsonObject(plan))
		.map(([key, value]) =>
			`${key}=${
				typeof value === 'string'
					? value
					: serializeJsonWithPythonJsonDumpsLayout(value, { kind: 'compact', sortKeys: false })
			}\n`
		)
		.join('');
}

export function findReleaseBuildTarget(target: ReleaseTargetTriple): ReleaseBuildTarget {
	const entry = releaseBuildTargets.find((candidate) => candidate.target === target);
	if (entry === undefined) {
		throw new Error(`Unknown release target ${target}`);
	}
	return entry;
}

export function composeReleaseArchiveFileName(label: string, target: string): string {
	const extension = target.includes('windows') ? '.zip' : '.tar.gz';
	return `rshellcheck-${label}-${target}${extension}`;
}

export function releaseBinaryFileName(target: string): string {
	return target.includes('windows') ? 'rshellcheck.exe' : 'rshellcheck';
}

function readUnsigned16LittleEndian(data: Buffer, offset: number): number {
	return data.readUInt16LE(offset);
}

function readUnsigned32LittleEndian(data: Buffer, offset: number): number {
	return data.readUInt32LE(offset);
}

function readUnsigned64LittleEndianAsSafeInteger(data: Buffer, offset: number): number {
	const value = data.readBigUInt64LE(offset);
	if (value > BigInt(Number.MAX_SAFE_INTEGER)) {
		throw new RangeError(`ELF field at ${offset} exceeds the safe integer range`);
	}
	return Number(value);
}

export function listPortableExecutableImportedLibraryNames(data: Buffer, peHeaderOffset: number): string[] {
	const optionalHeader = peHeaderOffset + 24;
	const dataDirectories = optionalHeader + (readUnsigned16LittleEndian(data, optionalHeader) === 0x20b ? 112 : 96);
	if (
		readUnsigned32LittleEndian(data, dataDirectories - 4) < 2
		|| readUnsigned32LittleEndian(data, dataDirectories + 8) === 0
	) {
		return [];
	}
	const sectionHeaders = optionalHeader + readUnsigned16LittleEndian(data, peHeaderOffset + 20);
	const sectionCount = readUnsigned16LittleEndian(data, peHeaderOffset + 6);
	const fileOffsetOfRelativeVirtualAddress = (relativeVirtualAddress: number): number => {
		for (let header = sectionHeaders; header < sectionHeaders + 40 * sectionCount; header += 40) {
			const start = readUnsigned32LittleEndian(data, header + 12);
			const size = Math.max(
				readUnsigned32LittleEndian(data, header + 8),
				readUnsigned32LittleEndian(data, header + 16),
			);
			if (start <= relativeVirtualAddress && relativeVirtualAddress < start + size) {
				return relativeVirtualAddress - start + readUnsigned32LittleEndian(data, header + 20);
			}
		}
		throw new Error(`PE address 0x${relativeVirtualAddress.toString(16)} lies outside every section`);
	};
	const names: string[] = [];
	let descriptor = fileOffsetOfRelativeVirtualAddress(readUnsigned32LittleEndian(data, dataDirectories + 8));
	while (data.subarray(descriptor, descriptor + 20).some((byte) => byte !== 0)) {
		const name = fileOffsetOfRelativeVirtualAddress(readUnsigned32LittleEndian(data, descriptor + 12));
		const end = data.indexOf(0, name);
		if (end === -1) {
			throw new Error('PE import name is not terminated');
		}
		names.push(data.subarray(name, end).toString('ascii'));
		descriptor += 20;
	}
	return names;
}

export function readElfProgramInterpreterPath(data: Buffer, wide: boolean): Buffer | undefined {
	const programHeaderOffset = wide
		? readUnsigned64LittleEndianAsSafeInteger(data, 32)
		: readUnsigned32LittleEndian(data, 28);
	const programHeaderSize = readUnsigned16LittleEndian(data, wide ? 54 : 42);
	const programHeaderCount = readUnsigned16LittleEndian(data, wide ? 56 : 44);
	for (let index = 0; index < programHeaderCount; index += 1) {
		const header = programHeaderOffset + index * programHeaderSize;
		if (readUnsigned32LittleEndian(data, header) === 3) {
			const start = wide
				? readUnsigned64LittleEndianAsSafeInteger(data, header + 8)
				: readUnsigned32LittleEndian(data, header + 4);
			const size = wide
				? readUnsigned64LittleEndianAsSafeInteger(data, header + 32)
				: readUnsigned32LittleEndian(data, header + 16);
			let interpreter = data.subarray(start, start + size);
			while (interpreter.length > 0 && interpreter[interpreter.length - 1] === 0) {
				interpreter = interpreter.subarray(0, interpreter.length - 1);
			}
			return interpreter;
		}
	}
	return undefined;
}

function describeBytesLikePythonRepr(bytes: Buffer | undefined): string {
	if (bytes === undefined) {
		return 'None';
	}
	return `b'${
		[...bytes].map((byte) => (byte >= 0x20 && byte <= 0x7e && byte !== 0x27 && byte !== 0x5c
			? String.fromCharCode(byte)
			: `\\x${byte.toString(16).padStart(2, '0')}`)
		).join('')
	}'`;
}

/**
 * Reject host binaries accidentally packaged under a cross-target filename.
 *
 * `target` is a Rust target triple: a release target, or the host triple
 * that the Cargo lifecycle test packs.
 */
export function verifyBinaryMatchesReleaseTarget(data: Buffer, target: string): void {
	const architecture = target.split('-', 1)[0] ?? '';
	const wide = architecture === 'x86_64' || architecture === 'aarch64';
	if (target.includes('windows')) {
		const peHeaderOffset = readUnsigned32LittleEndian(data, 0x3c);
		const machine = new Map([['x86_64', 0x8664], ['i686', 0x14c], ['aarch64', 0xaa64]]).get(architecture);
		if (
			data.subarray(0, 2).toString('latin1') !== 'MZ'
			|| !data.subarray(peHeaderOffset, peHeaderOffset + 4).equals(Buffer.from('PE\0\0', 'latin1'))
			|| readUnsigned16LittleEndian(data, peHeaderOffset + 4) !== machine
			|| readUnsigned16LittleEndian(data, peHeaderOffset + 24) !== (wide ? 0x20b : 0x10b)
		) {
			throw new Error(`Binary is not a ${target} PE executable`);
		}
		const dynamicRuntimeLibraries = listPortableExecutableImportedLibraryNames(data, peHeaderOffset).filter((name) =>
			dynamicCRuntimeLibraryNamePattern.test(name)
		);
		if (dynamicRuntimeLibraries.length > 0) {
			throw new Error(
				`${target} binary imports the dynamic C runtime: [${
					dynamicRuntimeLibraries.map((name) => `'${name}'`).join(', ')
				}]`,
			);
		}
	} else if (target.includes('darwin')) {
		const machine = new Map([['x86_64', 0x1000007], ['aarch64', 0x100000c]]).get(architecture);
		if (readUnsigned32LittleEndian(data, 0) !== 0xfeedfacf || readUnsigned32LittleEndian(data, 4) !== machine) {
			throw new Error(`Binary is not a ${target} Mach-O executable`);
		}
	} else {
		const machine = new Map([['x86_64', 62], ['i686', 3], ['aarch64', 183], ['armv7', 40]]).get(architecture);
		const expectedIdentification = Buffer.concat([Buffer.from('\u007fELF', 'latin1'), Buffer.from([wide ? 2 : 1, 1])]);
		const operatingSystemAbi = data[7];
		const acceptedAbis = target.includes('freebsd') ? [9] : [0, 3];
		if (
			!data.subarray(0, 6).equals(expectedIdentification)
			|| readUnsigned16LittleEndian(data, 18) !== machine
			|| operatingSystemAbi === undefined
			|| !acceptedAbis.includes(operatingSystemAbi)
		) {
			throw new Error(`Binary is not a ${target} ELF executable`);
		}
		const interpreter = readElfProgramInterpreterPath(data, wide);
		// Static binaries must not depend on a host ELF interpreter.
		if (target.includes('musl') && interpreter !== undefined) {
			throw new Error(`${target} binary is not static: ${describeBytesLikePythonRepr(interpreter)}`);
		}
		const linker = Buffer.from(wide ? '/system/bin/linker64' : '/system/bin/linker', 'latin1');
		if (target.includes('android') && (interpreter === undefined || !interpreter.equals(linker))) {
			throw new Error(
				`${target} binary needs ${describeBytesLikePythonRepr(linker)}, has ${
					describeBytesLikePythonRepr(interpreter)
				}`,
			);
		}
	}
}

function environmentWithoutShellCheckOptions(
	environmentVariables: Readonly<Record<string, string | undefined>>,
): Record<string, string | undefined> {
	const environment = { ...environmentVariables };
	delete environment['SHELLCHECK_OPTS'];
	return environment;
}

export async function smokeTestReleaseBinaryCommand(
	context: ReleaseToolingContext,
	commandArguments: readonly [string, ...string[]],
	expectedVersion: string,
): Promise<void> {
	const environment = environmentWithoutShellCheckOptions(context.environmentVariables);
	const { standardOutput: banner } = await runExternalProcessAndRequireSuccessfulExit(context.runExternalProcess, {
		commandArguments: [...commandArguments, '--version'],
		workingDirectory: context.repositoryRootDirectory,
		environmentVariables: environment,
		standardOutputHandling: 'capture',
		standardErrorHandling: 'capture',
		timeoutSeconds: 60,
	});
	if (!banner.toString('utf8').includes(`version: ${expectedVersion}\n`)) {
		throw new Error('Binary version differs from Cargo version');
	}
	for (
		const [script, expectedExitCode] of [
			["#!/bin/sh\nprintf '%s\\n' hello\n", 0],
			['#!/bin/sh\necho $release_probe\n', 1],
		] as const
	) {
		const outcome = await context.runExternalProcess({
			commandArguments: [...commandArguments, '--norc', '-s', 'sh', '-f', 'json1', '-'],
			// Text-mode stdin translates LF to CRLF on Windows, changing the
			// shell script and producing SC1017 even for the clean fixture.
			standardInput: Buffer.from(script, 'utf8'),
			workingDirectory: context.repositoryRootDirectory,
			environmentVariables: environment,
			standardOutputHandling: 'capture',
			standardErrorHandling: 'capture',
			timeoutSeconds: 60,
		});
		if (outcome.kind !== 'exited') {
			throw new ExternalProcessFailedError([...commandArguments, '--norc', '-s', 'sh', '-f', 'json1', '-'], outcome);
		}
		if (outcome.exitCode !== expectedExitCode || outcome.standardError.length > 0) {
			throw new Error(
				`Smoke test failed: expected ${expectedExitCode}, got ${outcome.exitCode}; `
					+ `stdout=${JSON.stringify(outcome.standardOutput.toString('utf8'))}; `
					+ `stderr=${JSON.stringify(outcome.standardError.toString('utf8'))}`,
			);
		}
		const report: unknown = parseJsonTextIntoUnknownValue(outcome.standardOutput.toString('utf8'));
		const comments = isJsonObjectRecord(report) ? report['comments'] : undefined;
		if (!isArrayOfUnknownValues(comments)) {
			throw new TypeError('Smoke output lacks a comments array');
		}
		const codes = comments.filter(isJsonObjectRecord).map((comment) => comment['code']);
		if ((expectedExitCode === 0 && comments.length > 0) || (expectedExitCode === 1 && !codes.includes(2086))) {
			throw new Error('Smoke diagnostic mismatch');
		}
	}
}

export function locateBuiltReleaseBinaryPath(context: ReleaseToolingContext, target: string): string {
	return path.join(context.repositoryRootDirectory, 'target', target, 'release', releaseBinaryFileName(target));
}

/** The source a release build names to `build.rs`. */
export async function computeReleaseBuildIdentityDigest(context: ReleaseToolingContext): Promise<string> {
	const metadata = await readReleaseSourceMetadata(context);
	return sha256HexDigest(
		serializeJsonWithPythonJsonDumpsLayout(releaseSourceMetadataAsJsonObject(metadata), {
			kind: 'single-line-with-spaces',
			sortKeys: true,
		}),
	);
}

/** The bytes `build.rs` links into a binary built from `payload`. */
export function computeLinkedBuildAssetMarker(
	payload: Uint8Array,
	identity: string,
	target: string,
	features: readonly string[],
): Buffer {
	const enabledFeatures = features
		.map((feature) => feature.toUpperCase().replaceAll('-', '_'))
		.sort(comparePythonStringsByCodePoint)
		.join(',');
	const parts = [
		payload,
		Buffer.from(identity, 'utf8'),
		Buffer.from(target, 'utf8'),
		Buffer.from(enabledFeatures, 'utf8'),
	];
	const digest = sha256HexDigest(Buffer.concat(parts.flatMap((part) => [part, Buffer.from('\n')])));
	return Buffer.from(`RSHELLCHECK-BUILD-SHA256:${digest}:END`, 'latin1');
}

function countNonOverlappingOccurrences(haystack: Buffer, needle: Buffer): number {
	let count = 0;
	let position = haystack.indexOf(needle);
	while (position !== -1) {
		count += 1;
		position = haystack.indexOf(needle, position + needle.length);
	}
	return count;
}

export function releaseBuildAssetsManifestPath(binaryPath: string): string {
	const parsed = path.parse(binaryPath);
	return path.join(parsed.dir, `${parsed.name}.assets.json`);
}

interface CargoCompilerArtifactMessage {
	readonly packageId: string;
	readonly executable: string;
	readonly features: readonly string[];
}

function readFinalRshellcheckBinaryArtifacts(
	events: readonly Readonly<Record<string, unknown>>[],
): CargoCompilerArtifactMessage[] {
	const artifacts: CargoCompilerArtifactMessage[] = [];
	for (const event of events) {
		if (event['reason'] !== 'compiler-artifact') {
			continue;
		}
		const targetDescription = event['target'] ?? {};
		if (!isJsonObjectRecord(targetDescription)) {
			throw new TypeError('Cargo artifact target is not an object');
		}
		const kinds = targetDescription['kind'];
		const executable = event['executable'];
		if (
			targetDescription['name'] !== 'rshellcheck'
			|| !isArrayOfUnknownValues(kinds)
			|| kinds.length !== 1
			|| kinds[0] !== 'bin'
			|| typeof executable !== 'string'
			|| executable === ''
		) {
			continue;
		}
		const packageId = event['package_id'];
		const features = event['features'];
		if (typeof packageId !== 'string' || !isArrayOfUnknownValues(features)) {
			throw new TypeError('Cargo artifact lacks a package id or feature list');
		}
		artifacts.push({
			packageId,
			executable,
			features: features.map((feature) => {
				if (typeof feature !== 'string') {
					throw new TypeError('Cargo artifact feature is not a string');
				}
				return feature;
			}),
		});
	}
	return artifacts;
}

/**
 * Export only the build-script output selected by this final Cargo build.
 *
 * Fresh Cargo builds emit the same artifact/build-script messages as rebuilt
 * ones. Relative paths also work when cross reports paths inside its container.
 * Nothing scans target/, and library-only builds never promote their assets.
 */
export async function exportBuildAssetsOfFinalCargoBuild(
	context: ReleaseToolingContext,
	cargoMessages: string,
	binaryPath: string,
	target: string,
): Promise<void> {
	const events = cargoMessages
		.split(/\r?\n/u)
		.filter((line) => line.startsWith('{'))
		.map((line) => requireJsonObjectRecord(parseJsonTextIntoUnknownValue(line), 'Cargo message'));
	const artifacts = readFinalRshellcheckBinaryArtifacts(events);
	const [artifact] = artifacts;
	if (artifact === undefined || artifacts.length !== 1) {
		throw new Error('Expected exactly one final rshellcheck binary artifact');
	}
	const outputDirectories = events
		.filter((event) => event['reason'] === 'build-script-executed' && event['package_id'] === artifact.packageId)
		.map((event) => event['out_dir']);
	const [outputDirectory] = outputDirectories;
	if (typeof outputDirectory !== 'string' || outputDirectories.length !== 1) {
		throw new Error('Expected exactly one matching asset producer');
	}
	const relative = path.relative(path.dirname(artifact.executable), outputDirectory);
	const payload = readFileSync(path.join(path.dirname(binaryPath), relative, 'release-assets.json'));
	const binaryData = readFileSync(binaryPath);
	const marker = computeLinkedBuildAssetMarker(
		payload,
		await computeReleaseBuildIdentityDigest(context),
		target,
		artifact.features,
	);
	if (countNonOverlappingOccurrences(binaryData, marker) !== 1) {
		throw new Error('Build asset producer does not match the linked binary');
	}
	const produced: unknown = parseJsonTextIntoUnknownValue(payload.toString('utf8'));
	if (!isJsonObjectRecord(produced)) {
		throw new Error('Invalid build asset payload');
	}
	const files: Record<string, JsonValue> = {};
	for (const [name, text] of Object.entries(produced)) {
		if (typeof text !== 'string') {
			throw new Error('Invalid build asset payload');
		}
		files[name] = { sha256: sha256HexDigest(Buffer.from(text, 'utf8')), text };
	}
	const metadata = await readReleaseSourceMetadata(context);
	const bundle: JsonObject = {
		binary_sha256: sha256HexDigest(binaryData),
		build: { ...releaseSourceMetadataAsJsonObject(metadata), target, features: [...artifact.features] },
		files,
		assets_sha256: sha256HexDigest(
			serializeJsonWithPythonJsonDumpsLayout(files, { kind: 'single-line-with-spaces', sortKeys: true }),
		),
	};
	// One atomic sidecar replaces a mutable multi-file profile-wide asset tree.
	// The binary hash rejects a concurrent/different final build before packing.
	const destination = releaseBuildAssetsManifestPath(binaryPath);
	const temporary = path.join(path.dirname(binaryPath), `.assets-${process.pid}-${Date.now()}.tmp`);
	try {
		writeFileSync(
			temporary,
			`${serializeJsonWithPythonJsonDumpsLayout(bundle, { kind: 'single-line-with-spaces', sortKeys: true })}\n`,
		);
		renameSync(temporary, destination);
	} finally {
		rmSync(temporary, { force: true });
	}
}

export function composeEmulatedSmokeTestCommand(
	target: ReleaseTargetTriple,
	binaryPath: string,
	entrypoint: string,
	...entrypointArguments: string[]
): [string, ...string[]] {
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
		entrypoint,
		`ghcr.io/cross-rs/${target}:${pinnedCrossToolVersion}`,
		...entrypointArguments,
		'/work/rshellcheck',
	];
}

const androidEmulatorArchitectureByTargetArchitecture: ReadonlyMap<string, string> = new Map([
	['aarch64', 'aarch64'],
	['armv7', 'arm'],
	['x86_64', 'x86_64'],
	['i686', 'i686'],
]);

export async function buildAndSmokeTestReleaseBinaryForTarget(
	context: ReleaseToolingContext,
	target: ReleaseTargetTriple,
): Promise<void> {
	const backend = findReleaseBuildTarget(target).backend;
	const environment: Record<string, string | undefined> = { ...context.environmentVariables };
	const environmentKey = target.toUpperCase().replaceAll('-', '_');
	if (backend === 'cross') {
		environment[`CROSS_TARGET_${environmentKey}_IMAGE`] = `ghcr.io/cross-rs/${target}:${pinnedCrossToolVersion}`;
	}
	if (backend === 'android') {
		const androidSdk = context.environmentVariables['ANDROID_HOME'];
		if (androidSdk === undefined) {
			throw new Error('ANDROID_HOME is not set');
		}
		const ndkToolchain = path.join(
			androidSdk,
			'ndk',
			pinnedAndroidNdkVersion,
			'toolchains/llvm/prebuilt/linux-x86_64/bin',
		);
		const clangTarget = target.replace('armv7-linux-androideabi', 'armv7a-linux-androideabi');
		const linker = path.join(ndkToolchain, `${clangTarget}${androidApiLevelOfReleaseBinaries}-clang`);
		if (!existsSync(linker) || !statSync(linker).isFile()) {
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
	environment['RSHELLCHECK_BUILD_IDENTITY'] = await computeReleaseBuildIdentityDigest(context);
	if (backend === 'cross') {
		environment['CROSS_BUILD_ENV_PASSTHROUGH'] = 'RSHELLCHECK_BUILD_IDENTITY';
	}
	const { standardOutput } = await runExternalProcessAndRequireSuccessfulExit(context.runExternalProcess, {
		commandArguments: [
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
		workingDirectory: context.repositoryRootDirectory,
		environmentVariables: environment,
		standardOutputHandling: 'capture',
		standardErrorHandling: 'capture',
	});
	const binaryPath = locateBuiltReleaseBinaryPath(context, target);
	verifyBinaryMatchesReleaseTarget(readFileSync(binaryPath), target);
	await exportBuildAssetsOfFinalCargoBuild(context, standardOutput.toString('utf8'), binaryPath, target);
	const expectedVersion = await readAgreedCliAndLibraryCargoVersion(context);
	if (backend === 'cargo' || target === 'x86_64-unknown-linux-musl' || target === 'i686-unknown-linux-musl') {
		await smokeTestReleaseBinaryCommand(context, [binaryPath], expectedVersion);
	} else if (target.includes('musl')) {
		// Invoke QEMU directly: old cross runners can drop CLI arguments on new Cargo.
		const emulator = target.startsWith('aarch64') ? 'qemu-aarch64' : 'qemu-arm';
		await smokeTestReleaseBinaryCommand(
			context,
			composeEmulatedSmokeTestCommand(target, binaryPath, `/usr/local/bin/${emulator}`),
			expectedVersion,
		);
	} else if (backend === 'android') {
		const emulatorArchitecture = androidEmulatorArchitectureByTargetArchitecture.get(target.split('-', 1)[0] ?? '');
		if (emulatorArchitecture === undefined) {
			throw new Error(`No Android emulator architecture for ${target}`);
		}
		await smokeTestReleaseBinaryCommand(
			context,
			composeEmulatedSmokeTestCommand(target, binaryPath, '/android-runner', emulatorArchitecture),
			expectedVersion,
		);
	}
}

interface ReleaseArchiveFile {
	readonly contents: Buffer;
	readonly permissionMode: number;
}

function requireBuildAssetsBundleShape(manifestText: string): {
	readonly binarySha256: unknown;
	readonly build: Readonly<Record<string, unknown>>;
	readonly files: Readonly<Record<string, unknown>>;
	readonly assetsSha256: unknown;
} {
	const bundle = requireJsonObjectRecord(parseJsonTextIntoUnknownValue(manifestText), 'Build assets manifest');
	return {
		binarySha256: bundle['binary_sha256'],
		build: requireJsonObjectRecord(bundle['build'], 'Build assets manifest build'),
		files: requireJsonObjectRecord(bundle['files'], 'Build assets manifest files'),
		assetsSha256: bundle['assets_sha256'],
	};
}

function serializeUnknownJsonForDigest(value: Readonly<Record<string, unknown>>): string {
	const converted: Record<string, JsonValue> = {};
	const toJsonValue = (item: unknown): JsonValue => {
		if (item === null || typeof item === 'boolean' || typeof item === 'number' || typeof item === 'string') {
			return item;
		}
		if (isArrayOfUnknownValues(item)) {
			return item.map(toJsonValue);
		}
		if (isJsonObjectRecord(item)) {
			const record: Record<string, JsonValue> = {};
			for (const [key, nested] of Object.entries(item)) {
				record[key] = toJsonValue(nested);
			}
			return record;
		}
		throw new TypeError('Build assets manifest holds a non-JSON value');
	};
	for (const [key, item] of Object.entries(value)) {
		converted[key] = toJsonValue(item);
	}
	return serializeJsonWithPythonJsonDumpsLayout(converted, { kind: 'single-line-with-spaces', sortKeys: true });
}

export interface PackReleaseArchiveOptions {
	readonly binaryPath?: string;
	readonly destinationDirectory?: string;
}

export async function packReleaseArchiveForTarget(
	context: ReleaseToolingContext,
	target: string,
	label: string,
	options: PackReleaseArchiveOptions = {},
): Promise<string> {
	const metadata = await readReleaseSourceMetadata(context);
	const binaryPath = options.binaryPath ?? locateBuiltReleaseBinaryPath(context, target);
	const destinationDirectory = options.destinationDirectory ?? path.join(context.repositoryRootDirectory, 'dist');
	const data = readFileSync(binaryPath);
	verifyBinaryMatchesReleaseTarget(data, target);
	const stem = `rshellcheck-${label}-${target}`;
	const sourceUrl = `https://github.com/kjanat/shellcheck-rs/blob/${metadata.commit}/.github`;
	const readme = readTextFileWithUniversalNewlinesLikePythonReadText(
		path.join(context.repositoryRootDirectory, '.github/release/README.md'),
	)
		.replaceAll('(../workflows/release.yml)', `(${sourceUrl}/workflows/release.yml)`)
		.replaceAll(
			'(release-binary-build-and-packaging-pipeline.ts)',
			`(${sourceUrl}/release/release-binary-build-and-packaging-pipeline.ts)`,
		);
	const files = new Map<string, ReleaseArchiveFile>([
		[path.basename(binaryPath), { contents: data, permissionMode: 0o755 }],
		['LICENSE.txt', {
			contents: readFileSync(path.join(context.repositoryRootDirectory, 'LICENSE')),
			permissionMode: 0o644,
		}],
		['README.md', { contents: Buffer.from(readme, 'utf8'), permissionMode: 0o644 }],
		[
			'BUILD.json',
			{
				contents: Buffer.from(
					`${
						serializeJsonWithPythonJsonDumpsLayout(
							{
								...releaseSourceMetadataAsJsonObject(metadata),
								...(await readPinnedUpstreamShellCheckRelease(context)),
								target,
								label,
								binary_sha256: sha256HexDigest(data),
							},
							{ kind: 'indented', indentation: 2, sortKeys: false },
						)
					}\n`,
					'utf8',
				),
				permissionMode: 0o644,
			},
		],
	]);
	const manifestPath = releaseBuildAssetsManifestPath(binaryPath);
	if (!existsSync(manifestPath) || !statSync(manifestPath).isFile()) {
		throw new Error(`Missing build assets manifest: ${manifestPath}`);
	}
	const bundle = requireBuildAssetsBundleShape(readFileSync(manifestPath, 'utf8'));
	if (bundle.binarySha256 !== sha256HexDigest(data)) {
		throw new Error('Build assets belong to another binary');
	}
	const expectedBuild: Record<string, string> = { ...releaseSourceMetadataAsJsonObject(metadata), target };
	for (const [key, value] of Object.entries(expectedBuild)) {
		if (bundle.build[key] !== value) {
			throw new Error('Build assets belong to another build');
		}
	}
	if (bundle.assetsSha256 !== sha256HexDigest(serializeUnknownJsonForDigest(bundle.files))) {
		throw new Error('Build assets inventory checksum mismatch');
	}
	const assetNames = Object.keys(bundle.files).sort(comparePythonStringsByCodePoint);
	for (const name of assetNames) {
		const asset = requireJsonObjectRecord(bundle.files[name], `Build asset ${name}`);
		if (
			name === ''
			|| name.includes('\\')
			|| path.isAbsolute(name)
			|| name.split('/').some((part) => part === '' || part === '.' || part === '..')
		) {
			throw new Error(`Invalid build asset path: ${name}`);
		}
		if (files.has(name)) {
			throw new Error(`Build asset conflicts with archive member: ${name}`);
		}
		const contents = Buffer.from(requireStringPropertyOfJsonObject(asset, 'text', `Build asset ${name}`), 'utf8');
		if (sha256HexDigest(contents) !== asset['sha256']) {
			throw new Error(`Build asset checksum mismatch: ${name}`);
		}
		files.set(name, { contents, permissionMode: 0o644 });
	}
	mkdirSync(destinationDirectory, { recursive: true });
	const archivePath = path.join(destinationDirectory, composeReleaseArchiveFileName(label, target));
	const epoch = Number.parseInt(
		await runGitAndCaptureTrimmedOutput(context, ['show', '-s', '--format=%ct', 'HEAD']),
		10,
	);
	const sortedFiles = [...files.entries()].sort(([left], [right]) => comparePythonStringsByCodePoint(left, right));
	if (archivePath.endsWith('.zip')) {
		writeFileSync(
			archivePath,
			createZipArchiveBytesLikePythonZipfile(
				sortedFiles.map(([name, file]) => ({
					memberPath: `${stem}/${name}`,
					contents: file.contents,
					unixPermissionAndTypeBits: 0o100000 | file.permissionMode,
				})),
			),
		);
	} else {
		writeFileSync(
			archivePath,
			compressWithGzipHeaderLikePythonGzipFile(
				createTarArchiveBytesLikePythonTarfile(
					sortedFiles.map(([name, file]) => ({
						kind: 'regular-file',
						memberPath: `${stem}/${name}`,
						contents: file.contents,
						permissionMode: file.permissionMode,
						modificationTimeInSeconds: epoch,
					})),
				),
				epoch,
			),
		);
	}
	return archivePath;
}

function describeStringSetLikePython(values: readonly string[]): string {
	if (values.length === 0) {
		return 'set()';
	}
	return `{${values.map((value) => `'${value}'`).join(', ')}}`;
}

export function readBuildJsonAndBinaryOfReleaseArchive(
	archivePath: string,
	label: string,
	target: ReleaseTargetTriple,
): { readonly buildJson: Buffer; readonly binary: Buffer } {
	const prefix = `rshellcheck-${label}-${target}/`;
	const binaryName = releaseBinaryFileName(target);
	const archive = readFileSync(archivePath);
	if (archivePath.endsWith('.zip')) {
		const members = readZipArchiveMembers(archive);
		return {
			buildJson: readNamedMemberOfZipArchive(members, `${prefix}BUILD.json`),
			binary: readNamedMemberOfZipArchive(members, prefix + binaryName),
		};
	}
	const members = readTarArchiveMembers(archive);
	return {
		buildJson: readRegularFileMemberOfTarArchive(members, `${prefix}BUILD.json`),
		binary: readRegularFileMemberOfTarArchive(members, prefix + binaryName),
	};
}

/** Check every target and source identity before making the release payload. */
export async function assembleCompleteReleasePayload(
	context: ReleaseToolingContext,
	label: string,
	destinationDirectory = path.join(context.repositoryRootDirectory, 'dist'),
): Promise<string[]> {
	const metadata = await readReleaseSourceMetadata(context);
	const expected = new Set(releaseBuildTargets.map(({ target }) => composeReleaseArchiveFileName(label, target)));
	const actual = new Set(readdirSync(destinationDirectory));
	const missing = [...expected].filter((name) => !actual.has(name)).sort(comparePythonStringsByCodePoint);
	const unexpected = [...actual].filter((name) => !expected.has(name)).sort(comparePythonStringsByCodePoint);
	if (missing.length > 0 || unexpected.length > 0) {
		throw new Error(
			`Incomplete release: missing=${describeStringSetLikePython(missing)}, unexpected=${
				describeStringSetLikePython(unexpected)
			}`,
		);
	}
	for (const { target } of releaseBuildTargets) {
		const archiveName = composeReleaseArchiveFileName(label, target);
		const { buildJson, binary } = readBuildJsonAndBinaryOfReleaseArchive(
			path.join(destinationDirectory, archiveName),
			label,
			target,
		);
		const buildMetadata: unknown = parseJsonTextIntoUnknownValue(buildJson.toString('utf8'));
		if (!isJsonObjectRecord(buildMetadata)) {
			throw new TypeError(`${archiveName}: BUILD.json is not an object`);
		}
		const expectedFields: Record<string, string> = {
			...releaseSourceMetadataAsJsonObject(metadata),
			label,
			target,
			binary_sha256: sha256HexDigest(binary),
		};
		for (const [key, value] of Object.entries(expectedFields)) {
			if (buildMetadata[key] !== value) {
				throw new Error(`${archiveName}: mismatched ${key}`);
			}
		}
		verifyBinaryMatchesReleaseTarget(binary, target);
	}
	const sourceArchiveName = `rshellcheck-${label}-source.tar.gz`;
	await runExternalProcessAndRequireSuccessfulExit(context.runExternalProcess, {
		commandArguments: [
			'git',
			'archive',
			'--format=tar.gz',
			`--prefix=rshellcheck-${label}/`,
			`--output=${path.resolve(destinationDirectory, sourceArchiveName)}`,
			'HEAD',
		],
		workingDirectory: context.repositoryRootDirectory,
		environmentVariables: context.environmentVariables,
		standardOutputHandling: 'capture',
		standardErrorHandling: 'capture',
	});
	const assets = [...expected, sourceArchiveName].sort(comparePythonStringsByCodePoint);
	writeFileSync(
		path.join(destinationDirectory, 'SHA256SUMS'),
		assets
			.map((name) => `${sha256HexDigest(readFileSync(path.join(destinationDirectory, name)))}  ${name}\n`)
			.join(''),
		'utf8',
	);
	return assets;
}

const commandLineUsage =
	'usage: release-binary-build-and-packaging-pipeline.ts {plan,build,smoke,pack,assemble} [--target TARGET] [--label LABEL]';

function exitWithCommandLineUsageError(message: string): never {
	process.stderr.write(`${commandLineUsage}\nrelease-binary-build-and-packaging-pipeline.ts: error: ${message}\n`);
	process.exit(2);
}

export async function runReleaseBinaryPipelineCommandLine(commandLineArguments: readonly string[]): Promise<void> {
	const { values, positionals } = parseArgs({
		args: [...commandLineArguments],
		options: { target: { type: 'string' }, label: { type: 'string' } },
		allowPositionals: true,
		strict: true,
	});
	const [command, ...unexpectedPositionals] = positionals;
	if (
		command === undefined
		|| unexpectedPositionals.length > 0
		|| !['plan', 'build', 'smoke', 'pack', 'assemble'].includes(command)
	) {
		exitWithCommandLineUsageError('the command must be one of plan, build, smoke, pack, assemble');
	}
	const requestedTarget = values.target;
	if (requestedTarget !== undefined && !isSupportedReleaseTargetTriple(requestedTarget)) {
		exitWithCommandLineUsageError(`argument --target: invalid choice: '${requestedTarget}'`);
	}
	const target = requestedTarget;
	const label = values.label;
	const context = createReleaseToolingContextForThisCheckout();
	if (command === 'plan') {
		const plan = await planReleaseFromGitReferenceAndEvent(
			context,
			context.environmentVariables['GITHUB_REF'] ?? '',
			context.environmentVariables['GITHUB_EVENT_NAME'] ?? '',
		);
		process.stdout.write(
			`${
				serializeJsonWithPythonJsonDumpsLayout(releasePlanAsJsonObject(plan), {
					kind: 'indented',
					indentation: 2,
					sortKeys: false,
				})
			}\n`,
		);
		const gitHubOutput = context.environmentVariables['GITHUB_OUTPUT'] ?? '';
		if (gitHubOutput !== '') {
			appendFileSync(gitHubOutput, formatReleasePlanAsGitHubStepOutputLines(plan), 'utf8');
		}
	} else if (command === 'build' && target !== undefined) {
		await buildAndSmokeTestReleaseBinaryForTarget(context, target);
	} else if (command === 'smoke' && target !== undefined) {
		const binaryPath = locateBuiltReleaseBinaryPath(context, target);
		verifyBinaryMatchesReleaseTarget(readFileSync(binaryPath), target);
		await smokeTestReleaseBinaryCommand(context, [binaryPath], await readAgreedCliAndLibraryCargoVersion(context));
	} else if (command === 'pack' && target !== undefined && label !== undefined) {
		await packReleaseArchiveForTarget(context, target, label);
	} else if (command === 'assemble' && label !== undefined) {
		await assembleCompleteReleasePayload(context, label);
	} else {
		exitWithCommandLineUsageError(
			'build and smoke need --target; pack needs --target and --label; assemble needs --label',
		);
	}
}

if (import.meta.main) {
	await runReleaseBinaryPipelineCommandLine(process.argv.slice(2));
}
