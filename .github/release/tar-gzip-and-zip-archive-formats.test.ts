import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, readFileSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { test } from 'node:test';

import { repositoryRootDirectory } from './external-process-execution.ts';
import {
	type ArchiveFileToWrite,
	readFilesOfZipArchive,
	readRegularFilesOfTarGzArchive,
	writeTarGzArchive,
	writeZipArchive,
} from './tar-gzip-and-zip-archive-formats.ts';

const repositoryFiles: readonly ArchiveFileToWrite[] = [
	{
		memberPath: 'stem/LICENSE.txt',
		contents: readFileSync(path.join(repositoryRootDirectory, 'LICENSE')),
		permissionMode: 0o644,
	},
	{ memberPath: 'stem/rshellcheck', contents: readFileSync('/bin/sh'), permissionMode: 0o755 },
	{
		memberPath: 'stem/completions/README.md',
		contents: readFileSync(path.join(import.meta.dirname, 'README.md')),
		permissionMode: 0o644,
	},
	{
		// 101 bytes: the name field holds 100.
		memberPath: 'rshellcheck-1.2.0-rc.123-dev.0123456789ab-armv7-unknown-linux-musleabihf/completions/rshellcheck.bash',
		contents: readFileSync(path.join(import.meta.dirname, 'package.json')),
		permissionMode: 0o644,
	},
];

function temporaryDirectory(t: { after: (cleanup: () => void) => void }): string {
	const directory = mkdtempSync(path.join(tmpdir(), 'rshellcheck-archive-test-'));
	t.after(() => rmSync(directory, { recursive: true, force: true }));
	return directory;
}

function assertExtractedFilesMatch(directory: string): void {
	for (const file of repositoryFiles) {
		const extracted = path.join(directory, file.memberPath);
		assert.deepEqual(readFileSync(extracted), Buffer.from(file.contents));
		assert.equal(statSync(extracted).mode & 0o777, file.permissionMode);
	}
}

test('the system tar extracts the written tar.gz with its contents and modes', (t) => {
	const directory = temporaryDirectory(t);
	writeFileSync(path.join(directory, 'archive.tar.gz'), writeTarGzArchive(repositoryFiles, 1_000_000_000));
	execFileSync('tar', ['-xzf', 'archive.tar.gz'], { cwd: directory });
	assertExtractedFilesMatch(directory);
	const listing = execFileSync('tar', ['--numeric-owner', '-tvzf', 'archive.tar.gz'], {
		cwd: directory,
		encoding: 'utf8',
	});
	assert.match(listing, /0\/0 .* 2001-09-0[89] .* stem\/rshellcheck/u);
});

test('the system unzip extracts the written zip with its contents and modes', (t) => {
	const directory = temporaryDirectory(t);
	writeFileSync(path.join(directory, 'archive.zip'), writeZipArchive(repositoryFiles));
	execFileSync('unzip', ['-q', 'archive.zip'], { cwd: directory });
	assertExtractedFilesMatch(directory);
});

test('the readers return the files of archives the system tar and zip wrote', (t) => {
	const directory = temporaryDirectory(t);
	const content = path.join(directory, 'content');
	for (const file of repositoryFiles) {
		mkdirSync(path.dirname(path.join(content, file.memberPath)), { recursive: true });
		writeFileSync(path.join(content, file.memberPath), file.contents);
	}
	const topLevelDirectories = [...new Set(repositoryFiles.map((file) => file.memberPath.split('/', 1)[0] ?? ''))];
	execFileSync('tar', ['--format=ustar', '-czf', '../archive.tar.gz', ...topLevelDirectories], { cwd: content });
	execFileSync('zip', ['-q', '-r', '../archive.zip', ...topLevelDirectories], { cwd: content });
	for (const files of [
		readRegularFilesOfTarGzArchive(readFileSync(path.join(directory, 'archive.tar.gz'))),
		readFilesOfZipArchive(readFileSync(path.join(directory, 'archive.zip'))),
	]) {
		for (const file of repositoryFiles) {
			assert.deepEqual(files.get(file.memberPath), Buffer.from(file.contents));
		}
	}
});
