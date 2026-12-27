import assert from 'node:assert/strict';
import { test } from 'node:test';

import { readFileNameOfPackedNpmArchive, readNpmPlatformTargets } from './native-cli-npm-platform-packages.ts';
import { releaseBuildTargets } from './release-binary-build-and-packaging-pipeline.ts';

test('the npm platforms cover exactly the release targets', () => {
	assert.deepEqual(
		[...readNpmPlatformTargets().values()].sort(),
		releaseBuildTargets.map(({ target }) => target).sort(),
	);
});

test('npm pack must name exactly one archive, in the output of npm 11 or npm 12', () => {
	const archive = { filename: 'probe-7.7.7.tgz' };
	assert.equal(readFileNameOfPackedNpmArchive(JSON.stringify([archive])), 'probe-7.7.7.tgz');
	assert.equal(readFileNameOfPackedNpmArchive(JSON.stringify({ probe: archive })), 'probe-7.7.7.tgz');
	for (const output of [[], {}, [archive, archive], { probe: archive, other: archive }]) {
		assert.throws(
			() => readFileNameOfPackedNpmArchive(JSON.stringify(output)),
			/npm pack must write exactly one archive/u,
			JSON.stringify(output),
		);
	}
	for (const output of [null, [null], [{}], { probe: { filename: 5 } }]) {
		assert.throws(() => readFileNameOfPackedNpmArchive(JSON.stringify(output)), TypeError, JSON.stringify(output));
	}
});
