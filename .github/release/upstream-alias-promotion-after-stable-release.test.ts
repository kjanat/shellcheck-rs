import assert from 'node:assert/strict';
import { test } from 'node:test';

import { stableVersionMayReplaceAliasTarget } from './upstream-alias-promotion-after-stable-release.ts';

test('an alias moves only to a stable version no older than its target', () => {
	assert.equal(stableVersionMayReplaceAliasTarget('7.7.0', undefined), true);
	assert.equal(stableVersionMayReplaceAliasTarget('7.7.10', '7.7.9'), true);
	assert.equal(stableVersionMayReplaceAliasTarget('7.7.0', '7.7.0'), true);
	assert.equal(stableVersionMayReplaceAliasTarget('7.7.0', '7.7.1'), false);
	assert.equal(stableVersionMayReplaceAliasTarget('7.8.0-rc.1', undefined), false);
});
