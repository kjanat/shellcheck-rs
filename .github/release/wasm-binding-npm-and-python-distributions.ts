/**
 * Build and verify self-contained npm and Python release distributions of the
 * WASM binding.
 *
 * Command line: `node wasm-binding-npm-and-python-distributions.ts
 * build|verify|test|publish-pypi DIRECTORY`.
 */
import {
	appendFileSync,
	copyFileSync,
	cpSync,
	mkdirSync,
	mkdtempSync,
	readdirSync,
	readFileSync,
	rmSync,
	statSync,
	utimesSync,
	writeFileSync,
} from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { parseArgs } from 'node:util';

import {
	createReleaseToolingContextForThisCheckout,
	type ReleaseToolingContext,
	runExternalProcessAndRequireSuccessfulExit,
} from './external-process-execution.ts';
import {
	type JsonValue,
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
	readPinnedUpstreamShellCheckRelease,
	readReleaseSourceMetadata,
	readStringAtTomlKeyPath,
	readTextFileWithUniversalNewlinesLikePythonReadText,
	releaseSourceMetadataAsJsonObject,
	runGitAndCaptureTrimmedOutput,
	sha256HexDigest,
} from './release-binary-build-and-packaging-pipeline.ts';
import { readUniqueRegularFileMembersOfArchive } from './tar-gzip-and-zip-archive-formats.ts';

export const wasmBindingDistributionManifestFileName = 'binding-packages.json';
export const bundledWasmModuleFileName = 'rshellcheck_wasm.wasm';
const wasmModuleFileNamesOfEveryReleaseGeneration = new Set([bundledWasmModuleFileName, 'shellcheck_wasm.wasm']);
const coreWasmModuleHeader = Buffer.from([0, 0x61, 0x73, 0x6d, 1, 0, 0, 0]);

export type WasmBindingDistributionKind = 'npm' | 'wheel' | 'sdist';

export interface WasmBindingDistributionPackage {
	readonly kind: WasmBindingDistributionKind;
	readonly name: string;
	readonly sha256: string;
}

export interface WasmBindingDistributionRecord {
	readonly commit: string;
	readonly version: string;
	readonly wasm_sha256: string;
	readonly packages: readonly WasmBindingDistributionPackage[];
}

function parseWasmBindingDistributionKind(value: string): WasmBindingDistributionKind {
	if (value === 'npm' || value === 'wheel' || value === 'sdist') {
		return value;
	}
	throw new Error(`Unknown binding distribution kind: ${value}`);
}

export function loadWasmBindingDistributionRecord(directory: string): WasmBindingDistributionRecord {
	const description = wasmBindingDistributionManifestFileName;
	const record = requireJsonObjectRecord(
		parseJsonTextIntoUnknownValue(readFileSync(path.join(directory, description), 'utf8')),
		description,
	);
	return {
		commit: requireStringPropertyOfJsonObject(record, 'commit', description),
		version: requireStringPropertyOfJsonObject(record, 'version', description),
		wasm_sha256: requireStringPropertyOfJsonObject(record, 'wasm_sha256', description),
		packages: requireJsonArray(record['packages'], `${description} packages`).map((entry) => {
			const distribution = requireJsonObjectRecord(entry, `${description} package`);
			return {
				kind: parseWasmBindingDistributionKind(requireStringPropertyOfJsonObject(distribution, 'kind', description)),
				name: requireStringPropertyOfJsonObject(distribution, 'name', description),
				sha256: requireStringPropertyOfJsonObject(distribution, 'sha256', description),
			};
		}),
	};
}

/** Python's `Path(name).name == name`: the name holds no directory part. */
export function isBareFileName(name: string): boolean {
	return name !== '' && name !== '.' && path.basename(name) === name && path.posix.basename(name) === name;
}

/** Read either release generation, rejecting even identical duplicate modules. */
export function selectTheOnlyWasmModuleAmongArchiveMembers(members: ReadonlyMap<string, Buffer>): Buffer {
	const modules = [...members].filter(([name]) =>
		wasmModuleFileNamesOfEveryReleaseGeneration.has(path.posix.basename(name))
	);
	const [onlyModule] = modules;
	if (onlyModule === undefined || modules.length !== 1) {
		throw new Error('Expected exactly one WASM module');
	}
	return onlyModule[1];
}

export async function verifyWasmBindingDistributions(context: ReleaseToolingContext, directory: string): Promise<void> {
	const record = loadWasmBindingDistributionRecord(directory);
	const metadata = await readReleaseSourceMetadata(context);
	if (record.commit !== metadata.commit || record.version !== metadata.version) {
		throw new Error('Binding packages are from another commit or version');
	}
	const kinds = new Set(record.packages.map((distribution) => distribution.kind));
	if (record.packages.length !== 3 || kinds.size !== 3) {
		throw new Error('Expected npm tarball, Python wheel and source distribution');
	}
	const projectLicense = readFileSync(path.join(context.repositoryRootDirectory, 'LICENSE'));
	for (const distribution of record.packages) {
		const name = distribution.name;
		if (!isBareFileName(name)) {
			throw new Error('Invalid package filename');
		}
		const archivePath = path.join(directory, name);
		if (sha256HexDigest(readFileSync(archivePath)) !== distribution.sha256) {
			throw new Error(`Package checksum mismatch: ${name}`);
		}
		const members = readUniqueRegularFileMembersOfArchive(archivePath);
		const wasm = selectTheOnlyWasmModuleAmongArchiveMembers(members);
		if (sha256HexDigest(wasm) !== record.wasm_sha256) {
			throw new Error(`Missing or mismatched WASM in ${name}`);
		}
		if (![...members].some(([memberName, data]) => memberName.endsWith('/LICENSE') && data.equals(projectLicense))) {
			throw new Error(`Missing project license in ${name}`);
		}
	}
}

/** `shutil.copy2`: contents, permission bits and timestamps. */
export function copyFilePreservingModeAndTimestamps(source: string, destination: string): void {
	copyFileSync(source, destination);
	const status = statSync(source);
	utimesSync(destination, status.atime, status.mtime);
}

function runInheritingOutput(
	context: ReleaseToolingContext,
	commandArguments: readonly [string, ...string[]],
	workingDirectory: string,
) {
	return runExternalProcessAndRequireSuccessfulExit(context.runExternalProcess, {
		commandArguments,
		workingDirectory,
		environmentVariables: context.environmentVariables,
		standardOutputHandling: 'inherit',
		standardErrorHandling: 'inherit',
	});
}

function listDistributionsMatching(directory: string, matches: (name: string) => boolean): string[] {
	return readdirSync(directory).filter(matches);
}

export async function buildWasmBindingDistributions(
	context: ReleaseToolingContext,
	requestedDirectory: string,
	wasmModulePath = path.join(
		context.repositoryRootDirectory,
		'target/wasm32-unknown-unknown/release/rshellcheck_wasm.wasm',
	),
): Promise<void> {
	const directory = path.resolve(requestedDirectory);
	mkdirSync(directory, { recursive: true });
	const metadata = await readReleaseSourceMetadata(context);
	const javascriptSource = path.join(context.repositoryRootDirectory, 'bindings/wasm/js');
	const pythonSource = path.join(context.repositoryRootDirectory, 'bindings/wasm/python');
	const javascriptManifest = requireJsonObjectRecord(
		parseJsonTextIntoUnknownValue(readFileSync(path.join(javascriptSource, 'package.json'), 'utf8')),
		'bindings/wasm/js/package.json',
	);
	if (javascriptManifest['version'] !== metadata.version) {
		throw new Error('JavaScript and Rust package versions must agree');
	}
	if (
		readStringAtTomlKeyPath(
			readTextFileWithUniversalNewlinesLikePythonReadText(path.join(pythonSource, 'pyproject.toml')),
			['project', 'version'],
			'bindings/wasm/python/pyproject.toml',
		) !== metadata.version
	) {
		throw new Error('Python and Rust package versions must agree');
	}
	const wasm = readFileSync(wasmModulePath);
	if (!wasm.subarray(0, coreWasmModuleHeader.length).equals(coreWasmModuleHeader)) {
		throw new Error('Missing valid core WASM module');
	}
	const stage = mkdtempSync(path.join(tmpdir(), 'rshellcheck-binding-stage-'));
	try {
		const npmStage = path.join(stage, 'js');
		const pythonStage = path.join(stage, 'python');
		mkdirSync(npmStage);
		mkdirSync(pythonStage);
		for (const name of ['package.json', 'shellcheck.mjs', 'worker.mjs']) {
			copyFilePreservingModeAndTimestamps(path.join(javascriptSource, name), path.join(npmStage, name));
		}
		for (const name of ['pyproject.toml', 'rshellcheck_wasm.py']) {
			copyFilePreservingModeAndTimestamps(path.join(pythonSource, name), path.join(pythonStage, name));
		}
		const pin = await readPinnedUpstreamShellCheckRelease(context);
		const upstreamUrl = `https://github.com/koalaman/shellcheck/commit/${pin.upstream_revision}`;
		const stagedProject = path.join(pythonStage, 'pyproject.toml');
		writeFileSync(
			stagedProject,
			readTextFileWithUniversalNewlinesLikePythonReadText(stagedProject).replace(
				'[project.urls]\n',
				`[project.urls]\n"Upstream ShellCheck ${pin.upstream_version}" = "${upstreamUrl}"\n`,
			),
		);
		cpSync(path.join(pythonSource, 'rshellcheck_wasm_data'), path.join(pythonStage, 'rshellcheck_wasm_data'), {
			recursive: true,
			preserveTimestamps: true,
			filter: (source) => {
				const name = path.basename(source);
				return name !== '__pycache__' && !name.endsWith('.wasm');
			},
		});
		for (const stageDirectory of [npmStage, pythonStage]) {
			copyFilePreservingModeAndTimestamps(
				path.join(context.repositoryRootDirectory, 'LICENSE'),
				path.join(stageDirectory, 'LICENSE'),
			);
			copyFilePreservingModeAndTimestamps(
				stageDirectory === pythonStage
					? path.join(pythonSource, 'README.md')
					: path.join(context.repositoryRootDirectory, 'bindings/wasm/README.md'),
				path.join(stageDirectory, 'README.md'),
			);
		}
		copyFilePreservingModeAndTimestamps(wasmModulePath, path.join(npmStage, bundledWasmModuleFileName));
		appendFileSync(
			path.join(pythonStage, 'README.md'),
			`\nTracks ShellCheck ${pin.upstream_version} with upstream changes through `
				+ `[${pin.upstream_revision.slice(0, 12)}](${upstreamUrl}).\n`,
		);
		copyFilePreservingModeAndTimestamps(
			wasmModulePath,
			path.join(pythonStage, 'rshellcheck_wasm_data', bundledWasmModuleFileName),
		);
		await runInheritingOutput(
			context,
			['npm', 'pack', '--ignore-scripts', '--pack-destination', directory],
			npmStage,
		);
		await runInheritingOutput(
			context,
			['uv', 'build', '--no-sources', '--out-dir', directory, pythonStage],
			context.repositoryRootDirectory,
		);
	} finally {
		rmSync(stage, { recursive: true, force: true });
	}
	const distributionPatterns: readonly (readonly [WasmBindingDistributionKind, (name: string) => boolean])[] = [
		['npm', (name) => name.endsWith('.tgz')],
		['wheel', (name) => name.endsWith('.whl')],
		['sdist', (name) => name.startsWith('rshellcheck_wasm-') && name.endsWith('.tar.gz')],
	];
	const packages: JsonValue[] = [];
	for (const [kind, matches] of distributionPatterns) {
		const names = listDistributionsMatching(directory, matches);
		const [name] = names;
		if (name === undefined || names.length !== 1) {
			throw new Error(`Expected exactly one ${kind} distribution`);
		}
		packages.push({ kind, name, sha256: sha256HexDigest(readFileSync(path.join(directory, name))) });
	}
	writeFileSync(
		path.join(directory, wasmBindingDistributionManifestFileName),
		`${
			serializeJsonWithPythonJsonDumpsLayout(
				{
					...releaseSourceMetadataAsJsonObject(metadata),
					packaging_commit: await runGitAndCaptureTrimmedOutput(context, ['rev-parse', 'HEAD']),
					wasm_sha256: sha256HexDigest(wasm),
					packages,
				},
				{ kind: 'indented', indentation: 2, sortKeys: false },
			)
		}\n`,
	);
	await verifyWasmBindingDistributions(context, directory);
}

export async function publishWasmBindingPythonDistributionsToPypi(
	context: ReleaseToolingContext,
	directory: string,
	pypiVerification: PypiVerificationDependencies = livePypiVerificationDependencies,
): Promise<void> {
	await verifyWasmBindingDistributions(context, directory);
	const record = loadWasmBindingDistributionRecord(directory);
	const pythonDistributions = record.packages.filter((distribution) =>
		distribution.kind === 'wheel' || distribution.kind === 'sdist'
	);
	await runInheritingOutput(
		context,
		[
			'uv',
			'publish',
			'--trusted-publishing',
			'always',
			'--check-url',
			'https://pypi.org/simple/',
			'--publish-url',
			'https://upload.pypi.org/legacy/',
			...pythonDistributions.map((distribution) => path.resolve(directory, distribution.name)),
		],
		context.repositoryRootDirectory,
	);
	await verifyPypiReleaseFilesCarryExpectedSha256Digests(
		'rshellcheck-wasm',
		record.version,
		new Map(pythonDistributions.map((distribution) => [distribution.name, distribution.sha256])),
		pypiVerification,
	);
}

const javascriptInstallationCheck = `
import assert from 'node:assert/strict';
import { createChecker } from '@kjanat/rshellcheck-wasm';
const c = await createChecker();
assert.equal(c.check({script:'#!/bin/sh\\ntrue\\n'}).comments.length, 0);
assert.ok(c.check({script:'#!/bin/sh\\necho $x\\n'}).comments.some(x => x.code === 2086));
c.close();
`;

const pythonInstallationCheck = `
from rshellcheck_wasm import Checker
with Checker() as c:
    assert not c.check({"script": "#!/bin/sh\\ntrue\\n"})["comments"]
    assert any(x["code"] == 2086 for x in c.check({"script": "#!/bin/sh\\necho $x\\n"})["comments"])
`;

export async function installAndTestWasmBindingDistributionsInIsolation(
	context: ReleaseToolingContext,
	requestedDirectory: string,
): Promise<void> {
	const directory = path.resolve(requestedDirectory);
	await verifyWasmBindingDistributions(context, directory);
	const installationRoot = mkdtempSync(path.join(tmpdir(), 'rshellcheck-binding-install-'));
	try {
		for (const distribution of loadWasmBindingDistributionRecord(directory).packages) {
			const archivePath = path.join(directory, distribution.name);
			if (distribution.kind === 'npm') {
				await runInheritingOutput(
					context,
					['npm', 'install', '--ignore-scripts', '--no-audit', '--no-fund', archivePath],
					installationRoot,
				);
				await runInheritingOutput(
					context,
					['node', '--input-type=module', '-e', javascriptInstallationCheck],
					installationRoot,
				);
			} else {
				const environment = path.join(installationRoot, distribution.kind);
				await runInheritingOutput(context, ['uv', 'venv', environment], installationRoot);
				const python = path.join(environment, 'bin/python');
				await runInheritingOutput(context, ['uv', 'pip', 'install', '--python', python, archivePath], installationRoot);
				await runInheritingOutput(context, [python, '-I', '-c', pythonInstallationCheck], installationRoot);
			}
		}
	} finally {
		rmSync(installationRoot, { recursive: true, force: true });
	}
}

const commandLineUsage =
	'usage: wasm-binding-npm-and-python-distributions.ts {build,verify,test,publish-pypi} directory';

export async function runWasmBindingDistributionsCommandLine(commandLineArguments: readonly string[]): Promise<void> {
	const { positionals } = parseArgs({ args: [...commandLineArguments], allowPositionals: true, strict: true });
	const [command, directory, ...unexpected] = positionals;
	if (directory === undefined || unexpected.length > 0) {
		process.stderr.write(`${commandLineUsage}\n`);
		process.exit(2);
	}
	const context = createReleaseToolingContextForThisCheckout();
	switch (command) {
		case 'build':
			await buildWasmBindingDistributions(context, directory);
			break;
		case 'verify':
			await verifyWasmBindingDistributions(context, directory);
			break;
		case 'test':
			await installAndTestWasmBindingDistributionsInIsolation(context, directory);
			break;
		case 'publish-pypi':
			await publishWasmBindingPythonDistributionsToPypi(context, directory);
			break;
		default:
			process.stderr.write(`${commandLineUsage}\n`);
			process.exit(2);
	}
}

if (import.meta.main) {
	await runWasmBindingDistributionsCommandLine(process.argv.slice(2));
}
