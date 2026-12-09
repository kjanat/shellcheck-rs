/**
 * Download every asset of a published release and verify the attestation and
 * checksums of the download.
 *
 * A checksum file the bundle does not attest, a certificate for another
 * commit, tag or workflow, and a file that differs from its checksum are
 * answers read from data. So is a bundle `gh` rejects while it can fetch and
 * verify the Sigstore trusted root. On such an answer the release is
 * downloaded again, and the command fails after the third download.
 *
 * A download `gh` fails is checked with `github-up`: while it reports GitHub
 * trouble the download is repeated, and with GitHub up the failure is an
 * answer too. A rejection while the trusted root is unreachable is repeated
 * until `gh` answers.
 *
 * Command line: `node published-release-download-and-attestation-verification.ts --help`.
 */
import { arg, cli, CLIError, command, flag } from '@kjanat/dreamcli';
import { readFileSync, statSync } from 'node:fs';
import path from 'node:path';

import {
	attemptsBeforeFailureWithGitHubUpIsFinal,
	gitHubReportsTroubleOrIsUnreachable,
	runCommandAndCaptureOutput,
	waitBeforeRepeatingGitHubCall,
} from './external-process-execution.ts';
import { isJsonArray, isJsonObject } from './parsed-json-guards.ts';
import {
	gitHubRepositoryPattern,
	releaseTagPrefix,
	sha256HexDigest,
} from './release-binary-build-and-packaging-pipeline.ts';

const checksumsFileName = 'SHA256SUMS';
const provenanceBundleFileName = 'provenance.sigstore.json';

export interface PublishedReleaseIdentity {
	readonly tag: string;
	readonly repository: string;
	readonly commit: string;
}

export type DownloadedReleaseVerdict =
	| { readonly kind: 'verified' }
	| { readonly kind: 'mismatch'; readonly reason: string }
	| { readonly kind: 'unanswered'; readonly output: string };

/** Downloads every asset of the release into `directory`, over what is there. */
export function downloadPublishedReleaseAssets(
	directory: string,
	{ tag, repository }: PublishedReleaseIdentity,
): DownloadedReleaseVerdict {
	const downloaded = runCommandAndCaptureOutput([
		'gh',
		'release',
		'download',
		tag,
		'--repo',
		repository,
		'--dir',
		directory,
		'--clobber',
	]);
	if (downloaded.exitCode === 0) {
		return { kind: 'verified' };
	}
	const failure = downloaded.standardError.trim() || `gh exited with ${downloaded.exitCode ?? 'a signal'}`;
	return gitHubReportsTroubleOrIsUnreachable()
		? { kind: 'unanswered', output: failure }
		: { kind: 'mismatch', reason: `gh release download fails while GitHub is up: ${failure}` };
}

function repeatUntilAnswered(
	description: string,
	ask: () => DownloadedReleaseVerdict,
): Exclude<DownloadedReleaseVerdict, { readonly kind: 'unanswered' }> {
	for (;;) {
		const verdict = ask();
		if (verdict.kind !== 'unanswered') {
			return verdict;
		}
		console.error(`${description} gave no answer: ${verdict.output}`);
		waitBeforeRepeatingGitHubCall();
	}
}

function fieldAtPath(value: unknown, keys: readonly string[]): unknown {
	let current = value;
	for (const key of keys) {
		current = isJsonObject(current) ? current[key] : undefined;
	}
	return current;
}

function parseJsonOrUndefined(text: string): unknown {
	try {
		const parsed: unknown = JSON.parse(text);
		return parsed;
	} catch {
		return undefined;
	}
}

/** Whether a statement's subjects list `SHA256SUMS` with this digest. */
function statementListsChecksumsFile(subjects: unknown, checksumsDigest: string): boolean {
	return isJsonArray(subjects)
		&& subjects.some((subject) =>
			fieldAtPath(subject, ['name']) === checksumsFileName
			&& fieldAtPath(subject, ['digest', 'sha256']) === checksumsDigest
		);
}

/**
 * Decides from data whether the downloaded `SHA256SUMS` is the attested one.
 * The bundle's own statement must list the digest of the file on disk, and
 * the JSON of `gh attestation verify --format json` must show a verified
 * certificate for the release commit, tag and workflow. `gh` receives the
 * repository alone, so a differing commit, tag or workflow arrives as JSON.
 */
export function askGitHubForAttestationVerdict(
	directory: string,
	{ tag, repository, commit }: PublishedReleaseIdentity,
): DownloadedReleaseVerdict {
	const checksumsPath = path.join(directory, checksumsFileName);
	const bundlePath = path.join(directory, provenanceBundleFileName);
	for (const required of [checksumsPath, bundlePath]) {
		if (!statSync(required, { throwIfNoEntry: false })?.isFile()) {
			return { kind: 'mismatch', reason: `the release has no ${path.basename(required)}` };
		}
	}
	const checksumsDigest = sha256HexDigest(readFileSync(checksumsPath));
	const bundledStatements = readFileSync(bundlePath, 'utf8').split('\n').filter((line) => line.trim() !== '').map(
		(line) => {
			const payload = fieldAtPath(parseJsonOrUndefined(line), ['dsseEnvelope', 'payload']);
			return typeof payload === 'string'
				? parseJsonOrUndefined(Buffer.from(payload, 'base64').toString('utf8'))
				: undefined;
		},
	);
	if (
		!bundledStatements.some((statement) =>
			statementListsChecksumsFile(fieldAtPath(statement, ['subject']), checksumsDigest)
		)
	) {
		return {
			kind: 'mismatch',
			reason: `${provenanceBundleFileName} attests no ${checksumsFileName} with sha256 ${checksumsDigest}`,
		};
	}
	const sourceReference = `refs/tags/${tag}`;
	const signerWorkflow = `${repository}/.github/workflows/release.yml`;
	const completed = runCommandAndCaptureOutput([
		'gh',
		'attestation',
		'verify',
		checksumsPath,
		'--bundle',
		bundlePath,
		'--repo',
		repository,
		'--format',
		'json',
	]);
	if (completed.exitCode !== 0) {
		const refusal = completed.standardError.trim() || `gh exited with ${completed.exitCode ?? 'a signal'}`;
		// With the bundle on disk, the Sigstore trusted root is all gh fetches to verify.
		// When gh can fetch and verify that root, its refusal is about the bundle.
		const trustedRoot = runCommandAndCaptureOutput(['gh', 'attestation', 'trusted-root', '--verify-only']);
		return trustedRoot.exitCode === 0
			? { kind: 'mismatch', reason: `gh rejects ${provenanceBundleFileName}: ${refusal}` }
			: { kind: 'unanswered', output: `${refusal}; ${trustedRoot.standardError.trim()}` };
	}
	const results = parseJsonOrUndefined(completed.standardOutput);
	if (!isJsonArray(results) || results.length === 0) {
		return { kind: 'unanswered', output: 'gh attestation verify printed no verification result' };
	}
	const expectedCertificate: Readonly<Record<string, string>> = {
		sourceRepositoryURI: `https://github.com/${repository}`,
		sourceRepositoryDigest: commit,
		sourceRepositoryRef: sourceReference,
		buildSignerURI: `https://github.com/${signerWorkflow}@${sourceReference}`,
	};
	const differences: string[] = [];
	for (const result of results) {
		const certificate = fieldAtPath(result, ['verificationResult', 'signature', 'certificate']);
		const subjects = fieldAtPath(result, ['verificationResult', 'statement', 'subject']);
		const differing = Object.entries(expectedCertificate).filter(([key, expected]) =>
			fieldAtPath(certificate, [key]) !== expected
		);
		const listsChecksumsFile = statementListsChecksumsFile(subjects, checksumsDigest);
		if (differing.length === 0 && listsChecksumsFile) {
			return { kind: 'verified' };
		}
		differences.push(
			...differing.map(([key, expected]) =>
				`certificate ${key} is ${String(fieldAtPath(certificate, [key]))}, expected ${expected}`
			),
			...(listsChecksumsFile ? [] : [`the statement lists no ${checksumsFileName} with sha256 ${checksumsDigest}`]),
		);
	}
	return { kind: 'mismatch', reason: differences.join('; ') };
}

/** Compares every file `SHA256SUMS` lists with its digest on disk. */
export function compareDownloadedFilesWithChecksums(directory: string): DownloadedReleaseVerdict {
	const lines = readFileSync(path.join(directory, checksumsFileName), 'utf8').split('\n').filter((line) => line !== '');
	for (const line of lines) {
		const listed = /^(?<digest>[0-9a-f]{64}) [ *](?<name>.+)$/u.exec(line)?.groups;
		const digest = listed?.['digest'];
		const name = listed?.['name'];
		if (digest === undefined || name === undefined) {
			return { kind: 'mismatch', reason: `${checksumsFileName} holds a malformed line: ${line}` };
		}
		const filePath = path.join(directory, name);
		if (!statSync(filePath, { throwIfNoEntry: false })?.isFile()) {
			return { kind: 'mismatch', reason: `${name} is listed in ${checksumsFileName} and absent from the download` };
		}
		const actual = sha256HexDigest(readFileSync(filePath));
		if (actual !== digest) {
			return { kind: 'mismatch', reason: `${name} has sha256 ${actual}, ${checksumsFileName} lists ${digest}` };
		}
	}
	return { kind: 'verified' };
}

export function downloadPublishedReleaseAndVerifyIt(directory: string, identity: PublishedReleaseIdentity): void {
	for (let download = 1;; download += 1) {
		let verdict = repeatUntilAnswered(
			'gh release download',
			() => downloadPublishedReleaseAssets(directory, identity),
		);
		if (verdict.kind === 'verified') {
			verdict = repeatUntilAnswered(
				'gh attestation verify',
				() => askGitHubForAttestationVerdict(directory, identity),
			);
		}
		if (verdict.kind === 'verified') {
			verdict = repeatUntilAnswered('checksum comparison', () => compareDownloadedFilesWithChecksums(directory));
		}
		if (verdict.kind === 'verified') {
			console.log(`${identity.tag}: attestation and checksums verified on download ${download}`);
			return;
		}
		console.error(`${identity.tag}, download ${download}: ${verdict.reason}`);
		if (download === attemptsBeforeFailureWithGitHubUpIsFinal) {
			throw new CLIError(`${identity.tag} failed verification on ${download} downloads: ${verdict.reason}`, {
				code: 'RELEASE_VERIFICATION_FAILED',
				exitCode: 1,
			});
		}
		waitBeforeRepeatingGitHubCall();
	}
}

if (import.meta.main) {
	await cli('published-release-download-and-attestation-verification')
		.default(
			command('download')
				.description('Download a published release and verify its attestation and checksums')
				.arg('directory', arg.path({ type: 'directory', create: true }).describe('Directory for the release assets'))
				.flag(
					'tag',
					flag.string({ pattern: new RegExp(`^${releaseTagPrefix}`, 'u') }).env('TAG').describe('Release tag')
						.required(),
				)
				.flag(
					'repository',
					flag.string({ pattern: gitHubRepositoryPattern }).env('GITHUB_REPOSITORY').describe(
						'OWNER/NAME of the GitHub repository',
					).required(),
				)
				.flag(
					'commit',
					flag.string({ pattern: /^[0-9a-f]{40}$/u }).env('RELEASE_SOURCE_COMMIT').describe(
						'Commit the release tag names',
					).required(),
				)
				.action(({ args, flags }) =>
					downloadPublishedReleaseAndVerifyIt(args.directory, {
						tag: flags.tag,
						repository: flags.repository,
						commit: flags.commit,
					})
				),
		)
		.run();
}
