/**
 * Promote completed stable releases to `upstream-<version>` aliases on npm,
 * GHCR and Git, never backwards.
 *
 * Command line: `node upstream-alias-promotion-after-stable-release.ts
 * DIRECTORY`.
 */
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
	isJsonObjectRecord,
	parseJsonTextIntoUnknownValue,
	requireJsonArray,
	requireJsonObjectRecord,
	requireStringPropertyOfJsonObject,
} from './json-values-with-python-compatible-serialization.ts';
import {
	loadNativeNpmPackageRecord,
	readNpmPackageNameOfArchive,
	verifyNativeNpmPackages,
} from './native-cli-npm-platform-packages.ts';
import {
	isNpmServerErrorCode,
	npmRegistryUrl,
	readNpmErrorCodeFromJsonOutput,
} from './npm-registry-publication-with-resumable-verification.ts';
import {
	type MonotonicClockWithSleep,
	parseNpmViewJsonOutputForOnePackageVersion,
	RegistryStateNotVisibleYetError,
	retryReadOnlyRegistryCheckUntilDeadline,
	systemMonotonicClockWithSleep,
} from './registry-visibility-verification-with-bounded-retries.ts';
import {
	readPinnedUpstreamShellCheckRelease,
	readReleaseSourceMetadata,
	releaseBuildTargets,
	type ReleaseSourceMetadata,
} from './release-binary-build-and-packaging-pipeline.ts';
import {
	loadWasmBindingDistributionRecord,
	verifyWasmBindingDistributions,
} from './wasm-binding-npm-and-python-distributions.ts';

const releaseContainerImage = 'ghcr.io/kjanat/shellcheck-rs';
const aliasOwningRepository = 'kjanat/shellcheck-rs';

/** npm error codes that a later dist-tag read may not repeat. */
const transientNpmDistributionTagReadErrorCodes: ReadonlySet<string> = new Set([
	'E404',
	'E408',
	'E429',
	'ETIMEDOUT',
	'ESOCKETTIMEDOUT',
	'ECONNRESET',
	'EAI_AGAIN',
]);

function parseNumericVersionComponents(version: string): number[] {
	return version.split('.').map((component) => {
		if (!/^\d+$/u.test(component.trim())) {
			throw new Error(`invalid literal for int() with base 10: '${component}'`);
		}
		return Number.parseInt(component, 10);
	});
}

/**
 * Whether `current` may replace `previous` as an alias target: only stable
 * versions, and never one older than `previous`.
 */
export function stableReleaseVersionAdvancesAlias(current: string, previous: string | undefined): boolean {
	if (current.includes('-')) {
		return false;
	}
	if (previous === undefined) {
		return true;
	}
	const currentComponents = parseNumericVersionComponents(current);
	const previousComponents = parseNumericVersionComponents(previous);
	for (let index = 0; index < Math.min(currentComponents.length, previousComponents.length); index += 1) {
		const difference = (currentComponents[index] ?? 0) - (previousComponents[index] ?? 0);
		if (difference !== 0) {
			return difference > 0;
		}
	}
	return currentComponents.length >= previousComponents.length;
}

async function runAndCaptureTrimmedOutput(
	context: ReleaseToolingContext,
	commandArguments: readonly [string, ...string[]],
): Promise<string> {
	const { standardOutput } = await runExternalProcessAndRequireSuccessfulExit(context.runExternalProcess, {
		commandArguments,
		workingDirectory: context.repositoryRootDirectory,
		environmentVariables: context.environmentVariables,
		standardOutputHandling: 'capture',
		standardErrorHandling: 'inherit',
	});
	return standardOutput.toString('utf8').trim();
}

export async function requestGitHubApiAsJson(
	context: ReleaseToolingContext,
	apiPath: string,
	...gitHubCommandLineArguments: string[]
): Promise<unknown> {
	return parseJsonTextIntoUnknownValue(
		await runAndCaptureTrimmedOutput(context, ['gh', 'api', apiPath, ...gitHubCommandLineArguments]),
	);
}

export async function promoteContainerImageAliasToExactDigest(
	context: ReleaseToolingContext,
	sourceImage: string,
	aliasImage: string,
): Promise<void> {
	const inspectDigest = (image: string) =>
		runAndCaptureTrimmedOutput(context, [
			'docker',
			'buildx',
			'imagetools',
			'inspect',
			image,
			'--format',
			'{{.Manifest.Digest}}',
		]);
	const digest = await inspectDigest(sourceImage);
	if (!digest.startsWith('sha256:') || digest.length !== 71) {
		throw new Error(`Invalid image digest: ${sourceImage}`);
	}
	const repository = sourceImage.slice(0, sourceImage.lastIndexOf(':'));
	await runExternalProcessAndRequireSuccessfulExit(context.runExternalProcess, {
		commandArguments: ['docker', 'buildx', 'imagetools', 'create', '--tag', aliasImage, `${repository}@${digest}`],
		workingDirectory: context.repositoryRootDirectory,
		environmentVariables: context.environmentVariables,
		standardOutputHandling: 'inherit',
		standardErrorHandling: 'inherit',
	});
	if ((await inspectDigest(aliasImage)) !== digest) {
		throw new Error(`Image alias digest mismatch: ${aliasImage}`);
	}
}

export async function readNpmDistributionTags(
	context: ReleaseToolingContext,
	packageName: string,
	timeoutSeconds: number,
): Promise<Map<string, string>> {
	const commandArguments: [string, ...string[]] = [
		'npm',
		'view',
		packageName,
		'dist-tags',
		'--json',
		`--registry=${npmRegistryUrl}`,
		'--fetch-retries=0',
	];
	const outcome = await context.runExternalProcess({
		commandArguments,
		workingDirectory: context.repositoryRootDirectory,
		environmentVariables: context.environmentVariables,
		standardOutputHandling: 'capture',
		standardErrorHandling: 'capture',
		timeoutSeconds,
	});
	if (outcome.kind === 'timed-out') {
		throw new RegistryStateNotVisibleYetError('npm tag read timed out');
	}
	if (outcome.kind !== 'exited' || outcome.exitCode !== 0) {
		const code = readNpmErrorCodeFromJsonOutput(outcome.standardOutput.toString('utf8'));
		if (code !== undefined && (transientNpmDistributionTagReadErrorCodes.has(code) || isNpmServerErrorCode(code))) {
			throw new RegistryStateNotVisibleYetError(code);
		}
		throw new ExternalProcessFailedError(commandArguments, outcome);
	}
	const tags = requireJsonObjectRecord(
		parseNpmViewJsonOutputForOnePackageVersion(outcome.standardOutput.toString('utf8')),
		`${packageName} dist-tags`,
	);
	return new Map(
		Object.keys(tags).map((tag) => [tag, requireStringPropertyOfJsonObject(tags, tag, `${packageName} dist-tags`)]),
	);
}

export async function promoteNpmDistributionTagAlias(
	context: ReleaseToolingContext,
	packageName: string,
	version: string,
	alias: string,
	clock: MonotonicClockWithSleep,
): Promise<void> {
	const tags = await retryReadOnlyRegistryCheckUntilDeadline(
		packageName,
		(timeoutSeconds) => readNpmDistributionTags(context, packageName, timeoutSeconds),
		clock,
		60,
	);
	if (tags.get(alias) === version) {
		console.log(`${packageName}: ${alias} already points to ${version}`);
		return;
	}
	if (!stableReleaseVersionAdvancesAlias(version, tags.get(alias))) {
		throw new Error(`Refusing to replace newer npm alias: ${packageName}`);
	}
	const commandArguments: [string, ...string[]] = [
		'npm',
		'dist-tag',
		'add',
		`${packageName}@${version}`,
		alias,
		`--registry=${npmRegistryUrl}`,
	];
	const outcome = await context.runExternalProcess({
		commandArguments,
		workingDirectory: context.repositoryRootDirectory,
		environmentVariables: context.environmentVariables,
		standardOutputHandling: 'inherit',
		standardErrorHandling: 'inherit',
		timeoutSeconds: 120,
	});
	if (outcome.kind !== 'exited' || outcome.exitCode !== 0) {
		throw new ExternalProcessFailedError(commandArguments, outcome);
	}
	await retryReadOnlyRegistryCheckUntilDeadline(
		`${packageName}:${alias}`,
		async (timeoutSeconds) => {
			const actual = (await readNpmDistributionTags(context, packageName, timeoutSeconds)).get(alias);
			if (actual === version) {
				return;
			}
			if (!stableReleaseVersionAdvancesAlias(version, actual)) {
				throw new Error(`npm alias moved to a newer version: ${packageName}`);
			}
			throw new RegistryStateNotVisibleYetError(`${alias} update not visible yet`);
		},
		clock,
	);
}

export interface VerifiedStableReleaseForAliasPromotion {
	readonly metadata: ReleaseSourceMetadata;
	readonly upstreamShellCheckVersion: string;
	readonly npmPackageNames: readonly string[];
}

interface ExistingLightweightAliasTag {
	readonly commit: string;
}

async function readExistingUpstreamAliasTag(
	context: ReleaseToolingContext,
	endpoint: string,
	alias: string,
): Promise<ExistingLightweightAliasTag | undefined> {
	// Inspect the exact existing alias; an API failure is not an absent tag.
	const references = requireJsonArray(
		await requestGitHubApiAsJson(context, `${endpoint}/git/matching-refs/tags/${alias}`),
		'matching tag references',
	);
	const existing = references
		.map((reference) => requireJsonObjectRecord(reference, 'tag reference'))
		.find((reference) => reference['ref'] === `refs/tags/${alias}`);
	if (existing === undefined) {
		return undefined;
	}
	const target = requireJsonObjectRecord(existing['object'], 'tag reference object');
	if (target['type'] !== 'commit') {
		throw new Error('Expected a lightweight upstream alias tag');
	}
	return { commit: requireStringPropertyOfJsonObject(target, 'sha', 'tag reference object') };
}

async function readCliVersionAtCommit(
	context: ReleaseToolingContext,
	endpoint: string,
	commit: string,
): Promise<string> {
	// Releases through 1.2.0 hold the CLI crate in `crates/shellcheck-cli`.
	const crates = requireJsonArray(
		await requestGitHubApiAsJson(context, `${endpoint}/contents/crates?ref=${commit}`),
		'crates directory listing',
	);
	const cli = crates
		.map((entry) => (isJsonObjectRecord(entry) ? entry['name'] : undefined))
		.find((name) => name === 'rshellcheck' || name === 'shellcheck-cli');
	if (typeof cli !== 'string') {
		throw new Error(`No CLI crate at ${commit}`);
	}
	const content = requireJsonObjectRecord(
		await requestGitHubApiAsJson(context, `${endpoint}/contents/crates/${cli}/Cargo.toml?ref=${commit}`),
		'Cargo.toml contents',
	);
	const manifest: unknown = parseTomlDocument(
		Buffer.from(requireStringPropertyOfJsonObject(content, 'content', 'Cargo.toml contents'), 'base64').toString(
			'utf8',
		),
	);
	const packageTable = isJsonObjectRecord(manifest) ? manifest['package'] : undefined;
	const version = isJsonObjectRecord(packageTable) ? packageTable['version'] : undefined;
	if (typeof version !== 'string') {
		throw new TypeError(`crates/${cli}/Cargo.toml at ${commit} lacks package.version`);
	}
	return version;
}

async function mapWithConcurrencyLimit<Item>(
	items: readonly Item[],
	limit: number,
	transform: (item: Item) => Promise<void>,
): Promise<void> {
	let next = 0;
	const worker = async (): Promise<void> => {
		while (next < items.length) {
			const item = items[next];
			next += 1;
			if (item !== undefined) {
				await transform(item);
			}
		}
	};
	await Promise.all(Array.from({ length: Math.min(limit, items.length) }, worker));
}

/**
 * Moves the npm dist-tags, the container image tags and last the Git tag
 * `upstream-<version>` to this release, after checking that none of them
 * already names a newer release.
 */
export async function promoteUpstreamAliasesForVerifiedStableRelease(
	context: ReleaseToolingContext,
	release: VerifiedStableReleaseForAliasPromotion,
	clock: MonotonicClockWithSleep = systemMonotonicClockWithSleep,
): Promise<void> {
	const { metadata } = release;
	const version = metadata.version;
	const repository = context.environmentVariables['GITHUB_REPOSITORY'];
	if (repository !== aliasOwningRepository) {
		throw new Error(`Release aliases belong to ${aliasOwningRepository}`);
	}
	const alias = `upstream-${release.upstreamShellCheckVersion}`;
	const endpoint = `repos/${repository}`;
	const existing = await readExistingUpstreamAliasTag(context, endpoint, alias);
	if (existing !== undefined) {
		const previous = await readCliVersionAtCommit(context, endpoint, existing.commit);
		if (!stableReleaseVersionAdvancesAlias(version, previous)) {
			console.log(`Keeping newer upstream alias at ${previous}.`);
			return;
		}
		if (version === previous && existing.commit !== metadata.commit) {
			throw new Error('Same release version points at a different commit');
		}
	}
	const commit = requireJsonObjectRecord(
		await requestGitHubApiAsJson(context, `${endpoint}/commits/${metadata.commit}`),
		'commit',
	);
	const verification = requireJsonObjectRecord(
		requireJsonObjectRecord(commit['commit'], 'commit.commit')['verification'],
		'verification',
	);
	if (verification['verified'] !== true) {
		throw new Error('Refusing to tag an unverified release commit');
	}
	// A failed newer promotion may have moved npm aliases before its Git tag.
	// Inspect every package first so retrying an older run cannot undo that work.
	for (const packageName of release.npmPackageNames) {
		const tags = await retryReadOnlyRegistryCheckUntilDeadline(
			packageName,
			(timeoutSeconds) => readNpmDistributionTags(context, packageName, timeoutSeconds),
			clock,
			60,
		);
		if (!stableReleaseVersionAdvancesAlias(version, tags.get(alias))) {
			console.log(`Keeping newer npm upstream alias for ${packageName}.`);
			return;
		}
	}
	await mapWithConcurrencyLimit(
		release.npmPackageNames,
		8,
		(packageName) => promoteNpmDistributionTagAlias(context, packageName, version, alias, clock),
	);
	if (context.environmentVariables['REGISTRY'] === 'npm') {
		return;
	}
	await promoteContainerImageAliasToExactDigest(
		context,
		`${releaseContainerImage}:${version}`,
		`${releaseContainerImage}:${alias}`,
	);
	for (const { target } of releaseBuildTargets) {
		await promoteContainerImageAliasToExactDigest(
			context,
			`${releaseContainerImage}/binaries:${version}-${target}`,
			`${releaseContainerImage}/binaries:${alias}-${target}`,
		);
	}
	if (existing !== undefined && existing.commit === metadata.commit) {
		// GitHub refuses the job token a ref update, even an unchanged one,
		// while the release commit's workflow files differ from the default
		// branch.
		console.log(`${alias} already points to ${metadata.commit}`);
	} else if (existing !== undefined) {
		await requestGitHubApiAsJson(
			context,
			`${endpoint}/git/refs/tags/${alias}`,
			'--method',
			'PATCH',
			'-f',
			`sha=${metadata.commit}`,
			'-F',
			'force=true',
		);
	} else {
		await requestGitHubApiAsJson(
			context,
			`${endpoint}/git/refs`,
			'--method',
			'POST',
			'-f',
			`ref=refs/tags/${alias}`,
			'-f',
			`sha=${metadata.commit}`,
		);
	}
	const actual = requireJsonObjectRecord(
		await requestGitHubApiAsJson(context, `${endpoint}/git/ref/tags/${alias}`),
		'tag reference',
	);
	if (requireJsonObjectRecord(actual['object'], 'tag reference object')['sha'] !== metadata.commit) {
		throw new Error('Git upstream alias target mismatch');
	}
}

export async function promoteUpstreamAliasesAfterCompletedStableRelease(
	context: ReleaseToolingContext,
	directory: string,
): Promise<void> {
	const metadata = await readReleaseSourceMetadata(context);
	if (!stableReleaseVersionAdvancesAlias(metadata.version, undefined)) {
		console.log('Prerelease: upstream aliases stay unchanged.');
		return;
	}
	await verifyWasmBindingDistributions(context, directory);
	await verifyNativeNpmPackages(context, directory);
	const archivePaths = [
		...loadNativeNpmPackageRecord(directory).packages.map((archive) => path.join(directory, archive.file)),
		...loadWasmBindingDistributionRecord(directory)
			.packages.filter((distribution) => distribution.kind === 'npm')
			.map((distribution) => path.join(directory, distribution.name)),
	];
	await promoteUpstreamAliasesForVerifiedStableRelease(context, {
		metadata,
		upstreamShellCheckVersion: (await readPinnedUpstreamShellCheckRelease(context)).upstream_version,
		npmPackageNames: archivePaths.map(readNpmPackageNameOfArchive),
	});
}

export async function runUpstreamAliasPromotionCommandLine(commandLineArguments: readonly string[]): Promise<void> {
	const { positionals } = parseArgs({ args: [...commandLineArguments], allowPositionals: true, strict: true });
	const [directory, ...unexpected] = positionals;
	if (directory === undefined || unexpected.length > 0) {
		process.stderr.write('usage: upstream-alias-promotion-after-stable-release.ts directory\n');
		process.exit(2);
	}
	await promoteUpstreamAliasesAfterCompletedStableRelease(createReleaseToolingContextForThisCheckout(), directory);
}

if (import.meta.main) {
	await runUpstreamAliasPromotionCommandLine(process.argv.slice(2));
}
