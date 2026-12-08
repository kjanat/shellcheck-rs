/**
 * Publish the exact verified npm archives; safely resume partial publication.
 *
 * Command line: `node npm-registry-publication-with-resumable-verification.ts
 * DIRECTORY [--package NAME] [--plan]`.
 */
import { createHash } from 'node:crypto';
import { appendFileSync, readFileSync } from 'node:fs';
import path from 'node:path';
import { parseArgs } from 'node:util';

import {
	createReleaseToolingContextForThisCheckout,
	ExternalProcessFailedError,
	type ReleaseToolingContext,
} from './external-process-execution.ts';
import {
	isJsonObjectRecord,
	parseJsonTextIntoUnknownValue,
	serializeJsonWithPythonJsonDumpsLayout,
} from './json-values-with-python-compatible-serialization.ts';
import {
	loadNativeNpmPackageRecord,
	readNpmPackageNameOfArchive,
	verifyNativeNpmPackages,
} from './native-cli-npm-platform-packages.ts';
import {
	type MonotonicClockWithSleep,
	parseNpmViewJsonOutputForOnePackageVersion,
	RegistryStateNotVisibleYetError,
	retryReadOnlyRegistryCheckUntilDeadline,
	systemMonotonicClockWithSleep,
} from './registry-visibility-verification-with-bounded-retries.ts';
import { readUniqueRegularFileMembersOfArchive, requireArchiveMember } from './tar-gzip-and-zip-archive-formats.ts';
import {
	loadWasmBindingDistributionRecord,
	verifyWasmBindingDistributions,
} from './wasm-binding-npm-and-python-distributions.ts';

export const npmRegistryUrl = 'https://registry.npmjs.org';

/** npm error codes that a later read may not repeat. */
export const transientNpmRegistryErrorCodes: ReadonlySet<string> = new Set([
	'E408',
	'E429',
	'ETIMEDOUT',
	'ESOCKETTIMEDOUT',
	'ECONNRESET',
	'ECONNREFUSED',
	'EAI_AGAIN',
	'ENETUNREACH',
]);

export function isNpmServerErrorCode(code: string): boolean {
	return /^E5\d\d$/u.test(code);
}

export class NpmRegistryCheckFailedError extends Error {
	constructor(message: string) {
		super(message);
		this.name = 'NpmRegistryCheckFailedError';
	}
}

export function computeNpmSubresourceIntegrityOfArchive(archivePath: string): string {
	return `sha512-${createHash('sha512').update(readFileSync(archivePath)).digest('base64')}`;
}

export function readNpmErrorCodeFromJsonOutput(text: string): string | undefined {
	let parsed: unknown;
	try {
		parsed = parseJsonTextIntoUnknownValue(text);
	} catch {
		return undefined;
	}
	const error = isJsonObjectRecord(parsed) ? parsed['error'] : undefined;
	const code = isJsonObjectRecord(error) ? error['code'] : undefined;
	return typeof code === 'string' ? code : undefined;
}

/**
 * The `dist.integrity` npm reports for `spec`, or `undefined` when the
 * version is absent and `waitForMissingVersion` is false.
 */
export async function readNpmRegistryIntegrity(
	context: ReleaseToolingContext,
	spec: string,
	waitForMissingVersion: boolean,
	clock: MonotonicClockWithSleep,
): Promise<string | undefined> {
	return retryReadOnlyRegistryCheckUntilDeadline(
		spec,
		async (timeoutSeconds) => {
			const outcome = await context.runExternalProcess({
				commandArguments: [
					'npm',
					'view',
					spec,
					'dist.integrity',
					'--json',
					`--registry=${npmRegistryUrl}`,
					'--fetch-retries=0',
				],
				workingDirectory: context.repositoryRootDirectory,
				environmentVariables: context.environmentVariables,
				standardOutputHandling: 'capture',
				standardErrorHandling: 'capture',
				timeoutSeconds,
			});
			if (outcome.kind === 'timed-out') {
				throw new RegistryStateNotVisibleYetError('npm view timed out');
			}
			const standardError = outcome.standardError.toString('utf8');
			if (outcome.kind === 'exited' && outcome.exitCode === 0) {
				const value = parseNpmViewJsonOutputForOnePackageVersion(outcome.standardOutput.toString('utf8'));
				if (typeof value !== 'string' || value === '') {
					throw new RegistryStateNotVisibleYetError('integrity not yet visible');
				}
				return value;
			}
			const code = readNpmErrorCodeFromJsonOutput(outcome.standardOutput.toString('utf8'));
			if (code === undefined) {
				throw new NpmRegistryCheckFailedError(`Cannot check ${spec}: ${standardError}`);
			}
			if (code === 'E404' && !waitForMissingVersion) {
				return undefined;
			}
			if (code === 'E404' || transientNpmRegistryErrorCodes.has(code) || isNpmServerErrorCode(code)) {
				throw new RegistryStateNotVisibleYetError(code);
			}
			throw new NpmRegistryCheckFailedError(`Cannot check ${spec}: ${standardError}`);
		},
		clock,
		waitForMissingVersion ? 600 : 60,
	);
}

export function composeNpmPackageSpecOfArchive(archivePath: string): string {
	const manifest = parseJsonTextIntoUnknownValue(
		requireArchiveMember(readUniqueRegularFileMembersOfArchive(archivePath), 'package/package.json').toString('utf8'),
	);
	const name = isJsonObjectRecord(manifest) ? manifest['name'] : undefined;
	const version = isJsonObjectRecord(manifest) ? manifest['version'] : undefined;
	if (typeof name !== 'string' || typeof version !== 'string') {
		throw new TypeError(`${path.basename(archivePath)}: package.json lacks a name or version`);
	}
	return `${name}@${version}`;
}

function splitNpmPackageSpecAtLastAtSign(spec: string): { readonly name: string; readonly version: string } {
	const separator = spec.lastIndexOf('@');
	return { name: spec.slice(0, separator), version: spec.slice(separator + 1) };
}

export async function isArchiveAlreadyPublishedWithIdenticalIntegrity(
	context: ReleaseToolingContext,
	archivePath: string,
	clock: MonotonicClockWithSleep,
): Promise<boolean> {
	const spec = composeNpmPackageSpecOfArchive(archivePath);
	const published = await readNpmRegistryIntegrity(context, spec, false, clock);
	if (published === undefined) {
		return false;
	}
	if (published !== computeNpmSubresourceIntegrityOfArchive(archivePath)) {
		throw new Error(`${spec} already exists with different contents`);
	}
	console.log(`${spec}: identical archive already published`);
	return true;
}

export async function waitForNpmRegistryIntegrityToMatch(
	context: ReleaseToolingContext,
	spec: string,
	expectedIntegrity: string,
	clock: MonotonicClockWithSleep,
): Promise<void> {
	if ((await readNpmRegistryIntegrity(context, spec, true, clock)) !== expectedIntegrity) {
		throw new Error(`${spec}: registry integrity does not match published archive`);
	}
}

function npmAlreadyAcceptedThisVersion(standardError: string): boolean {
	return (
		(standardError.includes('E403')
			&& standardError.includes('You cannot publish over the previously published versions:'))
		|| (standardError.includes('E409') && standardError.includes('Cannot publish over previously staged version'))
	);
}

/**
 * Publishes one archive unless npm already holds it, then waits until the
 * registry reports the archive's integrity. A timed-out upload or a conflict
 * that names this version counts as accepted and goes to that check.
 */
export async function publishOneNpmArchiveResumably(
	context: ReleaseToolingContext,
	archivePath: string,
	clock: MonotonicClockWithSleep = systemMonotonicClockWithSleep,
): Promise<void> {
	const spec = composeNpmPackageSpecOfArchive(archivePath);
	if (await isArchiveAlreadyPublishedWithIdenticalIntegrity(context, archivePath, clock)) {
		return;
	}
	const distributionTag = splitNpmPackageSpecAtLastAtSign(spec).version.includes('-') ? 'next' : 'latest';
	const commandArguments: [string, ...string[]] = [
		'npm',
		'publish',
		path.resolve(archivePath),
		'--access=public',
		'--provenance',
		'--tag',
		distributionTag,
		`--registry=${npmRegistryUrl}`,
	];
	const outcome = await context.runExternalProcess({
		commandArguments,
		workingDirectory: context.repositoryRootDirectory,
		environmentVariables: context.environmentVariables,
		standardOutputHandling: 'capture',
		standardErrorHandling: 'capture',
		timeoutSeconds: 120,
	});
	if (outcome.kind === 'timed-out') {
		console.log(`${spec}: upload response timed out; checking registry before any retry`);
	} else if (outcome.kind === 'exited' && outcome.exitCode === 0) {
		process.stdout.write(outcome.standardOutput);
		process.stdout.write(outcome.standardError);
	} else {
		const message = outcome.standardError.toString('utf8');
		if (!npmAlreadyAcceptedThisVersion(message)) {
			console.log(message);
			throw new ExternalProcessFailedError(commandArguments, outcome);
		}
		console.log(`${spec}: npm already accepted this version; verifying its integrity`);
	}
	await waitForNpmRegistryIntegrityToMatch(context, spec, computeNpmSubresourceIntegrityOfArchive(archivePath), clock);
}

export async function listVerifiedNpmArchivesInPublicationOrder(
	context: ReleaseToolingContext,
	directory: string,
): Promise<string[]> {
	await verifyWasmBindingDistributions(context, directory);
	await verifyNativeNpmPackages(context, directory);
	// In the workflow each dependency has its own job; the launcher runs last.
	return [
		...loadNativeNpmPackageRecord(directory).packages.map((archive) => path.join(directory, archive.file)),
		...loadWasmBindingDistributionRecord(directory)
			.packages.filter((distribution) => distribution.kind === 'npm')
			.map((distribution) => path.join(directory, distribution.name)),
	];
}

async function mapWithConcurrencyLimit<Item, Result>(
	items: readonly Item[],
	limit: number,
	transform: (item: Item) => Promise<Result>,
): Promise<Result[]> {
	const results: Result[] = [];
	let next = 0;
	const worker = async (): Promise<void> => {
		while (next < items.length) {
			const index = next;
			next += 1;
			const item = items[index];
			if (item !== undefined) {
				results[index] = await transform(item);
			}
		}
	};
	await Promise.all(Array.from({ length: Math.min(limit, items.length) }, worker));
	return results;
}

export interface MissingNpmPublicationPlan {
	readonly matrix: string;
	readonly native: 'true' | 'false';
	readonly wasm: 'true' | 'false';
	readonly launcher: 'true' | 'false';
}

export async function planMissingNpmPublicationsForArchives(
	context: ReleaseToolingContext,
	archivePaths: readonly string[],
	clock: MonotonicClockWithSleep = systemMonotonicClockWithSleep,
): Promise<MissingNpmPublicationPlan> {
	const present = await mapWithConcurrencyLimit(
		archivePaths,
		8,
		(archivePath) => isArchiveAlreadyPublishedWithIdenticalIntegrity(context, archivePath, clock),
	);
	const missing = archivePaths
		.filter((_, index) => present[index] !== true)
		.map((archivePath) => splitNpmPackageSpecAtLastAtSign(composeNpmPackageSpecOfArchive(archivePath)).name);
	const native = missing.filter((name) => name.startsWith('@rshellcheck/'));
	console.log(
		`npm: ${
			present.filter((published) => published).length
		}/${archivePaths.length} identical packages already published; ${missing.length} missing`,
	);
	return {
		matrix: serializeJsonWithPythonJsonDumpsLayout(
			{ package: native },
			{ kind: 'single-line-with-spaces', sortKeys: false },
		),
		native: native.length > 0 ? 'true' : 'false',
		wasm: missing.includes('@kjanat/rshellcheck-wasm') ? 'true' : 'false',
		launcher: missing.includes('@kjanat/rshellcheck') ? 'true' : 'false',
	};
}

export async function publishVerifiedNpmArchives(
	context: ReleaseToolingContext,
	directory: string,
	selectedPackageName: string | undefined,
): Promise<void> {
	let archivePaths = await listVerifiedNpmArchivesInPublicationOrder(context, directory);
	if (selectedPackageName !== undefined) {
		archivePaths = archivePaths.filter((archivePath) =>
			readNpmPackageNameOfArchive(archivePath) === selectedPackageName
		);
		if (archivePaths.length !== 1) {
			throw new Error(`Expected exactly one archive for ${selectedPackageName}`);
		}
	}
	for (const archivePath of archivePaths) {
		await publishOneNpmArchiveResumably(context, archivePath);
	}
}

export async function runNpmRegistryPublicationCommandLine(commandLineArguments: readonly string[]): Promise<void> {
	const { values, positionals } = parseArgs({
		args: [...commandLineArguments],
		options: { package: { type: 'string' }, plan: { type: 'boolean', default: false } },
		allowPositionals: true,
		strict: true,
	});
	const [directory, ...unexpected] = positionals;
	if (directory === undefined || unexpected.length > 0) {
		process.stderr.write(
			'usage: npm-registry-publication-with-resumable-verification.ts directory [--package PACKAGE] [--plan]\n',
		);
		process.exit(2);
	}
	const context = createReleaseToolingContextForThisCheckout();
	if (values.plan) {
		const plan = await planMissingNpmPublicationsForArchives(
			context,
			await listVerifiedNpmArchivesInPublicationOrder(context, directory),
		);
		const gitHubOutput = context.environmentVariables['GITHUB_OUTPUT'] ?? '';
		if (gitHubOutput !== '') {
			appendFileSync(
				gitHubOutput,
				Object.entries(plan).map(([key, value]) => `${key}=${value}\n`).join(''),
				'utf8',
			);
		} else {
			console.log(
				serializeJsonWithPythonJsonDumpsLayout(
					{ matrix: plan.matrix, native: plan.native, wasm: plan.wasm, launcher: plan.launcher },
					{ kind: 'single-line-with-spaces', sortKeys: false },
				),
			);
		}
	} else {
		await publishVerifiedNpmArchives(context, directory, values.package);
	}
}

if (import.meta.main) {
	await runNpmRegistryPublicationCommandLine(process.argv.slice(2));
}
