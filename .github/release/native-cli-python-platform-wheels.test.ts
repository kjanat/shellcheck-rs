import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { mkdirSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { describe, test } from 'node:test';

import {
	buildNativeCliPlatformWheels,
	loadNativeWheelRecord,
	nativeWheelPlatformTagsByTarget,
	readMacosWheelPlatformTag,
	verifyNativeCliPlatformWheels,
} from './native-cli-python-platform-wheels.ts';
import { packReleaseArchiveForTarget } from './release-binary-build-and-packaging-pipeline.ts';
import {
	createFixtureExecutableForTarget,
	createHermeticReleaseRepositoryFixture,
	stageBuiltBinaryWithExportedAssets,
} from './release-tooling-test-fixtures.ts';
import { readUniqueRegularFileMembersOfArchive } from './tar-gzip-and-zip-archive-formats.ts';

function withMacosBuildVersionLoadCommand(data: Buffer, minimumVersion: number): Buffer {
	const macho = Buffer.from(data);
	macho.writeUInt32LE(1, 16);
	for (const [index, value] of [0x32, 24, 1, minimumVersion, 0, 0].entries()) {
		macho.writeUInt32LE(value, 32 + 4 * index);
	}
	return macho;
}

describe('native wheels: contents, platform tags, reproducibility and binary identity', () => {
	test('wheels bundle exact binaries and valid records', async (t) => {
		const { context, repositoryRootDirectory } = createHermeticReleaseRepositoryFixture((cleanup) => t.after(cleanup));
		const directory = path.join(repositoryRootDirectory, 'stage');
		mkdirSync(directory);
		for (const target of nativeWheelPlatformTagsByTarget.keys()) {
			let data = createFixtureExecutableForTarget(target);
			if (target.includes('darwin')) {
				data = withMacosBuildVersionLoadCommand(data, 11 * 0x10000);
			}
			const binaryPath = await stageBuiltBinaryWithExportedAssets(context, directory, target, data);
			await packReleaseArchiveForTarget(context, target, 'test', { binaryPath, destinationDirectory: directory });
		}
		await buildNativeCliPlatformWheels(context, directory, 'test');
		const first = loadNativeWheelRecord(directory);
		assert.equal(first.packages.length, 13);
		for (const wheel of first.packages) {
			const members = readUniqueRegularFileMembersOfArchive(path.join(directory, wheel.name));
			const record = [...members].find(([name]) => name.endsWith('/RECORD'))?.[1];
			assert.ok(record !== undefined);
			for (const line of record.toString('utf8').split('\n').filter((entry) => entry !== '')) {
				const [name, checksum, size] = line.split(',');
				assert.ok(name !== undefined && checksum !== undefined && size !== undefined);
				if (name.endsWith('/RECORD')) {
					assert.deepEqual([checksum, size], ['', '']);
					continue;
				}
				const data = members.get(name);
				assert.ok(data !== undefined);
				assert.equal(Number.parseInt(size, 10), data.length);
				assert.equal(checksum, `sha256=${createHash('sha256').update(data).digest('base64url')}`);
			}
			assert.equal(
				[...members.keys()].some((name) => name.endsWith('/bin/rshellcheck.exe')),
				wheel.target.includes('windows'),
			);
			const metadata = [...members].find(([name]) => name.endsWith('/METADATA'))?.[1];
			assert.ok(metadata !== undefined);
			assert.equal(metadata.includes('Requires-Dist:'), false);
			assert.ok(metadata.includes('Name: rshellcheck'));
		}
		await buildNativeCliPlatformWheels(context, directory, 'test');
		assert.deepEqual(loadNativeWheelRecord(directory), first);
		const [corrupted] = first.packages;
		assert.ok(corrupted !== undefined);
		writeFileSync(path.join(directory, corrupted.name), 'corrupt');
		await assert.rejects(verifyNativeCliPlatformWheels(context, directory), /checksum/u);
	});

	test('macOS deployment minimum and missing commands', () => {
		const data = createFixtureExecutableForTarget('x86_64-apple-darwin');
		assert.throws(() => readMacosWheelPlatformTag(data, 'x86_64-apple-darwin'), /minimum/u);
		data.writeUInt32LE(1, 16);
		for (const [index, value] of [0x24, 16, 10 * 0x10000 + 12 * 0x100, 0].entries()) {
			data.writeUInt32LE(value, 32 + 4 * index);
		}
		assert.equal(readMacosWheelPlatformTag(data, 'x86_64-apple-darwin'), 'macosx_10_12_x86_64');
		data.writeUInt32LE(11 * 0x10000 + 1 * 0x100, 40);
		assert.throws(() => readMacosWheelPlatformTag(data, 'x86_64-apple-darwin'), /minor minimum/u);
	});

	test('a wrong binary source is rejected', async (t) => {
		const fixture = createHermeticReleaseRepositoryFixture((cleanup) => t.after(cleanup));
		const directory = path.join(fixture.repositoryRootDirectory, 'stage');
		mkdirSync(directory);
		const [target] = nativeWheelPlatformTagsByTarget.keys();
		assert.ok(target !== undefined);
		const binaryPath = await stageBuiltBinaryWithExportedAssets(
			fixture.context,
			directory,
			target,
			createFixtureExecutableForTarget(target),
		);
		await packReleaseArchiveForTarget(fixture.context, target, 'test', { binaryPath, destinationDirectory: directory });
		fixture.commitAllFilesAgain('Another source commit');
		await assert.rejects(buildNativeCliPlatformWheels(fixture.context, directory, 'test'), /source identity/u);
	});
});
