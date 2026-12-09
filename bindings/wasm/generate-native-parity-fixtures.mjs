// Generate native-core expectations consumed by every WASM host test.

import { spawnSync } from 'node:child_process';
import { mkdirSync, writeFileSync } from 'node:fs';
import path from 'node:path';

const repositoryRootDirectory = path.resolve(import.meta.dirname, '..', '..');
const nativeCheckExample = path.join(repositoryRootDirectory, 'target/release/examples/check');
const fixturesPath = path.join(repositoryRootDirectory, '.cache/wasm-parity.json');

const requests = [
	{ script: "#!/bin/sh\nprintf '%s\\n' hello\n" },
	{ script: '#!/bin/sh\necho $value\n' },
	{ script: '#!/bin/bash\necho café\n\techo $value\n', filename: '脚本.sh' },
	{ script: 'if true; then\n' },
	{ script: '#!/bin/sh\n. shared.sh\necho $shared', files: { 'shared.sh': 'shared=hello\n' } },
	{ script: '#!/bin/sh\n. shared.sh\n', files: { 'shared.sh': 'echo $missing\n' }, checkSourced: true },
	{ script: '#!/bin/sh\n. shared.sh\n' },
	{ script: '#!/bin/sh\necho $value', exclude: [2086] },
	{ script: '#!/bin/sh\necho $value', include: [2086] },
	{ script: '#!/bin/sh\necho $value', severity: 'warning' },
	{ script: 'echo $value', extendedAnalysis: false },
	{ script: '#!/bin/bash\nx=1; echo $x', optionalChecks: ['require-variable-braces'] },
	{ script: '#!/bin/sh\nset -a\nunused=1' },
	{ script: "#!/bin/sh\nsed -n -e '/foo/h; ${ g; }'" },
	{ script: '#!/bin/bash\nf() { if true; then cd /missing; echo continued; fi; }\nf' },
	{ script: `#${'x'.repeat(200_000)}\ntrue\n`, shell: 'sh' },
	{ script: '#!/bin/sh\ntrue\n' },
	...['sh', 'bash', 'dash', 'ksh', 'busybox'].map((shell) => ({ script: 'echo $x; [[ -n $x ]]', shell })),
	{ script: 'true', shell: 'invalid' },
	{ script: 'true', unexpected: true },
	{ script: 'true', severity: 'invalid' },
	{},
];

// Each host must check scripts nested this deep, as the native core does.
const depth = 1000;
for (
	const script of [
		`${'true && '.repeat(depth)}true`,
		`${'! '.repeat(depth)}true`,
		`${'( '.repeat(depth)}true${' )'.repeat(depth)}`,
		`${'{ '.repeat(depth)}true; ${'}; '.repeat(depth - 1)}}`,
		`echo ${'$('.repeat(depth)}true${')'.repeat(depth)}`,
		`${'if true; then '.repeat(depth)}true; ${'fi; '.repeat(depth - 1)}fi`,
		`echo ${'${a:-'.repeat(depth)}x${'}'.repeat(depth)}`,
		`echo $(( ${'('.repeat(depth)}1${')'.repeat(depth)} ))`,
		`[[ ${'( '.repeat(depth)}-n a${' )'.repeat(depth)} ]]`,
	]
) {
	requests.push({ script: `#!/bin/bash\n${script}\n` });
}

const fixtures = requests.map((request) => {
	const completed = spawnSync(nativeCheckExample, [], {
		input: JSON.stringify(request),
		encoding: 'utf8',
		maxBuffer: 1024 * 1024 * 1024,
	});
	if (completed.error !== undefined) {
		throw completed.error;
	}
	if (completed.status !== 0) {
		process.stderr.write(completed.stderr);
		throw new Error(`${nativeCheckExample} exited with ${completed.status ?? 'a signal'}`);
	}
	return { request, result: JSON.parse(completed.stdout) };
});
mkdirSync(path.dirname(fixturesPath), { recursive: true });
writeFileSync(fixturesPath, JSON.stringify(fixtures));
console.log(`Wrote ${fixtures.length} native parity cases to ${fixturesPath}`);
