import assert from 'node:assert/strict';
import { readFileSync, rmSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { describe, test } from 'node:test';

import { sha256HexDigest } from './release-binary-build-and-packaging-pipeline.ts';
import {
	createHermeticReleaseRepositoryFixture,
	createRecordingExternalProcessRunner,
	createTemporaryDirectoryRemovedAfterTest,
	exitedProcessOutcome,
	type FixtureArchiveMembers,
	frozenClockWithoutSleeping,
	writeFixtureGzippedTarArchive,
	writeFixtureZipArchive,
	writeWasmBindingDistributionPayloadFixture,
} from './release-tooling-test-fixtures.ts';
import {
	compressWithGzipHeaderLikePythonGzipFile,
	createTarArchiveBytesLikePythonTarfile,
	readUniqueRegularFileMembersOfArchive,
} from './tar-gzip-and-zip-archive-formats.ts';
import {
	bundledWasmModuleFileName,
	loadWasmBindingDistributionRecord,
	publishWasmBindingPythonDistributionsToPypi,
	verifyWasmBindingDistributions,
	wasmBindingDistributionManifestFileName,
} from './wasm-binding-npm-and-python-distributions.ts';

type TestContextWithCleanup = { readonly after: (cleanup: () => void) => void };

function writeRecordWithPackageDigest(directory: string, packageName: string): void {
	const record = loadWasmBindingDistributionRecord(directory);
	writeFileSync(
		path.join(directory, wasmBindingDistributionManifestFileName),
		JSON.stringify({
			...record,
			packages: record.packages.map((distribution) =>
				distribution.name === packageName
					? { ...distribution, sha256: sha256HexDigest(readFileSync(path.join(directory, packageName))) }
					: distribution
			),
		}),
	);
}

function createBindingPayloadFixture(t: TestContextWithCleanup) {
	const repository = createHermeticReleaseRepositoryFixture((cleanup) => t.after(cleanup));
	const directory = createTemporaryDirectoryRemovedAfterTest((cleanup) => t.after(cleanup));
	return { context: repository.context, directory };
}

describe('binding package completeness is a publication gate', () => {
	test('duplicate archive members cannot hide a second module', async (t) => {
		for (const kind of ['wheel', 'npm'] as const) {
			await t.test(kind, async (subtest) => {
				const { context, directory } = createBindingPayloadFixture(subtest);
				await writeWasmBindingDistributionPayloadFixture(context, directory);
				const distribution = loadWasmBindingDistributionRecord(directory).packages.find((entry) => entry.kind === kind);
				assert.ok(distribution !== undefined);
				const archivePath = path.join(directory, distribution.name);
				const moduleName = `package/${bundledWasmModuleFileName}`;
				const members = readUniqueRegularFileMembersOfArchive(archivePath);
				const moduleContents = members.get(moduleName);
				assert.ok(moduleContents !== undefined);
				const withDuplicate: FixtureArchiveMembers = [...members, [moduleName, moduleContents]];
				if (kind === 'wheel') {
					writeFixtureZipArchive(archivePath, withDuplicate);
				} else {
					writeFixtureGzippedTarArchive(archivePath, withDuplicate);
				}
				writeRecordWithPackageDigest(directory, distribution.name);
				await assert.rejects(verifyWasmBindingDistributions(context, directory), /Duplicate archive member/u);
			});
		}
	});

	test('a hard link cannot repeat the module name', async (t) => {
		const { context, directory } = createBindingPayloadFixture(t);
		await writeWasmBindingDistributionPayloadFixture(context, directory);
		const distribution = loadWasmBindingDistributionRecord(directory).packages.find((entry) => entry.kind === 'npm');
		assert.ok(distribution !== undefined);
		const archivePath = path.join(directory, distribution.name);
		const moduleName = `package/${bundledWasmModuleFileName}`;
		const members = readUniqueRegularFileMembersOfArchive(archivePath);
		const moduleContents = members.get(moduleName);
		assert.ok(moduleContents !== undefined);
		writeFileSync(
			archivePath,
			compressWithGzipHeaderLikePythonGzipFile(
				createTarArchiveBytesLikePythonTarfile([
					...[...members, ['package/payload.bin', moduleContents] as const].map(([memberPath, contents]) => ({
						kind: 'regular-file' as const,
						memberPath,
						contents,
						permissionMode: 0o644,
						modificationTimeInSeconds: 0,
					})),
					{ kind: 'hard-link', memberPath: moduleName, linkTarget: 'package/payload.bin' },
				]),
				0,
			),
		);
		writeRecordWithPackageDigest(directory, distribution.name);
		await assert.rejects(verifyWasmBindingDistributions(context, directory), /Duplicate archive member/u);
	});

	test('PyPI publication uploads only Python distributions and verifies remote hashes', async (t) => {
		const { context, directory } = createBindingPayloadFixture(t);
		await writeWasmBindingDistributionPayloadFixture(context, directory);
		const python = loadWasmBindingDistributionRecord(directory).packages.filter((entry) => entry.kind !== 'npm');
		const recording = createRecordingExternalProcessRunner((invocation) =>
			invocation.commandArguments[0] === 'uv' ? exitedProcessOutcome(0) : 'run-for-real'
		);
		const publishingContext = { ...context, runExternalProcess: recording.runner };
		const pypiReleaseJson = (digestOfFirstFile: string | undefined) => ({
			kind: 'response' as const,
			statusCode: 200,
			bodyText: JSON.stringify({
				urls: python.map((distribution, index) => ({
					filename: distribution.name,
					digests: { sha256: index === 0 && digestOfFirstFile !== undefined ? digestOfFirstFile : distribution.sha256 },
				})),
			}),
		});
		await publishWasmBindingPythonDistributionsToPypi(publishingContext, directory, {
			requestHttpGet: async () => pypiReleaseJson(undefined),
			clock: frozenClockWithoutSleeping,
		});
		const upload = recording.invocations.find((invocation) => invocation.commandArguments[0] === 'uv');
		assert.ok(upload !== undefined);
		assert.ok(upload.commandArguments.includes('always'));
		assert.deepEqual(
			upload.commandArguments.slice(-2),
			python.map((distribution) => path.join(directory, distribution.name)),
		);
		await assert.rejects(
			publishWasmBindingPythonDistributionsToPypi(publishingContext, directory, {
				requestHttpGet: async () => pypiReleaseJson('wrong'),
				clock: frozenClockWithoutSleeping,
			}),
			/PyPI digest mismatch/u,
		);
	});

	test('a complete payload passes and every failure case fails', async (t) => {
		for (const scenario of ['complete', 'missing', 'tampered', 'commit', 'wasm', 'duplicate'] as const) {
			await t.test(scenario, async (subtest) => {
				const { context, directory } = createBindingPayloadFixture(subtest);
				await writeWasmBindingDistributionPayloadFixture(context, directory);
				const record = loadWasmBindingDistributionRecord(directory);
				let packages = [...record.packages];
				let commit = record.commit;
				let wasmSha256 = record.wasm_sha256;
				if (scenario === 'missing') {
					rmSync(path.join(directory, 'python.whl'));
				} else if (scenario === 'tampered') {
					writeFileSync(path.join(directory, 'npm.tgz'), 'corrupt');
				} else if (scenario === 'commit') {
					commit = '0'.repeat(40);
				} else if (scenario === 'wasm') {
					wasmSha256 = '0'.repeat(64);
				} else if (scenario === 'duplicate') {
					const [first, , third] = packages;
					assert.ok(first !== undefined && third !== undefined);
					packages = [first, first, third];
				}
				writeFileSync(
					path.join(directory, wasmBindingDistributionManifestFileName),
					JSON.stringify({ ...record, commit, wasm_sha256: wasmSha256, packages }),
				);
				if (scenario === 'complete') {
					await verifyWasmBindingDistributions(context, directory);
				} else {
					await assert.rejects(verifyWasmBindingDistributions(context, directory));
				}
			});
		}
	});

	test('resumption verifies both WASM generations and rejects ambiguity', async (t) => {
		for (
			const names of [
				['shellcheck_wasm.wasm'],
				[bundledWasmModuleFileName],
				['shellcheck_wasm.wasm', bundledWasmModuleFileName],
			]
		) {
			await t.test(names.join(' and '), async (subtest) => {
				const { context, directory } = createBindingPayloadFixture(subtest);
				await writeWasmBindingDistributionPayloadFixture(context, directory, names);
				if (names.length === 1) {
					await verifyWasmBindingDistributions(context, directory);
					const record = loadWasmBindingDistributionRecord(directory);
					writeFileSync(
						path.join(directory, wasmBindingDistributionManifestFileName),
						JSON.stringify({ ...record, wasm_sha256: '0'.repeat(64) }),
					);
					await assert.rejects(verifyWasmBindingDistributions(context, directory), /mismatched WASM/u);
				} else {
					await assert.rejects(verifyWasmBindingDistributions(context, directory), /exactly one WASM/u);
				}
			});
		}
	});
});
