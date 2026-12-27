import assert from 'node:assert/strict';
import { test } from 'node:test';

import {
	readNpmDistributionTag,
	stableVersionMayReplaceAliasTarget,
} from './upstream-alias-promotion-after-stable-release.ts';

test('an alias moves only to a stable version no older than its target', () => {
	assert.equal(stableVersionMayReplaceAliasTarget('7.7.0', undefined), true);
	assert.equal(stableVersionMayReplaceAliasTarget('7.7.10', '7.7.9'), true);
	assert.equal(stableVersionMayReplaceAliasTarget('7.7.0', '7.7.0'), true);
	assert.equal(stableVersionMayReplaceAliasTarget('7.7.0', '7.7.1'), false);
	assert.equal(stableVersionMayReplaceAliasTarget('7.8.0-rc.1', undefined), false);
});

test('only a tag that npm does not list counts as absent', () => {
	const alias = 'upstream-0.12.0';
	const askNpm = (answer: unknown) =>
		readNpmDistributionTag('probe', alias, (command) => {
			assert.deepEqual(command.slice(0, 5), ['npm', 'view', 'probe', 'dist-tags', '--json']);
			return { exitCode: 0, standardOutput: JSON.stringify(answer), standardError: '' };
		});
	// npm 11 prints the object, npm 12 a list of one object.
	assert.equal(askNpm({ latest: '7.7.8', [alias]: '7.7.7' }), '7.7.7');
	assert.equal(askNpm([{ latest: '7.7.8', [alias]: '7.7.7' }]), '7.7.7');
	assert.equal(askNpm({ latest: '7.7.8' }), undefined);
	for (const target of [5, null, ['7.7.7']]) {
		assert.throws(() => askNpm({ [alias]: target }), /upstream-0\.12\.0 is not a string/u, JSON.stringify(target));
	}
	for (const answer of [[], null, [{}, {}]]) {
		assert.throws(() => askNpm(answer), /npm view probe dist-tags must give one answer/u, JSON.stringify(answer));
	}
	assert.throws(() => askNpm('7.7.7'), /probe dist-tags is not a JSON object/u);
});
