import assert from 'node:assert/strict';
import { test } from 'node:test';

import { containerImageTagsOfRelease } from './container-image-tags-of-release.ts';

const image = 'ghcr.io/kjanat/shellcheck-rs';

function tagsWhenPublished(version: string, publishedTags: readonly string[]): string[] {
	return containerImageTagsOfRelease(version, 'owner/name', (command) => {
		assert.ok(command.includes('repos/owner/name/releases?per_page=100'));
		assert.ok(command.includes('--paginate'));
		return publishedTags.join('\n');
	});
}

test('the newest stable release gets `latest`, also when it is resumed', () => {
	const published = ['rshellcheck-v7.8.0-rc.1', 'rshellcheck-v7.7.10', 'rshellcheck-v7.7.9', 'go-tool-v9.0.0'];
	assert.deepEqual(tagsWhenPublished('7.7.10', published), [`${image}:7.7.10`, `${image}:latest`]);
	assert.deepEqual(tagsWhenPublished('7.7.11', published), [`${image}:7.7.11`, `${image}:latest`]);
	assert.deepEqual(tagsWhenPublished('7.7.0', []), [`${image}:7.7.0`, `${image}:latest`]);
});

test('an older release that is resumed leaves `latest` alone', () => {
	const published = ['rshellcheck-v7.7.10', 'rshellcheck-v7.7.9'];
	assert.deepEqual(tagsWhenPublished('7.7.9', published), [`${image}:7.7.9`]);
});

test('a prerelease never gets `latest`', () => {
	assert.deepEqual(tagsWhenPublished('7.8.0-rc.1', ['rshellcheck-v7.7.9']), [`${image}:7.8.0-rc.1`]);
	assert.deepEqual(tagsWhenPublished('7.8.0-rc.1', []), [`${image}:7.8.0-rc.1`]);
});
