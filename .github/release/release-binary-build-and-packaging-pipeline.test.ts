import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';

import {
	composeReleaseArchiveFileName,
	readReleaseSourceMetadata,
	releaseBuildTargets,
	verifyBinaryMatchesReleaseTarget,
} from './release-binary-build-and-packaging-pipeline.ts';

test('every release target is a target of the pinned Rust toolchain and has its own archive', () => {
	const { rust } = readReleaseSourceMetadata();
	const supported = new Set(
		execFileSync('rustup', ['run', rust, 'rustc', '--print', 'target-list'], { encoding: 'utf8' }).split('\n'),
	);
	for (const { target } of releaseBuildTargets) {
		assert.ok(supported.has(target), `${target} is not a rustc ${rust} target`);
	}
	assert.equal(
		new Set(releaseBuildTargets.map(({ target }) => composeReleaseArchiveFileName('7.7.7', target))).size,
		15,
	);
});

test(
	'the target check rejects the dynamic host shell for static and foreign targets',
	{ skip: process.platform !== 'linux' || process.arch !== 'x64' ? 'needs an x86-64 Linux host' : false },
	() => {
		const shell = readFileSync('/bin/sh');
		assert.throws(() => verifyBinaryMatchesReleaseTarget(shell, 'x86_64-unknown-linux-musl'), /not static/u);
		assert.throws(
			() => verifyBinaryMatchesReleaseTarget(shell, 'x86_64-linux-android'),
			/needs \/system\/bin\/linker64/u,
		);
		assert.throws(
			() => verifyBinaryMatchesReleaseTarget(shell, 'x86_64-unknown-freebsd'),
			/not a x86_64-unknown-freebsd ELF/u,
		);
		assert.throws(
			() => verifyBinaryMatchesReleaseTarget(shell, 'aarch64-unknown-linux-musl'),
			/not a aarch64-unknown-linux-musl ELF/u,
		);
		assert.throws(
			() => verifyBinaryMatchesReleaseTarget(shell, 'x86_64-pc-windows-msvc'),
			/not a x86_64-pc-windows-msvc PE/u,
		);
		assert.throws(
			() => verifyBinaryMatchesReleaseTarget(shell, 'x86_64-apple-darwin'),
			/not a x86_64-apple-darwin Mach-O/u,
		);
	},
);
