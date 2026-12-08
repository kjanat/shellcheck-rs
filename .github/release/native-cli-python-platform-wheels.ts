/**
 * Package released native executables as installable platform wheels.
 *
 * Command line: `node native-cli-python-platform-wheels.ts
 * build|verify|test|publish DIRECTORY [--label LABEL]`.
 */
import { createHash } from 'node:crypto';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { machine, tmpdir, type } from 'node:os';
import path from 'node:path';
import { parseArgs } from 'node:util';

import {
	createReleaseToolingContextForThisCheckout,
	type ReleaseToolingContext,
	runExternalProcessAndRequireSuccessfulExit,
} from './external-process-execution.ts';
import {
	parseJsonTextIntoUnknownValue,
	requireJsonArray,
	requireJsonObjectRecord,
	requireStringPropertyOfJsonObject,
	serializeJsonWithPythonJsonDumpsLayout,
} from './json-values-with-python-compatible-serialization.ts';
import {
	livePypiVerificationDependencies,
	type PypiVerificationDependencies,
	verifyPypiReleaseFilesCarryExpectedSha256Digests,
} from './registry-visibility-verification-with-bounded-retries.ts';
import {
	composeReleaseArchiveFileName,
	isSupportedReleaseTargetTriple,
	readReleaseSourceMetadata,
	readStringAtTomlKeyPath,
	readTextFileWithUniversalNewlinesLikePythonReadText,
	releaseBinaryFileName,
	releaseSourceMetadataAsJsonObject,
	type ReleaseTargetTriple,
	runGitAndCaptureTrimmedOutput,
	sha256HexDigest,
	smokeTestReleaseBinaryCommand,
	verifyBinaryMatchesReleaseTarget,
} from './release-binary-build-and-packaging-pipeline.ts';
import {
	createZipArchiveBytesLikePythonZipfile,
	readUniqueRegularFileMembersOfArchive,
	requireArchiveMember,
} from './tar-gzip-and-zip-archive-formats.ts';
import { isBareFileName } from './wasm-binding-npm-and-python-distributions.ts';

export const nativeWheelManifestFileName = 'native-wheels.json';

/** Wheel platform tags per target; macOS tags come from the binary's deployment minimum. */
export const nativeWheelPlatformTagsByTarget: ReadonlyMap<ReleaseTargetTriple, readonly string[]> = new Map([
	['x86_64-pc-windows-msvc', ['win_amd64']],
	['i686-pc-windows-msvc', ['win32']],
	['aarch64-pc-windows-msvc', ['win_arm64']],
	['x86_64-apple-darwin', []],
	['aarch64-apple-darwin', []],
	['x86_64-unknown-linux-musl', ['manylinux_2_17_x86_64', 'musllinux_1_1_x86_64']],
	['i686-unknown-linux-musl', ['manylinux_2_17_i686', 'musllinux_1_1_i686']],
	['aarch64-unknown-linux-musl', ['manylinux_2_17_aarch64', 'musllinux_1_1_aarch64']],
	['armv7-unknown-linux-musleabihf', ['manylinux_2_17_armv7l', 'musllinux_1_1_armv7l']],
]);

export interface NativeWheel {
	readonly name: string;
	readonly sha256: string;
	readonly target: ReleaseTargetTriple;
	readonly platform: string;
}

export interface NativeWheelRecord {
	readonly version: string;
	readonly commit: string;
	readonly packages: readonly NativeWheel[];
}

export function loadNativeWheelRecord(directory: string): NativeWheelRecord {
	const description = nativeWheelManifestFileName;
	const record = requireJsonObjectRecord(
		parseJsonTextIntoUnknownValue(readFileSync(path.join(directory, description), 'utf8')),
		description,
	);
	return {
		version: requireStringPropertyOfJsonObject(record, 'version', description),
		commit: requireStringPropertyOfJsonObject(record, 'commit', description),
		packages: requireJsonArray(record['packages'], `${description} packages`).map((entry) => {
			const wheel = requireJsonObjectRecord(entry, `${description} package`);
			const target = requireStringPropertyOfJsonObject(wheel, 'target', description);
			if (!isSupportedReleaseTargetTriple(target)) {
				throw new Error('Incomplete native wheel set');
			}
			return {
				name: requireStringPropertyOfJsonObject(wheel, 'name', description),
				sha256: requireStringPropertyOfJsonObject(wheel, 'sha256', description),
				target,
				platform: requireStringPropertyOfJsonObject(wheel, 'platform', description),
			};
		}),
	};
}

function nativeWheelSourceDirectory(context: ReleaseToolingContext): string {
	return path.join(context.repositoryRootDirectory, 'bindings/native/python');
}

export function readMacosWheelPlatformTag(data: Buffer, target: ReleaseTargetTriple): string {
	if (data.length < 32 || !data.subarray(0, 4).equals(Buffer.from([0xcf, 0xfa, 0xed, 0xfe]))) {
		throw new Error('Expected 64-bit Mach-O');
	}
	let offset = 32;
	let version: number | undefined;
	const commandCount = data.readUInt32LE(16);
	for (let index = 0; index < commandCount; index += 1) {
		const command = data.readUInt32LE(offset);
		const size = data.readUInt32LE(offset + 4);
		if (size < 8 || offset + size > data.length) {
			throw new Error('Invalid Mach-O load command');
		}
		if (command === 0x32 && size >= 24) {
			const system = data.readUInt32LE(offset + 8);
			const minimum = data.readUInt32LE(offset + 12);
			if (system === 1) {
				version = minimum;
				break;
			}
		} else if (command === 0x24 && size >= 16) {
			version = data.readUInt32LE(offset + 8);
		}
		offset += size;
	}
	if (version === undefined) {
		throw new Error('Missing macOS deployment minimum');
	}
	const major = Math.floor(version / 0x10000);
	const minor = Math.floor(version / 0x100) % 256;
	if (major >= 11 && minor !== 0) {
		throw new Error('Cannot represent macOS minor minimum in a wheel tag');
	}
	const architecture = target.startsWith('aarch64') ? 'arm64' : 'x86_64';
	return `macosx_${major}_${minor}_${architecture}`;
}

function urlSafeBase64Sha256WithoutPadding(data: Uint8Array): string {
	return createHash('sha256').update(data).digest('base64url');
}

export interface NativeWheelInputs {
	readonly version: string;
	readonly target: ReleaseTargetTriple;
	readonly platformTag: string;
	readonly binary: Buffer;
	readonly licenseText: Buffer;
	readonly buildInformation: Buffer;
}

export function writeNativeCliPlatformWheel(
	context: ReleaseToolingContext,
	directory: string,
	inputs: NativeWheelInputs,
): NativeWheel {
	const source = nativeWheelSourceDirectory(context);
	const distributionInformation = `rshellcheck-${inputs.version}.dist-info`;
	const metadataText = [
		'Metadata-Version: 2.4',
		'Name: rshellcheck',
		`Version: ${inputs.version}`,
		'Summary: Native Rust ShellCheck command-line tool',
		'Requires-Python: >=3.12',
		'License-Expression: GPL-3.0-or-later',
		'License-File: LICENSE.txt',
		'Project-URL: Repository, https://github.com/kjanat/shellcheck-rs',
		'Description-Content-Type: text/markdown',
		'',
		readTextFileWithUniversalNewlinesLikePythonReadText(path.join(source, 'README.md')),
	].join('\n');
	const files = new Map<string, Buffer>([
		['rshellcheck/__init__.py', readFileSync(path.join(source, 'rshellcheck/__init__.py'))],
		[`rshellcheck/bin/${releaseBinaryFileName(inputs.target)}`, inputs.binary],
		['rshellcheck/BUILD.json', inputs.buildInformation],
		[`${distributionInformation}/licenses/LICENSE.txt`, inputs.licenseText],
		[`${distributionInformation}/METADATA`, Buffer.from(metadataText, 'utf8')],
		[
			`${distributionInformation}/WHEEL`,
			Buffer.from(
				`Wheel-Version: 1.0\nGenerator: rshellcheck-release\nRoot-Is-Purelib: false\nTag: py3-none-${inputs.platformTag}\n`,
				'utf8',
			),
		],
		[`${distributionInformation}/entry_points.txt`, Buffer.from('[console_scripts]\nrshellcheck = rshellcheck:main\n')],
	]);
	const recordPath = `${distributionInformation}/RECORD`;
	files.set(
		recordPath,
		Buffer.from(
			`${
				[...files]
					.map(([name, data]) => `${name},sha256=${urlSafeBase64Sha256WithoutPadding(data)},${data.length}\n`)
					.join('')
			}${recordPath},,\n`,
			'utf8',
		),
	);
	const name = `rshellcheck-${inputs.version}-py3-none-${inputs.platformTag}.whl`;
	writeFileSync(
		path.join(directory, name),
		createZipArchiveBytesLikePythonZipfile(
			[...files].map(([memberPath, contents]) => ({
				memberPath,
				contents,
				unixPermissionAndTypeBits: memberPath.includes('/bin/') ? 0o100755 : 0o100644,
			})),
		),
	);
	return {
		name,
		sha256: sha256HexDigest(readFileSync(path.join(directory, name))),
		target: inputs.target,
		platform: inputs.platformTag,
	};
}

export async function buildNativeCliPlatformWheels(
	context: ReleaseToolingContext,
	directory: string,
	label: string,
): Promise<void> {
	const metadata = await readReleaseSourceMetadata(context);
	const version = metadata.version;
	if (!/^\d+\.\d+\.\d+$/u.test(version)) {
		throw new Error('Native wheels require a stable release version');
	}
	const projectVersion = readStringAtTomlKeyPath(
		readTextFileWithUniversalNewlinesLikePythonReadText(
			path.join(nativeWheelSourceDirectory(context), 'pyproject.toml'),
		),
		['project', 'version'],
		'bindings/native/python/pyproject.toml',
	);
	if (projectVersion !== version) {
		throw new Error('Native Python and Rust versions must agree');
	}
	const wheels: NativeWheel[] = [];
	for (const [target, configuredTags] of nativeWheelPlatformTagsByTarget) {
		const members = readUniqueRegularFileMembersOfArchive(
			path.join(directory, composeReleaseArchiveFileName(label, target)),
		);
		const prefix = `rshellcheck-${label}-${target}/`;
		const binary = requireArchiveMember(members, prefix + releaseBinaryFileName(target));
		const buildInformation = requireArchiveMember(members, `${prefix}BUILD.json`);
		const actual = requireJsonObjectRecord(
			parseJsonTextIntoUnknownValue(buildInformation.toString('utf8')),
			'BUILD.json',
		);
		const expected: Record<string, string> = {
			...releaseSourceMetadataAsJsonObject(metadata),
			target,
			label,
			binary_sha256: sha256HexDigest(binary),
		};
		if (Object.entries(expected).some(([key, value]) => actual[key] !== value)) {
			throw new Error(`Binary source identity mismatch: ${target}`);
		}
		verifyBinaryMatchesReleaseTarget(binary, target);
		const tags = configuredTags.length > 0 ? configuredTags : [readMacosWheelPlatformTag(binary, target)];
		for (const platformTag of tags) {
			wheels.push(
				writeNativeCliPlatformWheel(context, directory, {
					version,
					target,
					platformTag,
					binary,
					licenseText: requireArchiveMember(members, `${prefix}LICENSE.txt`),
					buildInformation,
				}),
			);
		}
	}
	writeFileSync(
		path.join(directory, nativeWheelManifestFileName),
		`${
			serializeJsonWithPythonJsonDumpsLayout(
				{
					...releaseSourceMetadataAsJsonObject(metadata),
					packaging_commit: await runGitAndCaptureTrimmedOutput(context, ['rev-parse', 'HEAD']),
					packages: wheels.map((wheel) => ({
						name: wheel.name,
						sha256: wheel.sha256,
						target: wheel.target,
						platform: wheel.platform,
					})),
				},
				{ kind: 'indented', indentation: 2, sortKeys: false },
			)
		}\n`,
	);
	await verifyNativeCliPlatformWheels(context, directory);
}

export async function verifyNativeCliPlatformWheels(context: ReleaseToolingContext, directory: string): Promise<void> {
	const record = loadNativeWheelRecord(directory);
	const metadata = await readReleaseSourceMetadata(context);
	if (record.commit !== metadata.commit || record.version !== metadata.version) {
		throw new Error('Native wheels belong to another release');
	}
	const coveredTargets = new Set(record.packages.map((wheel) => wheel.target));
	if (
		record.packages.length !== 13
		|| coveredTargets.size !== nativeWheelPlatformTagsByTarget.size
		|| [...nativeWheelPlatformTagsByTarget.keys()].some((target) => !coveredTargets.has(target))
	) {
		throw new Error('Incomplete native wheel set');
	}
	const names = new Set<string>();
	for (const wheel of record.packages) {
		const name = wheel.name;
		if (!isBareFileName(name) || names.has(name)) {
			throw new Error('Invalid or duplicate wheel filename');
		}
		names.add(name);
		if (sha256HexDigest(readFileSync(path.join(directory, name))) !== wheel.sha256) {
			throw new Error(`Wheel checksum mismatch: ${name}`);
		}
		const members = readUniqueRegularFileMembersOfArchive(path.join(directory, name));
		const binary = requireArchiveMember(members, `rshellcheck/bin/${releaseBinaryFileName(wheel.target)}`);
		const information = requireJsonObjectRecord(
			parseJsonTextIntoUnknownValue(requireArchiveMember(members, 'rshellcheck/BUILD.json').toString('utf8')),
			'rshellcheck/BUILD.json',
		);
		const expected: Record<string, string> = {
			...releaseSourceMetadataAsJsonObject(metadata),
			target: wheel.target,
			binary_sha256: sha256HexDigest(binary),
		};
		if (Object.entries(expected).some(([key, value]) => information[key] !== value)) {
			throw new Error(`Wrong wheel binary identity: ${name}`);
		}
		verifyBinaryMatchesReleaseTarget(binary, wheel.target);
		const configuredTags = nativeWheelPlatformTagsByTarget.get(wheel.target) ?? [];
		const tags = configuredTags.length > 0 ? configuredTags : [readMacosWheelPlatformTag(binary, wheel.target)];
		if (!tags.includes(wheel.platform) || name !== `rshellcheck-${metadata.version}-py3-none-${wheel.platform}.whl`) {
			throw new Error(`Wrong wheel platform: ${name}`);
		}
	}
}

export async function installAndSmokeTestNativeWheelWithoutNetwork(
	context: ReleaseToolingContext,
	directory: string,
): Promise<void> {
	await verifyNativeCliPlatformWheels(context, directory);
	const version = (await readReleaseSourceMetadata(context)).version;
	const installationRoot = mkdtempSync(path.join(tmpdir(), 'rshellcheck-native-wheel-'));
	try {
		const environment = path.join(installationRoot, 'venv');
		const run = (commandArguments: readonly [string, ...string[]]) =>
			runExternalProcessAndRequireSuccessfulExit(context.runExternalProcess, {
				commandArguments,
				workingDirectory: context.repositoryRootDirectory,
				environmentVariables: context.environmentVariables,
				standardOutputHandling: 'inherit',
				standardErrorHandling: 'inherit',
			});
		await run(['uv', 'venv', environment]);
		const scripts = path.join(environment, process.platform === 'win32' ? 'Scripts' : 'bin');
		const python = path.join(scripts, process.platform === 'win32' ? 'python.exe' : 'python');
		await run([
			'uv',
			'pip',
			'install',
			'--python',
			python,
			'--no-index',
			'--no-deps',
			'--find-links',
			path.resolve(directory),
			`rshellcheck==${version}`,
		]);
		const binary = path.join(scripts, process.platform === 'win32' ? 'rshellcheck.exe' : 'rshellcheck');
		await smokeTestReleaseBinaryCommand(context, [binary], version);
		console.log(`Native wheel installed and ran on ${type()} ${machine()}`);
	} finally {
		rmSync(installationRoot, { recursive: true, force: true });
	}
}

export async function publishNativeCliPlatformWheelsToPypi(
	context: ReleaseToolingContext,
	directory: string,
	pypiVerification: PypiVerificationDependencies = livePypiVerificationDependencies,
): Promise<void> {
	await verifyNativeCliPlatformWheels(context, directory);
	const record = loadNativeWheelRecord(directory);
	await runExternalProcessAndRequireSuccessfulExit(context.runExternalProcess, {
		commandArguments: [
			'uv',
			'publish',
			'--trusted-publishing',
			'always',
			'--check-url',
			'https://pypi.org/simple/',
			...record.packages.map((wheel) => path.resolve(directory, wheel.name)),
		],
		workingDirectory: context.repositoryRootDirectory,
		environmentVariables: context.environmentVariables,
		standardOutputHandling: 'inherit',
		standardErrorHandling: 'inherit',
	});
	await verifyPypiReleaseFilesCarryExpectedSha256Digests(
		'rshellcheck',
		record.version,
		new Map(record.packages.map((wheel) => [wheel.name, wheel.sha256])),
		pypiVerification,
	);
}

const commandLineUsage =
	'usage: native-cli-python-platform-wheels.ts {build,verify,test,publish} directory [--label LABEL]';

export async function runNativeCliPlatformWheelsCommandLine(commandLineArguments: readonly string[]): Promise<void> {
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
	switch (command) {
		case 'build': {
			const label = values.label !== undefined && values.label !== ''
				? values.label
				: (await readReleaseSourceMetadata(context)).version;
			await buildNativeCliPlatformWheels(context, directory, label);
			break;
		}
		case 'verify':
			await verifyNativeCliPlatformWheels(context, directory);
			break;
		case 'test':
			await installAndSmokeTestNativeWheelWithoutNetwork(context, directory);
			break;
		case 'publish':
			await publishNativeCliPlatformWheelsToPypi(context, directory);
			break;
		default:
			process.stderr.write(`${commandLineUsage}\n`);
			process.exit(2);
	}
}

if (import.meta.main) {
	await runNativeCliPlatformWheelsCommandLine(process.argv.slice(2));
}
