import { spawnSync } from 'node:child_process';
import path from 'node:path';

export const repositoryRootDirectory = path.resolve(import.meta.dirname, '..', '..');

export interface ExternalCommandOptions {
	readonly workingDirectory?: string;
	readonly environment?: Readonly<Record<string, string | undefined>>;
	readonly standardInput?: Uint8Array;
}

export interface CompletedExternalCommand {
	readonly exitCode: number | null;
	readonly standardOutput: string;
	readonly standardError: string;
}

/** Runs a command to completion and returns its exit status and captured output. */
export function runCommandAndCaptureOutput(
	commandArguments: readonly [string, ...string[]],
	options: ExternalCommandOptions = {},
): CompletedExternalCommand {
	const [command, ...commandLineArguments] = commandArguments;
	const result = spawnSync(command, commandLineArguments, {
		cwd: options.workingDirectory ?? repositoryRootDirectory,
		env: options.environment ?? process.env,
		input: options.standardInput,
		encoding: 'utf8',
		maxBuffer: 1024 * 1024 * 1024,
	});
	if (result.error !== undefined) {
		throw result.error;
	}
	return {
		exitCode: result.status,
		standardOutput: result.stdout,
		standardError: result.stderr,
	};
}

/** Runs a command, fails on a non-zero exit, and returns its trimmed standard output. */
export function runCommandAndRequireSuccess(
	commandArguments: readonly [string, ...string[]],
	options: ExternalCommandOptions = {},
): string {
	const completed = runCommandAndCaptureOutput(commandArguments, options);
	if (completed.exitCode !== 0) {
		process.stderr.write(completed.standardOutput);
		process.stderr.write(completed.standardError);
		throw new Error(`${commandArguments.join(' ')} exited with ${completed.exitCode ?? 'a signal'}`);
	}
	return completed.standardOutput.trim();
}

const secondsBetweenRepeatedGitHubCalls = 15;
export const attemptsBeforeFailureWithGitHubUpIsFinal = 3;

export function waitBeforeRepeatingGitHubCall(): void {
	Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, secondsBetweenRepeatedGitHubCalls * 1000);
}

/** Whether `github-up` reports GitHub trouble or cannot tell: it exits 0 only when every source reports GitHub up. */
export function gitHubReportsTroubleOrIsUnreachable(): boolean {
	return runCommandAndCaptureOutput(['npx', '--no-install', 'github-up', '--quiet'], {
		workingDirectory: import.meta.dirname,
	}).exitCode !== 0;
}

/**
 * Runs a command that talks to GitHub and returns its trimmed standard output.
 * A failure while `github-up` reports GitHub trouble is repeated until the
 * command succeeds. The third failure with GitHub up is the command's answer:
 * the status sources can lag behind a short outage.
 */
export function runGitHubCommandAndRequireSuccess(commandArguments: readonly [string, ...string[]]): string {
	for (let failuresWithGitHubUp = 0;;) {
		const completed = runCommandAndCaptureOutput(commandArguments);
		if (completed.exitCode === 0) {
			return completed.standardOutput.trim();
		}
		process.stderr.write(completed.standardOutput);
		process.stderr.write(completed.standardError);
		if (gitHubReportsTroubleOrIsUnreachable()) {
			console.error(`${commandArguments.join(' ')} failed during GitHub trouble and runs again`);
		} else {
			failuresWithGitHubUp += 1;
			if (failuresWithGitHubUp === attemptsBeforeFailureWithGitHubUpIsFinal) {
				throw new Error(
					`${commandArguments.join(' ')} exited with ${
						completed.exitCode ?? 'a signal'
					} on ${failuresWithGitHubUp} attempts while GitHub is up`,
				);
			}
		}
		waitBeforeRepeatingGitHubCall();
	}
}

/**
 * Runs a command with its standard error on this process's terminal, fails on
 * a non-zero exit, and returns its standard output.
 */
export function runCommandWithInheritedStandardErrorAndReturnStandardOutput(
	commandArguments: readonly [string, ...string[]],
	options: Omit<ExternalCommandOptions, 'standardInput'> = {},
): string {
	const [command, ...commandLineArguments] = commandArguments;
	const result = spawnSync(command, commandLineArguments, {
		cwd: options.workingDirectory ?? repositoryRootDirectory,
		env: options.environment ?? process.env,
		stdio: ['ignore', 'pipe', 'inherit'],
		encoding: 'utf8',
		maxBuffer: 1024 * 1024 * 1024,
	});
	if (result.error !== undefined) {
		throw result.error;
	}
	if (result.status !== 0) {
		throw new Error(`${commandArguments.join(' ')} exited with ${result.status ?? 'a signal'}`);
	}
	return result.stdout;
}

/** Runs a command with its output on this process's terminal and fails on a non-zero exit. */
export function runCommandWithInheritedOutput(
	commandArguments: readonly [string, ...string[]],
	options: Omit<ExternalCommandOptions, 'standardInput'> = {},
): void {
	const [command, ...commandLineArguments] = commandArguments;
	const result = spawnSync(command, commandLineArguments, {
		cwd: options.workingDirectory ?? repositoryRootDirectory,
		env: options.environment ?? process.env,
		stdio: 'inherit',
	});
	if (result.error !== undefined) {
		throw result.error;
	}
	if (result.status !== 0) {
		throw new Error(`${commandArguments.join(' ')} exited with ${result.status ?? 'a signal'}`);
	}
}
