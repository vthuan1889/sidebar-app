import { execFile } from "node:child_process";
import type {
	PersistentRunState,
	TernOperatorLaunch,
	TernPersistentEventKind,
	TernPersistentEventPayload,
} from "./types.ts";

export interface TernReporter {
	report: (event: TernPersistentEventKind, state: PersistentRunState) => Promise<void>;
	flush: (timeoutMs?: number) => Promise<void>;
}

export type TernEventSender = (
	bin: string,
	args: string[],
	timeoutMs: number,
) => Promise<void>;

export interface TernReporterOptions {
	env?: NodeJS.ProcessEnv;
	send?: TernEventSender;
	onDebug?: (msg: string, meta?: Record<string, unknown>) => void;
	timeoutMs?: number;
}

function defaultSend(bin: string, args: string[], timeoutMs: number): Promise<void> {
	return new Promise<void>((resolve, reject) => {
		const child = execFile(
			bin,
			args,
			{ timeout: timeoutMs, windowsHide: true },
			error => {
				if (error) reject(error);
				else resolve();
			},
		);
		child.unref?.();
	});
}

function nonEmpty(value: string | undefined): string | undefined {
	if (typeof value !== "string") return undefined;
	const trimmed = value.trim();
	return trimmed.length > 0 ? trimmed : undefined;
}

export function buildEventPayload(
	event: TernPersistentEventKind,
	state: PersistentRunState,
	launch: TernOperatorLaunch | undefined,
	env: NodeJS.ProcessEnv = process.env,
	now = Date.now(),
): TernPersistentEventPayload {
	const elapsedMinutes =
		state.startedAt > 0 ? Math.max(0, Math.round((now - state.startedAt) / 60_000)) : 0;
	const host = nonEmpty(launch?.host) ?? nonEmpty(env.TERN_BOT_HOST);
	const botSlug = nonEmpty(launch?.botSlug) ?? nonEmpty(env.TERN_BOT_SLUG);
	const chatId = nonEmpty(launch?.chatId) ?? nonEmpty(env.TERN_BOT_CHAT_ID);
	const arunId = nonEmpty(launch?.arunId);
	const runId = nonEmpty(launch?.runId) ?? nonEmpty(env.TERN_BOT_RUN_ID);
	const dispatchId = nonEmpty(launch?.dispatchId) ?? nonEmpty(env.TERN_BOT_DISPATCH_ID);
	const linkedItemId =
		typeof launch?.linkedItemId === "number" && Number.isSafeInteger(launch.linkedItemId)
			? launch.linkedItemId
			: undefined;

	return {
		event,
		...(host ? { host } : {}),
		...(botSlug ? { bot_slug: botSlug } : {}),
		...(chatId ? { chat_id: chatId } : {}),
		...(arunId ? { arun_id: arunId } : {}),
		...(runId ? { run_id: runId } : {}),
		...(dispatchId ? { dispatch_id: dispatchId } : {}),
		...(linkedItemId !== undefined ? { linked_item_id: linkedItemId } : {}),
		status: state.status,
		...(state.reason !== undefined ? { reason: state.reason } : {}),
		...(state.objective ? { objective: state.objective } : {}),
		round: state.rounds,
		max_rounds: state.maxRounds,
		elapsed_minutes: elapsedMinutes,
		max_minutes: state.maxMinutes,
		agents_used: state.agentsUsed,
		max_agents: state.maxAgents,
		...(state.verifyCommand ? { verify_command: state.verifyCommand } : {}),
		...(state.lastVerification
			? {
					last_verification: {
						passed: state.lastVerification.passed,
						exit_code: state.lastVerification.exitCode,
						output: state.lastVerification.output,
						checked_at: state.lastVerification.checkedAt,
						...(state.lastVerification.timedOut ? { timed_out: true } : {}),
						...(state.lastVerification.error !== undefined
							? { error: state.lastVerification.error }
							: {}),
					},
				}
			: {}),
	};
}

/**
 * Create a best-effort reporter that forwards OMP persistent lifecycle events
 * to `tern-bot omp-persistent-event`. Never throws or blocks OMP turns.
 */
export function createTernReporter(
	launch: TernOperatorLaunch | undefined,
	options?: TernReporterOptions,
): TernReporter {
	const env = options?.env ?? process.env;
	const send = options?.send ?? defaultSend;
	const timeoutMs = options?.timeoutMs ?? 5_000;
	const inflight = new Set<Promise<void>>();
	let lastFingerprint: string | undefined;

	async function report(event: TernPersistentEventKind, state: PersistentRunState): Promise<void> {
		const payload = buildEventPayload(event, state, launch, env);
		const hasIdentity = Boolean(
			payload.dispatch_id || payload.arun_id || (payload.bot_slug && payload.chat_id),
		);
		if (!hasIdentity) return;

		const fp = JSON.stringify([
			event,
			payload.status,
			payload.reason ?? "",
			payload.round,
			payload.last_verification?.exit_code ?? "",
			payload.last_verification?.checked_at ?? "",
		]);
		if (fp === lastFingerprint) return;
		lastFingerprint = fp;

		const bin = nonEmpty(launch?.ternBotBin) ?? nonEmpty(env.TERN_BOT_BIN) ?? "tern-bot";
		const dataDir = nonEmpty(launch?.dataDir) ?? nonEmpty(env.TERN_BOT_DATA_DIR);
		const encoded = Buffer.from(JSON.stringify(payload), "utf8").toString("base64");
		const args: string[] = [];
		if (dataDir) {
			args.push("--data-dir", dataDir);
		}
		args.push("omp-persistent-event", "--payload-b64", encoded);

		const task = (async () => {
			try {
				await send(bin, args, timeoutMs);
			} catch (error) {
				options?.onDebug?.("tern-bot event report failed", {
					event,
					error: error instanceof Error ? error.message : String(error),
				});
			}
		})();

		inflight.add(task);
		try {
			await task;
		} finally {
			inflight.delete(task);
		}
	}

	async function flush(waitMs = 2_000): Promise<void> {
		if (inflight.size === 0) return;
		let timer: ReturnType<typeof setTimeout> | undefined;
		try {
			await Promise.race([
				Promise.allSettled([...inflight]),
				new Promise<void>(resolve => {
					timer = setTimeout(resolve, waitMs);
					timer.unref?.();
				}),
			]);
		} finally {
			if (timer !== undefined) clearTimeout(timer);
		}
	}

	return { report, flush };
}
