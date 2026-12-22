import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { createPersistentModeExtension, createTernPersistentExtension } from "../index.ts";
import { createIdleState, restorePersistedStateDetailed } from "../lib/state.ts";
import { teamGuard } from "../lib/team.ts";
import { createTernReporter } from "../lib/tern-bridge.ts";
import type { PersistentConfig, TernPersistentEventPayload } from "../lib/types.ts";
import { runVerification } from "../lib/verify.ts";

const TEST_CONFIG: PersistentConfig = {
	defaultMaxRounds: 5,
	defaultMaxMinutes: 30,
	maxConsecutiveErrors: 2,
	maxParallelAgents: 2,
	maxTeamAgents: 4,
	verifyTimeoutSeconds: 10,
};

function createMockHost(options?: {
	branch?: Array<Record<string, unknown>>;
	sessionModes?: { goal?: { status?: string }; loop?: { status?: string } };
	verifyImpl?: (cmd: string) => Promise<{ code: number; stdout: string; stderr: string; killed?: boolean }>;
	agent?: { kind: "main" | "sub"; id: string; name: string; depth: number };
}) {
	const tools = new Map<string, any>();
	const commands = new Map<string, any>();
	const handlers = new Map<string, Array<(...args: any[]) => any>>();
	const entries: Array<Record<string, unknown>> = [...(options?.branch ?? [])];
	const notices: Array<{ msg: string; level?: string }> = [];
	const statuses: Array<string | undefined> = [];
	const reported: TernPersistentEventPayload[] = [];

	const ctx = {
		cwd: "/tmp/repo",
		agent: options?.agent ?? { kind: "main" as const, id: "lead", name: "lead", depth: 0 },
		ui: {
			notify: (msg: string, level?: string) => notices.push({ msg, level }),
			setStatus: (_key: string, text: string | undefined) => statuses.push(text),
		},
		hasPendingMessages: () => false,
		sessionModes: options?.sessionModes ? { getState: () => options.sessionModes } : undefined,
		sessionManager: {
			getSessionId: () => "sess_1",
			getBranch: () => entries,
		},
	};

	const pi = {
		zod: {
			object: (shape: Record<string, unknown>) => shape,
			string: () => ({ describe: () => ({}), optional: () => ({ describe: () => ({}) }) }),
			number: () => ({ describe: () => ({}), optional: () => ({ describe: () => ({}) }) }),
			array: () => ({ describe: () => ({}) }),
		},
		on: (event: string, fn: (...args: any[]) => any) => {
			const list = handlers.get(event) ?? [];
			list.push(fn);
			handlers.set(event, list);
		},
		registerTool: (def: any) => tools.set(def.name, def),
		registerCommand: (name: string, def: any) => commands.set(name, def),
		appendEntry: (customType: string, data: unknown) => {
			entries.push({ type: "custom", customType, data });
		},
		exec: async () => ({ code: 0, stdout: "ok", stderr: "" }),
	};

	const sender = async (_bin: string, args: string[]) => {
		const idx = args.indexOf("--payload-b64");
		if (idx !== -1 && args[idx + 1]) {
			const raw = Buffer.from(args[idx + 1], "base64").toString("utf8");
			reported.push(JSON.parse(raw) as TernPersistentEventPayload);
		}
	};

	async function emit(event: string, payload: unknown = {}) {
		let last: any;
		for (const fn of handlers.get(event) ?? []) {
			last = await fn(payload, ctx);
		}
		return last;
	}

	return {
		ctx,
		pi,
		tools,
		commands,
		entries,
		notices,
		statuses,
		reported,
		sender,
		emit,
		verifyRunner: options?.verifyImpl
			? () => async (req: { command: string }) => options.verifyImpl!(req.command)
			: undefined,
	};
}

describe("omp-persistent-mode (Tern Bot embedded)", () => {
	it("auto-arms on fresh session start, rejects premature finish, advances round, accepts exit 0, and reports events", async () => {
		let ready = false;
		const host = createMockHost({
			verifyImpl: async () =>
				ready
					? { code: 0, stdout: "tests passed", stderr: "" }
					: { code: 1, stdout: "", stderr: "missing ready.txt" },
		});

		const ext = createTernPersistentExtension(
			{
				ternBotBin: "tern-bot",
				dataDir: "/tmp/tern-data",
				botSlug: "coder",
				chatId: "chat_1",
				autoStart: true,
				objective: "Create ready.txt",
				maxRounds: 3,
				maxMinutes: 15,
				maxAgents: 0,
				verifyCommand: "check-ready",
				verifyCwd: "/tmp/worktree",
				lockedVerify: true,
			},
			{
				config: TEST_CONFIG,
				createVerifyRunner: host.verifyRunner,
				ternEventSender: host.sender,
			},
		);
		ext(host.pi);

		await host.emit("session_start");
		assert.equal(host.reported.length, 1);
		assert.equal(host.reported[0].event, "started");
		assert.equal(host.reported[0].status, "active");

		// Locked verify refuses /persistent verify off.
		await host.commands.get("persistent").handler("verify off", host.ctx);
		assert.match(host.notices.at(-1)?.msg ?? "", /locked by Tern/i);

		// Premature finish fails verify (exit 1) and stays active.
		const rejectRes = await host.tools.get("persistent_finish").execute("t1", { summary: "done?" }, undefined, undefined, host.ctx);
		const rejected = JSON.parse(rejectRes.content[0].text);
		assert.equal(rejected.accepted, false);
		assert.equal(rejected.status, "active");
		assert.equal(host.reported.at(-1)?.event, "verify_failed");

		// Real session_stop advances to Round 1 and surfaces verification error.
		const stopDecision = await host.emit("session_stop", { last_assistant_message: { role: "assistant", stopReason: "stop" } });
		assert.equal(stopDecision?.decision, "block");
		assert.match(stopDecision?.reason ?? "", /missing ready\.txt/);
		assert.match(stopDecision?.reason ?? "", /Round: 1\/3/);

		// Passing verify completes the run.
		ready = true;
		const okRes = await host.tools.get("persistent_finish").execute("t2", { summary: "ready.txt verified" }, undefined, undefined, host.ctx);
		const accepted = JSON.parse(okRes.content[0].text);
		assert.equal(accepted.accepted, true);
		assert.equal(accepted.status, "done");
		assert.equal(host.reported.at(-1)?.event, "done");
		assert.equal(host.reported.at(-1)?.last_verification?.passed, true);
	});

	it("restores previously active snapshot as paused (restarted) and does NOT auto-arm over it", async () => {
		const host = createMockHost({
			branch: [
				{
					type: "custom",
					customType: "omp-persistent-mode:state",
					data: {
						version: 1,
						objective: "Earlier task",
						status: "active",
						rounds: 2,
						maxRounds: 5,
						maxMinutes: 30,
						maxConsecutiveErrors: 2,
						maxAgents: 0,
						agentsUsed: 0,
						maxParallelAgents: 2,
						startedAt: Date.now() - 60_000,
						consecutiveErrors: 0,
					},
				},
			],
		});

		const ext = createTernPersistentExtension(
			{
				botSlug: "coder",
				chatId: "chat_restart",
				autoStart: true,
				objective: "Should not overwrite",
			},
			{
				config: TEST_CONFIG,
				ternEventSender: host.sender,
			},
		);
		ext(host.pi);

		await host.emit("session_start");
		const stRes = await host.tools.get("persistent_status").execute("s1", {}, undefined, undefined, host.ctx);
		const st = JSON.parse(stRes.content[0].text);
		assert.equal(st.status, "paused");
		assert.equal(st.reason, "restarted");
		assert.equal(st.objective, "Earlier task");
		assert.equal(host.reported.at(-1)?.event, "paused");
		assert.equal(host.reported.at(-1)?.reason, "restarted");
	});

	it("blocks non-read tools for managed read-only specialists and records denied_tools", () => {
		const workers = new Map<string, Set<string>>();
		const denied = new Set<string>();
		workers.set("persistent-reviewer-1234", denied);

		assert.equal(teamGuard(workers, { agentId: "persistent-reviewer-1234", toolName: "read" }), undefined);
		assert.equal(teamGuard(workers, { agentId: "persistent-reviewer-1234", toolName: "grep" }), undefined);
		assert.equal(teamGuard(workers, { agentId: "persistent-reviewer-1234", toolName: "glob" }), undefined);

		const blockMsg = teamGuard(workers, { agentId: "persistent-reviewer-1234", toolName: "bash" });
		assert.ok(blockMsg);
		assert.deepEqual([...denied], ["bash"]);

		// Subagent identity guard works even without map registration.
		assert.ok(
			teamGuard(new Map(), {
				agentKind: "sub",
				agentName: "persistent-specialist",
				toolName: "write",
			}),
		);
	});

	it("classifies exit 127 and timeout as blocked verify failures", async () => {
		const base = {
			...createIdleState(TEST_CONFIG),
			status: "active" as const,
			verifyCommand: "missing-bin",
			startedAt: Date.now(),
			maxMinutes: 10,
		};

		const missing = await runVerification(
			async () => ({ code: 127, stdout: "", stderr: "not found" }),
			base,
			"/tmp",
			10,
			new AbortController().signal,
		);
		assert.equal(missing.blocked, true);
		assert.equal(missing.result.passed, false);

		const timedOut = await runVerification(
			async () => ({ code: -1, stdout: "", stderr: "", killed: true }),
			base,
			"/tmp",
			10,
			new AbortController().signal,
		);
		assert.equal(timedOut.blocked, true);
		assert.equal(timedOut.result.timedOut, true);
	});

	it("deduplicates identical Tern events and ignores missing identity", async () => {
		const calls: string[][] = [];
		const state = {
			...createIdleState(TEST_CONFIG),
			status: "paused" as const,
			reason: "round-limit",
			rounds: 5,
			startedAt: Date.now(),
		};

		const noId = createTernReporter(undefined, {
			env: {},
			send: async (_bin, args) => {
				calls.push(args);
			},
		});
		await noId.report("paused", state);
		assert.equal(calls.length, 0);

		const reporter = createTernReporter(
			{ botSlug: "coder", chatId: "chat_1" },
			{
				env: {},
				send: async (_bin, args) => {
					calls.push(args);
				},
			},
		);
		await reporter.report("paused", state);
		await reporter.report("paused", state);
		assert.equal(calls.length, 1);

		const detail = restorePersistedStateDetailed(undefined, TEST_CONFIG);
		assert.equal(detail.hasSnapshot, false);
		assert.equal(detail.pausedFromRestart, false);

		// Ensure standalone extension factory also instantiates cleanly.
		const host = createMockHost();
		createPersistentModeExtension({ config: TEST_CONFIG })(host.pi);
		assert.equal(host.tools.size, 8);
	});
});
