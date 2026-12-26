/**
 * Package the release binaries as one npm package per platform plus the
 * `@kjanat/rshellcheck` launcher, and install the launcher to run it.
 *
 * Command line: `node native-cli-npm-platform-packages.ts
 * build DIRECTORY --label LABEL | test DIRECTORY`.
 */
import { arg, cli, command, flag } from '@kjanat/dreamcli';
import { chmodSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';

import {
	repositoryRootDirectory,
	runCommandAndCaptureOutput,
	runCommandAndRequireSuccess,
	runCommandWithInheritedOutput,
} from './external-process-execution.ts';
import {
	isJsonArray,
	parseJsonText,
	requireJsonArray,
	requireJsonObject,
	requireStringField,
} from './parsed-json-guards.ts';
import {
	composeReleaseArchiveFileName,
	readReleaseSourceMetadata,
	releaseBinaryFileName,
	releaseLabelPattern,
	sha256HexDigest,
} from './release-binary-build-and-packaging-pipeline.ts';
import { readFilesOfReleaseArchive, requireArchiveMember } from './tar-gzip-and-zip-archive-formats.ts';
import { copyFilePreservingTimestamps } from './wasm-binding-npm-and-python-distributions.ts';

export const nativeNpmManifestFileName = 'native-packages.json';
export const nativeNpmLauncherPackageName = '@kjanat/rshellcheck';
const nativeNpmSourceDirectory = path.join(repositoryRootDirectory, 'bindings/native/npm');

/** `bindings/native/npm/platforms.json`: npm `os-cpu` key to release target. */
export function readNpmPlatformTargets(): Map<string, string> {
	const platforms = requireJsonObject(
		parseJsonText(readFileSync(path.join(nativeNpmSourceDirectory, 'platforms.json'), 'utf8')),
		'platforms.json',
	);
	return new Map(Object.keys(platforms).map((key) => [key, requireStringField(platforms, key, 'platforms.json')]));
}

/** The archive that `npm pack --json` wrote. npm 12 keys each archive by package name; npm 11 prints a list. */
export function readFileNameOfPackedNpmArchive(output: string): string {
	const packed = parseJsonText(output);
	const archives = isJsonArray(packed) ? packed : Object.values(requireJsonObject(packed, 'npm pack output'));
	const [archive] = archives;
	if (archive === undefined || archives.length !== 1) {
		throw new Error('npm pack must write exactly one archive');
	}
	return requireStringField(requireJsonObject(archive, 'npm pack archive'), 'filename', 'npm pack archive');
}

function packNpmPackageDirectory(
	stageDirectory: string,
	destinationDirectory: string,
): { file: string; sha256: string } {
	const file = readFileNameOfPackedNpmArchive(
		runCommandAndRequireSuccess([
			'npm',
			'pack',
			'--json',
			'--ignore-scripts',
			'--pack-destination',
			destinationDirectory,
		], {
			workingDirectory: stageDirectory,
		}),
	);
	return { file, sha256: sha256HexDigest(readFileSync(path.join(destinationDirectory, file))) };
}

export function buildNativeNpmPackages(requestedDirectory: string, label: string): void {
	const directory = path.resolve(requestedDirectory);
	const metadata = readReleaseSourceMetadata();
	const launcherManifest: Record<string, unknown> = {
		...requireJsonObject(
			parseJsonText(readFileSync(path.join(nativeNpmSourceDirectory, 'package.json'), 'utf8')),
			'package.json',
		),
	};
	if (launcherManifest['version'] !== metadata.version) {
		throw new Error('Native npm and Rust versions must agree');
	}
	const records: { file: string; sha256: string }[] = [];
	const dependencies: Record<string, string> = {};
	for (const [key, target] of readNpmPlatformTargets()) {
		const archiveName = composeReleaseArchiveFileName(label, target);
		const files = readFilesOfReleaseArchive(archiveName, readFileSync(path.join(directory, archiveName)));
		const prefix = `rshellcheck-${label}-${target}/`;
		const binaryName = releaseBinaryFileName(target);
		const name = `@rshellcheck/rshellcheck-${key}`;
		const [platform, architecture] = key.split('-');
		dependencies[name] = metadata.version;
		const stage = mkdtempSync(path.join(tmpdir(), 'rshellcheck-native-npm-'));
		try {
			mkdirSync(path.join(stage, 'bin'));
			const executable = path.join(stage, 'bin', binaryName);
			writeFileSync(executable, requireArchiveMember(files, archiveName, prefix + binaryName));
			chmodSync(executable, 0o755);
			copyFilePreservingTimestamps(path.join(repositoryRootDirectory, 'LICENSE'), path.join(stage, 'LICENSE'));
			writeFileSync(path.join(stage, 'BUILD.json'), requireArchiveMember(files, archiveName, `${prefix}BUILD.json`));
			writeFileSync(
				path.join(stage, 'README.md'),
				`# ${name}\n\nPlatform binary for @kjanat/rshellcheck. Install the main package.\n`,
			);
			writeFileSync(
				path.join(stage, 'package.json'),
				`${
					JSON.stringify(
						{
							name,
							version: metadata.version,
							os: [platform],
							cpu: [architecture],
							license: launcherManifest['license'],
							repository: launcherManifest['repository'],
							publishConfig: { access: 'public' },
							files: ['bin', 'BUILD.json', 'LICENSE', 'README.md'],
						},
						null,
						2,
					)
				}\n`,
			);
			records.push(packNpmPackageDirectory(stage, directory));
		} finally {
			rmSync(stage, { recursive: true, force: true });
		}
	}
	const launcherStage = mkdtempSync(path.join(tmpdir(), 'rshellcheck-native-npm-launcher-'));
	try {
		for (const name of ['bin.mjs', 'index.mjs', 'platforms.json', 'README.md']) {
			copyFilePreservingTimestamps(path.join(nativeNpmSourceDirectory, name), path.join(launcherStage, name));
		}
		copyFilePreservingTimestamps(path.join(repositoryRootDirectory, 'LICENSE'), path.join(launcherStage, 'LICENSE'));
		chmodSync(path.join(launcherStage, 'bin.mjs'), 0o755);
		launcherManifest['optionalDependencies'] = dependencies;
		writeFileSync(
			path.join(launcherStage, 'package.json'),
			`${JSON.stringify(launcherManifest, null, 2)}\n`,
		);
		records.push(packNpmPackageDirectory(launcherStage, directory));
	} finally {
		rmSync(launcherStage, { recursive: true, force: true });
	}
	const manifest = {
		...metadata,
		packaging_commit: runCommandAndRequireSuccess(['git', 'rev-parse', 'HEAD']),
		packages: records,
	};
	writeFileSync(path.join(directory, nativeNpmManifestFileName), `${JSON.stringify(manifest, null, 2)}\n`);
}

export function npmPackageNameAndVersionOfTarball(
	tarballPath: string,
): { readonly name: string; readonly version: string } {
	const manifest = requireJsonObject(
		parseJsonText(
			requireArchiveMember(
				readFilesOfReleaseArchive(tarballPath, readFileSync(tarballPath)),
				tarballPath,
				'package/package.json',
			).toString('utf8'),
		),
		`${tarballPath} package.json`,
	);
	return {
		name: requireStringField(manifest, 'name', tarballPath),
		version: requireStringField(manifest, 'version', tarballPath),
	};
}

export function listNativeNpmTarballs(directory: string): string[] {
	const manifest = requireJsonObject(
		parseJsonText(readFileSync(path.join(directory, nativeNpmManifestFileName), 'utf8')),
		nativeNpmManifestFileName,
	);
	return requireJsonArray(manifest['packages'], 'native packages').map((entry) =>
		path.join(directory, requireStringField(requireJsonObject(entry, 'native package'), 'file', 'native package'))
	);
}

/** Installs the launcher and this host's platform package offline and runs the CLI through `bin.mjs`. */
export function installAndRunNativeNpmLauncher(requestedDirectory: string): void {
	const directory = path.resolve(requestedDirectory);
	const key = `${process.platform}-${process.arch}`;
	const tarballByName = new Map(
		listNativeNpmTarballs(directory).map((tarball) => [npmPackageNameAndVersionOfTarball(tarball).name, tarball]),
	);
	const launcher = tarballByName.get(nativeNpmLauncherPackageName);
	const platformPackage = tarballByName.get(`@rshellcheck/rshellcheck-${key}`);
	if (launcher === undefined || platformPackage === undefined) {
		throw new Error(`Cannot test native npm installation on ${key}`);
	}
	const installationRoot = mkdtempSync(path.join(tmpdir(), 'rshellcheck-native-npm-install-'));
	try {
		runCommandWithInheritedOutput(
			['npm', 'install', '--ignore-scripts', '--offline', '--no-audit', '--no-fund', launcher, platformPackage],
			{ workingDirectory: installationRoot },
		);
		const executable = path.join(installationRoot, 'node_modules/@kjanat/rshellcheck/bin.mjs');
		runCommandWithInheritedOutput(['node', executable, '--version']);
		for (const [script, expectedExitCode] of [['#!/bin/sh\ntrue\n', 0], ['#!/bin/sh\necho $x\n', 1]] as const) {
			const { exitCode } = runCommandAndCaptureOutput(['node', executable, '--norc', '-f', 'quiet', '-'], {
				standardInput: Buffer.from(script, 'utf8'),
			});
			if (exitCode !== expectedExitCode) {
				throw new Error(`CLI returned ${exitCode ?? 'a signal'}, expected ${expectedExitCode}`);
			}
		}
	} finally {
		rmSync(installationRoot, { recursive: true, force: true });
	}
}

const payloadDirectoryArgument = arg.path({ type: 'directory' }).describe('Release payload directory');

if (import.meta.main) {
	await cli('native-cli-npm-platform-packages')
		.description('Package the release binaries as npm platform packages plus the launcher')
		.command(
			command('build')
				.description('Write one npm tarball per platform and the launcher tarball into the directory')
				.arg('directory', payloadDirectoryArgument)
				.flag(
					'label',
					flag.string({ pattern: releaseLabelPattern }).env('LABEL').describe(
						'Release label of the archives in the directory',
					)
						.required(),
				)
				.action(({ args, flags }) => buildNativeNpmPackages(args.directory, flags.label)),
		)
		.command(
			command('test')
				.description("Install the launcher and this host's platform package offline and run the CLI")
				.arg('directory', payloadDirectoryArgument)
				.action(({ args }) => installAndRunNativeNpmLauncher(args.directory)),
		)
		.run();
}
