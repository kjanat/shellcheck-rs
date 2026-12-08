import assert from 'node:assert/strict';
import { spawnSync, type SpawnSyncReturns } from 'node:child_process';
import { mkdirSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { describe, test } from 'node:test';

import {
	createTemporaryDirectoryRemovedAfterTest,
	extractRunScriptOfReleaseWorkflowStep,
	installFakeGitHubCommandLine,
	readRecordedFakeCommandCalls,
} from './release-tooling-test-fixtures.ts';

const repositoryRootDirectory = path.resolve(import.meta.dirname, '..', '..');

const fakeGitHubReleaseBehaviour = `
const scenario = process.env.SCENARIO;
const command = args[1];
if (command === "view") {
	const fields = args[args.indexOf("--json") + 1];
	if (fields === "isDraft") {
		if (scenario === "new" || scenario === "prerelease") {
			process.stderr.write("release not found\\n");
			process.exit(1);
		}
		if (scenario === "auth") {
			process.stderr.write("HTTP 403: forbidden\\n");
			process.exit(1);
		}
		process.stdout.write(JSON.stringify({ isDraft: scenario !== "published" }) + "\\n");
	} else if (fields === "assets") {
		const names = fs.readdirSync("dist").sort();
		if (scenario === "missing") names.pop();
		process.stdout.write(JSON.stringify({ assets: names.map((name) => ({ name })) }) + "\\n");
	} else {
		process.stdout.write(JSON.stringify({ isDraft: false, url: "https://example.invalid/release" }) + "\\n");
	}
} else if (command === "upload" && scenario === "upload-failure") {
	process.exit(1);
}
`;

function runPublicationStepAgainstFakeGitHub(
	registerCleanup: (cleanup: () => void) => void,
	scenario: string,
): { readonly result: SpawnSyncReturns<string>; readonly calls: string[][] } {
	const script = extractRunScriptOfReleaseWorkflowStep(
		repositoryRootDirectory,
		'      - name: Upload to a draft, then publish\n        run: |\n',
	);
	const root = createTemporaryDirectoryRemovedAfterTest(registerCleanup);
	installFakeGitHubCommandLine(root, fakeGitHubReleaseBehaviour);
	mkdirSync(path.join(root, 'dist'));
	writeFileSync(path.join(root, 'dist/archive.tar.gz'), 'archive');
	writeFileSync(path.join(root, 'dist/SHA256SUMS'), 'test fixture');
	const result = spawnSync('bash', ['-euo', 'pipefail', '-c', script], {
		cwd: root,
		encoding: 'utf8',
		timeout: 15_000,
		env: {
			...process.env,
			PATH: `${root}${path.delimiter}${process.env['PATH'] ?? ''}`,
			SCENARIO: scenario,
			TAG: 'rshellcheck-v7.7.7',
			LABEL: scenario === 'prerelease' ? '7.7.7-rc.1' : '7.7.7',
		},
	});
	return { result, calls: readRecordedFakeCommandCalls(path.join(root, 'calls.jsonl')) };
}

describe('GitHub release publication step of the release workflow', () => {
	test('a new release uploads and verifies before publication', (t) => {
		const { result, calls } = runPublicationStepAgainstFakeGitHub((cleanup) => t.after(cleanup), 'new');
		assert.equal(result.status, 0, result.stderr);
		assert.deepEqual(calls.map((call) => call[1]), ['view', 'create', 'upload', 'view', 'edit', 'view']);
		assert.ok(calls[1]?.includes('--verify-tag'));
		assert.ok(calls[1]?.includes('--draft'));
		assert.ok(calls.at(-2)?.includes('--draft=false'));
	});

	test('a draft resumes without recreating the release', (t) => {
		const { result, calls } = runPublicationStepAgainstFakeGitHub((cleanup) => t.after(cleanup), 'draft');
		assert.equal(result.status, 0, result.stderr);
		assert.ok(!calls.map((call) => call[1]).includes('create'));
	});

	test('a prerelease is marked', (t) => {
		const { result, calls } = runPublicationStepAgainstFakeGitHub((cleanup) => t.after(cleanup), 'prerelease');
		assert.equal(result.status, 0, result.stderr);
		assert.ok(calls.find((call) => call[1] === 'create')?.includes('--prerelease'));
	});

	test('a published release is not modified', (t) => {
		const { result, calls } = runPublicationStepAgainstFakeGitHub((cleanup) => t.after(cleanup), 'published');
		assert.notEqual(result.status, 0);
		assert.deepEqual(calls.map((call) => call[1]), ['view']);
	});

	test('an authentication failure is not treated as a missing release', (t) => {
		const { result, calls } = runPublicationStepAgainstFakeGitHub((cleanup) => t.after(cleanup), 'auth');
		assert.notEqual(result.status, 0);
		assert.deepEqual(calls.map((call) => call[1]), ['view']);
	});

	test('a failed or incomplete upload never publishes', async (t) => {
		for (const scenario of ['upload-failure', 'missing']) {
			await t.test(scenario, (subtest) => {
				const { result, calls } = runPublicationStepAgainstFakeGitHub((cleanup) => subtest.after(cleanup), scenario);
				assert.notEqual(result.status, 0);
				assert.ok(!calls.map((call) => call[1]).includes('edit'));
			});
		}
	});
});
