import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';

const repositoryRootDirectory = path.resolve(import.meta.dirname, '../..');
const readTrackedFile = (file: string) => readFileSync(path.join(repositoryRootDirectory, file), 'utf8');

test('every version in the changelog links to its changes', () => {
	const changelog = readTrackedFile('CHANGELOG.md');
	const versions = [...changelog.matchAll(/^## \[([^\]]+)\]/gmu)].map((match) => match[1]);
	const links = new Map([...changelog.matchAll(/^\[([^\]]+)\]: (\S+)$/gmu)].map((match) => [match[1], match[2]]));
	assert.ok(versions.length > 1);
	assert.deepEqual(versions.filter((version) => !links.has(version)), []);
	const latestRelease = versions.find((version) => version !== 'Unreleased');
	if (versions.includes('Unreleased')) {
		assert.ok(links.get('Unreleased')?.endsWith(`/rshellcheck-v${latestRelease}...HEAD`));
	}
});

test('documents link commits as owner/repository@commit', () => {
	const documents = execFileSync('git', ['ls-files', '*.md', ':!benchmarks/results'], {
		cwd: repositoryRootDirectory,
		encoding: 'utf8',
	}).trim().split('\n');
	const commitAsCode = /`(?=[0-9a-f]*[a-f])(?=[a-f]*[0-9])[0-9a-f]{7,40}`/gu;
	const found = documents.flatMap((document) =>
		[...readTrackedFile(document).matchAll(commitAsCode)].map((match) => `${document}: ${match[0]}`)
	);
	assert.deepEqual(found, []);
});
