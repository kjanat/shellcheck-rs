import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { describe, test } from 'node:test';

import {
	createReleaseToolingContextForThisCheckout,
	type ExternalProcessInvocation,
	type ReleaseToolingContext,
} from './external-process-execution.ts';
import {
	parseJsonTextIntoUnknownValue,
	requireJsonObjectRecord,
	requireJsonValue,
	serializeJsonWithPythonJsonDumpsLayout,
} from './json-values-with-python-compatible-serialization.ts';
import {
	androidApiLevelOfReleaseBinaries,
	assembleCompleteReleasePayload,
	buildAndSmokeTestReleaseBinaryForTarget,
	composeEmulatedSmokeTestCommand,
	composeReleaseArchiveFileName,
	computeLinkedBuildAssetMarker,
	computeReleaseBuildIdentityDigest,
	exportBuildAssetsOfFinalCargoBuild,
	locateBuiltReleaseBinaryPath,
	packReleaseArchiveForTarget,
	pinnedAndroidNdkVersion,
	planReleaseFromGitReferenceAndEvent,
	readAgreedCliAndLibraryCargoVersion,
	readPinnedUpstreamShellCheckRelease,
	readReleaseSourceFileText,
	readReleaseSourceMetadata,
	releaseBuildAssetsManifestPath,
	releaseBuildTargets,
	releaseTagPrefix,
	type ReleaseTargetTriple,
	sha256HexDigest,
	smokeTestReleaseBinaryCommand,
	supportedReleaseTargetTriples,
	verifyBinaryMatchesReleaseTarget,
	verifyGoInstallerCompanionTagPointsAtReleaseCommit,
} from './release-binary-build-and-packaging-pipeline.ts';
import {
	commandStartsWith,
	composeFixtureCargoBuildMessages,
	createFixtureExecutableForTarget,
	createHermeticReleaseRepositoryFixture,
	createRecordingExternalProcessRunner,
	createTemporaryDirectoryRemovedAfterTest,
	exitedProcessOutcome,
	fixtureCompletionScripts,
	fixturePackageVersion,
	fixtureReleaseRepositoryFiles,
	fixtureUpstreamShellCheckVersion,
	type HermeticReleaseRepositoryFixture,
	stageBuiltBinaryWithExportedAssets,
} from './release-tooling-test-fixtures.ts';
import {
	createTarArchiveBytesLikePythonTarfile,
	readRegularFileMemberOfTarArchive,
	readTarArchiveMembers,
	readZipArchiveMembers,
} from './tar-gzip-and-zip-archive-formats.ts';

type TestContextWithCleanup = { readonly after: (cleanup: () => void) => void };

interface PackingDirectoryFixture {
	readonly directory: string;
	readonly fixture: HermeticReleaseRepositoryFixture;
}

function createPackingDirectoryInsideHermeticRepository(t: TestContextWithCleanup): PackingDirectoryFixture {
	const fixture = createHermeticReleaseRepositoryFixture((cleanup) => t.after(cleanup));
	const directory = path.join(fixture.repositoryRootDirectory, 'stage');
	mkdirSync(directory, { recursive: true });
	return { directory, fixture };
}

async function stageAndPackFixtureBinaryForTarget(
	context: ReleaseToolingContext,
	directory: string,
	target: ReleaseTargetTriple,
	label = 'test',
): Promise<string> {
	const binaryPath = await stageBuiltBinaryWithExportedAssets(
		context,
		directory,
		target,
		createFixtureExecutableForTarget(target),
	);
	return packReleaseArchiveForTarget(context, target, label, {
		binaryPath,
		destinationDirectory: path.join(directory, 'dist'),
	});
}

function answerSmokeTestInvocationsLikeAHealthyBinary(invocation: ExternalProcessInvocation) {
	if (invocation.commandArguments.at(-1) === '--version') {
		return exitedProcessOutcome(0, `version: ${fixturePackageVersion}\n`);
	}
	const dirty = Buffer.from(invocation.standardInput ?? new Uint8Array()).includes('$release_probe');
	return exitedProcessOutcome(dirty ? 1 : 0, dirty ? '{"comments":[{"code":2086}]}' : '{"comments":[]}');
}

describe('release binary build and packaging pipeline', () => {
	test('export rejects old build messages after another binary lands', async (t) => {
		const target = 'x86_64-unknown-linux-musl';
		const { directory, fixture } = createPackingDirectoryInsideHermeticRepository(t);
		const binaryPath = await stageBuiltBinaryWithExportedAssets(
			fixture.context,
			directory,
			target,
			createFixtureExecutableForTarget(target),
		);
		const sidecar = releaseBuildAssetsManifestPath(binaryPath);
		const original = readFileSync(sidecar);
		const producerOutputDirectory = path.join(directory, 'build', 'cli', 'out');
		const payload = readFileSync(path.join(producerOutputDirectory, 'release-assets.json'));
		const identity = await computeReleaseBuildIdentityDigest(fixture.context);
		const messages = composeFixtureCargoBuildMessages(producerOutputDirectory, binaryPath);
		// Each marker models another build replacing the shared final binary
		// after Cargo returns, before the earlier build exports its assets.
		const scenarios = [
			['feature-disabled build', computeLinkedBuildAssetMarker(Buffer.from('{}'), identity, target, [])],
			[
				'other source, identical assets',
				computeLinkedBuildAssetMarker(payload, '0'.repeat(64), target, ['completions']),
			],
			[
				'build outside the release builder, identical assets',
				computeLinkedBuildAssetMarker(payload, '', target, ['completions']),
			],
			[
				'other target, identical assets',
				computeLinkedBuildAssetMarker(payload, identity, 'aarch64-unknown-linux-musl', ['completions']),
			],
			[
				'other features, identical assets',
				computeLinkedBuildAssetMarker(payload, identity, target, ['completions', 'schema']),
			],
		] as const;
		for (const [scenario, marker] of scenarios) {
			await t.test(scenario, async () => {
				writeFileSync(
					binaryPath,
					Buffer.concat([createFixtureExecutableForTarget(target), Buffer.from('changed'), marker]),
				);
				await assert.rejects(
					exportBuildAssetsOfFinalCargoBuild(fixture.context, messages, binaryPath, target),
					/Build asset producer/u,
				);
				assert.deepEqual(readFileSync(sidecar), original);
			});
		}
	});

	test('smoke preserves LF input on Windows', async (t) => {
		const { context } = createHermeticReleaseRepositoryFixture((cleanup) => t.after(cleanup));
		const recording = createRecordingExternalProcessRunner((invocation) => {
			if (invocation.commandArguments.at(-1) !== '--version') {
				assert.ok(invocation.standardInput instanceof Uint8Array, 'smoke must pass stdin as bytes');
				assert.equal(Buffer.from(invocation.standardInput).includes('\r'), false);
			}
			return answerSmokeTestInvocationsLikeAHealthyBinary(invocation);
		});
		await smokeTestReleaseBinaryCommand(
			{ ...context, runExternalProcess: recording.runner },
			['rshellcheck.exe'],
			fixturePackageVersion,
		);
		assert.equal(
			recording.invocations.filter((invocation) => invocation.commandArguments.includes('--norc')).length,
			2,
		);
	});

	test('only the exact push tag publishes', async (t) => {
		const { context, sourceCommit } = createHermeticReleaseRepositoryFixture((cleanup) => t.after(cleanup));
		const tag = `refs/tags/${releaseTagPrefix}${fixturePackageVersion}`;
		const recording = createRecordingExternalProcessRunner((invocation) =>
			commandStartsWith(invocation, ['git', 'ls-remote'])
				? exitedProcessOutcome(0, `${sourceCommit}\trefs/tags/go/v${fixturePackageVersion}\n`)
				: 'run-for-real'
		);
		const plan = await planReleaseFromGitReferenceAndEvent(
			{ ...context, runExternalProcess: recording.runner },
			tag,
			'push',
		);
		assert.equal(plan.publish, true);
		assert.equal(
			recording.invocations.filter((invocation) => commandStartsWith(invocation, ['git', 'ls-remote'])).length,
			1,
		);
		for (const event of ['pull_request', 'workflow_dispatch']) {
			assert.equal((await planReleaseFromGitReferenceAndEvent(context, tag, event)).publish, false);
		}
		await assert.rejects(
			planReleaseFromGitReferenceAndEvent(context, 'refs/tags/rshellcheck-v999.0.0', 'push'),
			/Tag must be/u,
		);
	});

	test('publishing requires the Go tag on the same commit', async (t) => {
		const { context } = createHermeticReleaseRepositoryFixture((cleanup) => t.after(cleanup));
		const recording = createRecordingExternalProcessRunner((invocation) =>
			commandStartsWith(invocation, ['git', 'ls-remote']) ? exitedProcessOutcome(0, '') : 'run-for-real'
		);
		await assert.rejects(
			planReleaseFromGitReferenceAndEvent(
				{ ...context, runExternalProcess: recording.runner },
				`refs/tags/${releaseTagPrefix}${fixturePackageVersion}`,
				'push',
			),
			{ message: new RegExp(`go/v${fixturePackageVersion} is missing`.replaceAll('.', '\\.'), 'u') },
		);
	});

	test('companion tag accepts annotated and lightweight tags', async (t) => {
		const { context } = createHermeticReleaseRepositoryFixture((cleanup) => t.after(cleanup));
		const commit = 'a'.repeat(40);
		const goTag = `refs/tags/go/v${fixturePackageVersion}`;
		const annotated = `${'b'.repeat(40)}\t${goTag}\n${commit}\t${goTag}^{}\n`;
		const lightweight = `${commit}\t${goTag}\n`;
		for (const listing of [annotated, lightweight]) {
			const recording = createRecordingExternalProcessRunner(() => exitedProcessOutcome(0, listing));
			assert.equal(
				await verifyGoInstallerCompanionTagPointsAtReleaseCommit(
					{ ...context, runExternalProcess: recording.runner },
					fixturePackageVersion,
					commit,
				),
				`go/v${fixturePackageVersion}`,
			);
			assert.deepEqual(
				recording.invocations.map((invocation) => invocation.commandArguments),
				[['git', 'ls-remote', '--tags', 'origin', goTag, `${goTag}^{}`]],
			);
		}
		const moved = createRecordingExternalProcessRunner(() => exitedProcessOutcome(0, `${'c'.repeat(40)}\t${goTag}\n`));
		await assert.rejects(
			verifyGoInstallerCompanionTagPointsAtReleaseCommit(
				{ ...context, runExternalProcess: moved.runner },
				fixturePackageVersion,
				commit,
			),
			/points at cccccccccccc/u,
		);
	});

	test('matrix has unique archives', async (t) => {
		const { context } = createHermeticReleaseRepositoryFixture((cleanup) => t.after(cleanup));
		const matrix = (await planReleaseFromGitReferenceAndEvent(context)).matrix.include;
		assert.equal(matrix.length, 15);
		assert.equal(
			new Set(matrix.map((entry) => composeReleaseArchiveFileName(fixturePackageVersion, entry.target))).size,
			15,
		);
	});

	test('triples match targets and rustc', async () => {
		const context = createReleaseToolingContextForThisCheckout();
		const triples = new Set(releaseBuildTargets.map((entry) => entry.target));
		assert.deepEqual(new Set(supportedReleaseTargetTriples), triples);
		const rust = (await readReleaseSourceMetadata(context)).rust;
		const rustcTargets = new Set(
			execFileSync('rustup', ['run', rust, 'rustc', '--print', 'target-list'], {
				cwd: context.repositoryRootDirectory,
				encoding: 'utf8',
			}).split(/\s+/u),
		);
		for (const triple of triples) {
			assert.ok(rustcTargets.has(triple), `${triple} is not a rustc ${rust} target`);
		}
	});

	test('architecture headers', async (t) => {
		for (const { target } of releaseBuildTargets) {
			await t.test(target, () => {
				verifyBinaryMatchesReleaseTarget(createFixtureExecutableForTarget(target), target);
				const bad = createFixtureExecutableForTarget(target);
				bad[0] = 0;
				assert.throws(() => verifyBinaryMatchesReleaseTarget(bad, target));
			});
		}
		assert.throws(() =>
			verifyBinaryMatchesReleaseTarget(
				createFixtureExecutableForTarget('x86_64-unknown-linux-musl'),
				'i686-unknown-linux-musl',
			)
		);
	});

	test('Linux binary cannot be labelled FreeBSD', () => {
		assert.throws(() =>
			verifyBinaryMatchesReleaseTarget(
				createFixtureExecutableForTarget('x86_64-unknown-linux-musl'),
				'x86_64-unknown-freebsd',
			)
		);
	});

	test('musl must be static', async (t) => {
		for (const target of ['x86_64-unknown-linux-musl', 'i686-unknown-linux-musl'] as const) {
			await t.test(target, () => {
				const dynamic = createFixtureExecutableForTarget(target, { interpreterPath: Buffer.from('/lib/ld-musl.so.1') });
				assert.throws(() => verifyBinaryMatchesReleaseTarget(dynamic, target), /not static/u);
			});
		}
	});

	test('Android needs the bionic linker', async (t) => {
		const wrongLinkers: readonly (readonly [ReleaseTargetTriple, string])[] = [
			['aarch64-linux-android', '/system/bin/linker'],
			['armv7-linux-androideabi', '/system/bin/linker64'],
			['x86_64-linux-android', '/lib64/ld-linux-x86-64.so.2'],
			['i686-linux-android', '/lib/ld-linux.so.2'],
		];
		for (const [target, wrong] of wrongLinkers) {
			await t.test(`${target} with ${wrong}`, () => {
				const binary = createFixtureExecutableForTarget(target, { interpreterPath: Buffer.from(wrong) });
				assert.throws(() => verifyBinaryMatchesReleaseTarget(binary, target), /needs/u);
			});
		}
		const relabelled: readonly (readonly [ReleaseTargetTriple, ReleaseTargetTriple])[] = [
			['x86_64-unknown-linux-musl', 'x86_64-linux-android'],
			['i686-unknown-linux-musl', 'i686-linux-android'],
		];
		for (const [musl, android] of relabelled) {
			await t.test(`${musl} relabelled ${android}`, () => {
				assert.throws(
					() => verifyBinaryMatchesReleaseTarget(createFixtureExecutableForTarget(musl), android),
					/needs/u,
				);
			});
		}
	});

	test('Windows rejects the dynamic C runtime', async (t) => {
		const dynamicRuntimeLibraries = [
			'VCRUNTIME140.dll',
			'vcruntime140_1.dll',
			'MSVCP140.dll',
			'ucrtbase.dll',
			'api-ms-win-crt-runtime-l1-1-0.dll',
		];
		for (const name of dynamicRuntimeLibraries) {
			for (const target of ['x86_64-pc-windows-msvc', 'i686-pc-windows-msvc', 'aarch64-pc-windows-msvc'] as const) {
				await t.test(`${target} importing ${name}`, () => {
					const binary = createFixtureExecutableForTarget(target, { importedLibraries: ['KERNEL32.dll', name] });
					assert.throws(() => verifyBinaryMatchesReleaseTarget(binary, target), /dynamic C runtime/u);
				});
			}
		}
	});

	test('Windows PE format matches pointer width', () => {
		const narrow = createFixtureExecutableForTarget('i686-pc-windows-msvc');
		narrow.writeUInt16LE(0x20b, 88);
		assert.throws(
			() => verifyBinaryMatchesReleaseTarget(narrow, 'i686-pc-windows-msvc'),
			/not a i686-pc-windows-msvc PE/u,
		);
		const wide = createFixtureExecutableForTarget('x86_64-pc-windows-msvc');
		wide.writeUInt16LE(0x10b, 88);
		assert.throws(
			() => verifyBinaryMatchesReleaseTarget(wide, 'x86_64-pc-windows-msvc'),
			/not a x86_64-pc-windows-msvc PE/u,
		);
	});

	test('build smokes each target where it runs', async (t) => {
		const emulators = new Map<ReleaseTargetTriple, readonly [string, ...string[]]>([
			['aarch64-unknown-linux-musl', ['/usr/local/bin/qemu-aarch64']],
			['armv7-unknown-linux-musleabihf', ['/usr/local/bin/qemu-arm']],
			['aarch64-linux-android', ['/android-runner', 'aarch64']],
			['armv7-linux-androideabi', ['/android-runner', 'arm']],
			['x86_64-linux-android', ['/android-runner', 'x86_64']],
			['i686-linux-android', ['/android-runner', 'i686']],
		]);
		const { context, repositoryRootDirectory } = createHermeticReleaseRepositoryFixture((cleanup) => t.after(cleanup));
		const androidSdk = createTemporaryDirectoryRemovedAfterTest((cleanup) => t.after(cleanup));
		const clangDirectory = path.join(
			androidSdk,
			'ndk',
			pinnedAndroidNdkVersion,
			'toolchains/llvm/prebuilt/linux-x86_64/bin',
		);
		mkdirSync(clangDirectory, { recursive: true });
		for (
			const clang of ['aarch64-linux-android', 'armv7a-linux-androideabi', 'x86_64-linux-android', 'i686-linux-android']
		) {
			writeFileSync(path.join(clangDirectory, `${clang}${androidApiLevelOfReleaseBinaries}-clang`), '');
		}
		const identity = await computeReleaseBuildIdentityDigest(context);
		for (const { target, backend } of releaseBuildTargets) {
			await t.test(target, async () => {
				const binaryPath = locateBuiltReleaseBinaryPath(context, target);
				const producerOutputDirectory = path.join(repositoryRootDirectory, 'target', target, 'release', 'build', 'out');
				const recording = createRecordingExternalProcessRunner((invocation) => {
					if (commandStartsWith(invocation, [backend === 'cross' ? 'cross' : 'cargo', 'build'])) {
						const payload = Buffer.from('{}');
						mkdirSync(producerOutputDirectory, { recursive: true });
						writeFileSync(path.join(producerOutputDirectory, 'release-assets.json'), payload);
						const buildIdentity = invocation.environmentVariables['RSHELLCHECK_BUILD_IDENTITY'] ?? '';
						writeFileSync(
							binaryPath,
							Buffer.concat([
								createFixtureExecutableForTarget(target),
								computeLinkedBuildAssetMarker(payload, buildIdentity, target, []),
							]),
						);
						return exitedProcessOutcome(0, composeFixtureCargoBuildMessages(producerOutputDirectory, binaryPath, []));
					}
					if (invocation.commandArguments.at(-1) === '--version' || invocation.commandArguments.includes('--norc')) {
						return answerSmokeTestInvocationsLikeAHealthyBinary(invocation);
					}
					return 'run-for-real';
				});
				await buildAndSmokeTestReleaseBinaryForTarget(
					{
						...context,
						environmentVariables: { ...context.environmentVariables, ANDROID_HOME: androidSdk },
						runExternalProcess: recording.runner,
					},
					target,
				);
				const build = recording.invocations.find((invocation) => invocation.commandArguments[1] === 'build');
				assert.ok(build !== undefined);
				assert.equal(build.environmentVariables['RSHELLCHECK_BUILD_IDENTITY'], identity);
				assert.equal(
					build.environmentVariables['CROSS_BUILD_ENV_PASSTHROUGH'],
					backend === 'cross' ? 'RSHELLCHECK_BUILD_IDENTITY' : undefined,
				);
				const smokedCommands = recording.invocations
					.filter((invocation) => invocation.commandArguments.at(-1) === '--version')
					.map((invocation) => invocation.commandArguments.slice(0, -1));
				const emulator = emulators.get(target);
				let expected: string[][];
				if (target.includes('freebsd')) {
					expected = [];
				} else if (emulator !== undefined) {
					expected = [composeEmulatedSmokeTestCommand(target, binaryPath, ...emulator)];
				} else {
					expected = [[binaryPath]];
				}
				assert.deepEqual(smokedCommands, expected);
			});
		}
	});

	test('pack requires staged assets', async (t) => {
		const { directory, fixture } = createPackingDirectoryInsideHermeticRepository(t);
		const binaryPath = path.join(directory, 'rshellcheck');
		writeFileSync(binaryPath, createFixtureExecutableForTarget('x86_64-unknown-linux-musl'));
		await assert.rejects(
			packReleaseArchiveForTarget(fixture.context, 'x86_64-unknown-linux-musl', 'test', {
				binaryPath,
				destinationDirectory: path.join(directory, 'dist'),
			}),
			/Missing build assets/u,
		);
	});

	test('pack rejects changed assets and build identity', async (t) => {
		const target = 'x86_64-unknown-linux-musl';
		for (const scenario of ['bytes', 'missing', 'unlisted', 'binary', 'commit', 'target'] as const) {
			await t.test(scenario, async (subtest) => {
				const { directory, fixture } = createPackingDirectoryInsideHermeticRepository(subtest);
				const binaryPath = await stageBuiltBinaryWithExportedAssets(
					fixture.context,
					directory,
					target,
					createFixtureExecutableForTarget(target),
				);
				const manifestPath = releaseBuildAssetsManifestPath(binaryPath);
				const bundle = requireJsonObjectRecord(
					parseJsonTextIntoUnknownValue(readFileSync(manifestPath, 'utf8')),
					'bundle',
				);
				const files = { ...requireJsonObjectRecord(bundle['files'], 'files') };
				const build = { ...requireJsonObjectRecord(bundle['build'], 'build') };
				if (scenario === 'bytes') {
					files['completions/rshellcheck.fish'] = {
						...requireJsonObjectRecord(files['completions/rshellcheck.fish'], 'fish asset'),
						text: 'replaced',
					};
				} else if (scenario === 'missing') {
					delete files['completions/rshellcheck.fish'];
				} else if (scenario === 'unlisted') {
					files['stale'] = { text: '', sha256: '' };
				} else if (scenario === 'binary') {
					writeFileSync(binaryPath, Buffer.concat([readFileSync(binaryPath), Buffer.from('changed')]));
				} else {
					build[scenario] = 'wrong';
				}
				writeFileSync(manifestPath, JSON.stringify({ ...bundle, files, build }));
				await assert.rejects(
					packReleaseArchiveForTarget(fixture.context, target, 'test', {
						binaryPath,
						destinationDirectory: path.join(directory, 'dist'),
					}),
					/Build assets/u,
				);
			});
		}
	});

	test('pack checks the individual digest even with a valid inventory', async (t) => {
		const target = 'x86_64-unknown-linux-musl';
		const { directory, fixture } = createPackingDirectoryInsideHermeticRepository(t);
		const binaryPath = await stageBuiltBinaryWithExportedAssets(
			fixture.context,
			directory,
			target,
			createFixtureExecutableForTarget(target),
		);
		const manifestPath = releaseBuildAssetsManifestPath(binaryPath);
		const bundle = requireJsonObjectRecord(parseJsonTextIntoUnknownValue(readFileSync(manifestPath, 'utf8')), 'bundle');
		const files = { ...requireJsonObjectRecord(bundle['files'], 'files') };
		files['completions/rshellcheck.fish'] = {
			...requireJsonObjectRecord(files['completions/rshellcheck.fish'], 'fish asset'),
			text: 'replaced',
		};
		const inventoryDigest = sha256HexDigest(
			serializeJsonWithPythonJsonDumpsLayout(requireJsonValue(files, 'files'), {
				kind: 'single-line-with-spaces',
				sortKeys: true,
			}),
		);
		writeFileSync(manifestPath, JSON.stringify({ ...bundle, files, assets_sha256: inventoryDigest }));
		await assert.rejects(
			packReleaseArchiveForTarget(fixture.context, target, 'test', {
				binaryPath,
				destinationDirectory: path.join(directory, 'dist'),
			}),
			/Build asset checksum mismatch/u,
		);
	});

	test('archives are reproducible and executable', async (t) => {
		const { directory, fixture } = createPackingDirectoryInsideHermeticRepository(t);
		for (const target of ['x86_64-pc-windows-msvc', 'x86_64-unknown-linux-musl'] as const) {
			const archivePath = await stageAndPackFixtureBinaryForTarget(fixture.context, directory, target);
			const first = readFileSync(archivePath);
			await stageAndPackFixtureBinaryForTarget(fixture.context, directory, target);
			assert.deepEqual(readFileSync(archivePath), first);
			if (archivePath.endsWith('.zip')) {
				const members = readZipArchiveMembers(first);
				assert.equal(members.length, 8);
				assert.deepEqual(
					members.find((member) => member.name === `rshellcheck-test-${target}/completions/rshellcheck.ps1`)?.contents,
					fixtureCompletionScripts.get('rshellcheck.ps1'),
				);
				const binary = members.find((member) => member.name.endsWith('.exe'));
				assert.ok(binary !== undefined);
				assert.equal(Math.floor(binary.externalAttributes / 0x10000) & 0o777, 0o755);
			} else {
				const members = readTarArchiveMembers(first);
				assert.equal(members.length, 8);
				for (const script of ['_rshellcheck', 'rshellcheck.bash', 'rshellcheck.fish']) {
					const member = members.find((candidate) =>
						candidate.name === `rshellcheck-test-${target}/completions/${script}`
					);
					assert.ok(member !== undefined && member.kind === 'regular-file');
					assert.equal(member.permissionMode, 0o644);
					assert.deepEqual(
						readRegularFileMemberOfTarArchive(members, member.name),
						fixtureCompletionScripts.get(script),
					);
				}
				const binary = members.find((member) => member.name === `rshellcheck-test-${target}/rshellcheck`);
				assert.ok(binary !== undefined && binary.kind === 'regular-file');
				assert.equal(binary.permissionMode, 0o755);
			}
		}
	});

	test('archive member must be a regular file', () => {
		const members = readTarArchiveMembers(
			createTarArchiveBytesLikePythonTarfile([{ kind: 'directory', memberPath: 'rshellcheck' }]),
		);
		assert.throws(() => readRegularFileMemberOfTarArchive(members, 'rshellcheck'), /not a regular file/u);
	});

	test('assembly requires every target', async (t) => {
		const { directory, fixture } = createPackingDirectoryInsideHermeticRepository(t);
		const [first] = releaseBuildTargets;
		assert.ok(first !== undefined);
		await stageAndPackFixtureBinaryForTarget(fixture.context, directory, first.target);
		await assert.rejects(
			assembleCompleteReleasePayload(fixture.context, 'test', path.join(directory, 'dist')),
			/Incomplete release/u,
		);
	});

	test('assembly rejects a foreign commit', async (t) => {
		const { directory, fixture } = createPackingDirectoryInsideHermeticRepository(t);
		for (const { target } of releaseBuildTargets) {
			await stageAndPackFixtureBinaryForTarget(fixture.context, directory, target);
		}
		fixture.commitAllFilesAgain('Another source commit');
		await assert.rejects(
			assembleCompleteReleasePayload(fixture.context, 'test', path.join(directory, 'dist')),
			/mismatched commit/u,
		);
	});

	test('assembly checksums cover all binaries and source', async (t) => {
		const { directory, fixture } = createPackingDirectoryInsideHermeticRepository(t);
		for (const { target } of releaseBuildTargets) {
			await stageAndPackFixtureBinaryForTarget(fixture.context, directory, target);
		}
		const distribution = path.join(directory, 'dist');
		const assets = await assembleCompleteReleasePayload(fixture.context, 'test', distribution);
		assert.equal(assets.length, 16);
		const checksumLines = readFileSync(path.join(distribution, 'SHA256SUMS'), 'utf8')
			.split('\n')
			.filter((line) => line !== '');
		assert.equal(checksumLines.length, 16);
		for (const line of checksumLines) {
			const [digest, name] = line.split('  ');
			assert.ok(digest !== undefined && name !== undefined);
			assert.equal(digest, sha256HexDigest(readFileSync(path.join(distribution, name))));
		}
		const sourceMembers = readTarArchiveMembers(
			readFileSync(path.join(distribution, 'rshellcheck-test-source.tar.gz')),
		);
		assert.ok(sourceMembers.some((member) => member.name === 'rshellcheck-test/Cargo.lock'));
	});

	test('source metadata reads the pinned commit', async (t) => {
		const { context } = createHermeticReleaseRepositoryFixture((cleanup) => t.after(cleanup));
		const sha = 'a'.repeat(40);
		const recording = createRecordingExternalProcessRunner(() => exitedProcessOutcome(0, 'pinned\n'));
		const pinnedContext = {
			...context,
			environmentVariables: { ...context.environmentVariables, RELEASE_SOURCE_COMMIT: sha },
			runExternalProcess: recording.runner,
		};
		assert.equal(await readReleaseSourceFileText(pinnedContext, 'Cargo.toml'), 'pinned');
		assert.deepEqual(
			recording.invocations.map((invocation) => invocation.commandArguments),
			[['git', 'show', `${sha}:Cargo.toml`]],
		);
	});

	test('version reads both crate directory generations', async (t) => {
		const { context } = createHermeticReleaseRepositoryFixture((cleanup) => t.after(cleanup));
		const sha = 'a'.repeat(40);
		const generations = [
			['conformance\nshellcheck-cli\nshellcheck-rs', 'shellcheck-cli', 'shellcheck-rs'],
			['conformance\nrshellcheck\nrshellcheck-core', 'rshellcheck', 'rshellcheck-core'],
		] as const;
		for (const [listing, cli, core] of generations) {
			await t.test(cli, async () => {
				const recording = createRecordingExternalProcessRunner((invocation) =>
					exitedProcessOutcome(0, invocation.commandArguments[1] === 'ls-tree' ? listing : '[package]\nversion="1.2.0"')
				);
				const pinnedContext = {
					...context,
					environmentVariables: { ...context.environmentVariables, RELEASE_SOURCE_COMMIT: sha },
					runExternalProcess: recording.runner,
				};
				assert.equal(await readAgreedCliAndLibraryCargoVersion(pinnedContext), '1.2.0');
				assert.deepEqual(
					recording.invocations
						.filter((invocation) => invocation.commandArguments[1] === 'show')
						.map((invocation) => invocation.commandArguments.slice(1)),
					[['show', `${sha}:crates/${cli}/Cargo.toml`], ['show', `${sha}:crates/${core}/Cargo.toml`]],
				);
			});
		}
	});

	test('invalid source commit is rejected', async (t) => {
		const { context } = createHermeticReleaseRepositoryFixture((cleanup) => t.after(cleanup));
		await assert.rejects(
			readReleaseSourceFileText(
				{ ...context, environmentVariables: { ...context.environmentVariables, RELEASE_SOURCE_COMMIT: 'master' } },
				'Cargo.toml',
			),
			/full commit SHA/u,
		);
	});

	test('dispatch rejects another version and event', async (t) => {
		const { context } = createHermeticReleaseRepositoryFixture((cleanup) => t.after(cleanup));
		const dispatches = [
			['rshellcheck-v99.0.0', 'workflow_dispatch'],
			[`rshellcheck-v${fixturePackageVersion}`, 'push'],
		] as const;
		for (const [tag, event] of dispatches) {
			await assert.rejects(
				planReleaseFromGitReferenceAndEvent(
					{ ...context, environmentVariables: { ...context.environmentVariables, PUBLISH_EXISTING: tag } },
					'refs/heads/master',
					event,
				),
				/match the package version/u,
			);
		}
	});

	test('mutable or draft release is rejected', async (t) => {
		const { context } = createHermeticReleaseRepositoryFixture((cleanup) => t.after(cleanup));
		for (const state of ['{"isDraft":true,"isImmutable":true}', '{"isDraft":false,"isImmutable":false}']) {
			await t.test(state, async () => {
				const recording = createRecordingExternalProcessRunner((invocation) =>
					commandStartsWith(invocation, ['gh', 'release', 'view']) ? exitedProcessOutcome(0, state) : 'run-for-real'
				);
				const dispatchContext = {
					...context,
					environmentVariables: {
						...context.environmentVariables,
						PUBLISH_EXISTING: `rshellcheck-v${fixturePackageVersion}`,
					},
					runExternalProcess: recording.runner,
				};
				await assert.rejects(
					planReleaseFromGitReferenceAndEvent(dispatchContext, '', 'workflow_dispatch'),
					/immutable published release/u,
				);
			});
		}
	});

	test('unsigned release is rejected', async (t) => {
		const { context } = createHermeticReleaseRepositoryFixture((cleanup) => t.after(cleanup));
		const recording = createRecordingExternalProcessRunner((invocation) => {
			if (commandStartsWith(invocation, ['gh', 'release', 'view'])) {
				return exitedProcessOutcome(0, '{"isDraft":false,"isImmutable":true}');
			}
			if (
				commandStartsWith(invocation, ['git', 'rev-parse', `refs/tags/rshellcheck-v${fixturePackageVersion}^{commit}`])
			) {
				return exitedProcessOutcome(0, 'a'.repeat(40));
			}
			if (commandStartsWith(invocation, ['gh', 'api'])) {
				return exitedProcessOutcome(0, 'false');
			}
			return 'run-for-real';
		});
		const dispatchContext = {
			...context,
			environmentVariables: {
				...context.environmentVariables,
				PUBLISH_EXISTING: `rshellcheck-v${fixturePackageVersion}`,
				GITHUB_REPOSITORY: 'kjanat/shellcheck-rs',
			},
			runExternalProcess: recording.runner,
		};
		await assert.rejects(planReleaseFromGitReferenceAndEvent(dispatchContext, '', 'workflow_dispatch'), /signature/u);
	});

	test('upstream pin is validated', async (t) => {
		const valid = createHermeticReleaseRepositoryFixture((cleanup) => t.after(cleanup));
		assert.equal(
			(await readPinnedUpstreamShellCheckRelease(valid.context)).upstream_version,
			fixtureUpstreamShellCheckVersion,
		);
		const prerelease = createHermeticReleaseRepositoryFixture((cleanup) => t.after(cleanup), {
			...fixtureReleaseRepositoryFiles(),
			'tools/oracle.json': JSON.stringify({
				version: `${fixtureUpstreamShellCheckVersion}-dev`,
				revision: 'a'.repeat(40),
			}),
		});
		await assert.rejects(readPinnedUpstreamShellCheckRelease(prerelease.context));
	});
});
