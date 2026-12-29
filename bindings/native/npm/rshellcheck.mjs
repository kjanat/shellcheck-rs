#!/usr/bin/env node
/**
 * Finds the rshellcheck executable of a platform, and runs it when this file is the
 * program that Node.js started.
 *
 * @module @kjanat/rshellcheck
 */
import manifest from './package.json' with { type: 'json' };

/**
 * The platform packages, as the optional dependencies of this package name them.
 *
 * @type {Readonly<Record<string, string>>}
 */
const packages = manifest.optionalDependencies;

/**
 * Resolves the executable in the platform package `@rshellcheck/rshellcheck-<os>-<cpu>`,
 * the way an import of that package resolves: through `node_modules` in Node.js, or
 * through an import map in a browser.
 *
 * @param {NodeJS.Platform} [platform=process.platform] An operating system as `process.platform` names it, such as `linux` or `win32`.
 * @param {NodeJS.Architecture} [arch=process.arch] A processor as `process.arch` names it, such as `x64` or `arm64`.
 * @returns {URL} The location of the executable. Pass a `file:` URL to `fileURLToPath` before `spawnSync`.
 * @throws {TypeError} Outside Node.js, when the platform or the arch is not given.
 * @throws {Error} When rshellcheck has no build for the platform, or its package is not installed.
 * @example
 * import { spawnSync } from 'node:child_process';
 * import { fileURLToPath } from 'node:url';
 * import { binaryPath } from '@kjanat/rshellcheck';
 *
 * spawnSync(fileURLToPath(binaryPath()), ['script.sh'], { stdio: 'inherit' });
 * @example
 * binaryPath('darwin', 'arm64');
 */
export function binaryPath(
	platform = globalThis.process?.platform,
	arch = globalThis.process?.arch,
) {
	if (platform === undefined || arch === undefined) {
		throw new TypeError('binaryPath needs a platform and an arch outside Node.js');
	}
	const name = `@rshellcheck/rshellcheck-${platform}-${arch}`;
	if (!Object.hasOwn(packages, name)) throw new Error(`rshellcheck does not support ${platform}-${arch}`);
	try {
		return new URL(import.meta.resolve(name));
	} catch (cause) {
		throw new Error(`Missing ${name}. Reinstall with optional dependencies enabled.`, { cause });
	}
}

if (import.meta.main) {
	const { spawnSync } = await import('node:child_process');
	const { fileURLToPath } = await import('node:url');
	try {
		/** @type {import('node:child_process').SpawnSyncReturns<Buffer>} */
		const result = spawnSync(fileURLToPath(binaryPath()), process.argv.slice(2), { stdio: 'inherit' });
		if (result.error) throw result.error;
		if (result.signal) process.kill(process.pid, result.signal);
		else process.exitCode = result.status ?? 1;
	} catch (/** @type {unknown} */ error) {
		console.error(`rshellcheck: ${error instanceof Error ? error.message : String(error)}`);
		process.exitCode = 1;
	}
}
