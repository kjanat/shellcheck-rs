import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { describe, test } from 'node:test';

import { sha256HexDigest } from './release-binary-build-and-packaging-pipeline.ts';
import {
	createTemporaryDirectoryRemovedAfterTest,
	extractRunScriptOfReleaseWorkflowStep,
	installFakeGitHubCommandLine,
	readRecordedFakeCommandCalls,
} from './release-tooling-test-fixtures.ts';
import { validateSourceSbomAndWriteReleasePayloadChecksums } from './source-sbom-validation-and-release-payload-checksums.ts';

const repositoryRootDirectory = path.resolve(import.meta.dirname, '..', '..');

function readChecksumLines(directory: string): string[] {
	return readFileSync(path.join(directory, 'SHA256SUMS'), 'utf8').split('\n').filter((line) => line !== '');
}

describe('supply chain: signature gate, SBOM inventory and payload checksums', () => {
	test('the signature gate requires every subject and the expected identity', async (t) => {
		const script = extractRunScriptOfReleaseWorkflowStep(
			repositoryRootDirectory,
			'Verify signatures and workflow identity before publishing',
		);
		for (const failure of ['none', 'provenance', 'sbom']) {
			await t.test(failure, (subtest) => {
				const root = createTemporaryDirectoryRemovedAfterTest((cleanup) => subtest.after(cleanup));
				mkdirSync(path.join(root, 'dist'));
				for (const name of ['binary.zip', 'rshellcheck-test-source.tar.gz', 'SHA256SUMS']) {
					writeFileSync(path.join(root, 'dist', name), 'fixture');
				}
				for (const name of ['provenance', 'sbom']) {
					writeFileSync(path.join(root, name), 'signed fixture');
				}
				installFakeGitHubCommandLine(
					root,
					'const isSbom = args.includes("--predicate-type");\nprocess.exit(Number(process.env.FAIL === (isSbom ? "sbom" : "provenance")));',
				);
				const result = spawnSync('bash', ['-euo', 'pipefail', '-c', script], {
					cwd: root,
					encoding: 'utf8',
					timeout: 15_000,
					env: {
						...process.env,
						PATH: `${root}${path.delimiter}${process.env['PATH'] ?? ''}`,
						FAIL: failure,
						PROVENANCE_BUNDLE: path.join(root, 'provenance'),
						SBOM_BUNDLE: path.join(root, 'sbom'),
						LABEL: 'test',
						GH_REPO: 'kjanat/shellcheck-rs',
						GITHUB_SHA: 'a'.repeat(40),
						GITHUB_REF: 'refs/tags/rshellcheck-vtest',
					},
				});
				assert.equal(result.status === 0, failure === 'none', result.stderr);
				assert.equal(existsSync(path.join(root, 'dist/provenance.sigstore.json')), failure === 'none');
				const calls = readRecordedFakeCommandCalls(path.join(root, 'calls.jsonl'));
				if (failure === 'none') {
					assert.equal(calls.length, 4);
					const sbomCalls = calls.filter((call) => call.includes('--predicate-type'));
					assert.equal(sbomCalls.length, 1);
					const [sbomCall] = sbomCalls;
					assert.ok(sbomCall !== undefined);
					assert.equal(sbomCall[sbomCall.indexOf('--predicate-type') + 1], 'https://spdx.dev/Document/v2.3');
				}
				for (const call of calls) {
					assert.equal(call[call.indexOf('--source-digest') + 1], 'a'.repeat(40));
					assert.equal(call[call.indexOf('--source-ref') + 1], 'refs/tags/rshellcheck-vtest');
					assert.equal(
						call[call.indexOf('--signer-workflow') + 1],
						'kjanat/shellcheck-rs/.github/workflows/release.yml',
					);
				}
			});
		}
	});

	test('the inventory and checksums cover the source, SBOM and licenses', (t) => {
		const root = createTemporaryDirectoryRemovedAfterTest((cleanup) => t.after(cleanup));
		writeFileSync(path.join(root, 'source.tar.gz'), 'source');
		writeFileSync(
			path.join(root, 'source.spdx.json'),
			JSON.stringify({
				spdxVersion: 'SPDX-2.3',
				documentNamespace: 'https://example.org/inventory',
				creationInfo: { creators: ['Tool: syft'] },
				packages: [{ name: 'dependency', versionInfo: '1.2.3', licenseDeclared: 'MIT' }, { name: 'unknown' }],
			}),
		);
		writeFileSync(path.join(root, 'SHA256SUMS'), 'stale\n');
		validateSourceSbomAndWriteReleasePayloadChecksums(root);
		const licenses = readFileSync(path.join(root, 'DEPENDENCY-LICENSES.md'), 'utf8');
		assert.ok(licenses.includes('dependency 1.2.3: MIT'));
		assert.ok(licenses.includes('unknown unknown: NOASSERTION'));
		const lines = readChecksumLines(root);
		assert.equal(lines.length, 3);
		for (const line of lines) {
			const [digest, name] = line.split('  ');
			assert.ok(digest !== undefined && name !== undefined);
			assert.equal(digest, sha256HexDigest(readFileSync(path.join(root, name))));
		}
		const before = readFileSync(path.join(root, 'SHA256SUMS'));
		validateSourceSbomAndWriteReleasePayloadChecksums(root);
		assert.deepEqual(readFileSync(path.join(root, 'SHA256SUMS')), before);
		const lockfile = path.join(root, 'Cargo.lock');
		writeFileSync(lockfile, '[[package]]\nname = "missing"\nversion = "1.0.0"\nsource = "registry+test"\n');
		assert.throws(
			() => validateSourceSbomAndWriteReleasePayloadChecksums(root, lockfile),
			/missing Cargo\.lock dependencies/u,
		);
		assert.deepEqual(readFileSync(path.join(root, 'SHA256SUMS')), before);
	});

	test('a missing, empty or wrong format SBOM fails', (t) => {
		const root = createTemporaryDirectoryRemovedAfterTest((cleanup) => t.after(cleanup));
		assert.throws(() => validateSourceSbomAndWriteReleasePayloadChecksums(root), { code: 'ENOENT' });
		const sboms = [
			{},
			{ spdxVersion: 'SPDX-2.3', packages: [] },
			{ spdxVersion: 'SPDX-2.2', packages: [{}] },
			{ spdxVersion: 'SPDX-2.3', packages: [{}] },
		];
		for (const sbom of sboms) {
			writeFileSync(path.join(root, 'source.spdx.json'), JSON.stringify(sbom));
			assert.throws(() => validateSourceSbomAndWriteReleasePayloadChecksums(root));
			assert.equal(existsSync(path.join(root, 'SHA256SUMS')), false);
		}
	});
});
