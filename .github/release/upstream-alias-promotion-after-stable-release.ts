/**
 * Point the `upstream-<version>` aliases on npm, GHCR and Git at a completed
 * stable release, never at an older release than they name.
 *
 * Command line: `node upstream-alias-promotion-after-stable-release.ts DIRECTORY`.
 */
import { arg, cli, command, flag } from '@kjanat/dreamcli';
import { parse as parseTomlDocument } from 'smol-toml';

import {
	runCommandAndCaptureOutput,
	runCommandAndRequireSuccess,
	runCommandWithInheritedOutput,
	runGitHubCommandAndRequireSuccess,
} from './external-process-execution.ts';
import { npmPackageNameAndVersionOfTarball } from './native-cli-npm-platform-packages.ts';
import { listVerifiedNpmTarballs, npmRegistryUrl } from './npm-registry-publication.ts';
import {
	isJsonArray,
	isJsonObject,
	parseJsonText,
	requireJsonArray,
	requireJsonObject,
	requireStringField,
} from './parsed-json-guards.ts';
import {
	gitHubRepositoryPattern,
	readPinnedUpstreamShellCheckRelease,
	readReleaseSourceMetadata,
	releaseBuildTargets,
} from './release-binary-build-and-packaging-pipeline.ts';

const releaseContainerImage = 'ghcr.io/kjanat/shellcheck-rs';

/** Whether `current` may replace `previous` as an alias target: a stable version no older than `previous`. */
export function stableVersionMayReplaceAliasTarget(current: string, previous: string | undefined): boolean {
	if (current.includes('-')) {
		return false;
	}
	if (previous === undefined) {
		return true;
	}
	const parse = (version: string) => version.split('.').map((part) => {
		if (!/^\d+$/u.test(part)) {
			throw new Error(`Alias target ${version} is not a stable version`);
		}
		return Number.parseInt(part, 10);
	});
	const [currentParts, previousParts] = [parse(current), parse(previous)];
	for (let index = 0; index < Math.min(currentParts.length, previousParts.length); index += 1) {
		const difference = (currentParts[index] ?? 0) - (previousParts[index] ?? 0);
		if (difference !== 0) {
			return difference > 0;
		}
	}
	return currentParts.length >= previousParts.length;
}

function requestGitHubApi(apiPath: string, ...gitHubArguments: string[]): unknown {
	return parseJsonText(runGitHubCommandAndRequireSuccess(['gh', 'api', apiPath, ...gitHubArguments]));
}

function readNpmDistributionTag(packageName: string, alias: string): string | undefined {
	const view = runCommandAndCaptureOutput([
		'npm',
		'view',
		packageName,
		'dist-tags',
		'--json',
		`--registry=${npmRegistryUrl}`,
	]);
	if (view.exitCode !== 0) {
		throw new Error(`Cannot read the dist-tags of ${packageName}: ${view.standardError}`);
	}
	let tags = parseJsonText(view.standardOutput);
	// npm 12 prints the field of a single matching version inside a list.
	if (isJsonArray(tags) && tags.length === 1) {
		[tags] = tags;
	}
	const target = requireJsonObject(tags, `${packageName} dist-tags`)[alias];
	return typeof target === 'string' ? target : undefined;
}

/** The CLI crate version at `commit`; releases through 1.2.0 hold the crate in `crates/shellcheck-cli`. */
function readCliVersionAtCommit(endpoint: string, commit: string): string {
	const crates = requireJsonArray(requestGitHubApi(`${endpoint}/contents/crates?ref=${commit}`), 'crates listing');
	const cli = crates.map((entry) => (isJsonObject(entry) ? entry['name'] : undefined)).find((name) =>
		name === 'rshellcheck' || name === 'shellcheck-cli'
	);
	if (typeof cli !== 'string') {
		throw new Error(`No CLI crate at ${commit}`);
	}
	const content = requireJsonObject(
		requestGitHubApi(`${endpoint}/contents/crates/${cli}/Cargo.toml?ref=${commit}`),
		'Cargo.toml',
	);
	const manifest: unknown = parseTomlDocument(
		Buffer.from(requireStringField(content, 'content', 'Cargo.toml'), 'base64').toString('utf8'),
	);
	const packageTable = isJsonObject(manifest) ? manifest['package'] : undefined;
	return requireStringField(
		requireJsonObject(packageTable, `crates/${cli}/Cargo.toml package`),
		'version',
		'Cargo.toml',
	);
}

export function promoteUpstreamAliasesToStableRelease(
	directory: string,
	{ repository, registries }: { readonly repository: string; readonly registries: 'all' | 'npm' },
): void {
	const metadata = readReleaseSourceMetadata();
	if (!stableVersionMayReplaceAliasTarget(metadata.version, undefined)) {
		console.log('Prerelease: upstream aliases stay unchanged.');
		return;
	}
	const npmPackageNames = listVerifiedNpmTarballs(directory).map((tarball) =>
		npmPackageNameAndVersionOfTarball(tarball).name
	);
	const alias = `upstream-${readPinnedUpstreamShellCheckRelease().version}`;
	const endpoint = `repos/${repository}`;
	// An API failure is not an absent tag: read the exact existing alias.
	const existing = requireJsonArray(requestGitHubApi(`${endpoint}/git/matching-refs/tags/${alias}`), 'matching refs')
		.map((reference) => requireJsonObject(reference, 'tag reference'))
		.find((reference) => reference['ref'] === `refs/tags/${alias}`);
	let existingCommit: string | undefined;
	if (existing !== undefined) {
		const target = requireJsonObject(existing['object'], 'tag reference object');
		if (target['type'] !== 'commit') {
			throw new Error('Expected a lightweight upstream alias tag');
		}
		existingCommit = requireStringField(target, 'sha', 'tag reference object');
		const previous = readCliVersionAtCommit(endpoint, existingCommit);
		if (!stableVersionMayReplaceAliasTarget(metadata.version, previous)) {
			console.log(`The upstream alias names the newer release ${previous}.`);
			return;
		}
		if (metadata.version === previous && existingCommit !== metadata.commit) {
			throw new Error('Same release version points at a different commit');
		}
	}
	const verified = runGitHubCommandAndRequireSuccess([
		'gh',
		'api',
		`${endpoint}/commits/${metadata.commit}`,
		'--jq',
		'.commit.verification.verified',
	]);
	if (verified !== 'true') {
		throw new Error('Refusing to tag an unverified release commit');
	}
	// A failed newer promotion may have moved npm aliases before its Git tag.
	// Inspect every package first so retrying an older run cannot undo that work.
	const currentTargets = new Map(npmPackageNames.map((name) => [name, readNpmDistributionTag(name, alias)]));
	for (const [name, target] of currentTargets) {
		if (!stableVersionMayReplaceAliasTarget(metadata.version, target)) {
			console.log(`The npm upstream alias of ${name} names the newer release ${target ?? ''}.`);
			return;
		}
	}
	for (const [name, target] of currentTargets) {
		if (target !== metadata.version) {
			runCommandWithInheritedOutput([
				'npm',
				'dist-tag',
				'add',
				`${name}@${metadata.version}`,
				alias,
				`--registry=${npmRegistryUrl}`,
			]);
		}
	}
	if (registries === 'npm') {
		return;
	}
	const images: [string, string][] = [
		[`${releaseContainerImage}:${metadata.version}`, `${releaseContainerImage}:${alias}`],
		...releaseBuildTargets.map(({ target }): [string, string] => [
			`${releaseContainerImage}/binaries:${metadata.version}-${target}`,
			`${releaseContainerImage}/binaries:${alias}-${target}`,
		]),
	];
	for (const [source, aliasImage] of images) {
		const digest = runCommandAndRequireSuccess([
			'docker',
			'buildx',
			'imagetools',
			'inspect',
			source,
			'--format',
			'{{.Manifest.Digest}}',
		]);
		if (!/^sha256:[0-9a-f]{64}$/u.test(digest)) {
			throw new Error(`Invalid image digest: ${source}`);
		}
		const repository = source.slice(0, source.lastIndexOf(':'));
		runCommandWithInheritedOutput([
			'docker',
			'buildx',
			'imagetools',
			'create',
			'--tag',
			aliasImage,
			`${repository}@${digest}`,
		]);
	}
	if (existingCommit === metadata.commit) {
		// GitHub refuses the job token a ref update, even an unchanged one,
		// while the release commit's workflow files differ from the default
		// branch.
		console.log(`${alias} already points to ${metadata.commit}`);
	} else if (existingCommit !== undefined) {
		requestGitHubApi(
			`${endpoint}/git/refs/tags/${alias}`,
			'--method',
			'PATCH',
			'-f',
			`sha=${metadata.commit}`,
			'-F',
			'force=true',
		);
	} else {
		requestGitHubApi(
			`${endpoint}/git/refs`,
			'--method',
			'POST',
			'-f',
			`ref=refs/tags/${alias}`,
			'-f',
			`sha=${metadata.commit}`,
		);
	}
}

if (import.meta.main) {
	await cli('upstream-alias-promotion-after-stable-release')
		.default(
			command('promote')
				.description('Move the upstream-VERSION aliases on npm, GHCR and Git to this stable release')
				.arg('directory', arg.path({ type: 'directory' }).describe('Release payload directory'))
				.flag(
					'repository',
					flag.string({ pattern: gitHubRepositoryPattern }).env('GITHUB_REPOSITORY').describe(
						'OWNER/NAME of the GitHub repository',
					).required(),
				)
				.flag(
					'registries',
					flag.enum(['all', 'npm']).env('REGISTRY').describe('Registries whose aliases move').default('all'),
				)
				.action(({ args, flags }) =>
					promoteUpstreamAliasesToStableRelease(args.directory, {
						repository: flags.repository,
						registries: flags.registries,
					})
				),
		)
		.run();
}
