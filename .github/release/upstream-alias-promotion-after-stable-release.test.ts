import assert from 'node:assert/strict';
import { describe, test } from 'node:test';

import { ExternalProcessFailedError, type ExternalProcessInvocation } from './external-process-execution.ts';
import { RegistryStateNotVisibleYetError } from './registry-visibility-verification-with-bounded-retries.ts';
import { releaseBuildTargets } from './release-binary-build-and-packaging-pipeline.ts';
import {
	commandStartsWith,
	createHermeticReleaseRepositoryFixture,
	createRecordingExternalProcessRunner,
	exitedProcessOutcome,
	fixtureUpstreamShellCheckVersion,
	frozenClockWithoutSleeping,
} from './release-tooling-test-fixtures.ts';
import {
	promoteContainerImageAliasToExactDigest,
	promoteNpmDistributionTagAlias,
	promoteUpstreamAliasesForVerifiedStableRelease,
	readNpmDistributionTags,
	stableReleaseVersionAdvancesAlias,
} from './upstream-alias-promotion-after-stable-release.ts';

type TestContextWithCleanup = { readonly after: (cleanup: () => void) => void };

const alias = `upstream-${fixtureUpstreamShellCheckVersion}`;

function createAliasContext(t: TestContextWithCleanup, environment: Readonly<Record<string, string>> = {}) {
	const { context } = createHermeticReleaseRepositoryFixture((cleanup) => t.after(cleanup));
	return {
		...context,
		environmentVariables: {
			...context.environmentVariables,
			GITHUB_REPOSITORY: 'kjanat/shellcheck-rs',
			...environment,
		},
	};
}

function base64OfCargoManifestWithVersion(version: string): string {
	return Buffer.from(`[package]\nversion="${version}"`).toString('base64');
}

/** Answers `gh api` from `responses` in order, docker digests from `digests`, and records both. */
function createGitHubAndDockerRunner(responses: readonly unknown[], digests: readonly string[] = []) {
	const apiResponses = [...responses];
	const digestAnswers = [...digests];
	const recording = createRecordingExternalProcessRunner((invocation) => {
		if (commandStartsWith(invocation, ['gh', 'api'])) {
			const response = apiResponses.shift();
			assert.ok(response !== undefined, `unexpected gh api call ${invocation.commandArguments.join(' ')}`);
			return exitedProcessOutcome(0, JSON.stringify(response));
		}
		if (commandStartsWith(invocation, ['docker', 'buildx', 'imagetools', 'inspect'])) {
			return exitedProcessOutcome(0, `${digestAnswers.shift() ?? `sha256:${'a'.repeat(64)}`}\n`);
		}
		if (commandStartsWith(invocation, ['docker', 'buildx', 'imagetools', 'create'])) {
			return exitedProcessOutcome(0);
		}
		return 'run-for-real';
	});
	const gitHubApiCalls = (): ExternalProcessInvocation[] =>
		recording.invocations.filter((invocation) => commandStartsWith(invocation, ['gh', 'api']));
	const imagePromotions = (): ExternalProcessInvocation[] =>
		recording.invocations.filter((invocation) =>
			commandStartsWith(invocation, ['docker', 'buildx', 'imagetools', 'create'])
		);
	return { recording, gitHubApiCalls, imagePromotions };
}

function npmDistributionTagRunner(tagSequence: readonly Readonly<Record<string, string>>[]) {
	const remaining = [...tagSequence];
	return createRecordingExternalProcessRunner((invocation) => {
		if (commandStartsWith(invocation, ['npm', 'view'])) {
			const tags = remaining.length > 1 ? remaining.shift() : remaining[0];
			return exitedProcessOutcome(0, JSON.stringify(tags ?? {}));
		}
		return exitedProcessOutcome(0);
	});
}

describe('moving aliases preserve release identity and never promote prereleases', () => {
	test('versions only move forward', () => {
		assert.equal(stableReleaseVersionAdvancesAlias('7.7.0', undefined), true);
		assert.equal(stableReleaseVersionAdvancesAlias('7.7.10', '7.7.9'), true);
		assert.equal(stableReleaseVersionAdvancesAlias('7.7.0', '7.7.0'), true);
		assert.equal(stableReleaseVersionAdvancesAlias('7.7.0', '7.7.1'), false);
		assert.equal(stableReleaseVersionAdvancesAlias('7.8.0-rc.1', undefined), false);
	});

	test('an image alias uses and verifies the exact digest', async (t) => {
		const context = createAliasContext(t);
		const digest = `sha256:${'a'.repeat(64)}`;
		const matching = createGitHubAndDockerRunner([], [digest, digest]);
		await promoteContainerImageAliasToExactDigest(
			{ ...context, runExternalProcess: matching.recording.runner },
			'ghcr.io/example/image:7.7.7',
			`ghcr.io/example/image:${alias}`,
		);
		assert.ok(matching.imagePromotions()[0]?.commandArguments.includes(`ghcr.io/example/image@${digest}`));
		const moved = createGitHubAndDockerRunner([], [digest, `sha256:${'b'.repeat(64)}`]);
		await assert.rejects(
			promoteContainerImageAliasToExactDigest(
				{ ...context, runExternalProcess: moved.recording.runner },
				'ghcr.io/example/image:7.7.7',
				`ghcr.io/example/image:${alias}`,
			),
			/digest mismatch/u,
		);
	});

	test('an npm alias waits for visibility without rewriting', async (t) => {
		const context = createAliasContext(t);
		const recording = npmDistributionTagRunner([{}, {}, { [alias]: '7.7.1' }]);
		await promoteNpmDistributionTagAlias(
			{ ...context, runExternalProcess: recording.runner },
			'@rshellcheck/rshellcheck-linux-x64',
			'7.7.1',
			alias,
			frozenClockWithoutSleeping,
		);
		const writes = recording.invocations.filter((invocation) => commandStartsWith(invocation, ['npm', 'dist-tag']));
		assert.equal(writes.length, 1);
		assert.deepEqual(writes[0]?.commandArguments.slice(1, 5), [
			'dist-tag',
			'add',
			'@rshellcheck/rshellcheck-linux-x64@7.7.1',
			alias,
		]);
	});

	test('an existing alias is not written again', async (t) => {
		const context = createAliasContext(t);
		const current = npmDistributionTagRunner([{ [alias]: '7.7.1' }]);
		await promoteNpmDistributionTagAlias(
			{ ...context, runExternalProcess: current.runner },
			'@kjanat/rshellcheck',
			'7.7.1',
			alias,
			frozenClockWithoutSleeping,
		);
		assert.ok(current.invocations.every((invocation) => commandStartsWith(invocation, ['npm', 'view'])));
		const newer = npmDistributionTagRunner([{ [alias]: '7.7.2' }]);
		await assert.rejects(
			promoteNpmDistributionTagAlias(
				{ ...context, runExternalProcess: newer.runner },
				'@kjanat/rshellcheck',
				'7.7.1',
				alias,
				frozenClockWithoutSleeping,
			),
		);
		assert.ok(newer.invocations.every((invocation) => commandStartsWith(invocation, ['npm', 'view'])));
	});

	test('Git promotion comes last and is verified', async (t) => {
		const metadata = { version: '7.7.1', commit: 'a'.repeat(40), rust: '1.99.0' };
		for (const cli of [undefined, 'shellcheck-cli', 'rshellcheck']) {
			await t.test(cli ?? 'no existing alias', async (subtest) => {
				const context = createAliasContext(subtest);
				const exists = cli !== undefined;
				const responses: unknown[] = [
					exists ? [{ ref: `refs/tags/${alias}`, object: { type: 'commit', sha: 'b'.repeat(40) } }] : [],
				];
				if (exists) {
					responses.push([{ name: 'conformance' }, { name: cli }]);
					responses.push({ content: base64OfCargoManifestWithVersion('7.7.0') });
				}
				responses.push({ commit: { verification: { verified: true } } }, {}, { object: { sha: metadata.commit } });
				const runner = createGitHubAndDockerRunner(responses);
				await promoteUpstreamAliasesForVerifiedStableRelease(
					{ ...context, runExternalProcess: runner.recording.runner },
					{ metadata, upstreamShellCheckVersion: fixtureUpstreamShellCheckVersion, npmPackageNames: [] },
					frozenClockWithoutSleeping,
				);
				assert.equal(runner.imagePromotions().length, 1 + releaseBuildTargets.length);
				const apiCalls = runner.gitHubApiCalls();
				if (exists) {
					assert.equal(
						apiCalls[2]?.commandArguments[2],
						`repos/kjanat/shellcheck-rs/contents/crates/${cli}/Cargo.toml?ref=${'b'.repeat(40)}`,
					);
				}
				assert.ok(apiCalls.at(-2)?.commandArguments.includes(exists ? 'PATCH' : 'POST'));
				assert.ok(apiCalls.at(-1)?.commandArguments[2]?.endsWith(`/git/ref/tags/${alias}`));
			});
		}
	});

	test('an alias already on the release commit is not written', async (t) => {
		const context = createAliasContext(t);
		const metadata = { version: '7.7.1', commit: 'a'.repeat(40), rust: '1.99.0' };
		const reference = { ref: `refs/tags/${alias}`, object: { type: 'commit', sha: 'a'.repeat(40) } };
		const responses = [
			[reference],
			[{ name: 'rshellcheck' }],
			{ content: base64OfCargoManifestWithVersion('7.7.1') },
			{ commit: { verification: { verified: true } } },
			reference,
		];
		const runner = createGitHubAndDockerRunner(responses);
		await promoteUpstreamAliasesForVerifiedStableRelease(
			{ ...context, runExternalProcess: runner.recording.runner },
			{ metadata, upstreamShellCheckVersion: fixtureUpstreamShellCheckVersion, npmPackageNames: [] },
			frozenClockWithoutSleeping,
		);
		assert.equal(runner.gitHubApiCalls().length, responses.length);
		for (const call of runner.gitHubApiCalls()) {
			assert.ok(!call.commandArguments.includes('--method'));
		}
	});

	test('an npm-only promotion writes no Git or Docker tags', async (t) => {
		const context = createAliasContext(t, { REGISTRY: 'npm' });
		const runner = createGitHubAndDockerRunner([[], { commit: { verification: { verified: true } } }]);
		await promoteUpstreamAliasesForVerifiedStableRelease(
			{ ...context, runExternalProcess: runner.recording.runner },
			{
				metadata: { version: '7.7.0', commit: 'a'.repeat(40), rust: '1.99.0' },
				upstreamShellCheckVersion: fixtureUpstreamShellCheckVersion,
				npmPackageNames: [],
			},
			frozenClockWithoutSleeping,
		);
		assert.equal(runner.gitHubApiCalls().length, 2);
		assert.equal(runner.imagePromotions().length, 0);
	});

	test('alias reads retry transient errors and reject permission errors', async (t) => {
		const context = createAliasContext(t);
		const unavailable = createRecordingExternalProcessRunner(() =>
			exitedProcessOutcome(1, '{"error":{"code":"E503"}}')
		);
		await assert.rejects(
			readNpmDistributionTags({ ...context, runExternalProcess: unavailable.runner }, 'example', 30),
			RegistryStateNotVisibleYetError,
		);
		const forbidden = createRecordingExternalProcessRunner(() => exitedProcessOutcome(1, '{"error":{"code":"E403"}}'));
		await assert.rejects(
			readNpmDistributionTags({ ...context, runExternalProcess: forbidden.runner }, 'example', 30),
			ExternalProcessFailedError,
		);
	});

	test('alias reads accept both npm output shapes', async (t) => {
		const context = createAliasContext(t);
		const tags = { [alias]: '7.7.0', latest: '7.8.0' };
		for (const shape of [tags, [tags]]) {
			const runner = createRecordingExternalProcessRunner(() => exitedProcessOutcome(0, JSON.stringify(shape)));
			assert.deepEqual(
				Object.fromEntries(
					await readNpmDistributionTags({ ...context, runExternalProcess: runner.runner }, 'example', 30),
				),
				tags,
			);
		}
		const ambiguous = createRecordingExternalProcessRunner(() => exitedProcessOutcome(0, JSON.stringify([tags, tags])));
		await assert.rejects(readNpmDistributionTags({ ...context, runExternalProcess: ambiguous.runner }, 'example', 30));
	});
});
