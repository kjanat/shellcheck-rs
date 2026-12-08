import assert from 'node:assert/strict';
import { mkdirSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { describe, test } from 'node:test';

import {
	parseJsonTextIntoUnknownValue,
	requireJsonObjectRecord,
} from './json-values-with-python-compatible-serialization.ts';
import {
	buildNativeNpmPackages,
	loadNativeNpmPackageRecord,
	packNpmPackageStage,
	readNativeNpmPlatformTargets,
	verifyNativeNpmPackages,
} from './native-cli-npm-platform-packages.ts';
import { packReleaseArchiveForTarget, releaseBuildTargets } from './release-binary-build-and-packaging-pipeline.ts';
import {
	commandStartsWith,
	createFixtureExecutableForTarget,
	createHermeticReleaseRepositoryFixture,
	createRecordingExternalProcessRunner,
	createTemporaryDirectoryRemovedAfterTest,
	exitedProcessOutcome,
	stageBuiltBinaryWithExportedAssets,
} from './release-tooling-test-fixtures.ts';
import { readUniqueRegularFileMembersOfArchive, requireArchiveMember } from './tar-gzip-and-zip-archive-formats.ts';

describe('native npm packages hold the verified release binaries', () => {
	test('all platform archives and dependencies', async (t) => {
		const { context, repositoryRootDirectory } = createHermeticReleaseRepositoryFixture((cleanup) => t.after(cleanup));
		const directory = path.join(repositoryRootDirectory, 'stage');
		mkdirSync(directory);
		for (const { target } of releaseBuildTargets) {
			const binaryPath = await stageBuiltBinaryWithExportedAssets(
				context,
				directory,
				target,
				createFixtureExecutableForTarget(target),
			);
			await packReleaseArchiveForTarget(context, target, 'test', { binaryPath, destinationDirectory: directory });
		}
		await buildNativeNpmPackages(context, directory, 'test');
		const record = loadNativeNpmPackageRecord(directory);
		assert.equal(record.packages.length, 16);
		const launcher = record.packages.at(-1);
		assert.ok(launcher !== undefined);
		const manifest = requireJsonObjectRecord(
			parseJsonTextIntoUnknownValue(
				requireArchiveMember(
					readUniqueRegularFileMembersOfArchive(path.join(directory, launcher.file)),
					'package/package.json',
				).toString('utf8'),
			),
			'launcher package.json',
		);
		assert.equal(
			Object.keys(requireJsonObjectRecord(manifest['optionalDependencies'], 'optionalDependencies')).length,
			15,
		);
		assert.equal('scripts' in manifest, false);
		assert.equal(requireJsonObjectRecord(manifest['bin'], 'bin')['rshellcheck'], 'bin.mjs');
		const [firstPlatformPackage] = record.packages;
		assert.ok(firstPlatformPackage !== undefined);
		writeFileSync(path.join(directory, firstPlatformPackage.file), 'corrupt');
		await assert.rejects(verifyNativeNpmPackages(context, directory));
	});

	test('pack reads both npm output shapes', async (t) => {
		const { context } = createHermeticReleaseRepositoryFixture((cleanup) => t.after(cleanup));
		const directory = createTemporaryDirectoryRemovedAfterTest((cleanup) => t.after(cleanup));
		const entry = { filename: 'example-1.0.0.tgz' };
		writeFileSync(path.join(directory, entry.filename), 'archive');
		for (const shape of [[entry], { example: entry }]) {
			await t.test(JSON.stringify(shape), async () => {
				const recording = createRecordingExternalProcessRunner((invocation) =>
					commandStartsWith(invocation, ['npm', 'pack'])
						? exitedProcessOutcome(0, JSON.stringify(shape))
						: 'run-for-real'
				);
				const packed = await packNpmPackageStage(
					{ ...context, runExternalProcess: recording.runner },
					directory,
					directory,
				);
				assert.equal(packed.file, entry.filename);
			});
		}
		const twoArchives = createRecordingExternalProcessRunner(() =>
			exitedProcessOutcome(0, JSON.stringify([entry, entry]))
		);
		await assert.rejects(
			packNpmPackageStage({ ...context, runExternalProcess: twoArchives.runner }, directory, directory),
		);
	});

	test('a wrong source commit is rejected', async (t) => {
		const fixture = createHermeticReleaseRepositoryFixture((cleanup) => t.after(cleanup));
		const directory = path.join(fixture.repositoryRootDirectory, 'stage');
		mkdirSync(directory);
		const [target] = readNativeNpmPlatformTargets(fixture.context).values();
		assert.ok(target !== undefined);
		const binaryPath = await stageBuiltBinaryWithExportedAssets(
			fixture.context,
			directory,
			target,
			createFixtureExecutableForTarget(target),
		);
		await packReleaseArchiveForTarget(fixture.context, target, 'test', { binaryPath, destinationDirectory: directory });
		fixture.commitAllFilesAgain('Another source commit');
		await assert.rejects(buildNativeNpmPackages(fixture.context, directory, 'test'), /source identity/u);
	});
});
