import assert from 'node:assert/strict';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { test } from 'node:test';

import {
	readReleaseSourceMetadata,
	requirePayloadManifestsFromReleaseSource,
} from './release-binary-build-and-packaging-pipeline.ts';
import { writeTarGzArchive } from './tar-gzip-and-zip-archive-formats.ts';
import {
	readWasmModuleOfPublishedBinding,
	wasmBindingManifestFileName,
} from './wasm-binding-npm-and-python-distributions.ts';

test('the module of a published npm package is found under both names it had, and only when it is the only one', (t) => {
	const release = mkdtempSync(path.join(tmpdir(), 'rshellcheck-published-binding-test-'));
	t.after(() => rmSync(release, { recursive: true, force: true }));
	const module = Buffer.from([0, 0x61, 0x73, 0x6d, 1, 0, 0, 0]);
	const publish = (...moduleNames: string[]) => {
		const files = ['package.json', ...moduleNames].map((name) => ({
			memberPath: `package/${name}`,
			contents: name.endsWith('.wasm') ? module : Buffer.from('{}'),
			permissionMode: 0o644 as const,
		}));
		writeFileSync(path.join(release, 'binding.tgz'), writeTarGzArchive(files, 0));
	};
	const packages = [{ kind: 'wheel', name: 'binding.whl' }, { kind: 'npm', name: 'binding.tgz' }];
	const writeManifest = (entries: readonly object[]) =>
		writeFileSync(path.join(release, wasmBindingManifestFileName), JSON.stringify({ packages: entries }));

	writeManifest(packages);
	for (const name of ['rshellcheck_wasm.wasm', 'shellcheck_wasm.wasm']) {
		publish(name);
		assert.deepEqual(readWasmModuleOfPublishedBinding(release), module, name);
	}
	publish('rshellcheck_wasm.wasm', 'shellcheck_wasm.wasm');
	assert.throws(() => readWasmModuleOfPublishedBinding(release), /exactly one WASM module, not 2/u);
	publish();
	assert.throws(() => readWasmModuleOfPublishedBinding(release), /exactly one WASM module, not 0/u);
	for (const entries of [[], packages.slice(0, 1), [...packages, ...packages]]) {
		writeManifest(entries);
		assert.throws(() => readWasmModuleOfPublishedBinding(release), /must list exactly one npm package/u);
	}
});

test('a resumed payload must name the commit and version of the release source', (t) => {
	const payload = mkdtempSync(path.join(tmpdir(), 'rshellcheck-resumed-payload-test-'));
	t.after(() => rmSync(payload, { recursive: true, force: true }));
	const { commit, version } = readReleaseSourceMetadata();
	const check = (manifest: object) => {
		writeFileSync(path.join(payload, wasmBindingManifestFileName), JSON.stringify(manifest));
		requirePayloadManifestsFromReleaseSource(payload, [wasmBindingManifestFileName]);
	};
	check({ commit, version });
	for (const manifest of [{ commit: '1'.repeat(40), version }, { commit, version: '7.7.7' }, {}]) {
		assert.throws(() => check(manifest), /belongs to another release/u, JSON.stringify(manifest));
	}
});
