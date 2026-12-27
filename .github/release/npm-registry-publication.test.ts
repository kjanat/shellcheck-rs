import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { test } from 'node:test';

import { isTarballAlreadyPublished } from './npm-registry-publication.ts';
import { writeTarGzArchive } from './tar-gzip-and-zip-archive-formats.ts';

test('a tarball counts as published only when npm names its integrity', (t) => {
	const directory = mkdtempSync(path.join(tmpdir(), 'rshellcheck-npm-view-test-'));
	t.after(() => rmSync(directory, { recursive: true, force: true }));
	const tarball = path.join(directory, 'probe-7.7.7.tgz');
	const manifest = JSON.stringify({ name: 'probe', version: '7.7.7' });
	const archive = writeTarGzArchive(
		[{ memberPath: 'package/package.json', contents: Buffer.from(manifest), permissionMode: 0o644 }],
		0,
	);
	writeFileSync(tarball, archive);
	const integrity = `sha512-${createHash('sha512').update(archive).digest('base64')}`;
	const askNpm = (answer: unknown, exitCode = 0) =>
		isTarballAlreadyPublished(tarball, (command) => {
			assert.deepEqual(command.slice(0, 5), ['npm', 'view', 'probe@7.7.7', 'dist.integrity', '--json']);
			return { exitCode, standardOutput: JSON.stringify(answer), standardError: 'npm error' };
		});

	// npm 11 prints the string, npm 12 a list of one string.
	assert.equal(askNpm(integrity), true);
	assert.equal(askNpm([integrity]), true);
	assert.equal(askNpm({ error: { code: 'E404' } }, 1), false);
	assert.throws(() => askNpm({ error: { code: 'E500' } }, 1), /Cannot check probe@7\.7\.7: npm error/u);
	assert.throws(() => askNpm('sha512-other'), /already exists with different contents/u);
	for (const answer of [[], null, [null], [integrity, integrity]]) {
		assert.throws(() => askNpm(answer), /npm view probe@7\.7\.7 must give one answer, not /u, JSON.stringify(answer));
	}
	for (const answer of [5, {}, [{ integrity }]]) {
		assert.throws(() => askNpm(answer), /gave an integrity that is not a string/u, JSON.stringify(answer));
	}
});
