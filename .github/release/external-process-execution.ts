import { spawnSync } from 'node:child_process';
import path from 'node:path';

export const repositoryRootDirectory = path.resolve(import.meta.dirname, '..', '..');

export interface ExternalCommandOptions {
	readonly workingDirectory?: string;
	readonly environment?: Readonly<Record<string, string | undefined>>;
	readonly standardInput?: Uint8Array;
	readonly timeoutSeconds?: number;
}

export interface CompletedExternalCommand {
	readonly exitCode: number | null;
	readonly timedOut: boolean;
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
		...(options.timeoutSeconds === undefined ? {} : { timeout: options.timeoutSeconds * 1000 }),
	});
	if (result.error !== undefined && result.signal === null) {
		throw result.error;
	}
	return {
		exitCode: result.status,
		timedOut: result.signal !== null && options.timeoutSeconds !== undefined,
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

/** Runs a command with its output on this process's terminal and fails on a non-zero exit. */
export function runCommandWithInheritedOutput(
	commandArguments: readonly [string, ...string[]],
	options: Omit<ExternalCommandOptions, 'standardInput' | 'timeoutSeconds'> = {},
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
