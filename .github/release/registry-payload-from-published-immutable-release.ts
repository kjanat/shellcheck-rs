/**
 * Repackage verified immutable release binaries for first registry
 * publication.
 *
 * Command line: `node registry-payload-from-published-immutable-release.ts
 * DIRECTORY`.
 */
import { copyFileSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { parseArgs } from 'node:util';

import {
	createReleaseToolingContextForThisCheckout,
	type ReleaseToolingContext,
	runExternalProcessAndRequireSuccessfulExit,
} from './external-process-execution.ts';
import { comparePythonStringsByCodePoint } from './json-values-with-python-compatible-serialization.ts';
import {
	buildNativeNpmPackages,
	installAndTestNativeNpmPackagesWithoutInstallScripts,
	loadNativeNpmPackageRecord,
	nativeNpmPackageManifestFileName,
} from './native-cli-npm-platform-packages.ts';
import {
	buildNativeCliPlatformWheels,
	installAndSmokeTestNativeWheelWithoutNetwork,
	loadNativeWheelRecord,
	nativeWheelManifestFileName,
} from './native-cli-python-platform-wheels.ts';
import {
	composeReleaseArchiveFileName,
	readReleaseSourceMetadata,
	type ReleaseBuildTarget,
	releaseBuildTargets,
	releaseTagPrefix,
	sha256HexDigest,
} from './release-binary-build-and-packaging-pipeline.ts';
import { readUniqueRegularFileMembersOfArchive } from './tar-gzip-and-zip-archive-formats.ts';
import {
	buildWasmBindingDistributions,
	bundledWasmModuleFileName,
	installAndTestWasmBindingDistributionsInIsolation,
	isBareFileName,
	loadWasmBindingDistributionRecord,
	selectTheOnlyWasmModuleAmongArchiveMembers,
	verifyWasmBindingDistributions,
	wasmBindingDistributionManifestFileName,
} from './wasm-binding-npm-and-python-distributions.ts';

/** The packaging steps that turn verified release files into registry packages. */
export interface RegistryPayloadRepackagingStages {
	readonly releaseBuildTargets: readonly ReleaseBuildTarget[];
	readonly buildWasmBindingDistributions: (
		context: ReleaseToolingContext,
		directory: string,
		wasmModulePath: string,
	) => Promise<void>;
	readonly installAndTestWasmBindingDistributions: (context: ReleaseToolingContext, directory: string) => Promise<void>;
	readonly buildNativeNpmPackages: (context: ReleaseToolingContext, directory: string, label: string) => Promise<void>;
	readonly installAndTestNativeNpmPackages: (context: ReleaseToolingContext, directory: string) => Promise<void>;
	readonly buildNativeWheels: (context: ReleaseToolingContext, directory: string, label: string) => Promise<void>;
	readonly installAndTestNativeWheels: (context: ReleaseToolingContext, directory: string) => Promise<void>;
}

export const releaseRepackagingStages: RegistryPayloadRepackagingStages = {
	releaseBuildTargets,
	buildWasmBindingDistributions,
	installAndTestWasmBindingDistributions: installAndTestWasmBindingDistributionsInIsolation,
	buildNativeNpmPackages,
	installAndTestNativeNpmPackages: installAndTestNativeNpmPackagesWithoutInstallScripts,
	buildNativeWheels: buildNativeCliPlatformWheels,
	installAndTestNativeWheels: installAndSmokeTestNativeWheelWithoutNetwork,
};

function runReleaseCommandInheritingOutput(
	context: ReleaseToolingContext,
	commandArguments: readonly [string, ...string[]],
) {
	return runExternalProcessAndRequireSuccessfulExit(context.runExternalProcess, {
		commandArguments,
		workingDirectory: context.repositoryRootDirectory,
		environmentVariables: context.environmentVariables,
		standardOutputHandling: 'inherit',
		standardErrorHandling: 'inherit',
	});
}

/** Reads `SHA256SUMS` and checks each listed file; returns the listed names. */
function verifyReleaseChecksumInventory(directory: string): Set<string> {
	const checked = new Set<string>();
	const inventory = readFileSync(path.join(directory, 'SHA256SUMS'), 'utf8').replace(/\r\n?/gu, '\n');
	for (const line of inventory.split('\n').filter((entry) => entry !== '')) {
		const separator = line.indexOf('  ');
		if (separator === -1) {
			throw new Error('Invalid release checksum inventory');
		}
		const expected = line.slice(0, separator);
		const name = line.slice(separator + 2);
		if (!isBareFileName(name) || checked.has(name)) {
			throw new Error('Invalid release checksum inventory');
		}
		if (sha256HexDigest(readFileSync(path.join(directory, name))) !== expected) {
			throw new Error(`Release checksum mismatch: ${name}`);
		}
		checked.add(name);
	}
	return checked;
}

export async function prepareRegistryPayloadFromPublishedImmutableRelease(
	context: ReleaseToolingContext,
	destinationDirectory: string,
	stages: RegistryPayloadRepackagingStages = releaseRepackagingStages,
): Promise<void> {
	const metadata = await readReleaseSourceMetadata(context);
	const tag = releaseTagPrefix + metadata.version;
	const repository = context.environmentVariables['GITHUB_REPOSITORY'];
	if (repository === undefined) {
		throw new Error('GITHUB_REPOSITORY is not set');
	}
	mkdirSync(destinationDirectory, { recursive: true });
	if (readdirSync(destinationDirectory).length > 0) {
		throw new Error('Registry payload directory must be empty');
	}
	const archiveNames = stages.releaseBuildTargets.map(({ target }) =>
		composeReleaseArchiveFileName(metadata.version, target)
	);
	const original = mkdtempSync(path.join(tmpdir(), 'rshellcheck-registry-payload-'));
	try {
		await runReleaseCommandInheritingOutput(context, ['gh', 'release', 'download', tag, '--dir', original]);
		// Verify the signed checksum inventory before trusting any downloaded file.
		await runReleaseCommandInheritingOutput(context, [
			'gh',
			'attestation',
			'verify',
			path.join(original, 'SHA256SUMS'),
			'--bundle',
			path.join(original, 'provenance.sigstore.json'),
			'--repo',
			repository,
			'--signer-workflow',
			`${repository}/.github/workflows/release.yml`,
			'--source-digest',
			metadata.commit,
			'--source-ref',
			`refs/tags/${tag}`,
		]);
		const checked = verifyReleaseChecksumInventory(original);
		if ([...archiveNames, wasmBindingDistributionManifestFileName].some((name) => !checked.has(name))) {
			throw new Error('Signed inventory is missing release payload files');
		}
		const record = loadWasmBindingDistributionRecord(original);
		if (record.packages.some((distribution) => !checked.has(distribution.name))) {
			throw new Error('Binding archives are absent from signed inventory');
		}
		await verifyWasmBindingDistributions(context, original);
		const npmDistribution = record.packages.find((distribution) => distribution.kind === 'npm');
		if (npmDistribution === undefined) {
			throw new Error('The release lacks its npm binding distribution');
		}
		const wasmModulePath = path.join(original, bundledWasmModuleFileName);
		writeFileSync(
			wasmModulePath,
			selectTheOnlyWasmModuleAmongArchiveMembers(
				readUniqueRegularFileMembersOfArchive(path.join(original, npmDistribution.name)),
			),
		);
		await stages.buildWasmBindingDistributions(context, destinationDirectory, wasmModulePath);
		await stages.installAndTestWasmBindingDistributions(context, path.resolve(destinationDirectory));
		for (const archiveName of archiveNames) {
			copyFileSync(path.join(original, archiveName), path.join(destinationDirectory, archiveName));
		}
		await stages.buildNativeNpmPackages(context, destinationDirectory, metadata.version);
		await stages.installAndTestNativeNpmPackages(context, path.resolve(destinationDirectory));
		await stages.buildNativeWheels(context, destinationDirectory, metadata.version);
		await stages.installAndTestNativeWheels(context, path.resolve(destinationDirectory));
	} finally {
		rmSync(original, { recursive: true, force: true });
	}
	const names = new Set([
		...archiveNames,
		...loadWasmBindingDistributionRecord(destinationDirectory).packages.map((distribution) => distribution.name),
		...loadNativeNpmPackageRecord(destinationDirectory).packages.map((archive) => archive.file),
		...loadNativeWheelRecord(destinationDirectory).packages.map((wheel) => wheel.name),
		wasmBindingDistributionManifestFileName,
		nativeNpmPackageManifestFileName,
		nativeWheelManifestFileName,
	]);
	writeFileSync(
		path.join(destinationDirectory, 'SHA256SUMS'),
		[...names]
			.sort(comparePythonStringsByCodePoint)
			.map((name) => `${sha256HexDigest(readFileSync(path.join(destinationDirectory, name)))}  ${name}\n`)
			.join(''),
	);
}

export async function runRegistryPayloadCommandLine(commandLineArguments: readonly string[]): Promise<void> {
	const { positionals } = parseArgs({ args: [...commandLineArguments], allowPositionals: true, strict: true });
	const [directory, ...unexpected] = positionals;
	if (directory === undefined || unexpected.length > 0) {
		process.stderr.write('usage: registry-payload-from-published-immutable-release.ts directory\n');
		process.exit(2);
	}
	await prepareRegistryPayloadFromPublishedImmutableRelease(createReleaseToolingContextForThisCheckout(), directory);
}

if (import.meta.main) {
	await runRegistryPayloadCommandLine(process.argv.slice(2));
}
