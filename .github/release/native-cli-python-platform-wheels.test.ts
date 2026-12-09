import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { mkdtempSync, readFileSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { test } from 'node:test';

import { repositoryRootDirectory } from './external-process-execution.ts';
import { composeNativeWheelMembers } from './native-cli-python-platform-wheels.ts';
import { writeZipArchive } from './tar-gzip-and-zip-archive-formats.ts';

test('every RECORD line of a written wheel matches the file unzip extracts', (t) => {
	const directory = mkdtempSync(path.join(tmpdir(), 'rshellcheck-wheel-test-'));
	t.after(() => rmSync(directory, { recursive: true, force: true }));
	const source = path.join(repositoryRootDirectory, 'bindings/native/python');
	const members = composeNativeWheelMembers('7.7.7', 'manylinux_2_17_x86_64', {
		launcher: readFileSync(path.join(source, 'rshellcheck/__init__.py')),
		binaryName: 'rshellcheck',
		binary: readFileSync('/bin/sh'),
		buildJson: Buffer.from('{}\n'),
		license: readFileSync(path.join(repositoryRootDirectory, 'LICENSE')),
		readme: readFileSync(path.join(source, 'README.md'), 'utf8'),
		requiresPython: '>=3.9',
	});
	writeFileSync(path.join(directory, 'rshellcheck.whl'), writeZipArchive(members));
	execFileSync('unzip', ['-q', 'rshellcheck.whl'], { cwd: directory });
	const recordPath = 'rshellcheck-7.7.7.dist-info/RECORD';
	const lines = readFileSync(path.join(directory, recordPath), 'utf8').trimEnd().split('\n');
	assert.equal(lines.at(-1), `${recordPath},,`);
	assert.deepEqual(
		lines.slice(0, -1).map((line) => line.split(',')[0]),
		members.map((member) => member.memberPath).filter((memberPath) => memberPath !== recordPath),
	);
	for (const line of lines.slice(0, -1)) {
		const [memberPath = '', digest, size] = line.split(',');
		const extracted = readFileSync(path.join(directory, memberPath));
		assert.equal(digest, `sha256=${createHash('sha256').update(extracted).digest('base64url')}`);
		assert.equal(size, String(extracted.length));
	}
	assert.equal(statSync(path.join(directory, 'rshellcheck/bin/rshellcheck')).mode & 0o777, 0o755);
	assert.match(
		readFileSync(path.join(directory, 'rshellcheck-7.7.7.dist-info/WHEEL'), 'utf8'),
		/\nTag: py3-none-manylinux_2_17_x86_64\n$/u,
	);
});
