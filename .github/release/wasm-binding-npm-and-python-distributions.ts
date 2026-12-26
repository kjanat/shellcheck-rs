/**
 * Build the npm tarball, Python wheel and Python source distribution of the
 * WASM binding, and install each one in isolation to run it.
 *
 * Command line: `node wasm-binding-npm-and-python-distributions.ts
 * build DIRECTORY [--wasm MODULE] | test DIRECTORY |
 * extract-module RELEASE MODULE`.
 */
import { arg, cli, command, flag } from '@kjanat/dreamcli';
import {
	appendFileSync,
	copyFileSync,
	cpSync,
	mkdirSync,
	mkdtempSync,
	readdirSync,
	readFileSync,
	rmSync,
	statSync,
	utimesSync,
	writeFileSync,
} from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';

import {
	repositoryRootDirectory,
	runCommandAndRequireSuccess,
	runCommandWithInheritedOutput,
} from './external-process-execution.ts';
import { parseJsonText, requireJsonArray, requireJsonObject, requireStringField } from './parsed-json-guards.ts';
import {
	readPinnedUpstreamShellCheckRelease,
	readReleaseSourceMetadata,
	readStringAtTomlKeyPath,
	sha256HexDigest,
} from './release-binary-build-and-packaging-pipeline.ts';
import { readFilesOfReleaseArchive } from './tar-gzip-and-zip-archive-formats.ts';

export const wasmBindingManifestFileName = 'binding-packages.json';
const bundledWasmModuleFileName = 'rshellcheck_wasm.wasm';
const coreWasmModuleHeader = Buffer.from([0, 0x61, 0x73, 0x6d, 1, 0, 0, 0]);

/** `shutil.copy2`: contents, permission bits and timestamps. */
export function copyFilePreservingTimestamps(source: string, destination: string): void {
	copyFileSync(source, destination);
	const status = statSync(source);
	utimesSync(destination, status.atime, status.mtime);
}

/** The one WASM module in the npm package of a downloaded release. Old releases name it `shellcheck_wasm.wasm`. */
export function readWasmModuleOfPublishedBinding(releaseDirectory: string): Buffer {
	const manifest = requireJsonObject(
		parseJsonText(readFileSync(path.join(releaseDirectory, wasmBindingManifestFileName), 'utf8')),
		wasmBindingManifestFileName,
	);
	const npmPackages = requireJsonArray(manifest['packages'], 'binding packages')
		.map((entry) => requireJsonObject(entry, 'binding package'))
		.filter((entry) => entry['kind'] === 'npm');
	const [npmPackage] = npmPackages;
	if (npmPackage === undefined || npmPackages.length !== 1) {
		throw new Error(`${wasmBindingManifestFileName} must list exactly one npm package`);
	}
	const name = requireStringField(npmPackage, 'name', 'binding package');
	const modules = [...readFilesOfReleaseArchive(name, readFileSync(path.join(releaseDirectory, name)))]
		.filter(([memberPath]) => memberPath.endsWith('.wasm'));
	const [module] = modules;
	if (module === undefined || modules.length !== 1) {
		throw new Error(`${name} must hold exactly one WASM module, not ${modules.length}`);
	}
	return module[1];
}

export function buildWasmBindingDistributions(requestedDirectory: string, wasmModulePath: string): void {
	const directory = path.resolve(requestedDirectory);
	mkdirSync(directory, { recursive: true });
	const metadata = readReleaseSourceMetadata();
	const javascriptSource = path.join(repositoryRootDirectory, 'bindings/wasm/js');
	const pythonSource = path.join(repositoryRootDirectory, 'bindings/wasm/python');
	const javascriptManifest = requireJsonObject(
		parseJsonText(readFileSync(path.join(javascriptSource, 'package.json'), 'utf8')),
		'bindings/wasm/js/package.json',
	);
	if (javascriptManifest['version'] !== metadata.version) {
		throw new Error('JavaScript and Rust package versions must agree');
	}
	const pythonProject = readFileSync(path.join(pythonSource, 'pyproject.toml'), 'utf8').replace(/\r\n?/gu, '\n');
	if (
		readStringAtTomlKeyPath(pythonProject, ['project', 'version'], 'bindings/wasm/python/pyproject.toml')
		!== metadata.version
	) {
		throw new Error('Python and Rust package versions must agree');
	}
	const wasm = readFileSync(wasmModulePath);
	if (!wasm.subarray(0, coreWasmModuleHeader.length).equals(coreWasmModuleHeader)) {
		throw new Error('Missing valid core WASM module');
	}
	const pin = readPinnedUpstreamShellCheckRelease();
	const upstreamUrl = `https://github.com/koalaman/shellcheck/commit/${pin.revision}`;
	const stage = mkdtempSync(path.join(tmpdir(), 'rshellcheck-binding-stage-'));
	try {
		const npmStage = path.join(stage, 'js');
		const pythonStage = path.join(stage, 'python');
		mkdirSync(npmStage);
		mkdirSync(pythonStage);
		for (const name of ['package.json', 'shellcheck.mjs', 'worker.mjs']) {
			copyFilePreservingTimestamps(path.join(javascriptSource, name), path.join(npmStage, name));
		}
		copyFilePreservingTimestamps(
			path.join(pythonSource, 'rshellcheck_wasm.py'),
			path.join(pythonStage, 'rshellcheck_wasm.py'),
		);
		writeFileSync(
			path.join(pythonStage, 'pyproject.toml'),
			pythonProject.replace(
				'[project.urls]\n',
				`[project.urls]\n"Upstream ShellCheck ${pin.version}" = "${upstreamUrl}"\n`,
			),
		);
		cpSync(path.join(pythonSource, 'rshellcheck_wasm_data'), path.join(pythonStage, 'rshellcheck_wasm_data'), {
			recursive: true,
			preserveTimestamps: true,
			filter: (source) => path.basename(source) !== '__pycache__' && !source.endsWith('.wasm'),
		});
		for (
			const [stageDirectory, readme] of [
				[npmStage, path.join(repositoryRootDirectory, 'bindings/wasm/README.md')],
				[pythonStage, path.join(pythonSource, 'README.md')],
			] as const
		) {
			copyFilePreservingTimestamps(path.join(repositoryRootDirectory, 'LICENSE'), path.join(stageDirectory, 'LICENSE'));
			copyFilePreservingTimestamps(readme, path.join(stageDirectory, 'README.md'));
		}
		appendFileSync(
			path.join(pythonStage, 'README.md'),
			`\nTracks ShellCheck ${pin.version} with upstream changes through [${
				pin.revision.slice(0, 12)
			}](${upstreamUrl}).\n`,
		);
		copyFilePreservingTimestamps(wasmModulePath, path.join(npmStage, bundledWasmModuleFileName));
		copyFilePreservingTimestamps(
			wasmModulePath,
			path.join(pythonStage, 'rshellcheck_wasm_data', bundledWasmModuleFileName),
		);
		runCommandWithInheritedOutput(['npm', 'pack', '--ignore-scripts', '--pack-destination', directory], {
			workingDirectory: npmStage,
		});
		runCommandWithInheritedOutput(['uv', 'build', '--no-sources', '--out-dir', directory, pythonStage]);
	} finally {
		rmSync(stage, { recursive: true, force: true });
	}
	const packages = ([
		['npm', (name: string) => name.endsWith('.tgz')],
		['wheel', (name: string) => name.endsWith('.whl')],
		['sdist', (name: string) => name.startsWith('rshellcheck_wasm-') && name.endsWith('.tar.gz')],
	] as const).map(([kind, matches]) => {
		const names = readdirSync(directory).filter(matches);
		const [name] = names;
		if (name === undefined || names.length !== 1) {
			throw new Error(`Expected exactly one ${kind} distribution`);
		}
		return { kind, name, sha256: sha256HexDigest(readFileSync(path.join(directory, name))) };
	});
	const manifest = {
		...metadata,
		packaging_commit: runCommandAndRequireSuccess(['git', 'rev-parse', 'HEAD']),
		wasm_sha256: sha256HexDigest(wasm),
		packages,
	};
	writeFileSync(path.join(directory, wasmBindingManifestFileName), `${JSON.stringify(manifest, null, 2)}\n`);
}

const javascriptInstallationCheck = `
import assert from 'node:assert/strict';
import { createChecker } from '@kjanat/rshellcheck-wasm';
const c = await createChecker();
assert.equal(c.check({script:'#!/bin/sh\\ntrue\\n'}).comments.length, 0);
assert.ok(c.check({script:'#!/bin/sh\\necho $x\\n'}).comments.some(x => x.code === 2086));
c.close();
`;

const pythonInstallationCheck = `
from rshellcheck_wasm import Checker
with Checker() as c:
    assert not c.check({"script": "#!/bin/sh\\ntrue\\n"})["comments"]
    assert any(x["code"] == 2086 for x in c.check({"script": "#!/bin/sh\\necho $x\\n"})["comments"])
`;

/** Installs each distribution the manifest lists into its own environment and checks a clean and a dirty script. */
export function installAndRunWasmBindingDistributions(requestedDirectory: string): void {
	const directory = path.resolve(requestedDirectory);
	const manifest = requireJsonObject(
		parseJsonText(readFileSync(path.join(directory, wasmBindingManifestFileName), 'utf8')),
		wasmBindingManifestFileName,
	);
	const installationRoot = mkdtempSync(path.join(tmpdir(), 'rshellcheck-binding-install-'));
	try {
		for (const entry of requireJsonArray(manifest['packages'], 'binding packages')) {
			const distribution = requireJsonObject(entry, 'binding package');
			const kind = requireStringField(distribution, 'kind', 'binding package');
			const archivePath = path.join(directory, requireStringField(distribution, 'name', 'binding package'));
			if (kind === 'npm') {
				runCommandWithInheritedOutput(['npm', 'install', '--ignore-scripts', '--no-audit', '--no-fund', archivePath], {
					workingDirectory: installationRoot,
				});
				runCommandWithInheritedOutput(['node', '--input-type=module', '-e', javascriptInstallationCheck], {
					workingDirectory: installationRoot,
				});
			} else {
				const environment = path.join(installationRoot, kind);
				const python = path.join(environment, 'bin/python');
				runCommandWithInheritedOutput(['uv', 'venv', environment]);
				runCommandWithInheritedOutput(['uv', 'pip', 'install', '--python', python, archivePath]);
				runCommandWithInheritedOutput([python, '-I', '-c', pythonInstallationCheck], {
					workingDirectory: installationRoot,
				});
			}
		}
	} finally {
		rmSync(installationRoot, { recursive: true, force: true });
	}
}

const distributionDirectoryArgument = arg.path({ type: 'directory', create: true }).describe(
	'Directory of the binding distributions',
);

if (import.meta.main) {
	await cli('wasm-binding-npm-and-python-distributions')
		.description('Build and test the npm tarball, Python wheel and Python source distribution of the WASM binding')
		.command(
			command('build')
				.description('Write the three distributions and their manifest into the directory')
				.arg('directory', distributionDirectoryArgument)
				.flag(
					'wasm',
					flag.path({ type: 'file' }).describe('WASM core module').default(
						path.join(repositoryRootDirectory, 'target/wasm32-unknown-unknown/release/rshellcheck_wasm.wasm'),
					),
				)
				.action(({ args, flags }) => buildWasmBindingDistributions(args.directory, flags.wasm)),
		)
		.command(
			command('test')
				.description('Install each distribution into its own environment and check two scripts')
				.arg('directory', distributionDirectoryArgument)
				.action(({ args }) => installAndRunWasmBindingDistributions(args.directory)),
		)
		.command(
			command('extract-module')
				.description('Write the WASM module of a downloaded release to a file')
				.arg('release', arg.path({ type: 'directory' }).describe('Directory of the downloaded release'))
				.arg('module', arg.path().describe('File that receives the module'))
				.action(({ args }) => writeFileSync(args.module, readWasmModuleOfPublishedBinding(args.release))),
		)
		.run();
}
