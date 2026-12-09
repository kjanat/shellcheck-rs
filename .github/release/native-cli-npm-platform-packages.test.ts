import assert from 'node:assert/strict';
import { test } from 'node:test';

import { readNpmPlatformTargets } from './native-cli-npm-platform-packages.ts';
import { releaseBuildTargets } from './release-binary-build-and-packaging-pipeline.ts';

test('the npm platforms cover exactly the release targets', () => {
	assert.deepEqual(
		[...readNpmPlatformTargets().values()].sort(),
		releaseBuildTargets.map(({ target }) => target).sort(),
	);
});
