/**
 * Plan and publish the npm tarballs of a verified payload. A version npm
 * already holds with the same integrity is skipped, so a failed job reruns
 * safely; one holding other contents fails.
 *
 * Command line: `node npm-registry-publication.ts DIRECTORY --plan |
 * DIRECTORY --package NAME`.
 */
import { arg, cli, command, flag } from '@kjanat/dreamcli';
import { createHash } from 'node:crypto';
import { appendFileSync, readFileSync } from 'node:fs';
import path from 'node:path';

import { runCommandAndCaptureOutput } from './external-process-execution.ts';
import {
	listNativeNpmTarballs,
	nativeNpmManifestFileName,
	npmPackageNameAndVersionOfTarball,
} from './native-cli-npm-platform-packages.ts';
import {
	isJsonArray,
	isJsonObject,
	parseJsonText,
	requireJsonArray,
	requireJsonObject,
	requireStringField,
} from './parsed-json-guards.ts';
import { requirePayloadManifestsFromReleaseSource } from './release-binary-build-and-packaging-pipeline.ts';
import { wasmBindingManifestFileName } from './wasm-binding-npm-and-python-distributions.ts';

export const npmRegistryUrl = 'https://registry.npmjs.org';

/** The payload's npm tarballs in publication order: platform packages, launcher, then the WASM binding. */
export function listVerifiedNpmTarballs(directory: string): string[] {
	requirePayloadManifestsFromReleaseSource(directory, [wasmBindingManifestFileName, nativeNpmManifestFileName]);
	const bindings = requireJsonObject(
		parseJsonText(readFileSync(path.join(directory, wasmBindingManifestFileName), 'utf8')),
		wasmBindingManifestFileName,
	);
	const wasmTarballs = requireJsonArray(bindings['packages'], 'binding packages')
		.map((entry) => requireJsonObject(entry, 'binding package'))
		.filter((entry) => entry['kind'] === 'npm')
		.map((entry) => path.join(directory, requireStringField(entry, 'name', 'binding package')));
	return [...listNativeNpmTarballs(directory), ...wasmTarballs];
}

/** The answer of `npm view --json` for one package. npm 12 prints it inside a list; an empty or longer list fails. */
export function requireSingleNpmViewAnswer(output: string, spec: string): unknown {
	const reply = parseJsonText(output);
	const answers = isJsonArray(reply) ? reply : [reply];
	const [answer] = answers;
	if (answers.length !== 1 || answer === null) {
		throw new Error(`npm view ${spec} must give one answer, not ${JSON.stringify(reply)}`);
	}
	return answer;
}

/** Whether npm holds this tarball's version; fails when it holds other contents or npm cannot answer. */
export function isTarballAlreadyPublished(tarballPath: string, runNpm = runCommandAndCaptureOutput): boolean {
	const { name, version } = npmPackageNameAndVersionOfTarball(tarballPath);
	const spec = `${name}@${version}`;
	const view = runNpm(
		['npm', 'view', spec, 'dist.integrity', '--json', `--registry=${npmRegistryUrl}`],
	);
	if (view.exitCode !== 0) {
		const reply = view.standardOutput.trim() === '' ? undefined : parseJsonText(view.standardOutput);
		const error = isJsonObject(reply) ? reply['error'] : undefined;
		if (isJsonObject(error) && error['code'] === 'E404') {
			return false;
		}
		throw new Error(`Cannot check ${spec}: ${view.standardError}`);
	}
	const published = requireSingleNpmViewAnswer(view.standardOutput, spec);
	if (typeof published !== 'string') {
		throw new TypeError(`npm view ${spec} gave an integrity that is not a string: ${JSON.stringify(published)}`);
	}
	const integrity = `sha512-${createHash('sha512').update(readFileSync(tarballPath)).digest('base64')}`;
	if (published !== integrity) {
		throw new Error(`${spec} already exists with different contents`);
	}
	console.log(`${spec}: identical archive already published`);
	return true;
}

export function planMissingNpmPublications(
	directory: string,
): Record<'matrix' | 'native' | 'wasm' | 'launcher', string> {
	const missing = listVerifiedNpmTarballs(directory)
		.filter((tarball) => !isTarballAlreadyPublished(tarball))
		.map((tarball) => npmPackageNameAndVersionOfTarball(tarball).name);
	const native = missing.filter((name) => name.startsWith('@rshellcheck/'));
	return {
		matrix: JSON.stringify({ package: native }),
		native: String(native.length > 0),
		wasm: String(missing.includes('@kjanat/rshellcheck-wasm')),
		launcher: String(missing.includes('@kjanat/rshellcheck')),
	};
}

export function publishNpmPackageFromPayload(directory: string, packageName: string): void {
	const tarballs = listVerifiedNpmTarballs(directory).filter((tarball) =>
		npmPackageNameAndVersionOfTarball(tarball).name === packageName
	);
	const [tarball] = tarballs;
	if (tarball === undefined || tarballs.length !== 1) {
		throw new Error(`Expected exactly one archive for ${packageName}`);
	}
	if (isTarballAlreadyPublished(tarball)) {
		return;
	}
	const distributionTag = npmPackageNameAndVersionOfTarball(tarball).version.includes('-') ? 'next' : 'latest';
	const publication = runCommandAndCaptureOutput([
		'npm',
		'publish',
		path.resolve(tarball),
		'--access=public',
		'--provenance',
		'--tag',
		distributionTag,
		`--registry=${npmRegistryUrl}`,
	]);
	process.stdout.write(publication.standardOutput);
	process.stderr.write(publication.standardError);
	if (publication.exitCode === 0) {
		return;
	}
	// npm answers so when an earlier upload of this version went through.
	const registryHoldsThisVersion = (publication.standardError.includes('E403')
		&& publication.standardError.includes('You cannot publish over the previously published versions:'))
		|| (publication.standardError.includes('E409')
			&& publication.standardError.includes('Cannot publish over previously staged version'));
	if (!registryHoldsThisVersion || !isTarballAlreadyPublished(tarball)) {
		throw new Error(`npm publish ${tarball} exited with ${publication.exitCode ?? 'a signal'}`);
	}
}

if (import.meta.main) {
	await cli('npm-registry-publication')
		.default(
			command('publish')
				.description('Plan the npm tarballs the registry lacks, or publish one of them')
				.arg('directory', arg.path({ type: 'directory' }).describe('Release payload directory'))
				.flag('plan', flag.boolean().env('NPM_PLAN').describe('Write the missing packages as job outputs'))
				.flag(
					'package',
					flag.string({ nonEmpty: true }).env('NPM_PACKAGE').describe('Name of the one package to publish'),
				)
				.flag(
					'output',
					flag.path({ type: 'file' }).env('GITHUB_OUTPUT').describe('File that receives the plan as job outputs'),
				)
				.constrain((inputs) => [inputs.exactlyOne('plan', 'package')])
				.action(({ args, flags }) => {
					if (flags.package !== undefined) {
						publishNpmPackageFromPayload(args.directory, flags.package);
						return;
					}
					const plan = planMissingNpmPublications(args.directory);
					const lines = Object.entries(plan).map(([key, value]) => `${key}=${value}\n`).join('');
					if (flags.output === undefined) {
						process.stdout.write(lines);
					} else {
						appendFileSync(flags.output, lines);
					}
				}),
		)
		.run();
}
