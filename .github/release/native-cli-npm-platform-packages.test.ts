import assert from 'node:assert/strict';
import { mkdirSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { describe, test } from 'node:test';

import type { ExternalProcessOutcome } from './external-process-execution.ts';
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
import {
	computeNpmSubresourceIntegrityOfArchive,
	NpmRegistryCheckFailedError,
	publishOneNpmArchiveResumably,
} from './npm-registry-publication-with-resumable-verification.ts';
import { packReleaseArchiveForTarget, releaseBuildTargets } from './release-binary-build-and-packaging-pipeline.ts';
import {
	commandStartsWith,
	createFixtureExecutableForTarget,
	createHermeticReleaseRepositoryFixture,
	createRecordingExternalProcessRunner,
	createTemporaryDirectoryRemovedAfterTest,
	exitedProcessOutcome,
	frozenClockWithoutSleeping,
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
		const archivePath = path.join(directory, firstPlatformPackage.file);
		const integrity = computeNpmSubresourceIntegrityOfArchive(archivePath);
		const publishWithRegistryAnswers = async (answers: readonly ExternalProcessOutcome[]) => {
			let answered = 0;
			const recording = createRecordingExternalProcessRunner(() => {
				const answer = answers[Math.min(answered, answers.length - 1)];
				answered += 1;
				assert.ok(answer !== undefined);
				return answer;
			});
			await publishOneNpmArchiveResumably(
				{ ...context, runExternalProcess: recording.runner },
				archivePath,
				frozenClockWithoutSleeping,
			);
			return recording.invocations;
		};
		assert.equal((await publishWithRegistryAnswers([exitedProcessOutcome(0, JSON.stringify(integrity))])).length, 1);
		await assert.rejects(publishWithRegistryAnswers([exitedProcessOutcome(0, '"sha512-wrong"')]));
		await assert.rejects(
			publishWithRegistryAnswers([exitedProcessOutcome(1, '{"error":{"code":"E401"}}', 'unauthorized')]),
			NpmRegistryCheckFailedError,
		);
		const invocations = await publishWithRegistryAnswers([
			exitedProcessOutcome(1, '{"error":{"code":"E404"}}'),
			exitedProcessOutcome(0),
			exitedProcessOutcome(0, JSON.stringify(integrity)),
		]);
		const publication: readonly string[] = invocations[1]?.commandArguments ?? [];
		assert.deepEqual(publication.slice(0, 2), ['npm', 'publish']);
		assert.ok(publication.includes('--provenance'));
		assert.equal(publication[publication.indexOf('--tag') + 1], 'latest');
		writeFileSync(archivePath, 'corrupt');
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
