/**
 * Validate the source SBOM and checksum the complete unsigned release
 * payload.
 *
 * Command line: `node source-sbom-validation-and-release-payload-checksums.ts
 * DIRECTORY --lockfile CARGO_LOCK`.
 */
import { lstatSync, readdirSync, readFileSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { parseArgs } from 'node:util';
import { parse as parseTomlDocument } from 'smol-toml';

import {
	comparePythonStringsByCodePoint,
	isArrayOfUnknownValues,
	isJsonObjectRecord,
	parseJsonTextIntoUnknownValue,
} from './json-values-with-python-compatible-serialization.ts';
import { sha256HexDigest } from './release-binary-build-and-packaging-pipeline.ts';

export interface LockedCargoDependency {
	readonly name: string;
	readonly version: string;
}

/** Every `[[package]]` of a Cargo lockfile that names a source. */
export function readLockedCargoDependenciesWithSource(lockfilePath: string): LockedCargoDependency[] {
	const lock: unknown = parseTomlDocument(readFileSync(lockfilePath, 'utf8'));
	const packages = isJsonObjectRecord(lock) ? lock['package'] : undefined;
	if (!isArrayOfUnknownValues(packages)) {
		throw new TypeError(`${lockfilePath} has no [[package]] entries`);
	}
	const dependencies: LockedCargoDependency[] = [];
	for (const entry of packages) {
		if (!isJsonObjectRecord(entry) || !('source' in entry)) {
			continue;
		}
		const name = entry['name'];
		const version = entry['version'];
		if (typeof name !== 'string' || typeof version !== 'string') {
			throw new TypeError(`${lockfilePath} has a package without name or version`);
		}
		dependencies.push({ name, version });
	}
	return dependencies;
}

/** Python truthiness of a parsed JSON value: empty strings, lists and objects are false. */
function isTruthyLikePython(value: unknown): boolean {
	if (isArrayOfUnknownValues(value)) {
		return value.length > 0;
	}
	if (isJsonObjectRecord(value)) {
		return Object.keys(value).length > 0;
	}
	return Boolean(value);
}

interface SbomPackageLicense {
	readonly name: string;
	readonly version: string | undefined;
	readonly license: string;
}

function readSpdxSourceSbomPackages(sbomPath: string): SbomPackageLicense[] {
	const sbom: unknown = parseJsonTextIntoUnknownValue(readFileSync(sbomPath, 'utf8'));
	if (!isJsonObjectRecord(sbom)) {
		throw new TypeError('Expected a nonempty SPDX 2.3 source SBOM');
	}
	const entries = sbom['packages'];
	if (sbom['spdxVersion'] !== 'SPDX-2.3' || !isArrayOfUnknownValues(entries) || entries.length === 0) {
		throw new Error('Expected a nonempty SPDX 2.3 source SBOM');
	}
	const creation = sbom['creationInfo'];
	const creators = isJsonObjectRecord(creation) ? creation['creators'] : undefined;
	if (
		!isTruthyLikePython(sbom['documentNamespace'])
		|| !isJsonObjectRecord(creation)
		|| !isTruthyLikePython(creators)
	) {
		throw new Error('SBOM must identify its document and generator');
	}
	return entries.map((entry) => {
		if (!isJsonObjectRecord(entry)) {
			throw new TypeError('SBOM packages must be objects');
		}
		const name = entry['name'];
		const version = entry['versionInfo'] ?? undefined;
		const license = 'licenseDeclared' in entry ? entry['licenseDeclared'] : 'NOASSERTION';
		if (
			typeof name !== 'string'
			|| (version !== undefined && typeof version !== 'string')
			|| typeof license !== 'string'
		) {
			throw new TypeError(`SBOM package fields must be strings: ${JSON.stringify(entry)}`);
		}
		return { name, version, license };
	});
}

function describeMissingDependenciesLikePythonRepr(missing: readonly LockedCargoDependency[]): string {
	return `[${missing.map(({ name, version }) => `('${name}', '${version}')`).join(', ')}]`;
}

/**
 * Writes `DEPENDENCY-LICENSES.md` from `source.spdx.json`, then `SHA256SUMS`
 * over every other file of `directory`. A lockfile dependency absent from the
 * SBOM fails before either file changes.
 */
export function validateSourceSbomAndWriteReleasePayloadChecksums(directory: string, lockfilePath?: string): void {
	const packages = readSpdxSourceSbomPackages(path.join(directory, 'source.spdx.json'));
	if (lockfilePath !== undefined) {
		const found = new Set(packages.map(({ name, version }) => JSON.stringify([name, version ?? null])));
		const missing = readLockedCargoDependenciesWithSource(lockfilePath)
			.filter(({ name, version }) => !found.has(JSON.stringify([name, version])))
			.filter((dependency, index, all) =>
				all.findIndex((other) => other.name === dependency.name && other.version === dependency.version) === index
			)
			.sort((left, right) =>
				comparePythonStringsByCodePoint(left.name, right.name)
				|| comparePythonStringsByCodePoint(left.version, right.version)
			);
		if (missing.length > 0) {
			throw new Error(`SBOM is missing Cargo.lock dependencies: ${describeMissingDependenciesLikePythonRepr(missing)}`);
		}
	}
	const rows = [
		'# Declared dependency licenses',
		'',
		'Source inventory from source.spdx.json; includes development dependencies.',
		'Declared expressions are not bundled license texts or a legal assessment.',
		'NOASSERTION means the scanner could not determine a license.',
		'',
		...[...packages]
			.sort((left, right) =>
				comparePythonStringsByCodePoint(left.name, right.name)
				|| comparePythonStringsByCodePoint(left.version ?? '', right.version ?? '')
			)
			.map(({ name, version, license }) => `- ${name} ${version ?? 'unknown'}: ${license}`),
	];
	writeFileSync(path.join(directory, 'DEPENDENCY-LICENSES.md'), `${rows.join('\n')}\n`, 'utf8');
	const files = readdirSync(directory)
		.filter((name) => name !== 'SHA256SUMS')
		.sort(comparePythonStringsByCodePoint);
	if (
		files.some((name) => {
			const status = lstatSync(path.join(directory, name));
			return !status.isFile() || status.isSymbolicLink();
		})
	) {
		throw new Error('Release payload must contain only regular files');
	}
	writeFileSync(
		path.join(directory, 'SHA256SUMS'),
		files.map((name) => `${sha256HexDigest(readFileSync(path.join(directory, name)))}  ${name}\n`).join(''),
		'utf8',
	);
}

export function runSourceSbomValidationCommandLine(commandLineArguments: readonly string[]): void {
	const { values, positionals } = parseArgs({
		args: [...commandLineArguments],
		options: { lockfile: { type: 'string' } },
		allowPositionals: true,
		strict: true,
	});
	const [directory, ...unexpected] = positionals;
	if (directory === undefined || unexpected.length > 0 || values.lockfile === undefined) {
		process.stderr.write(
			'usage: source-sbom-validation-and-release-payload-checksums.ts directory --lockfile LOCKFILE\n',
		);
		process.exit(2);
	}
	validateSourceSbomAndWriteReleasePayloadChecksums(directory, values.lockfile);
}

if (import.meta.main) {
	runSourceSbomValidationCommandLine(process.argv.slice(2));
}
