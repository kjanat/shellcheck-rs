import assert from 'node:assert/strict';
import { describe, test } from 'node:test';

import {
	type HttpGetOutcome,
	PypiHttpRequestRejectedError,
	verifyPypiReleaseFilesCarryExpectedSha256Digests,
} from './registry-visibility-verification-with-bounded-retries.ts';
import { frozenClockWithoutSleeping } from './release-tooling-test-fixtures.ts';

function pypiReleaseJson(digest?: string): HttpGetOutcome {
	return {
		kind: 'response',
		statusCode: 200,
		bodyText: JSON.stringify({
			urls: digest === undefined ? [] : [{ filename: 'example.whl', digests: { sha256: digest } }],
		}),
	};
}

function createScriptedHttpGetRequester(outcomes: readonly HttpGetOutcome[]): {
	readonly requestHttpGet: (url: string, timeoutSeconds: number) => Promise<HttpGetOutcome>;
	readonly requestedUrls: string[];
} {
	const requestedUrls: string[] = [];
	return {
		requestedUrls,
		requestHttpGet: async (url) => {
			const outcome = outcomes[Math.min(requestedUrls.length, outcomes.length - 1)];
			requestedUrls.push(url);
			assert.ok(outcome !== undefined);
			return outcome;
		},
	};
}

describe('PyPI visibility failures never hide a real checksum mismatch', () => {
	test('waits for missing files and transient failures', async () => {
		const scripted = createScriptedHttpGetRequester([
			{ kind: 'response', statusCode: 404, bodyText: 'missing' },
			{ kind: 'response', statusCode: 503, bodyText: 'unavailable' },
			{ kind: 'network-failure', description: 'connection reset' },
			{ kind: 'network-failure', description: 'The operation was aborted due to timeout' },
			pypiReleaseJson(),
			pypiReleaseJson('ok'),
		]);
		await verifyPypiReleaseFilesCarryExpectedSha256Digests('example', '1.0.0', new Map([['example.whl', 'ok']]), {
			requestHttpGet: scripted.requestHttpGet,
			clock: frozenClockWithoutSleeping,
		});
		assert.equal(scripted.requestedUrls.length, 6);
	});

	test('a mismatch and an authorization error fail immediately', async () => {
		const mismatch = createScriptedHttpGetRequester([pypiReleaseJson('wrong')]);
		await assert.rejects(
			verifyPypiReleaseFilesCarryExpectedSha256Digests('example', '1.0.0', new Map([['example.whl', 'ok']]), {
				requestHttpGet: mismatch.requestHttpGet,
				clock: frozenClockWithoutSleeping,
			}),
			/PyPI digest mismatch/u,
		);
		assert.equal(mismatch.requestedUrls.length, 1);
		const forbidden = createScriptedHttpGetRequester([{ kind: 'response', statusCode: 403, bodyText: 'forbidden' }]);
		await assert.rejects(
			verifyPypiReleaseFilesCarryExpectedSha256Digests('example', '1.0.0', new Map([['example.whl', 'ok']]), {
				requestHttpGet: forbidden.requestHttpGet,
				clock: frozenClockWithoutSleeping,
			}),
			PypiHttpRequestRejectedError,
		);
		assert.equal(forbidden.requestedUrls.length, 1);
	});
});
