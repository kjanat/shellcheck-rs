import assert from 'node:assert/strict';
import { cpSync, mkdirSync, readdirSync, readFileSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { describe, test } from 'node:test';

import { nativeNpmPackageManifestFileName } from './native-cli-npm-platform-packages.ts';
import { nativeWheelManifestFileName } from './native-cli-python-platform-wheels.ts';
import {
	prepareRegistryPayloadFromPublishedImmutableRelease,
	releaseRepackagingStages,
} from './registry-payload-from-published-immutable-release.ts';
import { readReleaseSourceMetadata, sha256HexDigest } from './release-binary-build-and-packaging-pipeline.ts';
import {
	commandStartsWith,
	createHermeticReleaseRepositoryFixture,
	createRecordingExternalProcessRunner,
	createTemporaryDirectoryRemovedAfterTest,
	exitedProcessOutcome,
	fixtureCoreWasmModule,
	writeWasmBindingDistributionPayloadFixture,
} from './release-tooling-test-fixtures.ts';
import {
	bundledWasmModuleFileName,
	verifyWasmBindingDistributions,
} from './wasm-binding-npm-and-python-distributions.ts';

describe('registry publication from immutable releases', () => {
	test('an existing release normalizes verified legacy and current modules', async (t) => {
		for (const moduleName of ['shellcheck_wasm.wasm', bundledWasmModuleFileName]) {
			await t.test(moduleName, async (subtest) => {
				const { context } = createHermeticReleaseRepositoryFixture((cleanup) => subtest.after(cleanup));
				const root = createTemporaryDirectoryRemovedAfterTest((cleanup) => subtest.after(cleanup));
				const original = path.join(root, 'original');
				const destination = path.join(root, 'destination');
				mkdirSync(original);
				await writeWasmBindingDistributionPayloadFixture(context, original, [moduleName]);
				writeFileSync(
					path.join(original, 'SHA256SUMS'),
					readdirSync(original)
						.map((name) => `${sha256HexDigest(readFileSync(path.join(original, name)))}  ${name}\n`)
						.join(''),
				);
				const recording = createRecordingExternalProcessRunner((invocation) => {
					if (invocation.commandArguments[0] !== 'gh') {
						return 'run-for-real';
					}
					if (commandStartsWith(invocation, ['gh', 'release', 'download'])) {
						cpSync(original, invocation.commandArguments.at(-1) ?? '', { recursive: true });
					}
					return exitedProcessOutcome(0);
				});
				const metadata = await readReleaseSourceMetadata(context);
				const writeEmptyNativeManifests = async (_context: unknown, directory: string): Promise<void> => {
					for (const manifest of [nativeNpmPackageManifestFileName, nativeWheelManifestFileName]) {
						writeFileSync(
							path.join(directory, manifest),
							JSON.stringify({ version: metadata.version, commit: metadata.commit, packages: [] }),
						);
					}
				};
				await prepareRegistryPayloadFromPublishedImmutableRelease(
					{
						...context,
						environmentVariables: { ...context.environmentVariables, GITHUB_REPOSITORY: 'kjanat/shellcheck-rs' },
						runExternalProcess: recording.runner,
					},
					destination,
					{
						...releaseRepackagingStages,
						releaseBuildTargets: [],
						buildWasmBindingDistributions: async (stageContext, directory, wasmModulePath) => {
							assert.equal(path.basename(wasmModulePath), bundledWasmModuleFileName);
							assert.deepEqual(readFileSync(wasmModulePath), fixtureCoreWasmModule);
							await writeWasmBindingDistributionPayloadFixture(stageContext, directory);
						},
						installAndTestWasmBindingDistributions: async () => {},
						buildNativeNpmPackages: writeEmptyNativeManifests,
						installAndTestNativeNpmPackages: async () => {},
						buildNativeWheels: writeEmptyNativeManifests,
						installAndTestNativeWheels: async () => {},
					},
				);
				await verifyWasmBindingDistributions(context, destination);
			});
		}
	});
});
