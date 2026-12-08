/**
 * Write one `rshellcheck` wheel per platform tag from the release archives,
 * and install the host's wheel offline to smoke-test it.
 *
 * Command line: `node native-cli-python-platform-wheels.ts
 * build DIRECTORY [--label LABEL] | test DIRECTORY`.
 */
import { arg, cli, command, flag } from '@kjanat/dreamcli';
import { createHash } from 'node:crypto';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';

import {
	repositoryRootDirectory,
	runCommandAndRequireSuccess,
	runCommandWithInheritedOutput,
} from './external-process-execution.ts';
import {
	composeReleaseArchiveFileName,
	readReleaseSourceMetadata,
	readStringAtTomlKeyPath,
	releaseBinaryFileName,
	releaseLabelPattern,
	sha256HexDigest,
	smokeTestReleaseBinaryCommand,
} from './release-binary-build-and-packaging-pipeline.ts';
import {
	type ArchiveFileToWrite,
	readFilesOfReleaseArchive,
	requireArchiveMember,
	writeZipArchive,
} from './tar-gzip-and-zip-archive-formats.ts';

export const nativeWheelManifestFileName = 'native-wheels.json';
const nativeWheelSourceDirectory = path.join(repositoryRootDirectory, 'bindings/native/python');

export type WheelPlatforms =
	| { readonly kind: 'tags'; readonly tags: readonly string[] }
	| { readonly kind: 'macos'; readonly architecture: 'x86_64' | 'arm64' };

export const nativeWheelPlatformsByTarget: ReadonlyMap<string, WheelPlatforms> = new Map<string, WheelPlatforms>([
	['x86_64-pc-windows-msvc', { kind: 'tags', tags: ['win_amd64'] }],
	['i686-pc-windows-msvc', { kind: 'tags', tags: ['win32'] }],
	['aarch64-pc-windows-msvc', { kind: 'tags', tags: ['win_arm64'] }],
	['x86_64-apple-darwin', { kind: 'macos', architecture: 'x86_64' }],
	['aarch64-apple-darwin', { kind: 'macos', architecture: 'arm64' }],
	['x86_64-unknown-linux-musl', { kind: 'tags', tags: ['manylinux_2_17_x86_64', 'musllinux_1_1_x86_64'] }],
	['i686-unknown-linux-musl', { kind: 'tags', tags: ['manylinux_2_17_i686', 'musllinux_1_1_i686'] }],
	['aarch64-unknown-linux-musl', { kind: 'tags', tags: ['manylinux_2_17_aarch64', 'musllinux_1_1_aarch64'] }],
	['armv7-unknown-linux-musleabihf', { kind: 'tags', tags: ['manylinux_2_17_armv7l', 'musllinux_1_1_armv7l'] }],
]);

/** The wheel tag of a macOS binary's deployment minimum, from `LC_BUILD_VERSION` or `LC_VERSION_MIN_MACOSX`. */
export function macosWheelPlatformTag(binary: Buffer, architecture: 'x86_64' | 'arm64'): string {
	if (binary.length < 32 || binary.readUInt32LE(0) !== 0xfeedfacf) {
		throw new Error('Expected 64-bit Mach-O');
	}
	let minimum: number | undefined;
	let offset = 32;
	for (let index = 0; index < binary.readUInt32LE(16); index += 1) {
		const command = binary.readUInt32LE(offset);
		const size = binary.readUInt32LE(offset + 4);
		if (size < 8 || offset + size > binary.length) {
			throw new Error('Invalid Mach-O load command');
		}
		if (command === 0x32 && size >= 24 && binary.readUInt32LE(offset + 8) === 1) {
			minimum = binary.readUInt32LE(offset + 12);
			break;
		}
		if (command === 0x24 && size >= 16) {
			minimum = binary.readUInt32LE(offset + 8);
		}
		offset += size;
	}
	if (minimum === undefined) {
		throw new Error('Missing macOS deployment minimum');
	}
	const major = minimum >>> 16;
	const minor = (minimum >>> 8) & 0xff;
	// pip matches macOS 11 and later only as MAJOR_0.
	if (major >= 11 && minor !== 0) {
		throw new Error('Cannot represent macOS minor minimum in a wheel tag');
	}
	return `macosx_${major}_${minor}_${architecture}`;
}

/** The wheel's members in their zip order, with `RECORD` last. */
export function composeNativeWheelMembers(
	version: string,
	platformTag: string,
	files: {
		readonly launcher: Buffer;
		readonly binaryName: string;
		readonly binary: Buffer;
		readonly buildJson: Buffer;
		readonly license: Buffer;
		readonly readme: string;
		readonly requiresPython: string;
	},
): ArchiveFileToWrite[] {
	const information = `rshellcheck-${version}.dist-info`;
	const text = (value: string) => Buffer.from(value, 'utf8');
	const members: ArchiveFileToWrite[] = [
		{ memberPath: 'rshellcheck/__init__.py', contents: files.launcher, permissionMode: 0o644 },
		{ memberPath: `rshellcheck/bin/${files.binaryName}`, contents: files.binary, permissionMode: 0o755 },
		{ memberPath: 'rshellcheck/BUILD.json', contents: files.buildJson, permissionMode: 0o644 },
		{ memberPath: `${information}/licenses/LICENSE.txt`, contents: files.license, permissionMode: 0o644 },
		{
			memberPath: `${information}/METADATA`,
			contents: text(
				[
					'Metadata-Version: 2.4',
					'Name: rshellcheck',
					`Version: ${version}`,
					'Summary: Native Rust ShellCheck command-line tool',
					`Requires-Python: ${files.requiresPython}`,
					'License-Expression: GPL-3.0-or-later',
					'License-File: LICENSE.txt',
					'Project-URL: Repository, https://github.com/kjanat/shellcheck-rs',
					'Description-Content-Type: text/markdown',
					'',
					files.readme,
				].join('\n'),
			),
			permissionMode: 0o644,
		},
		{
			memberPath: `${information}/WHEEL`,
			contents: text(
				`Wheel-Version: 1.0\nGenerator: rshellcheck-release-tooling\nRoot-Is-Purelib: false\nTag: py3-none-${platformTag}\n`,
			),
			permissionMode: 0o644,
		},
		{
			memberPath: `${information}/entry_points.txt`,
			contents: text('[console_scripts]\nrshellcheck = rshellcheck:main\n'),
			permissionMode: 0o644,
		},
	];
	const recordPath = `${information}/RECORD`;
	const record = members.map((member) =>
		`${member.memberPath},sha256=${
			createHash('sha256').update(member.contents).digest('base64url')
		},${member.contents.length}\n`
	).join('');
	members.push({ memberPath: recordPath, contents: text(`${record}${recordPath},,\n`), permissionMode: 0o644 });
	return members;
}

export function buildNativeWheels(requestedDirectory: string, label: string): void {
	const directory = path.resolve(requestedDirectory);
	const metadata = readReleaseSourceMetadata();
	if (!/^\d+\.\d+\.\d+$/u.test(metadata.version)) {
		throw new Error('Native wheels require a stable release version');
	}
	const project = readFileSync(path.join(nativeWheelSourceDirectory, 'pyproject.toml'), 'utf8');
	if (
		readStringAtTomlKeyPath(project, ['project', 'version'], 'bindings/native/python/pyproject.toml')
		!== metadata.version
	) {
		throw new Error('Native Python and Rust versions must agree');
	}
	const requiresPython = readStringAtTomlKeyPath(
		project,
		['project', 'requires-python'],
		'bindings/native/python/pyproject.toml',
	);
	const launcher = readFileSync(path.join(nativeWheelSourceDirectory, 'rshellcheck/__init__.py'));
	const readme = readFileSync(path.join(nativeWheelSourceDirectory, 'README.md'), 'utf8').replace(/\r\n?/gu, '\n');
	const packages: { name: string; sha256: string; target: string; platform: string }[] = [];
	for (const [target, platforms] of nativeWheelPlatformsByTarget) {
		const archiveName = composeReleaseArchiveFileName(label, target);
		const files = readFilesOfReleaseArchive(archiveName, readFileSync(path.join(directory, archiveName)));
		const prefix = `rshellcheck-${label}-${target}/`;
		const binaryName = releaseBinaryFileName(target);
		const contents = {
			launcher,
			binaryName,
			binary: requireArchiveMember(files, archiveName, prefix + binaryName),
			buildJson: requireArchiveMember(files, archiveName, `${prefix}BUILD.json`),
			license: requireArchiveMember(files, archiveName, `${prefix}LICENSE.txt`),
			readme,
			requiresPython,
		};
		const tags = platforms.kind === 'macos'
			? [macosWheelPlatformTag(contents.binary, platforms.architecture)]
			: platforms.tags;
		for (const platform of tags) {
			const name = `rshellcheck-${metadata.version}-py3-none-${platform}.whl`;
			const wheel = writeZipArchive(composeNativeWheelMembers(metadata.version, platform, contents));
			writeFileSync(path.join(directory, name), wheel);
			packages.push({ name, sha256: sha256HexDigest(wheel), target, platform });
		}
	}
	const manifest = {
		...metadata,
		packaging_commit: runCommandAndRequireSuccess(['git', 'rev-parse', 'HEAD']),
		packages,
	};
	writeFileSync(path.join(directory, nativeWheelManifestFileName), `${JSON.stringify(manifest, null, 2)}\n`);
}

/** Installs this host's wheel from `directory` into a new environment without an index and smoke-tests the CLI it installs. */
export function installAndSmokeTestNativeWheel(requestedDirectory: string): void {
	const version = readReleaseSourceMetadata().version;
	const installationRoot = mkdtempSync(path.join(tmpdir(), 'rshellcheck-native-wheel-'));
	try {
		const environment = path.join(installationRoot, 'venv');
		const scripts = path.join(environment, process.platform === 'win32' ? 'Scripts' : 'bin');
		const executableSuffix = process.platform === 'win32' ? '.exe' : '';
		runCommandWithInheritedOutput(['uv', 'venv', environment]);
		runCommandWithInheritedOutput([
			'uv',
			'pip',
			'install',
			'--python',
			path.join(scripts, `python${executableSuffix}`),
			'--no-index',
			'--no-deps',
			'--find-links',
			path.resolve(requestedDirectory),
			`rshellcheck==${version}`,
		]);
		smokeTestReleaseBinaryCommand([path.join(scripts, `rshellcheck${executableSuffix}`)], version);
	} finally {
		rmSync(installationRoot, { recursive: true, force: true });
	}
}

const payloadDirectoryArgument = arg.path({ type: 'directory' }).describe('Release payload directory');

if (import.meta.main) {
	await cli('native-cli-python-platform-wheels')
		.description('Package the release binaries as one Python wheel per platform')
		.command(
			command('build')
				.description('Write one wheel per platform into the directory')
				.arg('directory', payloadDirectoryArgument)
				.flag(
					'label',
					flag.string({ pattern: releaseLabelPattern }).env('LABEL').describe(
						'Release label of the archives; the Cargo version when absent',
					),
				)
				.action(({ args, flags }) =>
					buildNativeWheels(args.directory, flags.label ?? readReleaseSourceMetadata().version)
				),
		)
		.command(
			command('test')
				.description("Install this host's wheel without network and run the CLI")
				.arg('directory', payloadDirectoryArgument)
				.action(({ args }) => installAndSmokeTestNativeWheel(args.directory)),
		)
		.run();
}
