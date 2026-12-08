import { execFileSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';

import {
	type ExternalProcessInvocation,
	type ExternalProcessOutcome,
	type ExternalProcessRunner,
	type ReleaseToolingContext,
	runExternalProcessWithNodeChildProcess,
} from './external-process-execution.ts';
import {
	isArrayOfUnknownValues,
	type JsonValue,
	serializeJsonWithPythonJsonDumpsLayout,
} from './json-values-with-python-compatible-serialization.ts';
import type { MonotonicClockWithSleep } from './registry-visibility-verification-with-bounded-retries.ts';
import {
	computeLinkedBuildAssetMarker,
	computeReleaseBuildIdentityDigest,
	exportBuildAssetsOfFinalCargoBuild,
	readReleaseSourceMetadata,
	releaseBinaryFileName,
	releaseSourceMetadataAsJsonObject,
	type ReleaseTargetTriple,
	sha256HexDigest,
} from './release-binary-build-and-packaging-pipeline.ts';
import {
	compressWithGzipHeaderLikePythonGzipFile,
	createTarArchiveBytesLikePythonTarfile,
	createZipArchiveBytesLikePythonZipfile,
} from './tar-gzip-and-zip-archive-formats.ts';
import {
	bundledWasmModuleFileName,
	wasmBindingDistributionManifestFileName,
} from './wasm-binding-npm-and-python-distributions.ts';

export const fixturePackageVersion = '7.7.7';
export const fixtureUpstreamShellCheckVersion = '9.9.9';
export const fixtureUpstreamShellCheckRevision = 'c'.repeat(40);
export const fixtureRustVersion = '1.99';
export const fixtureLicenseText = 'Fixture license text\n';
export const fixtureCommitTimestamp = '2001-02-03T04:05:06Z';

export function createTemporaryDirectoryRemovedAfterTest(
	registerCleanup: (cleanup: () => void) => void,
	prefix = 'rshellcheck-release-test-',
): string {
	const directory = mkdtempSync(path.join(tmpdir(), prefix));
	registerCleanup(() => rmSync(directory, { recursive: true, force: true }));
	return directory;
}

const environmentVariablesThatSteerReleaseTooling = [
	'RELEASE_SOURCE_COMMIT',
	'PUBLISH_EXISTING',
	'REGISTRY',
	'GITHUB_OUTPUT',
	'GITHUB_REPOSITORY',
	'GITHUB_REF',
	'GITHUB_EVENT_NAME',
	'SHELLCHECK_OPTS',
	'ANDROID_HOME',
];

export function environmentVariablesIsolatedFromCallerGitConfiguration(): Record<string, string | undefined> {
	const environment: Record<string, string | undefined> = {
		...process.env,
		GIT_CONFIG_GLOBAL: '/dev/null',
		GIT_CONFIG_NOSYSTEM: '1',
		GIT_AUTHOR_NAME: 'Release Fixture',
		GIT_AUTHOR_EMAIL: 'release-fixture@example.invalid',
		GIT_COMMITTER_NAME: 'Release Fixture',
		GIT_COMMITTER_EMAIL: 'release-fixture@example.invalid',
		GIT_AUTHOR_DATE: fixtureCommitTimestamp,
		GIT_COMMITTER_DATE: fixtureCommitTimestamp,
	};
	for (const name of environmentVariablesThatSteerReleaseTooling) {
		delete environment[name];
	}
	return environment;
}

export interface HermeticReleaseRepositoryFixture {
	readonly repositoryRootDirectory: string;
	readonly context: ReleaseToolingContext;
	readonly sourceCommit: string;
	readonly commitAllFilesAgain: (message: string) => string;
}

export type FixtureRepositoryFiles = Readonly<Record<string, string | Uint8Array>>;

export function fixtureReleaseRepositoryFiles(packageVersion = fixturePackageVersion): FixtureRepositoryFiles {
	const platforms = {
		'win32-x64': 'x86_64-pc-windows-msvc',
		'win32-ia32': 'i686-pc-windows-msvc',
		'win32-arm64': 'aarch64-pc-windows-msvc',
		'linux-x64': 'x86_64-unknown-linux-musl',
		'linux-ia32': 'i686-unknown-linux-musl',
		'linux-arm64': 'aarch64-unknown-linux-musl',
		'darwin-x64': 'x86_64-apple-darwin',
		'darwin-arm64': 'aarch64-apple-darwin',
		'freebsd-x64': 'x86_64-unknown-freebsd',
		'freebsd-ia32': 'i686-unknown-freebsd',
		'android-x64': 'x86_64-linux-android',
		'android-ia32': 'i686-linux-android',
		'android-arm64': 'aarch64-linux-android',
		'linux-arm': 'armv7-unknown-linux-musleabihf',
		'android-arm': 'armv7-linux-androideabi',
	};
	return {
		'Cargo.toml':
			`[workspace]\nmembers = ["crates/*"]\n\n[workspace.package]\nrust-version = "${fixtureRustVersion}"\n`,
		'Cargo.lock': 'version = 4\n',
		'crates/rshellcheck/Cargo.toml': `[package]\nname = "rshellcheck"\nversion = "${packageVersion}"\n`,
		'crates/rshellcheck-core/Cargo.toml': `[package]\nname = "rshellcheck-core"\nversion = "${packageVersion}"\n`,
		'tools/oracle.json': `${
			JSON.stringify(
				{ version: fixtureUpstreamShellCheckVersion, revision: fixtureUpstreamShellCheckRevision },
				null,
				2,
			)
		}\n`,
		'LICENSE': fixtureLicenseText,
		'.github/release/README.md':
			'# Fixture release\n\nBuilt by the [release workflow](../workflows/release.yml) from\n[the pipeline](release-binary-build-and-packaging-pipeline.ts).\n',
		'bindings/native/npm/platforms.json': `${JSON.stringify(platforms, null, 2)}\n`,
		'bindings/native/npm/package.json': `${
			JSON.stringify(
				{
					name: '@kjanat/rshellcheck',
					version: packageVersion,
					description: 'Fixture native CLI',
					repository: { type: 'git', url: 'git+https://example.invalid/fixture.git' },
					license: 'GPL-3.0-or-later',
					type: 'module',
					bin: { rshellcheck: 'bin.mjs' },
					files: ['bin.mjs', 'index.mjs', 'platforms.json', 'LICENSE', 'README.md'],
					optionalDependencies: {},
				},
				null,
				2,
			)
		}\n`,
		'bindings/native/npm/bin.mjs': '#!/usr/bin/env node\n',
		'bindings/native/npm/index.mjs': 'export {};\n',
		'bindings/native/npm/README.md': '# Fixture native CLI\n',
		'bindings/native/python/pyproject.toml': `[project]\nname = "rshellcheck"\nversion = "${packageVersion}"\n`,
		'bindings/native/python/README.md': '# Fixture native wheel\n',
		'bindings/native/python/rshellcheck/__init__.py': 'def main():\n    pass\n',
	};
}

function runFixtureGitCommand(
	repositoryRootDirectory: string,
	environment: Readonly<Record<string, string | undefined>>,
	gitArguments: readonly string[],
): string {
	return execFileSync('git', gitArguments, {
		cwd: repositoryRootDirectory,
		env: environment,
		encoding: 'utf8',
	}).trim();
}

export function createHermeticReleaseRepositoryFixture(
	registerCleanup: (cleanup: () => void) => void,
	files: FixtureRepositoryFiles = fixtureReleaseRepositoryFiles(),
): HermeticReleaseRepositoryFixture {
	const repositoryRootDirectory = createTemporaryDirectoryRemovedAfterTest(
		registerCleanup,
		'rshellcheck-release-repository-',
	);
	for (const [relativePath, contents] of Object.entries(files)) {
		const filePath = path.join(repositoryRootDirectory, relativePath);
		mkdirSync(path.dirname(filePath), { recursive: true });
		writeFileSync(filePath, contents);
	}
	const environmentVariables = environmentVariablesIsolatedFromCallerGitConfiguration();
	runFixtureGitCommand(repositoryRootDirectory, environmentVariables, ['init', '--quiet', '--initial-branch=master']);
	const commitAllFilesAgain = (message: string): string => {
		runFixtureGitCommand(repositoryRootDirectory, environmentVariables, ['add', '--all']);
		runFixtureGitCommand(repositoryRootDirectory, environmentVariables, [
			'commit',
			'--quiet',
			'--allow-empty',
			'--no-verify',
			'--message',
			message,
		]);
		return runFixtureGitCommand(repositoryRootDirectory, environmentVariables, ['rev-parse', 'HEAD']);
	};
	const sourceCommit = commitAllFilesAgain('Fixture release source');
	return {
		repositoryRootDirectory,
		context: {
			repositoryRootDirectory,
			environmentVariables,
			runExternalProcess: runExternalProcessWithNodeChildProcess,
		},
		sourceCommit,
		commitAllFilesAgain,
	};
}

export function exitedProcessOutcome(
	exitCode: number,
	standardOutput: string | Uint8Array = '',
	standardError: string | Uint8Array = '',
): ExternalProcessOutcome {
	return {
		kind: 'exited',
		exitCode,
		standardOutput: Buffer.from(standardOutput),
		standardError: Buffer.from(standardError),
	};
}

export type ScriptedProcessAnswer = ExternalProcessOutcome | 'run-for-real';

export interface RecordingExternalProcessRunner {
	readonly runner: ExternalProcessRunner;
	readonly invocations: ExternalProcessInvocation[];
}

/**
 * A runner that records every invocation and lets the test answer it, or
 * run it for real when the answer is `run-for-real`.
 */
export function createRecordingExternalProcessRunner(
	answer: (invocation: ExternalProcessInvocation) => ScriptedProcessAnswer | Promise<ScriptedProcessAnswer>,
): RecordingExternalProcessRunner {
	const invocations: ExternalProcessInvocation[] = [];
	return {
		invocations,
		runner: async (invocation) => {
			invocations.push(invocation);
			const scripted = await answer(invocation);
			return scripted === 'run-for-real' ? runExternalProcessWithNodeChildProcess(invocation) : scripted;
		},
	};
}

export function commandStartsWith(
	invocation: ExternalProcessInvocation,
	expectedPrefix: readonly string[],
): boolean {
	return expectedPrefix.every((argument, index) => invocation.commandArguments[index] === argument);
}

/** A minimal executable header for `target`, as the release verifier reads it. */
export function createFixtureExecutableForTarget(
	target: ReleaseTargetTriple,
	options: { readonly importedLibraries?: readonly string[]; readonly interpreterPath?: Buffer } = {},
): Buffer {
	const data = Buffer.alloc(1024);
	const architecture = target.split('-', 1)[0] ?? '';
	const wide = architecture === 'x86_64' || architecture === 'aarch64';
	if (target.includes('windows')) {
		const importedLibraries = options.importedLibraries ?? ['KERNEL32.dll'];
		const machine = new Map([['x86_64', 0x8664], ['i686', 0x14c], ['aarch64', 0xaa64]]).get(architecture) ?? 0;
		const optionalHeaderSize = wide ? 240 : 224;
		data.write('MZ', 0, 'latin1');
		data.writeUInt32LE(64, 0x3c);
		data.write('PE\0\0', 64, 'latin1');
		data.writeUInt16LE(machine, 68);
		data.writeUInt16LE(1, 70);
		data.writeUInt16LE(optionalHeaderSize, 84);
		data.writeUInt16LE(wide ? 0x20b : 0x10b, 88);
		const dataDirectories = 88 + (wide ? 112 : 96);
		data.writeUInt32LE(16, dataDirectories - 4);
		data.writeUInt32LE(0x1000, dataDirectories + 8);
		data.writeUInt32LE(20 * importedLibraries.length + 20, dataDirectories + 12);
		const sectionHeader = 88 + optionalHeaderSize + 8;
		data.writeUInt32LE(0x200, sectionHeader);
		data.writeUInt32LE(0x1000, sectionHeader + 4);
		data.writeUInt32LE(0x200, sectionHeader + 8);
		data.writeUInt32LE(0x200, sectionHeader + 12);
		importedLibraries.forEach((name, index) => {
			data.writeUInt32LE(0x1100 + 32 * index, 0x200 + 20 * index + 12);
			data.write(name, 0x300 + 32 * index, 'latin1');
		});
	} else if (target.includes('darwin')) {
		data.writeUInt32LE(0xfeedfacf, 0);
		data.writeUInt32LE(architecture === 'x86_64' ? 0x1000007 : 0x100000c, 4);
	} else {
		Buffer.concat([Buffer.from('\u007fELF', 'latin1'), Buffer.from([wide ? 2 : 1, 1])]).copy(data, 0);
		if (target.includes('freebsd')) {
			data[7] = 9;
		}
		const machine = new Map([['x86_64', 62], ['i686', 3], ['aarch64', 183], ['armv7', 40]]).get(architecture) ?? 0;
		data.writeUInt16LE(machine, 18);
		let interpreterPath = options.interpreterPath;
		if (interpreterPath === undefined && target.includes('android')) {
			interpreterPath = Buffer.from(wide ? '/system/bin/linker64' : '/system/bin/linker', 'latin1');
		}
		if (interpreterPath !== undefined) {
			const terminatedPath = Buffer.concat([interpreterPath, Buffer.from([0])]);
			terminatedPath.copy(data, 0x200);
			if (wide) {
				data.writeBigUInt64LE(64n, 32);
				data.writeUInt16LE(56, 54);
				data.writeUInt16LE(1, 56);
				data.writeUInt32LE(3, 64);
				data.writeUInt32LE(0, 68);
				data.writeBigUInt64LE(0x200n, 72);
				data.writeBigUInt64LE(BigInt(terminatedPath.length), 96);
			} else {
				data.writeUInt32LE(52, 28);
				data.writeUInt16LE(32, 42);
				data.writeUInt16LE(1, 44);
				data.writeUInt32LE(3, 52);
				data.writeUInt32LE(0x200, 56);
				data.writeUInt32LE(terminatedPath.length, 68);
			}
		}
	}
	return data;
}

export const fixtureCompletionScripts: ReadonlyMap<string, Buffer> = new Map(
	['rshellcheck.bash', '_rshellcheck', 'rshellcheck.fish', 'rshellcheck.ps1'].map((name) => [
		name,
		Buffer.from(`# ${name}\n`, 'utf8'),
	]),
);

/** Cargo's messages for a final rshellcheck binary and its asset producer. */
export function composeFixtureCargoBuildMessages(
	producerOutputDirectory: string,
	binaryPath: string,
	features: readonly string[] = ['completions'],
): string {
	return `${
		JSON.stringify({ reason: 'build-script-executed', package_id: 'cli', out_dir: producerOutputDirectory })
	}\n${
		JSON.stringify({
			reason: 'compiler-artifact',
			package_id: 'cli',
			features,
			target: { name: 'rshellcheck', kind: ['bin'] },
			executable: binaryPath,
		})
	}`;
}

/** A target binary beside the assets staged by its build. */
export async function stageBuiltBinaryWithExportedAssets(
	context: ReleaseToolingContext,
	directory: string,
	target: ReleaseTargetTriple,
	data: Buffer,
): Promise<string> {
	const binaryPath = path.join(directory, releaseBinaryFileName(target));
	const producerOutputDirectory = path.join(directory, 'build', 'cli', 'out');
	mkdirSync(producerOutputDirectory, { recursive: true });
	const payload = serializeJsonWithPythonJsonDumpsLayout(
		Object.fromEntries(
			[...fixtureCompletionScripts].map(([name, script]) => [`completions/${name}`, script.toString('utf8')]),
		),
		{ kind: 'single-line-with-spaces', sortKeys: false },
	);
	writeFileSync(path.join(producerOutputDirectory, 'release-assets.json'), payload);
	writeFileSync(
		binaryPath,
		Buffer.concat([
			data,
			computeLinkedBuildAssetMarker(
				Buffer.from(payload, 'utf8'),
				await computeReleaseBuildIdentityDigest(context),
				target,
				['completions'],
			),
		]),
	);
	await exportBuildAssetsOfFinalCargoBuild(
		context,
		composeFixtureCargoBuildMessages(producerOutputDirectory, binaryPath),
		binaryPath,
		target,
	);
	return binaryPath;
}

/** The dedented `run: |` script of the release workflow step that starts with `stepHeader`. */
export function extractRunScriptOfReleaseWorkflowStep(repositoryRootDirectory: string, stepName: string): string {
	const workflow = readFileSync(path.join(repositoryRootDirectory, '.github/workflows/release.yml'), 'utf8');
	const stepHeader = `      - name: ${stepName}\n`;
	const runHeader = '        run: |\n';
	const step = workflow.indexOf(stepHeader);
	const run = step === -1 ? -1 : workflow.indexOf(runHeader, step + stepHeader.length);
	if (run === -1) {
		throw new Error(`Workflow step with a run script not found: ${stepName}`);
	}
	const lines: string[] = [];
	for (const line of workflow.slice(run + runHeader.length).split('\n')) {
		if (line.trim() !== '' && !line.startsWith('          ')) {
			break;
		}
		lines.push(line);
	}
	const indentation = Math.min(
		...lines.filter((line) => line.trim() !== '').map((line) => line.length - line.trimStart().length),
	);
	return lines.map((line) => (line.trim() === '' ? '' : line.slice(indentation))).join('\n');
}

/**
 * Installs `gh` in `directory` as a CommonJS Node program that appends its
 * arguments to `calls.jsonl` in the working directory before `behaviour` runs.
 */
export function installFakeGitHubCommandLine(directory: string, behaviour: string): void {
	writeFileSync(
		path.join(directory, 'fake-gh.cjs'),
		`const fs = require("node:fs");\nconst args = process.argv.slice(2);\nfs.appendFileSync("calls.jsonl", JSON.stringify(args) + "\\n");\n${behaviour}\n`,
	);
	writeFileSync(path.join(directory, 'gh'), '#!/usr/bin/env bash\nexec node "$(dirname "$0")/fake-gh.cjs" "$@"\n', {
		mode: 0o755,
	});
}

export function readRecordedFakeCommandCalls(callLog: string): string[][] {
	return readFileSync(callLog, 'utf8')
		.split('\n')
		.filter((line) => line !== '')
		.map((line) => {
			const call: unknown = JSON.parse(line);
			if (!isArrayOfUnknownValues(call)) {
				throw new TypeError(`${callLog}: ${line} is not a JSON array`);
			}
			return call.map((argument: unknown) => {
				if (typeof argument !== 'string') {
					throw new TypeError(`${callLog}: ${line} has non-string arguments`);
				}
				return argument;
			});
		});
}

export const frozenClockWithoutSleeping: MonotonicClockWithSleep = {
	readMonotonicSeconds: () => 0,
	sleepForSeconds: async () => {},
};

export const fixtureCoreWasmModule = Buffer.from([0, 0x61, 0x73, 0x6d, 1, 0, 0, 0]);

export type FixtureArchiveMembers = readonly (readonly [string, Buffer])[];

export function writeFixtureGzippedTarArchive(archivePath: string, members: FixtureArchiveMembers): void {
	writeFileSync(
		archivePath,
		compressWithGzipHeaderLikePythonGzipFile(
			createTarArchiveBytesLikePythonTarfile(
				members.map(([memberPath, contents]) => ({
					kind: 'regular-file',
					memberPath,
					contents,
					permissionMode: 0o644,
					modificationTimeInSeconds: 0,
				})),
			),
			0,
		),
	);
}

export function writeFixtureZipArchive(archivePath: string, members: FixtureArchiveMembers): void {
	writeFileSync(
		archivePath,
		createZipArchiveBytesLikePythonZipfile(
			members.map(([memberPath, contents]) => ({ memberPath, contents, unixPermissionAndTypeBits: 0o100600 })),
		),
	);
}

/**
 * An npm tarball, wheel and source distribution, each holding the fixture
 * WASM module under every name in `wasmModuleNames`, with their manifest.
 */
export async function writeWasmBindingDistributionPayloadFixture(
	context: ReleaseToolingContext,
	directory: string,
	wasmModuleNames: readonly string[] = [bundledWasmModuleFileName],
): Promise<void> {
	const packages: JsonValue[] = [];
	const license = readFileSync(path.join(context.repositoryRootDirectory, 'LICENSE'));
	for (const [kind, name] of [['npm', 'npm.tgz'], ['wheel', 'python.whl'], ['sdist', 'python.tar.gz']] as const) {
		const members: FixtureArchiveMembers = [
			...wasmModuleNames.map((moduleName) => [`package/${moduleName}`, fixtureCoreWasmModule] as const),
			['package/LICENSE', license],
		];
		if (kind === 'wheel') {
			writeFixtureZipArchive(path.join(directory, name), members);
		} else {
			writeFixtureGzippedTarArchive(path.join(directory, name), members);
		}
		packages.push({ kind, name, sha256: sha256HexDigest(readFileSync(path.join(directory, name))) });
	}
	writeFileSync(
		path.join(directory, wasmBindingDistributionManifestFileName),
		JSON.stringify({
			...releaseSourceMetadataAsJsonObject(await readReleaseSourceMetadata(context)),
			wasm_sha256: sha256HexDigest(fixtureCoreWasmModule),
			packages,
		}),
	);
}
