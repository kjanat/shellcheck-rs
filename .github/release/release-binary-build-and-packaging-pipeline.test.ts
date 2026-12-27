import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { test } from 'node:test';

import {
	composeReleaseArchiveFileName,
	planRelease,
	readReleaseSourceMetadata,
	releaseBuildTargets,
	requireCommittedSourceAndDeclaredCompiler,
	requireGoModuleTagsOnReleaseCommit,
	verifyBinaryMatchesReleaseTarget,
} from './release-binary-build-and-packaging-pipeline.ts';

test('every release target is a target of the pinned Rust toolchain and has its own archive', () => {
	const { rust } = readReleaseSourceMetadata();
	const supported = new Set(
		execFileSync('rustup', ['run', rust, 'rustc', '--print', 'target-list'], { encoding: 'utf8' }).split('\n'),
	);
	for (const { target } of releaseBuildTargets) {
		assert.ok(supported.has(target), `${target} is not a rustc ${rust} target`);
	}
	assert.equal(
		new Set(releaseBuildTargets.map(({ target }) => composeReleaseArchiveFileName('7.7.7', target))).size,
		15,
	);
});

test('a v2 release requires both physical Go module tags on its commit', () => {
	const commit = '1'.repeat(40);
	const tagObject = '2'.repeat(40);
	const installer = 'refs/tags/go/v2.0.0';
	const binding = 'refs/tags/bindings/wasm/go/v2.0.0';
	const installerTag = `${commit}\t${installer}`;
	const bindingTag = `${tagObject}\t${binding}\n${commit}\t${binding}^{}`;
	requireGoModuleTagsOnReleaseCommit('2.0.0', commit, (args) => {
		assert.deepEqual(args, [
			'git',
			'ls-remote',
			'--tags',
			'origin',
			installer,
			`${installer}^{}`,
			binding,
			`${binding}^{}`,
		]);
		return `${installerTag}\n${bindingTag}`;
	});
	for (const [listing, missingTag] of [[installerTag, binding], [bindingTag, installer]] as const) {
		assert.throws(
			() => requireGoModuleTagsOnReleaseCommit('2.0.0', commit, () => listing),
			{
				message: `Tag ${missingTag.slice('refs/tags/'.length)} must point at the release commit ${
					commit.slice(0, 12)
				}, not nothing`,
			},
		);
	}
	assert.throws(
		() => requireGoModuleTagsOnReleaseCommit('2.0.0', commit, () => `${installerTag}\n${tagObject}\t${binding}`),
		/bindings\/wasm\/go\/v2\.0\.0 must point at the release commit/u,
	);
});

test('a release tag starts nothing while its commit signature is not verified', () => {
	const { version, commit } = readReleaseSourceMetadata();
	const planTaggedRelease = (verified: string) =>
		planRelease(
			{
				gitReference: `refs/tags/rshellcheck-v${version}`,
				eventName: 'push',
				existingRelease: '',
				repository: 'owner/name',
			},
			([program, ...rest]) => {
				if (program === 'git') {
					return [`go/v${version}`, `bindings/wasm/go/v${version}`].map((tag) => `${commit}\trefs/tags/${tag}`).join(
						'\n',
					);
				}
				assert.deepEqual(rest.slice(0, 2), ['api', `repos/owner/name/commits/${commit}`]);
				return verified;
			},
		);
	assert.equal(planTaggedRelease('true')['publish'], true);
	for (const answer of ['false', 'null', '']) {
		assert.throws(() => planTaggedRelease(answer), /signature of release commit [0-9a-f]{12} is not verified/u);
	}
});

test('a release build needs committed source and the declared compiler', () => {
	const check = (changes: string, compiler: string) =>
		requireCommittedSourceAndDeclaredCompiler('7.7.0', ([program]) => (program === 'git' ? changes : compiler));
	check('', 'rustc 7.7.0 (0123456789 2026-01-01)');
	assert.throws(() => check('M crates/rshellcheck/src/main.rs', 'rustc 7.7.0'), /Commit these changes.*\nM crates/u);
	assert.throws(() => check('', 'rustc 7.7.1 (0123456789 2026-01-01)'), /needs rustc 7\.7\.0, not rustc 7\.7\.1/u);
	assert.throws(() => check('', 'rustc 7.7.0-nightly (0123456789 2026-01-01)'), /needs rustc 7\.7\.0/u);
});

/** A little-endian x86-64 ELF64 executable header, with one `PT_INTERP` program header when an interpreter is given. */
function x86_64ElfExecutable(interpreter?: string): Buffer {
	const elfHeaderSize = 64;
	const programHeaderSize = 56;
	const interpreterPath = interpreter === undefined ? Buffer.alloc(0) : Buffer.from(`${interpreter}\0`, 'latin1');
	const elf = Buffer.alloc(elfHeaderSize + (interpreter === undefined ? 0 : programHeaderSize));
	Buffer.from([0x7f, 0x45, 0x4c, 0x46, 2, 1, 1, 0]).copy(elf);
	elf.writeUInt16LE(2, 16);
	elf.writeUInt16LE(62, 18);
	elf.writeUInt32LE(1, 20);
	elf.writeBigUInt64LE(BigInt(elfHeaderSize), 32);
	elf.writeUInt16LE(elfHeaderSize, 52);
	elf.writeUInt16LE(programHeaderSize, 54);
	if (interpreter !== undefined) {
		elf.writeUInt16LE(1, 56);
		elf.writeUInt32LE(3, elfHeaderSize);
		elf.writeBigUInt64LE(BigInt(elf.length), elfHeaderSize + 8);
		elf.writeBigUInt64LE(BigInt(interpreterPath.length), elfHeaderSize + 32);
	}
	return Buffer.concat([elf, interpreterPath]);
}

test('the target check reads the ELF machine, ABI and interpreter and rejects other formats', () => {
	const staticExecutable = x86_64ElfExecutable();
	const glibcExecutable = x86_64ElfExecutable('/lib64/ld-linux-x86-64.so.2');
	const bionicExecutable = x86_64ElfExecutable('/system/bin/linker64');
	verifyBinaryMatchesReleaseTarget(staticExecutable, 'x86_64-unknown-linux-musl');
	verifyBinaryMatchesReleaseTarget(bionicExecutable, 'x86_64-linux-android');
	assert.throws(() => verifyBinaryMatchesReleaseTarget(glibcExecutable, 'x86_64-unknown-linux-musl'), /not static/u);
	assert.throws(
		() => verifyBinaryMatchesReleaseTarget(glibcExecutable, 'x86_64-linux-android'),
		/needs \/system\/bin\/linker64, has \/lib64\/ld-linux-x86-64\.so\.2/u,
	);
	assert.throws(
		() => verifyBinaryMatchesReleaseTarget(staticExecutable, 'x86_64-linux-android'),
		/needs \/system\/bin\/linker64, has none/u,
	);
	assert.throws(
		() => verifyBinaryMatchesReleaseTarget(staticExecutable, 'x86_64-unknown-freebsd'),
		/not a x86_64-unknown-freebsd ELF/u,
	);
	assert.throws(
		() => verifyBinaryMatchesReleaseTarget(staticExecutable, 'aarch64-unknown-linux-musl'),
		/not a aarch64-unknown-linux-musl ELF/u,
	);
	assert.throws(
		() => verifyBinaryMatchesReleaseTarget(staticExecutable, 'x86_64-pc-windows-msvc'),
		/not a x86_64-pc-windows-msvc PE/u,
	);
	assert.throws(
		() => verifyBinaryMatchesReleaseTarget(staticExecutable, 'x86_64-apple-darwin'),
		/not a x86_64-apple-darwin Mach-O/u,
	);
});
