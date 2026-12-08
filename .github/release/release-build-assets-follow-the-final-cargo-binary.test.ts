/**
 * Real Cargo lifecycle coverage; the release check job enables it with
 * `RSHELLCHECK_TEST_ASSET_LIFECYCLE=1`.
 */
import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { copyFileSync, mkdirSync, readFileSync, rmSync, statSync } from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';

import { createReleaseToolingContextForThisCheckout } from './external-process-execution.ts';
import {
	parseJsonTextIntoUnknownValue,
	requireJsonObjectRecord,
} from './json-values-with-python-compatible-serialization.ts';
import {
	computeReleaseBuildIdentityDigest,
	exportBuildAssetsOfFinalCargoBuild,
	packReleaseArchiveForTarget,
	releaseBuildAssetsManifestPath,
	runGitAndCaptureTrimmedOutput,
} from './release-binary-build-and-packaging-pipeline.ts';
import { createTemporaryDirectoryRemovedAfterTest } from './release-tooling-test-fixtures.ts';

test(
	'assets follow the final binary across build instances',
	{ skip: process.env['RSHELLCHECK_TEST_ASSET_LIFECYCLE'] ? false : 'explicit Cargo lifecycle gate' },
	async (t) => {
		const context = createReleaseToolingContextForThisCheckout();
		const host = /^host: (.+)$/mu.exec(execFileSync('rustc', ['-vV'], { encoding: 'utf8' }))?.[1];
		assert.ok(host !== undefined);
		const root = createTemporaryDirectoryRemovedAfterTest((cleanup) => t.after(cleanup));
		const shared = path.join(root, 'target');
		const checkout = path.join(root, 'other-checkout');
		for (const name of (await runGitAndCaptureTrimmedOutput(context, ['ls-files', '-z'])).split('\0')) {
			const source = path.join(context.repositoryRootDirectory, name);
			let isRegularFile = false;
			try {
				isRegularFile = name !== '' && statSync(source).isFile();
			} catch {
				isRegularFile = false;
			}
			if (isRegularFile) {
				const copy = path.join(checkout, name);
				mkdirSync(path.dirname(copy), { recursive: true });
				copyFileSync(source, copy);
			}
		}
		const environment: Record<string, string | undefined> = {
			...process.env,
			CARGO_TARGET_DIR: shared,
			RSHELLCHECK_BUILD_IDENTITY: await computeReleaseBuildIdentityDigest(context),
			// mise's cargo shim refuses the copied `mise.toml` otherwise.
			MISE_TRUSTED_CONFIG_PATHS: checkout,
		};
		const cargo = (
			workingDirectory: string,
			operation: string,
			options: readonly string[],
			identity?: string,
		): string =>
			execFileSync(
				'cargo',
				[
					operation,
					'--locked',
					'-p',
					'rshellcheck',
					'--target',
					host,
					'--message-format=json-render-diagnostics',
					...options,
				],
				{
					cwd: workingDirectory,
					env: identity === undefined ? environment : { ...environment, RSHELLCHECK_BUILD_IDENTITY: identity },
					encoding: 'utf8',
					timeout: 180_000,
					maxBuffer: 256 * 1024 * 1024,
				},
			);
		const binary = path.join(shared, host, 'debug', process.platform === 'win32' ? 'rshellcheck.exe' : 'rshellcheck');
		const sidecar = releaseBuildAssetsManifestPath(binary);
		const readSidecarFiles = (): Readonly<Record<string, unknown>> =>
			requireJsonObjectRecord(
				requireJsonObjectRecord(parseJsonTextIntoUnknownValue(readFileSync(sidecar, 'utf8')), 'sidecar')['files'],
				'sidecar files',
			);
		const exported = async (messages: string, enabled: boolean): Promise<Buffer> => {
			await exportBuildAssetsOfFinalCargoBuild(context, messages, binary, host);
			const files = readSidecarFiles();
			assert.equal(Object.keys(files).length > 0, enabled);
			if (enabled) {
				for (
					const [shell, name] of [
						['bash', 'rshellcheck.bash'],
						['zsh', '_rshellcheck'],
						['fish', 'rshellcheck.fish'],
						['powershell', 'rshellcheck.ps1'],
					] as const
				) {
					const output = execFileSync(binary, ['--completions', shell], {
						env: { ...environment, SHELLCHECK_OPTS: '' },
						timeout: 10_000,
					});
					const asset = requireJsonObjectRecord(files[`completions/${name}`], name);
					assert.deepEqual(output, Buffer.from(String(asset['text']), 'utf8'));
				}
			} else {
				const result = spawnSync(binary, ['--completions', 'bash'], { timeout: 10_000 });
				assert.equal(result.status, 3);
			}
			await packReleaseArchiveForTarget(context, host, 'test', {
				binaryPath: binary,
				destinationDirectory: path.join(root, 'dist'),
			});
			return readFileSync(sidecar);
		};
		const enabled = cargo(context.repositoryRootDirectory, 'build', ['--bin', 'rshellcheck']);
		const first = await exported(enabled, true);
		// A check-only configuration must never remove the linked build's assets.
		cargo(context.repositoryRootDirectory, 'check', ['--lib', '--no-default-features']);
		assert.deepEqual(readFileSync(sidecar), first);
		// An unexported replacement is rejected rather than silently paired.
		const off = cargo(context.repositoryRootDirectory, 'build', ['--bin', 'rshellcheck', '--no-default-features']);
		await assert.rejects(
			packReleaseArchiveForTarget(context, host, 'test', {
				binaryPath: binary,
				destinationDirectory: path.join(root, 'dist'),
			}),
			/another binary/u,
		);
		// Export must reject this interleaving too: hashing the new binary
		// cannot establish that it was linked from the old producer output.
		await assert.rejects(
			exportBuildAssetsOfFinalCargoBuild(context, enabled, binary, host),
			/producer|identity|another/iu,
		);
		assert.deepEqual(readFileSync(sidecar), first);
		await exported(off, false);
		const messages = cargo(context.repositoryRootDirectory, 'build', ['--bin', 'rshellcheck']);
		const restored = await exported(messages, true);
		// Cache restoration or damage is repaired in the selected OUT_DIR.
		const producer = messages
			.split('\n')
			.filter((line) => line.startsWith('{'))
			.map((line) => requireJsonObjectRecord(parseJsonTextIntoUnknownValue(line), 'Cargo message'))
			.find((event) =>
				event['reason'] === 'build-script-executed' && String(event['package_id']).includes('/crates/rshellcheck#')
			)?.['out_dir'];
		assert.ok(typeof producer === 'string');
		rmSync(path.join(producer, 'release-assets.json'));
		assert.deepEqual(
			await exported(cargo(context.repositoryRootDirectory, 'build', ['--bin', 'rshellcheck']), true),
			restored,
		);
		// Another checkout shares the target directory, but not build outputs.
		cargo(checkout, 'check', ['--lib', '--no-default-features']);
		assert.deepEqual(readFileSync(sidecar), restored);
		await exported(cargo(checkout, 'build', ['--bin', 'rshellcheck']), true);
		const current = cargo(context.repositoryRootDirectory, 'build', ['--bin', 'rshellcheck']);
		const final = await exported(current, true);
		// Another source builds identical assets into the shared binary
		// after Cargo returns, before this build exports.
		cargo(checkout, 'build', ['--bin', 'rshellcheck'], '0'.repeat(64));
		await assert.rejects(exportBuildAssetsOfFinalCargoBuild(context, current, binary, host), /Build asset producer/u);
		assert.deepEqual(readFileSync(sidecar), final);
	},
);
