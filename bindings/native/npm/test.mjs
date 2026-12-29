import assert from 'node:assert/strict';
import { test } from 'node:test';
import { binaryPath } from './rshellcheck.mjs';

test('an unsupported platform and a missing platform package fail by name', () => {
	assert.throws(() => binaryPath('plan9', 'x64'), /does not support plan9-x64/);
	assert.throws(() => binaryPath('android', 'ia32'), /Missing @rshellcheck\/rshellcheck-android-ia32/);
});

test('outside Node.js the platform and the arch must be given', () => {
	const { process } = globalThis;
	try {
		globalThis.process = undefined;
		assert.throws(() => binaryPath(), { name: 'TypeError', message: /needs a platform and an arch/ });
		assert.throws(() => binaryPath('linux'), { name: 'TypeError', message: /needs a platform and an arch/ });
	} finally {
		globalThis.process = process;
	}
});
