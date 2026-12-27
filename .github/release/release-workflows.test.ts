import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { test } from 'node:test';

import { repositoryRootDirectory } from './external-process-execution.ts';
import { parseJsonText } from './parsed-json-guards.ts';

function readRepositoryFile(repositoryRelativePath: string): string {
	return readFileSync(path.join(repositoryRootDirectory, repositoryRelativePath), 'utf8').replaceAll('\r\n', '\n');
}

function requireMatch(text: string, pattern: RegExp): string {
	const [, found] = pattern.exec(text) ?? [];
	assert.ok(found !== undefined, `nothing matches ${pattern}`);
	return found;
}

/** Whether a job of release.yml runs, by its `needs` and `if`. A job it does not need has no result, as on GitHub. */
function jobRuns(job: string, registry: string, results: Readonly<Record<string, string>>): boolean {
	const lines = requireMatch(
		readRepositoryFile('.github/workflows/release.yml'),
		new RegExp(`^  ${job}:\\n((?: {4}.*\\n)+)`, 'mu'),
	);
	const needs = requireMatch(lines, /^ {4}needs: \[(.*)\]$/mu).split(', ');
	const expression = requireMatch(lines, /^ {4}if: \$\{\{ (.*) \}\}$/mu)
		.replace(
			/needs\.([\w-]+)\.result/gu,
			(_, name: string) => JSON.stringify(needs.includes(name) ? results[name] : ''),
		)
		.replaceAll('inputs.registry', JSON.stringify(registry))
		.replaceAll('cancelled()', 'false');
	assert.match(expression, /^(?:"[^"]*"|'[^']*'|false|[\s()!=&|])*$/u);
	// What is left are literals and operators that mean the same in JavaScript.
	return Boolean(new Function(`return ${expression}`)());
}

test('the image jobs wait for the GitHub release, and run where there is none to publish', () => {
	const skipped = { assemble: 'skipped', publish: 'skipped', 'registry-payload': 'skipped' };
	for (const job of ['container', 'binary-images']) {
		const tagged = { ...skipped, assemble: 'success' };
		assert.equal(jobRuns(job, '', { ...tagged, publish: 'success' }), true, `${job}: released`);
		assert.equal(jobRuns(job, '', { ...tagged, publish: 'failure' }), false, `${job}: release failed`);
		assert.equal(jobRuns(job, '', { ...tagged, publish: 'cancelled' }), false, `${job}: release cancelled`);
		assert.equal(jobRuns(job, '', tagged), true, `${job}: pull request`);
		assert.equal(jobRuns(job, '', { ...skipped, assemble: 'failure' }), false, `${job}: nothing assembled`);
		assert.equal(jobRuns(job, 'all', { ...skipped, 'registry-payload': 'success' }), true, `${job}: resumed`);
		assert.equal(jobRuns(job, 'all', { ...skipped, 'registry-payload': 'failure' }), false, `${job}: no payload`);
		assert.equal(jobRuns(job, 'npm', { ...skipped, 'registry-payload': 'success' }), false, `${job}: npm only`);
	}
});

test('the Go preparation tidies a go.mod that drifted, and fails when that does not help', (t) => {
	const command = requireMatch(
		readRepositoryFile('.github/workflows/prepare-go.yml'),
		/- name: Prepare and validate\n {8}run: (.*)\n/u,
	);
	const beepboop = JSON.stringify(parseJsonText(readRepositoryFile('.github/beepboop.json')));
	assert.ok(
		beepboop.includes(JSON.stringify({ job: 'prepare', commands: command })),
		'beepboop.json has another command',
	);

	const directory = mkdtempSync(path.join(tmpdir(), 'rshellcheck-go-tidy-test-'));
	t.after(() => rmSync(directory, { recursive: true, force: true }));
	const drift = path.join(directory, 'drift');
	// Stands in for `go -C go mod tidy [-diff]`, which reports drift with exit status 1.
	const prepare = (tidyWorks: boolean) => {
		writeFileSync(drift, '');
		const go = `go() { if [[ "$*" == *-diff ]]; then [[ ! -e drift ]]; elif ${tidyWorks}; then rm drift; fi; }`;
		// `-e` is how GitHub starts the shell of a step.
		execFileSync('bash', ['-e', '-c', `${go}\n${command}`], { cwd: directory });
	};
	prepare(true);
	assert.equal(existsSync(drift), false);
	assert.throws(() => prepare(false));
});
