/**
 * Print the tags the CLI container image of a release gets, one per line: its
 * version, and `latest` unless a newer stable release is published.
 *
 * Command line: `node container-image-tags-of-release.ts --help`.
 */
import { cli, command, flag } from '@kjanat/dreamcli';

import { runGitHubCommandAndRequireSuccess } from './external-process-execution.ts';
import {
	gitHubRepositoryPattern,
	releaseLabelPattern,
	releaseTagPrefix,
} from './release-binary-build-and-packaging-pipeline.ts';
import {
	releaseContainerImage,
	stableVersionMayReplaceAliasTarget,
} from './upstream-alias-promotion-after-stable-release.ts';

export function containerImageTagsOfRelease(
	version: string,
	repository: string,
	runGitHubCommand = runGitHubCommandAndRequireSuccess,
): string[] {
	const publishedVersions = runGitHubCommand([
		'gh',
		'api',
		'--paginate',
		`repos/${repository}/releases?per_page=100`,
		'--jq',
		'.[] | select(.draft == false) | .tag_name',
	]).split('\n').filter((tag) => tag.startsWith(releaseTagPrefix)).map((tag) => tag.slice(releaseTagPrefix.length));
	// Resuming an older release must not move `latest` back to it.
	const isNewestStableRelease = [undefined, ...publishedVersions.filter((published) => !published.includes('-'))]
		.every((published) => stableVersionMayReplaceAliasTarget(version, published));
	return [version, ...(isNewestStableRelease ? ['latest'] : [])].map((tag) => `${releaseContainerImage}:${tag}`);
}

if (import.meta.main) {
	await cli('container-image-tags-of-release')
		.default(
			command('tags')
				.description('Print the tags of the CLI container image of a release, one per line')
				.flag(
					'label',
					flag.string({ pattern: releaseLabelPattern }).env('LABEL').describe('Version of the release').required(),
				)
				.flag(
					'repository',
					flag.string({ pattern: gitHubRepositoryPattern }).env('GITHUB_REPOSITORY').describe(
						'OWNER/NAME of the GitHub repository',
					).required(),
				)
				.action(({ flags }) => {
					process.stdout.write(`${containerImageTagsOfRelease(flags.label, flags.repository).join('\n')}\n`);
				}),
		)
		.run();
}
