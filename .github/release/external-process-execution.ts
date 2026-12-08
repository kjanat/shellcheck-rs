import { spawn } from 'node:child_process';
import path from 'node:path';

export type ExternalProcessStreamHandling = 'capture' | 'inherit';

export interface ExternalProcessInvocation {
	readonly commandArguments: readonly [string, ...string[]];
	readonly workingDirectory: string;
	readonly environmentVariables: Readonly<Record<string, string | undefined>>;
	readonly standardInput?: Uint8Array;
	readonly standardOutputHandling: ExternalProcessStreamHandling;
	readonly standardErrorHandling: ExternalProcessStreamHandling;
	readonly timeoutSeconds?: number;
}

export type ExternalProcessOutcome =
	| {
		readonly kind: 'exited';
		readonly exitCode: number;
		readonly standardOutput: Buffer;
		readonly standardError: Buffer;
	}
	| {
		readonly kind: 'timed-out';
		readonly timeoutSeconds: number;
		readonly standardOutput: Buffer;
		readonly standardError: Buffer;
	}
	| {
		readonly kind: 'terminated-by-signal';
		readonly signal: string;
		readonly standardOutput: Buffer;
		readonly standardError: Buffer;
	};

export type ExternalProcessRunner = (
	invocation: ExternalProcessInvocation,
) => Promise<ExternalProcessOutcome>;

export interface ReleaseToolingContext {
	readonly repositoryRootDirectory: string;
	readonly environmentVariables: Readonly<Record<string, string | undefined>>;
	readonly runExternalProcess: ExternalProcessRunner;
}

export class ExternalProcessFailedError extends Error {
	readonly commandArguments: readonly string[];
	readonly outcome: ExternalProcessOutcome;

	constructor(commandArguments: readonly string[], outcome: ExternalProcessOutcome) {
		super(describeExternalProcessFailure(commandArguments, outcome));
		this.name = 'ExternalProcessFailedError';
		this.commandArguments = commandArguments;
		this.outcome = outcome;
	}
}

function describeExternalProcessFailure(
	commandArguments: readonly string[],
	outcome: ExternalProcessOutcome,
): string {
	const command = JSON.stringify(commandArguments);
	switch (outcome.kind) {
		case 'exited':
			return `Command ${command} returned non-zero exit status ${outcome.exitCode}.`;
		case 'timed-out':
			return `Command ${command} timed out after ${outcome.timeoutSeconds} seconds`;
		case 'terminated-by-signal':
			return `Command ${command} died with ${outcome.signal}.`;
	}
}

export function environmentVariablesWithoutUndefinedValues(
	environmentVariables: Readonly<Record<string, string | undefined>>,
): Record<string, string> {
	const definedEnvironmentVariables: Record<string, string> = {};
	for (const [name, value] of Object.entries(environmentVariables)) {
		if (value !== undefined) {
			definedEnvironmentVariables[name] = value;
		}
	}
	return definedEnvironmentVariables;
}

export const runExternalProcessWithNodeChildProcess: ExternalProcessRunner = (
	invocation,
) =>
	new Promise((resolve, reject) => {
		const [command, ...commandArguments] = invocation.commandArguments;
		const child = spawn(command, commandArguments, {
			cwd: invocation.workingDirectory,
			env: environmentVariablesWithoutUndefinedValues(invocation.environmentVariables),
			stdio: [
				invocation.standardInput === undefined ? 'inherit' : 'pipe',
				invocation.standardOutputHandling === 'capture' ? 'pipe' : 'inherit',
				invocation.standardErrorHandling === 'capture' ? 'pipe' : 'inherit',
			],
		});
		const standardOutputChunks: Buffer[] = [];
		const standardErrorChunks: Buffer[] = [];
		child.stdout?.on('data', (chunk: Buffer) => standardOutputChunks.push(chunk));
		child.stderr?.on('data', (chunk: Buffer) => standardErrorChunks.push(chunk));
		let timedOut = false;
		const timeoutSeconds = invocation.timeoutSeconds;
		const timer = timeoutSeconds === undefined ? undefined : setTimeout(() => {
			timedOut = true;
			child.kill('SIGKILL');
		}, timeoutSeconds * 1000);
		child.on('error', (error) => {
			if (timer !== undefined) {
				clearTimeout(timer);
			}
			reject(error);
		});
		child.on('close', (exitCode, signal) => {
			if (timer !== undefined) {
				clearTimeout(timer);
			}
			const standardOutput = Buffer.concat(standardOutputChunks);
			const standardError = Buffer.concat(standardErrorChunks);
			if (timedOut && timeoutSeconds !== undefined) {
				resolve({ kind: 'timed-out', timeoutSeconds, standardOutput, standardError });
			} else if (exitCode !== null) {
				resolve({ kind: 'exited', exitCode, standardOutput, standardError });
			} else {
				resolve({
					kind: 'terminated-by-signal',
					signal: signal ?? 'an unknown signal',
					standardOutput,
					standardError,
				});
			}
		});
		if (invocation.standardInput !== undefined) {
			child.stdin?.on('error', () => undefined);
			child.stdin?.end(invocation.standardInput);
		}
	});

export interface SuccessfulExternalProcessOutput {
	readonly standardOutput: Buffer;
	readonly standardError: Buffer;
}

export async function runExternalProcessAndRequireSuccessfulExit(
	runner: ExternalProcessRunner,
	invocation: ExternalProcessInvocation,
): Promise<SuccessfulExternalProcessOutput> {
	const outcome = await runner(invocation);
	if (outcome.kind === 'exited' && outcome.exitCode === 0) {
		return { standardOutput: outcome.standardOutput, standardError: outcome.standardError };
	}
	if (outcome.kind === 'exited') {
		process.stderr.write(outcome.standardOutput);
		process.stderr.write(outcome.standardError);
	}
	throw new ExternalProcessFailedError(invocation.commandArguments, outcome);
}

export function createReleaseToolingContextForThisCheckout(): ReleaseToolingContext {
	return {
		repositoryRootDirectory: path.resolve(import.meta.dirname, '..', '..'),
		environmentVariables: { ...process.env },
		runExternalProcess: runExternalProcessWithNodeChildProcess,
	};
}
