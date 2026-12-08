import assert from 'node:assert/strict';
import path from 'node:path';
import { describe, test } from 'node:test';

import { ExternalProcessFailedError, type ExternalProcessOutcome } from './external-process-execution.ts';
import {
	computeNpmSubresourceIntegrityOfArchive,
	NpmRegistryCheckFailedError,
	planMissingNpmPublicationsForArchives,
	publishOneNpmArchiveResumably,
	readNpmRegistryIntegrity,
	waitForNpmRegistryIntegrityToMatch,
} from './npm-registry-publication-with-resumable-verification.ts';
import { RegistryVerificationDeadlineExceededError } from './registry-visibility-verification-with-bounded-retries.ts';
import {
	createHermeticReleaseRepositoryFixture,
	createRecordingExternalProcessRunner,
	createTemporaryDirectoryRemovedAfterTest,
	exitedProcessOutcome,
	frozenClockWithoutSleeping,
	writeFixtureGzippedTarArchive,
} from './release-tooling-test-fixtures.ts';

type TestContextWithCleanup = { readonly after: (cleanup: () => void) => void };

function npmViewResponse(code?: string, integrity?: string): ExternalProcessOutcome {
	return code === undefined
		? exitedProcessOutcome(0, JSON.stringify(integrity))
		: exitedProcessOutcome(1, JSON.stringify({ error: { code } }), code);
}

function timedOutOutcome(timeoutSeconds: number): ExternalProcessOutcome {
	return { kind: 'timed-out', timeoutSeconds, standardOutput: Buffer.alloc(0), standardError: Buffer.alloc(0) };
}

function createExamplePackageFixture(t: TestContextWithCleanup, name = 'example') {
	const { context } = createHermeticReleaseRepositoryFixture((cleanup) => t.after(cleanup));
	const directory = createTemporaryDirectoryRemovedAfterTest((cleanup) => t.after(cleanup));
	const archivePath = path.join(directory, 'package.tgz');
	writeFixtureGzippedTarArchive(archivePath, [
		['package/package.json', Buffer.from(JSON.stringify({ name, version: '7.7.7' }))],
	]);
	return { context, archivePath, integrity: computeNpmSubresourceIntegrityOfArchive(archivePath) };
}

function createSequencedRunner(outcomes: readonly ExternalProcessOutcome[]) {
	let index = 0;
	return createRecordingExternalProcessRunner(() => {
		const outcome = outcomes[Math.min(index, outcomes.length - 1)];
		index += 1;
		assert.ok(outcome !== undefined);
		return outcome;
	});
}

function commandPrefixes(invocations: readonly { readonly commandArguments: readonly string[] }[]): string[] {
	return invocations.map((invocation) => invocation.commandArguments.slice(0, 2).join(' '));
}

describe('resuming partial publication never uploads an accepted version twice', () => {
	test('an existing package is never uploaded', async (t) => {
		const { context, archivePath, integrity } = createExamplePackageFixture(t);
		const recording = createSequencedRunner([npmViewResponse(undefined, integrity)]);
		await publishOneNpmArchiveResumably(
			{ ...context, runExternalProcess: recording.runner },
			archivePath,
			frozenClockWithoutSleeping,
		);
		assert.deepEqual(commandPrefixes(recording.invocations), ['npm view']);
	});

	test('an accepted upload is only verified after conflicts or a timeout', async (t) => {
		const { context, archivePath, integrity } = createExamplePackageFixture(t);
		const publishOutcomes: readonly (readonly [string, ExternalProcessOutcome])[] = [
			[
				'E403 over a published version',
				exitedProcessOutcome(
					1,
					'',
					'npm error E403 You cannot publish over the previously published versions: 7.7.7.',
				),
			],
			[
				'E409 over a staged version',
				exitedProcessOutcome(1, '', 'npm error E409 Cannot publish over previously staged version "7.7.7".'),
			],
			['timed out upload', timedOutOutcome(120)],
			['successful upload', npmViewResponse(undefined, integrity)],
		];
		for (const [scenario, publishOutcome] of publishOutcomes) {
			await t.test(scenario, async () => {
				const recording = createSequencedRunner([
					npmViewResponse('E404'),
					publishOutcome,
					npmViewResponse('E404'),
					npmViewResponse('E503'),
					npmViewResponse(undefined, integrity),
				]);
				await publishOneNpmArchiveResumably(
					{ ...context, runExternalProcess: recording.runner },
					archivePath,
					frozenClockWithoutSleeping,
				);
				const commands = commandPrefixes(recording.invocations);
				assert.equal(commands.filter((command) => command === 'npm publish').length, 1);
				assert.equal(commands.filter((command) => command === 'npm view').length, 4);
			});
		}
	});

	test('transient preflight errors do not trigger publication', async (t) => {
		const { context, archivePath, integrity } = createExamplePackageFixture(t);
		const failures: readonly (readonly [string, ExternalProcessOutcome])[] = [
			['E429', npmViewResponse('E429')],
			['E502', npmViewResponse('E502')],
			['ECONNRESET', npmViewResponse('ECONNRESET')],
			['EAI_AGAIN', npmViewResponse('EAI_AGAIN')],
			['timed out view', timedOutOutcome(30)],
		];
		for (const [scenario, failure] of failures) {
			await t.test(scenario, async () => {
				const recording = createSequencedRunner([failure, npmViewResponse(undefined, integrity)]);
				await publishOneNpmArchiveResumably(
					{ ...context, runExternalProcess: recording.runner },
					archivePath,
					frozenClockWithoutSleeping,
				);
				assert.ok(commandPrefixes(recording.invocations).every((command) => command === 'npm view'));
			});
		}
	});

	test('authentication and integrity errors fail', async (t) => {
		const { context, archivePath, integrity } = createExamplePackageFixture(t);
		for (const code of ['E401', 'E403', 'E409']) {
			await t.test(code, async () => {
				const recording = createSequencedRunner([npmViewResponse(code)]);
				await assert.rejects(
					publishOneNpmArchiveResumably(
						{ ...context, runExternalProcess: recording.runner },
						archivePath,
						frozenClockWithoutSleeping,
					),
					NpmRegistryCheckFailedError,
				);
				assert.equal(recording.invocations.length, 1);
			});
		}
		for (const preexisting of [true, false]) {
			await t.test(preexisting ? 'preexisting with other contents' : 'published with other contents', async () => {
				const replies = preexisting
					? [npmViewResponse(undefined, 'sha512-wrong')]
					: [
						npmViewResponse('E404'),
						npmViewResponse(undefined, integrity),
						npmViewResponse(undefined, 'sha512-wrong'),
					];
				const recording = createSequencedRunner(replies);
				await assert.rejects(
					publishOneNpmArchiveResumably(
						{ ...context, runExternalProcess: recording.runner },
						archivePath,
						frozenClockWithoutSleeping,
					),
					/different contents|does not match/u,
				);
			});
		}
	});

	test('unrelated publication conflicts are not swallowed', async (t) => {
		const { context, archivePath } = createExamplePackageFixture(t);
		for (const message of ['npm error E403 permission denied', 'npm error E409 unknown conflict']) {
			await t.test(message, async () => {
				const recording = createSequencedRunner([npmViewResponse('E404'), exitedProcessOutcome(1, '', message)]);
				await assert.rejects(
					publishOneNpmArchiveResumably(
						{ ...context, runExternalProcess: recording.runner },
						archivePath,
						frozenClockWithoutSleeping,
					),
					ExternalProcessFailedError,
				);
				assert.deepEqual(commandPrefixes(recording.invocations), ['npm view', 'npm publish']);
			});
		}
	});

	test('waiting uses a wall clock deadline that includes request time', async (t) => {
		const { context } = createExamplePackageFixture(t);
		const monotonicReadings = [0, 590, 601];
		const recording = createSequencedRunner([npmViewResponse('E404')]);
		await assert.rejects(
			waitForNpmRegistryIntegrityToMatch(
				{ ...context, runExternalProcess: recording.runner },
				'example@7.7.7',
				'sha512-ok',
				{
					readMonotonicSeconds: () => monotonicReadings.shift() ?? 601,
					sleepForSeconds: async () => {},
				},
			),
			RegistryVerificationDeadlineExceededError,
		);
		assert.equal(recording.invocations.at(-1)?.timeoutSeconds, 10);
	});

	test('a missing preflight is not retried', async (t) => {
		const { context } = createExamplePackageFixture(t);
		const recording = createSequencedRunner([npmViewResponse('E404')]);
		assert.equal(
			await readNpmRegistryIntegrity(
				{ ...context, runExternalProcess: recording.runner },
				'example@7.7.7',
				false,
				frozenClockWithoutSleeping,
			),
			undefined,
		);
		assert.equal(recording.invocations.length, 1);
	});

	test('an integrity inside a list is read', async (t) => {
		const { context } = createExamplePackageFixture(t);
		const recording = createSequencedRunner([exitedProcessOutcome(0, JSON.stringify(['sha512-ok']))]);
		assert.equal(
			await readNpmRegistryIntegrity(
				{ ...context, runExternalProcess: recording.runner },
				'example@7.7.7',
				false,
				frozenClockWithoutSleeping,
			),
			'sha512-ok',
		);
		assert.equal(recording.invocations.length, 1);
	});

	test('the planner only schedules missing packages', async (t) => {
		const { context } = createHermeticReleaseRepositoryFixture((cleanup) => t.after(cleanup));
		const directory = createTemporaryDirectoryRemovedAfterTest((cleanup) => t.after(cleanup));
		const names = [
			'@rshellcheck/rshellcheck-linux-x64',
			'@rshellcheck/rshellcheck-win32-x64',
			'@kjanat/rshellcheck-wasm',
			'@kjanat/rshellcheck',
		];
		const archivePaths = names.map((name, index) => {
			const archivePath = path.join(directory, `${index}.tgz`);
			writeFixtureGzippedTarArchive(archivePath, [
				['package/package.json', Buffer.from(JSON.stringify({ name, version: '7.7.7' }))],
			]);
			return archivePath;
		});
		const integrityBySpec = new Map(
			names.map((name, index) => [`${name}@7.7.7`, computeNpmSubresourceIntegrityOfArchive(archivePaths[index] ?? '')]),
		);
		const answerPublished = (published: ReadonlySet<string>) =>
			createRecordingExternalProcessRunner((invocation) => {
				const spec = invocation.commandArguments[2] ?? '';
				return published.has(spec) ? npmViewResponse(undefined, integrityBySpec.get(spec)) : npmViewResponse('E404');
			});
		const partly = answerPublished(new Set([`${names[0]}@7.7.7`, `${names[2]}@7.7.7`]));
		const partlyPlan = await planMissingNpmPublicationsForArchives(
			{ ...context, runExternalProcess: partly.runner },
			archivePaths,
			frozenClockWithoutSleeping,
		);
		assert.deepEqual(JSON.parse(partlyPlan.matrix), { package: [names[1]] });
		assert.deepEqual([partlyPlan.native, partlyPlan.wasm, partlyPlan.launcher], ['true', 'false', 'true']);
		const everything = answerPublished(new Set(integrityBySpec.keys()));
		const completePlan = await planMissingNpmPublicationsForArchives(
			{ ...context, runExternalProcess: everything.runner },
			archivePaths,
			frozenClockWithoutSleeping,
		);
		assert.deepEqual(JSON.parse(completePlan.matrix), { package: [] });
		assert.deepEqual([completePlan.native, completePlan.wasm, completePlan.launcher], ['false', 'false', 'false']);
	});
});
