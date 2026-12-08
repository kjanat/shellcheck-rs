import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';

import { repositoryRootDirectory } from './external-process-execution.ts';
import {
	readNpmPlatformTargets,
	serializeJsonOnOneLineLikePythonJsonDumps,
} from './native-cli-npm-platform-packages.ts';
import { parseJsonText } from './parsed-json-guards.ts';
import { releaseBuildTargets } from './release-binary-build-and-packaging-pipeline.ts';

test('the npm platforms cover exactly the release targets', () => {
	assert.deepEqual(
		[...readNpmPlatformTargets().values()].sort(),
		releaseBuildTargets.map(({ target }) => target).sort(),
	);
});

test("package.json files serialize with the separators and escapes of Python's json.dumps", () => {
	assert.equal(
		serializeJsonOnOneLineLikePythonJsonDumps({
			name: '@rshellcheck/x',
			os: ['linux'],
			publishConfig: { access: 'public' },
			note: 'é\u007f',
		}),
		'{"name": "@rshellcheck/x", "os": ["linux"], "publishConfig": {"access": "public"}, "note": "\\u00e9\\u007f"}',
	);
	const launcher = parseJsonText(
		readFileSync(path.join(repositoryRootDirectory, 'bindings/native/npm/package.json'), 'utf8'),
	);
	assert.deepEqual(parseJsonText(serializeJsonOnOneLineLikePythonJsonDumps(launcher)), launcher);
});
