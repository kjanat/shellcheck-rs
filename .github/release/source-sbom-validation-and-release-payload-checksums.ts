/**
 * Check the source SBOM against `Cargo.lock`, write `DEPENDENCY-LICENSES.md`
 * from it, then `SHA256SUMS` over every file of the release payload.
 *
 * Command line: `node source-sbom-validation-and-release-payload-checksums.ts
 * DIRECTORY --lockfile CARGO_LOCK`.
 */
import { arg, cli, command, flag } from '@kjanat/dreamcli';
import { lstatSync, readdirSync, readFileSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { parse as parseTomlDocument } from 'smol-toml';

import { isJsonArray, isJsonObject, parseJsonText } from './parsed-json-guards.ts';
import { writeSha256SumsOfFiles } from './release-binary-build-and-packaging-pipeline.ts';

interface DeclaredPackageLicense {
	readonly name: string;
	readonly version: string | undefined;
	readonly license: string;
}

function isNonEmpty(value: unknown): boolean {
	return isJsonArray(value) ? value.length > 0 : isJsonObject(value) ? Object.keys(value).length > 0 : Boolean(value);
}

function readSpdxPackageLicenses(sbomPath: string): DeclaredPackageLicense[] {
	const sbom = parseJsonText(readFileSync(sbomPath, 'utf8'));
	const entries = isJsonObject(sbom) ? sbom['packages'] : undefined;
	if (!isJsonObject(sbom) || sbom['spdxVersion'] !== 'SPDX-2.3' || !isJsonArray(entries) || entries.length === 0) {
		throw new Error('Expected a nonempty SPDX 2.3 source SBOM');
	}
	const creation = sbom['creationInfo'];
	if (!isNonEmpty(sbom['documentNamespace']) || !isJsonObject(creation) || !isNonEmpty(creation['creators'])) {
		throw new Error('SBOM must identify its document and generator');
	}
	return entries.map((entry) => {
		const name = isJsonObject(entry) ? entry['name'] : undefined;
		const version = isJsonObject(entry) ? (entry['versionInfo'] ?? undefined) : undefined;
		const license = isJsonObject(entry)
			? ('licenseDeclared' in entry ? entry['licenseDeclared'] : 'NOASSERTION')
			: undefined;
		if (
			typeof name !== 'string' || (version !== undefined && typeof version !== 'string') || typeof license !== 'string'
		) {
			throw new TypeError(`SBOM package fields must be strings: ${JSON.stringify(entry)}`);
		}
		return { name, version, license };
	});
}

/** Every `[[package]]` of a Cargo lockfile with a `source`, as `name version`. */
function readLockedDependenciesWithSource(lockfilePath: string): string[] {
	const lock: unknown = parseTomlDocument(readFileSync(lockfilePath, 'utf8'));
	const packages = isJsonObject(lock) ? lock['package'] : undefined;
	if (!isJsonArray(packages)) {
		throw new TypeError(`${lockfilePath} has no [[package]] entries`);
	}
	return packages.filter((entry) => isJsonObject(entry) && 'source' in entry).map((entry) => {
		const name = isJsonObject(entry) ? entry['name'] : undefined;
		const version = isJsonObject(entry) ? entry['version'] : undefined;
		if (typeof name !== 'string' || typeof version !== 'string') {
			throw new TypeError(`${lockfilePath} has a package without name or version`);
		}
		return `${name} ${version}`;
	});
}

export function validateSourceSbomAndWritePayloadChecksums(directory: string, lockfilePath: string): void {
	const packages = readSpdxPackageLicenses(path.join(directory, 'source.spdx.json'));
	const inventoried = new Set(packages.map(({ name, version }) => `${name} ${version ?? ''}`));
	const missing = [...new Set(readLockedDependenciesWithSource(lockfilePath))].filter((dependency) =>
		!inventoried.has(dependency)
	).sort();
	if (missing.length > 0) {
		throw new Error(`SBOM is missing Cargo.lock dependencies: ${missing.join(', ')}`);
	}
	const byNameThenVersion = (left: DeclaredPackageLicense, right: DeclaredPackageLicense): number => {
		const [leftKey, rightKey] = [[left.name, left.version ?? ''], [right.name, right.version ?? '']];
		for (let index = 0; index < 2; index += 1) {
			const [a = '', b = ''] = [leftKey[index], rightKey[index]];
			if (a !== b) {
				return a < b ? -1 : 1;
			}
		}
		return 0;
	};
	const rows = [
		'# Declared dependency licenses',
		'',
		'Source inventory from source.spdx.json; includes development dependencies.',
		'Declared expressions are not bundled license texts or a legal assessment.',
		'NOASSERTION means the scanner could not determine a license.',
		'',
		...[...packages].sort(byNameThenVersion).map(({ name, version, license }) =>
			`- ${name} ${version ?? 'unknown'}: ${license}`
		),
	];
	writeFileSync(path.join(directory, 'DEPENDENCY-LICENSES.md'), `${rows.join('\n')}\n`);
	const files = readdirSync(directory).filter((name) => name !== 'SHA256SUMS');
	if (files.some((name) => !lstatSync(path.join(directory, name)).isFile())) {
		throw new Error('Release payload must contain only regular files');
	}
	writeSha256SumsOfFiles(directory, files);
}

if (import.meta.main) {
	await cli('source-sbom-validation-and-release-payload-checksums')
		.default(
			command('validate')
				.description('Check the source SBOM against the lockfile and write SHA256SUMS of the payload')
				.arg('directory', arg.path({ type: 'directory' }).describe('Release payload directory'))
				.flag('lockfile', flag.path({ type: 'file' }).describe('Cargo.lock of the released source').required())
				.action(({ args, flags }) => validateSourceSbomAndWritePayloadChecksums(args.directory, flags.lockfile)),
		)
		.run();
}
