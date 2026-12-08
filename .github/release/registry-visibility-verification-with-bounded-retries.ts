/** Bounded retries for read-only registry verification. */
import { setTimeout as sleepForMilliseconds } from 'node:timers/promises';

import {
	isArrayOfUnknownValues,
	parseJsonTextIntoUnknownValue,
	requireJsonArray,
	requireJsonObjectRecord,
	requireStringPropertyOfJsonObject,
} from './json-values-with-python-compatible-serialization.ts';

export class RegistryStateNotVisibleYetError extends Error {
	constructor(message: string) {
		super(message);
		this.name = 'RegistryStateNotVisibleYetError';
	}
}

export class RegistryVerificationDeadlineExceededError extends Error {
	constructor(message: string) {
		super(message);
		this.name = 'RegistryVerificationDeadlineExceededError';
	}
}

export interface MonotonicClockWithSleep {
	readonly readMonotonicSeconds: () => number;
	readonly sleepForSeconds: (seconds: number) => Promise<void>;
}

export const systemMonotonicClockWithSleep: MonotonicClockWithSleep = {
	readMonotonicSeconds: () => performance.now() / 1000,
	sleepForSeconds: async (seconds) => {
		await sleepForMilliseconds(seconds * 1000);
	},
};

/**
 * Calls `read` with the seconds left, capped at 30, until it returns. A
 * `RegistryStateNotVisibleYetError` retries after at most 10 seconds; the
 * deadline counts the time spent inside `read`.
 */
export async function retryReadOnlyRegistryCheckUntilDeadline<Result>(
	label: string,
	read: (timeoutSeconds: number) => Promise<Result>,
	clock: MonotonicClockWithSleep,
	seconds = 600,
): Promise<Result> {
	const deadline = clock.readMonotonicSeconds() + seconds;
	for (;;) {
		let remaining = deadline - clock.readMonotonicSeconds();
		if (remaining <= 0) {
			throw new RegistryVerificationDeadlineExceededError(
				`${label}: registry verification exceeded ${seconds}s`,
			);
		}
		try {
			return await read(Math.min(30, remaining));
		} catch (error) {
			if (!(error instanceof RegistryStateNotVisibleYetError)) {
				throw error;
			}
			remaining = deadline - clock.readMonotonicSeconds();
			if (remaining <= 0) {
				throw new RegistryVerificationDeadlineExceededError(`${label}: ${error.message}`);
			}
			console.log(`${label}: ${error.message}; retrying registry check`);
			await clock.sleepForSeconds(Math.min(10, remaining));
		}
	}
}

/** Parse the `--json` output of `npm view` for one package version. */
export function parseNpmViewJsonOutputForOnePackageVersion(text: string): unknown {
	const value = parseJsonTextIntoUnknownValue(text);
	// npm 12 prints the field of a single matching version inside a list.
	if (!isArrayOfUnknownValues(value)) {
		return value;
	}
	if (value.length !== 1) {
		throw new Error('npm view matched several package versions');
	}
	return value[0];
}

export type HttpGetOutcome =
	| { readonly kind: 'response'; readonly statusCode: number; readonly bodyText: string }
	| { readonly kind: 'network-failure'; readonly description: string };

export type HttpGetRequester = (url: string, timeoutSeconds: number) => Promise<HttpGetOutcome>;

export const requestHttpGetWithNodeFetch: HttpGetRequester = async (url, timeoutSeconds) => {
	try {
		const response = await fetch(url, { signal: AbortSignal.timeout(timeoutSeconds * 1000) });
		return { kind: 'response', statusCode: response.status, bodyText: await response.text() };
	} catch (error) {
		return { kind: 'network-failure', description: error instanceof Error ? error.message : String(error) };
	}
};

export class PypiHttpRequestRejectedError extends Error {
	readonly statusCode: number;

	constructor(url: string, statusCode: number) {
		super(`HTTP Error ${statusCode}: ${url}`);
		this.name = 'PypiHttpRequestRejectedError';
		this.statusCode = statusCode;
	}
}

export interface PypiVerificationDependencies {
	readonly requestHttpGet: HttpGetRequester;
	readonly clock: MonotonicClockWithSleep;
}

export const livePypiVerificationDependencies: PypiVerificationDependencies = {
	requestHttpGet: requestHttpGetWithNodeFetch,
	clock: systemMonotonicClockWithSleep,
};

function readPublishedSha256DigestsByFileName(bodyText: string): Map<string, string> {
	const release = requireJsonObjectRecord(parseJsonTextIntoUnknownValue(bodyText), 'PyPI release JSON');
	const digests = new Map<string, string>();
	for (const file of requireJsonArray(release['urls'], 'PyPI release urls')) {
		const record = requireJsonObjectRecord(file, 'PyPI release file');
		const fileDigests = requireJsonObjectRecord(record['digests'], 'PyPI release file digests');
		digests.set(
			requireStringPropertyOfJsonObject(record, 'filename', 'PyPI release file'),
			requireStringPropertyOfJsonObject(fileDigests, 'sha256', 'PyPI release file digests'),
		);
	}
	return digests;
}

/**
 * Waits until PyPI lists every expected file of `project==version`; a listed
 * file whose SHA-256 differs fails at once.
 */
export async function verifyPypiReleaseFilesCarryExpectedSha256Digests(
	project: string,
	version: string,
	expectedSha256ByFileName: ReadonlyMap<string, string>,
	dependencies: PypiVerificationDependencies = livePypiVerificationDependencies,
): Promise<void> {
	const url = `https://pypi.org/pypi/${project}/${version}/json`;
	await retryReadOnlyRegistryCheckUntilDeadline(
		`${project}==${version}`,
		async (timeoutSeconds) => {
			const outcome = await dependencies.requestHttpGet(url, timeoutSeconds);
			if (outcome.kind === 'network-failure') {
				throw new RegistryStateNotVisibleYetError(outcome.description);
			}
			if (outcome.statusCode < 200 || outcome.statusCode > 299) {
				const transient = [404, 408, 429].includes(outcome.statusCode)
					|| (outcome.statusCode >= 500 && outcome.statusCode <= 599);
				if (!transient) {
					throw new PypiHttpRequestRejectedError(url, outcome.statusCode);
				}
				throw new RegistryStateNotVisibleYetError(`HTTP ${outcome.statusCode}`);
			}
			const published = readPublishedSha256DigestsByFileName(outcome.bodyText);
			for (const [name, digest] of expectedSha256ByFileName) {
				const publishedDigest = published.get(name);
				if (publishedDigest !== undefined && publishedDigest !== digest) {
					throw new Error(`PyPI digest mismatch: ${name}`);
				}
			}
			if ([...expectedSha256ByFileName.keys()].some((name) => !published.has(name))) {
				throw new RegistryStateNotVisibleYetError('uploaded files not yet visible');
			}
		},
		dependencies.clock,
	);
}
