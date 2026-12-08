/**
 * Package the verified release binaries for npm without install-time
 * downloads: one package per platform and the `@kjanat/rshellcheck` launcher.
 *
 * Command line: `node native-cli-npm-platform-packages.ts build|verify|test
 * DIRECTORY [--label LABEL]`.
 */
import { chmodSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { parseArgs } from 'node:util';

import {
	createReleaseToolingContextForThisCheckout,
	type ReleaseToolingContext,
	runExternalProcessAndRequireSuccessfulExit,
} from './external-process-execution.ts';
import {
	isArrayOfUnknownValues,
	isJsonObjectRecord,
	type JsonObject,
	type JsonValue,
	parseJsonTextIntoUnknownValue,
	requireJsonArray,
	requireJsonObjectRecord,
	requireJsonObjectValue,
	requireJsonValue,
	requireStringPropertyOfJsonObject,
	serializeJsonWithPythonJsonDumpsLayout,
} from './json-values-with-python-compatible-serialization.ts';
import {
	composeReleaseArchiveFileName,
	isSupportedReleaseTargetTriple,
	readReleaseSourceMetadata,
	releaseBuildTargets,
	releaseSourceMetadataAsJsonObject,
	type ReleaseTargetTriple,
	runGitAndCaptureTrimmedOutput,
	sha256HexDigest,
	verifyBinaryMatchesReleaseTarget,
} from './release-binary-build-and-packaging-pipeline.ts';
import { readUniqueRegularFileMembersOfArchive, requireArchiveMember } from './tar-gzip-and-zip-archive-formats.ts';
import { copyFilePreservingModeAndTimestamps, isBareFileName } from './wasm-binding-npm-and-python-distributions.ts';

export const nativeNpmPackageManifestFileName = 'native-packages.json';
export const nativeNpmLauncherPackageName = '@kjanat/rshellcheck';

export interface NativeNpmPackageArchive {
	readonly file: string;
	readonly sha256: string;
}

export interface NativeNpmPackageRecord {
	readonly sourceIdentity: Readonly<Record<string, unknown>>;
	readonly version: unknown;
	readonly packages: readonly NativeNpmPackageArchive[];
}

function nativeNpmPackageSourceDirectory(context: ReleaseToolingContext): string {
	return path.join(context.repositoryRootDirectory, 'bindings/native/npm');
}

export function loadNativeNpmPackageRecord(directory: string): NativeNpmPackageRecord {
	const description = nativeNpmPackageManifestFileName;
	const record = requireJsonObjectRecord(
		parseJsonTextIntoUnknownValue(readFileSync(path.join(directory, description), 'utf8')),
		description,
	);
	return {
		sourceIdentity: record,
		version: record['version'],
		packages: requireJsonArray(record['packages'], `${description} packages`).map((entry) => {
			const archive = requireJsonObjectRecord(entry, `${description} package`);
			return {
				file: requireStringPropertyOfJsonObject(archive, 'file', description),
				sha256: requireStringPropertyOfJsonObject(archive, 'sha256', description),
			};
		}),
	};
}

/** `bindings/native/npm/platforms.json`: npm `os-cpu` key to release target. */
export function readNativeNpmPlatformTargets(context: ReleaseToolingContext): Map<string, ReleaseTargetTriple> {
	const platforms = requireJsonObjectRecord(
		parseJsonTextIntoUnknownValue(
			readFileSync(path.join(nativeNpmPackageSourceDirectory(context), 'platforms.json'), 'utf8'),
		),
		'platforms.json',
	);
	const targets = new Map<string, ReleaseTargetTriple>();
	for (const [key, target] of Object.entries(platforms)) {
		if (typeof target !== 'string' || !isSupportedReleaseTargetTriple(target)) {
			throw new Error('npm platforms must cover exactly the release targets');
		}
		targets.set(key, target);
	}
	const covered = new Set(targets.values());
	if (
		covered.size !== releaseBuildTargets.length || releaseBuildTargets.some(({ target }) => !covered.has(target))
	) {
		throw new Error('npm platforms must cover exactly the release targets');
	}
	return targets;
}

/** Runs `npm pack --json` in `stageDirectory` and records the one archive it writes. */
export async function packNpmPackageStage(
	context: ReleaseToolingContext,
	stageDirectory: string,
	destinationDirectory: string,
): Promise<NativeNpmPackageArchive> {
	const { standardOutput } = await runExternalProcessAndRequireSuccessfulExit(context.runExternalProcess, {
		commandArguments: ['npm', 'pack', '--json', '--ignore-scripts', '--pack-destination', destinationDirectory],
		workingDirectory: stageDirectory,
		environmentVariables: context.environmentVariables,
		standardOutputHandling: 'capture',
		standardErrorHandling: 'inherit',
	});
	const packed: unknown = parseJsonTextIntoUnknownValue(standardOutput.toString('utf8'));
	// npm 12 keys each packed archive by package name; npm 11 prints a list.
	let archives: readonly unknown[];
	if (isArrayOfUnknownValues(packed)) {
		archives = packed;
	} else if (isJsonObjectRecord(packed)) {
		archives = Object.values(packed);
	} else {
		throw new TypeError('npm pack --json printed neither a list nor an object');
	}
	const [archive] = archives;
	if (archive === undefined || archives.length !== 1) {
		throw new Error('npm pack must write exactly one archive');
	}
	const file = requireStringPropertyOfJsonObject(
		requireJsonObjectRecord(archive, 'npm pack archive'),
		'filename',
		'npm pack archive',
	);
	return { file, sha256: sha256HexDigest(readFileSync(path.join(destinationDirectory, file))) };
}

function readPackageManifestOfNpmArchive(members: ReadonlyMap<string, Buffer>): Readonly<Record<string, unknown>> {
	return requireJsonObjectRecord(
		parseJsonTextIntoUnknownValue(requireArchiveMember(members, 'package/package.json').toString('utf8')),
		'package/package.json',
	);
}

export async function buildNativeNpmPackages(
	context: ReleaseToolingContext,
	requestedDirectory: string,
	label: string,
): Promise<void> {
	const directory = path.resolve(requestedDirectory);
	const metadata = await readReleaseSourceMetadata(context);
	const source = nativeNpmPackageSourceDirectory(context);
	const launcherManifestValue = requireJsonValue(
		parseJsonTextIntoUnknownValue(readFileSync(path.join(source, 'package.json'), 'utf8')),
		'bindings/native/npm/package.json',
	);
	const launcherManifest: Record<string, JsonValue> = {
		...requireJsonObjectValue(launcherManifestValue, 'bindings/native/npm/package.json'),
	};
	if (launcherManifest['version'] !== metadata.version) {
		throw new Error('Native npm and Rust versions must agree');
	}
	const license = launcherManifest['license'];
	const repository = launcherManifest['repository'];
	if (license === undefined || repository === undefined) {
		throw new Error('bindings/native/npm/package.json lacks a license or repository');
	}
	const records: NativeNpmPackageArchive[] = [];
	const dependencies: Record<string, JsonValue> = {};
	for (const [key, target] of readNativeNpmPlatformTargets(context)) {
		const members = readUniqueRegularFileMembersOfArchive(
			path.join(directory, composeReleaseArchiveFileName(label, target)),
		);
		const prefix = `rshellcheck-${label}-${target}/`;
		const binaryName = key.startsWith('win32-') ? 'rshellcheck.exe' : 'rshellcheck';
		const data = requireArchiveMember(members, prefix + binaryName);
		const buildJson = requireArchiveMember(members, `${prefix}BUILD.json`);
		const buildMetadata = requireJsonObjectRecord(
			parseJsonTextIntoUnknownValue(buildJson.toString('utf8')),
			'BUILD.json',
		);
		const expected: Record<string, string> = {
			...releaseSourceMetadataAsJsonObject(metadata),
			label,
			target,
			binary_sha256: sha256HexDigest(data),
		};
		if (Object.entries(expected).some(([field, value]) => buildMetadata[field] !== value)) {
			throw new Error(`Wrong binary source identity: ${target}`);
		}
		verifyBinaryMatchesReleaseTarget(data, target);
		const name = `@rshellcheck/rshellcheck-${key}`;
		dependencies[name] = metadata.version;
		const keyParts = key.split('-');
		const [platform, architecture] = keyParts;
		if (platform === undefined || architecture === undefined || keyParts.length !== 2) {
			throw new Error(`npm platform key must be os-cpu: ${key}`);
		}
		const stage = mkdtempSync(path.join(tmpdir(), 'rshellcheck-native-npm-'));
		try {
			mkdirSync(path.join(stage, 'bin'));
			const executable = path.join(stage, 'bin', binaryName);
			writeFileSync(executable, data);
			chmodSync(executable, 0o755);
			copyFilePreservingModeAndTimestamps(
				path.join(context.repositoryRootDirectory, 'LICENSE'),
				path.join(stage, 'LICENSE'),
			);
			writeFileSync(path.join(stage, 'BUILD.json'), buildJson);
			writeFileSync(
				path.join(stage, 'README.md'),
				`# ${name}\n\nPlatform binary for @kjanat/rshellcheck. Install the main package.\n`,
			);
			const platformManifest: JsonObject = {
				name,
				version: metadata.version,
				os: [platform],
				cpu: [architecture],
				license,
				repository,
				publishConfig: { access: 'public' },
				files: ['bin', 'BUILD.json', 'LICENSE', 'README.md'],
			};
			writeFileSync(
				path.join(stage, 'package.json'),
				serializeJsonWithPythonJsonDumpsLayout(platformManifest, { kind: 'single-line-with-spaces', sortKeys: false }),
			);
			records.push(await packNpmPackageStage(context, stage, directory));
		} finally {
			rmSync(stage, { recursive: true, force: true });
		}
	}
	const launcherStage = mkdtempSync(path.join(tmpdir(), 'rshellcheck-native-npm-launcher-'));
	try {
		for (const name of ['bin.mjs', 'index.mjs', 'platforms.json', 'README.md']) {
			copyFilePreservingModeAndTimestamps(path.join(source, name), path.join(launcherStage, name));
		}
		copyFilePreservingModeAndTimestamps(
			path.join(context.repositoryRootDirectory, 'LICENSE'),
			path.join(launcherStage, 'LICENSE'),
		);
		chmodSync(path.join(launcherStage, 'bin.mjs'), 0o755);
		launcherManifest['optionalDependencies'] = dependencies;
		writeFileSync(
			path.join(launcherStage, 'package.json'),
			serializeJsonWithPythonJsonDumpsLayout(launcherManifest, { kind: 'single-line-with-spaces', sortKeys: false }),
		);
		records.push(await packNpmPackageStage(context, launcherStage, directory));
	} finally {
		rmSync(launcherStage, { recursive: true, force: true });
	}
	writeFileSync(
		path.join(directory, nativeNpmPackageManifestFileName),
		`${
			serializeJsonWithPythonJsonDumpsLayout(
				{
					...releaseSourceMetadataAsJsonObject(metadata),
					packaging_commit: await runGitAndCaptureTrimmedOutput(context, ['rev-parse', 'HEAD']),
					packages: records.map((record) => ({ file: record.file, sha256: record.sha256 })),
				},
				{ kind: 'indented', indentation: 2, sortKeys: false },
			)
		}\n`,
	);
	await verifyNativeNpmPackages(context, directory);
}

export async function verifyNativeNpmPackages(context: ReleaseToolingContext, directory: string): Promise<void> {
	const record = loadNativeNpmPackageRecord(directory);
	const metadata = releaseSourceMetadataAsJsonObject(await readReleaseSourceMetadata(context));
	if (Object.entries(metadata).some(([key, value]) => record.sourceIdentity[key] !== value)) {
		throw new Error('Native npm packages are from another source revision');
	}
	const expected = new Set([
		...[...readNativeNpmPlatformTargets(context).keys()].map((key) => `@rshellcheck/rshellcheck-${key}`),
		nativeNpmLauncherPackageName,
	]);
	const actual = new Set<string>();
	const projectLicense = readFileSync(path.join(context.repositoryRootDirectory, 'LICENSE'));
	for (const archive of record.packages) {
		const name = archive.file;
		if (!isBareFileName(name)) {
			throw new Error('Invalid package filename');
		}
		const archivePath = path.join(directory, name);
		if (sha256HexDigest(readFileSync(archivePath)) !== archive.sha256) {
			throw new Error(`Package checksum mismatch: ${name}`);
		}
		const members = readUniqueRegularFileMembersOfArchive(archivePath);
		const manifest = readPackageManifestOfNpmArchive(members);
		const packageName = manifest['name'];
		if (manifest['version'] !== record.version || typeof packageName !== 'string' || actual.has(packageName)) {
			throw new Error('Wrong version or duplicate npm package');
		}
		actual.add(packageName);
		if (!requireArchiveMember(members, 'package/LICENSE').equals(projectLicense)) {
			throw new Error('Missing project license');
		}
	}
	if (actual.size !== expected.size || [...expected].some((name) => !actual.has(name))) {
		throw new Error('Incomplete native npm packages');
	}
}

export function readNpmPackageNameOfArchive(archivePath: string): string {
	const manifest = readPackageManifestOfNpmArchive(readUniqueRegularFileMembersOfArchive(archivePath));
	return requireStringPropertyOfJsonObject(manifest, 'name', `${path.basename(archivePath)} package.json`);
}

export async function installAndTestNativeNpmPackagesWithoutInstallScripts(
	context: ReleaseToolingContext,
	requestedDirectory: string,
): Promise<void> {
	const directory = path.resolve(requestedDirectory);
	await verifyNativeNpmPackages(context, directory);
	const key = `${process.platform}-${process.arch}`;
	if (!readNativeNpmPlatformTargets(context).has(key)) {
		throw new Error(`Cannot test native npm installation on ${key}`);
	}
	const archiveByPackageName = new Map(
		loadNativeNpmPackageRecord(directory).packages.map((archive) => {
			const archivePath = path.join(directory, archive.file);
			return [readNpmPackageNameOfArchive(archivePath), archivePath] as const;
		}),
	);
	const launcher = archiveByPackageName.get(nativeNpmLauncherPackageName);
	const platformPackage = archiveByPackageName.get(`@rshellcheck/rshellcheck-${key}`);
	if (launcher === undefined || platformPackage === undefined) {
		throw new Error(`Missing the launcher or the ${key} package`);
	}
	const installationRoot = mkdtempSync(path.join(tmpdir(), 'rshellcheck-native-npm-install-'));
	try {
		await runExternalProcessAndRequireSuccessfulExit(context.runExternalProcess, {
			commandArguments: [
				'npm',
				'install',
				'--ignore-scripts',
				'--offline',
				'--no-audit',
				'--no-fund',
				launcher,
				platformPackage,
			],
			workingDirectory: installationRoot,
			environmentVariables: context.environmentVariables,
			standardOutputHandling: 'inherit',
			standardErrorHandling: 'inherit',
		});
		const executable = path.join(installationRoot, 'node_modules/@kjanat/rshellcheck/bin.mjs');
		await runExternalProcessAndRequireSuccessfulExit(context.runExternalProcess, {
			commandArguments: ['node', executable, '--version'],
			workingDirectory: context.repositoryRootDirectory,
			environmentVariables: context.environmentVariables,
			standardOutputHandling: 'inherit',
			standardErrorHandling: 'inherit',
		});
		for (const [script, expectedExitCode] of [['#!/bin/sh\ntrue\n', 0], ['#!/bin/sh\necho $x\n', 1]] as const) {
			const outcome = await context.runExternalProcess({
				commandArguments: ['node', executable, '--norc', '-f', 'quiet', '-'],
				standardInput: Buffer.from(script, 'utf8'),
				workingDirectory: context.repositoryRootDirectory,
				environmentVariables: context.environmentVariables,
				standardOutputHandling: 'inherit',
				standardErrorHandling: 'inherit',
			});
			const exitCode = outcome.kind === 'exited' ? outcome.exitCode : outcome.kind;
			if (exitCode !== expectedExitCode) {
				throw new Error(`CLI returned ${exitCode}, expected ${expectedExitCode}`);
			}
		}
	} finally {
		rmSync(installationRoot, { recursive: true, force: true });
	}
}

const commandLineUsage = 'usage: native-cli-npm-platform-packages.ts {build,verify,test} directory [--label LABEL]';

export async function runNativeNpmPackagesCommandLine(commandLineArguments: readonly string[]): Promise<void> {
	const { values, positionals } = parseArgs({
		args: [...commandLineArguments],
		options: { label: { type: 'string' } },
		allowPositionals: true,
		strict: true,
	});
	const [command, directory, ...unexpected] = positionals;
	if (directory === undefined || unexpected.length > 0) {
		process.stderr.write(`${commandLineUsage}\n`);
		process.exit(2);
	}
	const context = createReleaseToolingContextForThisCheckout();
	if (command === 'build') {
		if (values.label === undefined || values.label === '') {
			process.stderr.write(`${commandLineUsage}\nbuild requires --label\n`);
			process.exit(2);
		}
		await buildNativeNpmPackages(context, directory, values.label);
	} else if (command === 'verify') {
		await verifyNativeNpmPackages(context, directory);
	} else if (command === 'test') {
		await installAndTestNativeNpmPackagesWithoutInstallScripts(context, directory);
	} else {
		process.stderr.write(`${commandLineUsage}\n`);
		process.exit(2);
	}
}

if (import.meta.main) {
	await runNativeNpmPackagesCommandLine(process.argv.slice(2));
}
