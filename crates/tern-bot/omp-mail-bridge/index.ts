/**
 * Embedded OMP Mail Bridge extension for Tern Bot.
 *
 * Opens a direct NDJSON TCP long-poll (`hub.mail_wait_immediate`) to the local
 * `tern-bot` daemon (zero SSH, zero GUI bridge dependency) and injects urgent
 * (`immediate` / `interrupt`) mails mid-turn via OMP's native
 * `pi.sendUserMessage(envelope, { deliverAs: "steer", attribution: "user" })`.
 *
 * POC-1 verified on omp v19.9.1: `deliverAs: "steer"` injects in ~16 ms while a
 * blocking tool runs and automatically backgrounds the tool without aborting it.
 *
 * Kill-switch: TERN_OMP_MAIL_BRIDGE_DISABLE=1|true|yes|on
 */

import * as fs from "node:fs";
import * as net from "node:net";
import * as os from "node:os";
import * as path from "node:path";

const DISABLE_VALUES = new Set(["1", "true", "yes", "on"]);
const WAIT_TIMEOUT_MS = 25_000;
const MIN_BACKOFF_MS = 500;
const MAX_BACKOFF_MS = 5_000;

interface ExtensionContextLike {
	agent?: { kind?: string; depth?: number };
	isIdle?: () => boolean;
	abort?: () => void | Promise<void>;
}

interface ExtensionAPILike {
	on: (event: string, handler: (...args: any[]) => any) => void;
	sendUserMessage?: (
		content: string,
		options?: { deliverAs?: "steer" | "followUp" | "aside"; attribution?: "user" | "agent" },
	) => Promise<void>;
}

interface DaemonEndpoint {
	addr: string;
	token: string;
}

interface RpcResponse {
	id?: string;
	ok?: boolean;
	result?: any;
	error?: { code?: string; message?: string };
}

function isDisabled(env: NodeJS.ProcessEnv): boolean {
	const raw = env.TERN_OMP_MAIL_BRIDGE_DISABLE;
	return typeof raw === "string" && DISABLE_VALUES.has(raw.trim().toLowerCase());
}

function defaultDataDir(env: NodeJS.ProcessEnv): string {
	const explicit = env.TERN_BOT_DATA_DIR?.trim();
	if (explicit) return explicit;
	return path.join(os.homedir(), ".tern-bots");
}

function readDaemonEndpoint(dataDir: string): DaemonEndpoint | null {
	try {
		const raw = fs.readFileSync(path.join(dataDir, "daemon.json"), "utf8");
		const parsed = JSON.parse(raw);
		if (
			parsed &&
			typeof parsed.addr === "string" &&
			parsed.addr.trim() &&
			typeof parsed.token === "string" &&
			parsed.token.trim()
		) {
			return { addr: parsed.addr.trim(), token: parsed.token.trim() };
		}
	} catch {
		// Daemon may be restarting; retry with backoff.
	}
	return null;
}

function parseHostPort(addr: string): { host: string; port: number } | null {
	const idx = addr.lastIndexOf(":");
	if (idx <= 0 || idx === addr.length - 1) return null;
	let host = addr.slice(0, idx).trim();
	if (host.startsWith("[") && host.endsWith("]")) {
		host = host.slice(1, -1);
	}
	const port = Number(addr.slice(idx + 1).trim());
	if (!Number.isInteger(port) || port <= 0 || port > 65535) return null;
	return { host, port };
}

function sleep(ms: number, signal: { stopped: boolean; timer: ReturnType<typeof setTimeout> | null }): Promise<void> {
	if (signal.stopped) return Promise.resolve();
	return new Promise((resolve) => {
		signal.timer = setTimeout(() => {
			signal.timer = null;
			resolve();
		}, ms);
		signal.timer.unref?.();
	});
}

class DaemonClient {
	private socket: net.Socket;
	private buffer = "";
	private closed = false;
	private pending = new Map<string, { resolve: (r: RpcResponse) => void; reject: (e: Error) => void }>();
	private seq = 0;

	constructor(socket: net.Socket) {
		this.socket = socket;
		socket.setEncoding("utf8");
		socket.on("data", (chunk: string) => {
			this.buffer += chunk;
			while (true) {
				const nl = this.buffer.indexOf("\n");
				if (nl < 0) break;
				const line = this.buffer.slice(0, nl).trim();
				this.buffer = this.buffer.slice(nl + 1);
				if (!line) continue;
				let parsed: RpcResponse;
				try {
					parsed = JSON.parse(line);
				} catch {
					continue;
				}
				const id = typeof parsed.id === "string" ? parsed.id : "";
				const waiter = this.pending.get(id);
				if (waiter) {
					this.pending.delete(id);
					waiter.resolve(parsed);
				}
			}
		});
		const failAll = (err: Error) => {
			if (this.closed) return;
			this.closed = true;
			for (const [, waiter] of this.pending) {
				waiter.reject(err);
			}
			this.pending.clear();
		};
		socket.on("error", (err) => failAll(err instanceof Error ? err : new Error(String(err))));
		socket.on("close", () => failAll(new Error("daemon_socket_closed")));
	}

	static connect(endpoint: DaemonEndpoint): Promise<DaemonClient> {
		const hp = parseHostPort(endpoint.addr);
		if (!hp) return Promise.reject(new Error(`invalid_daemon_addr:${endpoint.addr}`));
		return new Promise((resolve, reject) => {
			const socket = net.createConnection({ host: hp.host, port: hp.port });
			let settled = false;
			socket.once("error", (err) => {
				if (!settled) {
					settled = true;
					reject(err instanceof Error ? err : new Error(String(err)));
				}
			});
			socket.once("connect", () => {
				if (settled) return;
				settled = true;
				socket.unref?.();
				try {
					socket.write(`${JSON.stringify({ token: endpoint.token })}\n`);
				} catch (err) {
					socket.destroy();
					reject(err instanceof Error ? err : new Error(String(err)));
					return;
				}
				resolve(new DaemonClient(socket));
			});
		});
	}

	call(method: string, params: Record<string, unknown>, timeoutMs: number): Promise<RpcResponse> {
		if (this.closed) return Promise.reject(new Error("daemon_socket_closed"));
		this.seq += 1;
		const id = `omp_mail_${this.seq}`;
		return new Promise((resolve, reject) => {
			const timer = setTimeout(() => {
				if (this.pending.delete(id)) {
					reject(new Error(`rpc_timeout:${method}`));
				}
			}, timeoutMs);
			timer.unref?.();
			this.pending.set(id, {
				resolve: (r) => {
					clearTimeout(timer);
					resolve(r);
				},
				reject: (e) => {
					clearTimeout(timer);
					reject(e);
				},
			});
			try {
				this.socket.write(`${JSON.stringify({ id, method, params })}\n`);
			} catch (err) {
				clearTimeout(timer);
				this.pending.delete(id);
				reject(err instanceof Error ? err : new Error(String(err)));
			}
		});
	}

	destroy(): void {
		this.closed = true;
		try {
			this.socket.destroy();
		} catch {}
		for (const [, waiter] of this.pending) {
			waiter.reject(new Error("client_destroyed"));
		}
		this.pending.clear();
	}
}

export interface MailBridgeOptions {
	env?: NodeJS.ProcessEnv;
	waitTimeoutMs?: number;
	minBackoffMs?: number;
	maxBackoffMs?: number;
}

export function createOmpMailBridgeExtension(options: MailBridgeOptions = {}) {
	return function ompMailBridge(pi: ExtensionAPILike): void {
		const env = options.env ?? process.env;
		if (isDisabled(env)) return;
		const botSlug = env.TERN_BOT_SLUG?.trim() ?? "";
		const chatId = env.TERN_BOT_CHAT_ID?.trim() ?? "";
		const threadKey = env.TERN_BOT_THREAD_KEY?.trim() || undefined;
		if (!botSlug || !chatId) return;
		if (typeof pi.sendUserMessage !== "function") return;

		const dataDir = defaultDataDir(env);
		const waitTimeoutMs = options.waitTimeoutMs ?? WAIT_TIMEOUT_MS;
		const minBackoffMs = options.minBackoffMs ?? MIN_BACKOFF_MS;
		const maxBackoffMs = options.maxBackoffMs ?? MAX_BACKOFF_MS;

		const state = {
			stopped: false,
			started: false,
			timer: null as ReturnType<typeof setTimeout> | null,
			client: null as DaemonClient | null,
		};

		async function runLoop(ctx: ExtensionContextLike): Promise<void> {
			let backoffMs = minBackoffMs;
			while (!state.stopped) {
				const endpoint = readDaemonEndpoint(dataDir);
				if (!endpoint) {
					await sleep(backoffMs, state);
					backoffMs = Math.min(maxBackoffMs, backoffMs * 2);
					continue;
				}
				let client: DaemonClient | null = null;
				try {
					client = await DaemonClient.connect(endpoint);
					state.client = client;
					backoffMs = minBackoffMs;
					while (!state.stopped) {
						const waitResp = await client.call(
							"hub.mail_wait_immediate",
							{
								bot_slug: botSlug,
								chat_id: chatId,
								thread_key: threadKey,
								timeout_ms: waitTimeoutMs,
							},
							waitTimeoutMs + 5_000,
						);
						if (state.stopped) break;
						if (!waitResp.ok) {
							const code = waitResp.error?.code ?? "";
							if (code === "unknown_method" || code === "unauthorized") {
								throw new Error(`wait_failed:${code}`);
							}
							await sleep(backoffMs, state);
							backoffMs = Math.min(maxBackoffMs, backoffMs * 2);
							continue;
						}
						backoffMs = minBackoffMs;
						const result = waitResp.result ?? {};
						const mailIds: string[] = Array.isArray(result.mail_ids)
							? result.mail_ids.filter((v: unknown): v is string => typeof v === "string" && v.length > 0)
							: [];
						const envelope = typeof result.envelope === "string" ? result.envelope : "";
						if (mailIds.length === 0 || !envelope) {
							continue;
						}
						const urgency = typeof result.urgency === "string" ? result.urgency : "immediate";
						const claimed: any[] = Array.isArray(result.claimed) ? result.claimed : [];
						const ack =
							claimed.length === 0 || claimed.every((m) => m && m.msg_type !== "worker_done");

						let delivered = false;
						let deliveryErr = "";
						try {
							if (urgency === "interrupt" && ctx?.isIdle && !ctx.isIdle()) {
								try {
									await ctx.abort?.();
								} catch {
									// Best-effort interrupt before steering the replacement prompt.
								}
							}
							await pi.sendUserMessage!(envelope, {
								deliverAs: "steer",
								attribution: "user",
							});
							delivered = true;
						} catch (err) {
							deliveryErr = err instanceof Error ? err.message : String(err);
						}

						await client
							.call(
								"hub.mail_confirm_direct_delivery",
								{
									mail_ids: mailIds,
									chat_id: chatId,
									ok: delivered,
									ack,
									error: delivered ? null : deliveryErr || "send_user_message_failed",
								},
								5_000,
							)
							.catch(() => {
								// Stale in_flight recovery will requeue if confirm cannot be sent.
							});
					}
				} catch {
					if (!state.stopped) {
						await sleep(backoffMs, state);
						backoffMs = Math.min(maxBackoffMs, backoffMs * 2);
					}
				} finally {
					if (client) {
						client.destroy();
						if (state.client === client) state.client = null;
					}
				}
			}
		}

		pi.on("session_start", (_ev: any, ctx: ExtensionContextLike) => {
			if (state.started || state.stopped) return;
			if (ctx?.agent && (ctx.agent.kind !== "main" || (ctx.agent.depth ?? 0) > 0)) {
				return;
			}
			state.started = true;
			void runLoop(ctx);
		});

		pi.on("session_shutdown", () => {
			state.stopped = true;
			if (state.timer) {
				clearTimeout(state.timer);
				state.timer = null;
			}
			if (state.client) {
				state.client.destroy();
				state.client = null;
			}
		});
	};
}

export default createOmpMailBridgeExtension();
