import { exec as nodeExec } from "node:child_process";
import type {
	PersistentRunState,
	VerificationResult,
	VerifyExecutionOutcome,
	VerifyExecutionRequest,
	VerifyRunner,
} from "./types.ts";

export const DEFAULT_VERIFY_TIMEOUT_SECONDS = 30;
export const MAX_VERIFY_OUTPUT_CHARS = 4000;

export interface OmpExecHost {
	exec?: (
		command: string,
		args: string[],
		options?: { cwd?: string; signal?: AbortSignal; timeout?: number },
	) => Promise<VerifyExecutionOutcome>;
}

export interface VerificationRunOutcome {
	result: VerificationResult;
	/** True when the check timed out or could not execute, so the run should pause instead of looping. */
	blocked: boolean;
}

/** Verify the OMP host exposes `exec` for operator verification commands. */
export function assertOmpVerifyRuntime(host: OmpExecHost): asserts host is Required<Pick<OmpExecHost, "exec">> {
	if (typeof host.exec !== "function") {
		throw new Error("Operator verification commands require OMP's host exec runtime");
	}
}

/**
 * Create a {@link VerifyRunner} backed by OMP's `pi.exec`.
 *
 * Only an operator-configured command from `/persistent verify` or Tern operator launch should ever reach this runner.
 */
export function createOmpVerifyRunner(host: OmpExecHost, platform: NodeJS.Platform = process.platform): VerifyRunner {
	assertOmpVerifyRuntime(host);
	const exec = host.exec;

	return async (request: VerifyExecutionRequest): Promise<VerifyExecutionOutcome> => {
		if (platform === "win32") {
			// Pass command verbatim to cmd.exe via child_process.exec; pi.exec escapes
			// embedded quotes (`\"`) which breaks commands like `node -e "..."` under cmd.exe.
			return new Promise<VerifyExecutionOutcome>(resolve => {
				nodeExec(
					request.command,
					{
						cwd: request.cwd,
						signal: request.signal,
						timeout: request.timeoutMs,
						windowsHide: true,
						maxBuffer: 4 * 1024 * 1024,
					},
					(error, stdout, stderr) => {
						const errObj = error as (NodeJS.ErrnoException & { killed?: boolean; code?: number | string }) | null;
						const rawCode = errObj?.code;
						const exitCode = error
							? typeof rawCode === "number"
								? rawCode
								: -1
							: 0;
						resolve({
							code: exitCode,
							stdout: typeof stdout === "string" ? stdout : String(stdout ?? ""),
							stderr: typeof stderr === "string" ? stderr : String(stderr ?? ""),
							killed: Boolean(errObj?.killed),
						});
					},
				);
			});
		}
		const outcome = await exec("/bin/sh", ["-c", request.command], {
			cwd: request.cwd,
			signal: request.signal,
			timeout: request.timeoutMs,
		});
		return {
			code: outcome.code,
			stdout: outcome.stdout ?? "",
			stderr: outcome.stderr ?? "",
			killed: Boolean(outcome.killed),
		};
	};
}

/** Combine stdout and stderr and retain the tail within the persisted output budget. */
export function formatVerificationOutput(stdout: string, stderr: string): string {
	const combined = [stdout, stderr].filter(part => part.length > 0).join("\n").trim();
	return combined.length > MAX_VERIFY_OUTPUT_CHARS ? combined.slice(-MAX_VERIFY_OUTPUT_CHARS) : combined;
}

/**
 * Execute the operator-configured verification command bounded by both the verify timeout
 * and the run's remaining wall-clock budget.
 */
export async function runVerification(
	runner: VerifyRunner,
	state: PersistentRunState,
	cwd: string,
	timeoutSeconds: number,
	signal: AbortSignal,
	now: () => number = Date.now,
): Promise<VerificationRunOutcome> {
	const command = state.verifyCommand?.trim();
	if (!command) {
		throw new Error("No operator verification command is configured");
	}

	const deadline = state.startedAt + state.maxMinutes * 60_000;
	const remainingMs = deadline - now();
	if (Number.isFinite(remainingMs) && remainingMs <= 0) {
		return {
			blocked: true,
			result: {
				passed: false,
				exitCode: -1,
				output: "",
				checkedAt: now(),
				timedOut: true,
				error: "Run wall-clock budget expired before verification could run",
			},
		};
	}
	const configuredMs = Math.max(1, Math.round(timeoutSeconds * 1000));
	const timeoutMs = Math.max(1, Math.min(configuredMs, Number.isFinite(remainingMs) ? remainingMs : configuredMs));

	try {
		signal.throwIfAborted();
		const outcome = await runner({ command, cwd, timeoutMs, signal });
		if (signal.aborted) {
			signal.throwIfAborted();
		}

		const output = formatVerificationOutput(outcome.stdout, outcome.stderr);
		const checkedAt = now();

		if (outcome.killed) {
			return {
				blocked: true,
				result: {
					passed: false,
					exitCode: -1,
					output,
					checkedAt,
					timedOut: true,
					error: `Verification command timed out after ${Math.max(1, Math.ceil(timeoutMs / 1000))}s`,
				},
			};
		}

		if (outcome.code === 126 || outcome.code === 127 || outcome.code < 0) {
			return {
				blocked: true,
				result: {
					passed: false,
					exitCode: outcome.code,
					output,
					checkedAt,
					error: `Verification command could not execute (exit ${outcome.code})`,
				},
			};
		}

		if (outcome.code === 0) {
			return {
				blocked: false,
				result: {
					passed: true,
					exitCode: 0,
					output,
					checkedAt,
				},
			};
		}

		return {
			blocked: false,
			result: {
				passed: false,
				exitCode: outcome.code,
				output,
				checkedAt,
			},
		};
	} catch (error) {
		if (signal.aborted) {
			throw error;
		}
		const message = error instanceof Error ? error.message : String(error);
		return {
			blocked: true,
			result: {
				passed: false,
				exitCode: -1,
				output: "",
				checkedAt: now(),
				error: message,
			},
		};
	}
}
