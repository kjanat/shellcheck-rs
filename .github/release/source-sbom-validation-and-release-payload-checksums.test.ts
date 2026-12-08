import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { copyFileSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { test } from 'node:test';
import { parse as parseTomlDocument } from 'smol-toml';

import { repositoryRootDirectory } from './external-process-execution.ts';
import { isJsonArray, isJsonObject } from './parsed-json-guards.ts';
import { validateSourceSbomAndWritePayloadChecksums } from './source-sbom-validation-and-release-payload-checksums.ts';

test('the repository lockfile gates the SBOM and sha256sum accepts the written checksums', (t) => {
	const directory = mkdtempSync(path.join(tmpdir(), 'rshellcheck-sbom-test-'));
	t.after(() => rmSync(directory, { recursive: true, force: true }));
	const lockfile = path.join(repositoryRootDirectory, 'Cargo.lock');
	const lock: unknown = parseTomlDocument(readFileSync(lockfile, 'utf8'));
	const locked = isJsonObject(lock) && isJsonArray(lock['package']) ? lock['package'].filter(isJsonObject) : [];
	const packages = locked.map((entry) => ({
		name: entry['name'],
		versionInfo: entry['version'],
		licenseDeclared: 'MIT',
	}));
	const writeSbom = (entries: readonly unknown[]) =>
		writeFileSync(
			path.join(directory, 'source.spdx.json'),
			JSON.stringify({
				spdxVersion: 'SPDX-2.3',
				documentNamespace: 'urn:test',
				creationInfo: { creators: ['Tool: test'] },
				packages: entries,
			}),
		);
	copyFileSync(path.join(repositoryRootDirectory, 'LICENSE'), path.join(directory, 'LICENSE'));
	writeSbom(packages.slice(1));
	assert.throws(
		() => validateSourceSbomAndWritePayloadChecksums(directory, lockfile),
		/SBOM is missing Cargo\.lock dependencies/u,
	);
	writeSbom([...packages, { name: 'unversioned' }]);
	validateSourceSbomAndWritePayloadChecksums(directory, lockfile);
	const licenses = readFileSync(path.join(directory, 'DEPENDENCY-LICENSES.md'), 'utf8');
	assert.match(licenses, /\n- unversioned unknown: NOASSERTION\n/u);
	assert.equal(licenses.split('\n').filter((line) => line.startsWith('- ')).length, packages.length + 1);
	execFileSync('sha256sum', ['--check', '--strict', 'SHA256SUMS'], { cwd: directory });
	assert.deepEqual(
		readFileSync(path.join(directory, 'SHA256SUMS'), 'utf8').trimEnd().split('\n').map((line) => line.split('  ')[1]),
		['DEPENDENCY-LICENSES.md', 'LICENSE', 'source.spdx.json'],
	);
});
