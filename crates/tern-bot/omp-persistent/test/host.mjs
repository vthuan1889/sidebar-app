/**
 * Live end-to-end test against the real `tern-bot` binary AND the real `omp` CLI.
 *
 * Verifies:
 *   1. `tern-bot worker start --persistent --verify ... --no-wait-ui` materializes
 *      the embedded extension and writes a real launch stub in `<tmp>/runtime/omp-persistent/launches/`.
 *   2. Real `omp --extension <stub.ts>` loads the stub cleanly (relative import `../index.ts` works).
 *   3. Operator auto-arm starts the persistent run at `session_start` with zero human `persistent_start` call.
 *   4. Premature `persistent_finish` is rejected by real `pi.exec` (exit 1) and keeps the run active.
 *   5. Real OMP `session_stop` injects `<persistent_round>` with the failure output.
 *   6. After `write` creates `ready.txt`, `persistent_finish` passes (exit 0) and marks `done`.
 *   7. Real `tern-bot omp-persistent-event` callback updates `dispatches.progress_note` in SQLite.
 *
 * Run with: node crates/tern-bot/omp-persistent/test/host.mjs
 */

import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import * as fs from "node:fs";
import * as http from "node:http";
import * as os from "node:os";
import * as path from "node:path";
import { fileURLToPath } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(__dirname, "../../../..");

function resolveTernBotBin() {
	if (process.env.TERN_BOT_BIN && fs.existsSync(process.env.TERN_BOT_BIN)) {
		return process.env.TERN_BOT_BIN;
	}
	const exe = process.platform === "win32" ? "tern-bot.exe" : "tern-bot";
	for (const p of [
		path.join(repoRoot, "target", "release", exe),
		path.join(repoRoot, "target", "debug", exe),
	]) {
		if (fs.existsSync(p)) return p;
	}
	throw new Error(`tern-bot binary not found under target/{release,debug}/${exe}; build it first`);
}

function sseToolCall(id, name, args) {
	const chunks = [
		{
			id: `chatcmpl-${id}`,
			object: "chat.completion.chunk",
			created: Math.floor(Date.now() / 1000),
			model: "scripted",
			choices: [
				{
					index: 0,
					delta: {
						role: "assistant",
						content: null,
						tool_calls: [
							{
								index: 0,
								id: `call_${id}`,
								type: "function",
								function: { name, arguments: JSON.stringify(args) },
							},
						],
					},
					finish_reason: null,
				},
			],
		},
		{
			id: `chatcmpl-${id}`,
			object: "chat.completion.chunk",
			created: Math.floor(Date.now() / 1000),
			model: "scripted",
			choices: [{ index: 0, delta: {}, finish_reason: "tool_calls" }],
			usage: { prompt_tokens: 100, completion_tokens: 20, total_tokens: 120 },
		},
	];
	return chunks.map(c => `data: ${JSON.stringify(c)}\n\n`).join("") + "data: [DONE]\n\n";
}

function sseText(id, text) {
	const chunks = [
		{
			id: `chatcmpl-${id}`,
			object: "chat.completion.chunk",
			created: Math.floor(Date.now() / 1000),
			model: "scripted",
			choices: [{ index: 0, delta: { role: "assistant", content: text }, finish_reason: null }],
		},
		{
			id: `chatcmpl-${id}`,
			object: "chat.completion.chunk",
			created: Math.floor(Date.now() / 1000),
			model: "scripted",
			choices: [{ index: 0, delta: {}, finish_reason: "stop" }],
			usage: { prompt_tokens: 100, completion_tokens: 20, total_tokens: 120 },
		},
	];
	return chunks.map(c => `data: ${JSON.stringify(c)}\n\n`).join("") + "data: [DONE]\n\n";
}

function flattenContent(content) {
	if (typeof content === "string") return content;
	if (Array.isArray(content)) {
		return content.map(p => (typeof p?.text === "string" ? p.text : JSON.stringify(p))).join("\n");
	}
	return JSON.stringify(content ?? "");
}

const ternBotBin = resolveTernBotBin();
const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "tern-omp-pm-e2e-"));
const dataDir = path.join(tmpDir, "data");
const workDir = path.join(tmpDir, "work");
fs.mkdirSync(dataDir, { recursive: true });
fs.mkdirSync(workDir, { recursive: true });

const loopbackExtPath = path.join(tmpDir, "loopback-provider.ts");
fs.writeFileSync(
	loopbackExtPath,
	`export default function (pi: any) {
	const baseUrl = process.env.OMP_TEST_BASE_URL;
	if (!baseUrl) return;
	pi.registerProvider("test-loopback", {
		baseUrl,
		apiKey: "test-key",
		api: "openai-completions",
		models: [
			{
				id: "scripted",
				name: "Scripted Test Model",
				reasoning: false,
				input: ["text"],
				cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
				contextWindow: 128000,
				maxTokens: 4096,
			},
		],
	});
}
`,
);

function runTernBot(args) {
	const out = execFileSync(ternBotBin, ["--data-dir", dataDir, "--json", ...args], {
		encoding: "utf8",
		windowsHide: true,
	});
	return JSON.parse(out);
}

const verifyReqs = [];
let step = 0;

const server = http.createServer((req, res) => {
	let body = "";
	req.on("data", chunk => {
		body += chunk;
	});
	req.on("end", () => {
		if (req.method !== "POST" || !req.url?.includes("/chat/completions")) {
			res.writeHead(404, { "Content-Type": "application/json" });
			res.end(JSON.stringify({ error: "not found" }));
			return;
		}
		const payload = JSON.parse(body || "{}");
		const tools = (payload.tools || []).map(t => t.function?.name || t.name);
		const messages = payload.messages || [];
		const lastMsg = messages[messages.length - 1];
		verifyReqs.push({ tools, lastRole: lastMsg?.role, lastText: flattenContent(lastMsg?.content) });

		res.writeHead(200, { "Content-Type": "text/event-stream", "Cache-Control": "no-cache" });
		step += 1;
		if (step === 1) {
			// Auto-armed already: immediately attempt premature persistent_finish.
			res.end(sseToolCall("e1", "persistent_finish", { summary: "Premature claim before file exists" }));
		} else if (step === 2) {
			res.end(sseText("e2", "Verification rejected premature finish; continuing."));
		} else if (step === 3) {
			// Round 1 driven by real OMP session_stop.
			res.end(sseToolCall("e3", "write", { path: "ready.txt", content: "ok\n" }));
		} else if (step === 4) {
			res.end(sseToolCall("e4", "persistent_finish", { summary: "Created ready.txt and verified." }));
		} else {
			res.end(sseText("e5", "Verified and done."));
		}
	});
});

try {
	runTernBot(["create", "--name", "E2E Coder", "--slug", "e2e-coder", "--agent", "omp"]);
	const runRes = runTernBot([
		"run",
		"create",
		"--bot",
		"local/e2e-coder",
		"--objective",
		"Create ready.txt and verify",
		"--cwd",
		workDir,
	]);
	const runId = runRes.run.id;

	const verifyCmd =
		"node -e \"const fs=require('node:fs'); if(!fs.existsSync('ready.txt')){console.error('missing ready.txt'); process.exit(1);} console.log('ready.txt ok');\"";

	const workerRes = runTernBot([
		"worker",
		"start",
		"--run",
		runId,
		"--agent",
		"omp",
		"--spec",
		"Create ready.txt and pass the operator verify gate.",
		"--repo",
		workDir,
		"--persistent",
		"--max-rounds",
		"3",
		"--max-minutes",
		"10",
		"--verify",
		verifyCmd,
		"--no-wait-ui",
	]);
	const dispatchId = workerRes.dispatch.id;
	const stubPath = path.join(dataDir, "runtime", "omp-persistent", "launches", `worker_${dispatchId}.ts`);
	assert.ok(fs.existsSync(stubPath), `expected generated launch stub at ${stubPath}`);

	await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));
	const baseUrl = `http://127.0.0.1:${server.address().port}/v1`;

	const child = spawn(
		"omp",
		[
			"--no-session",
			"--no-extensions",
			"--no-lsp",
			"--extension",
			loopbackExtPath,
			"--extension",
			stubPath,
			"--model",
			"test-loopback/scripted",
			"-p",
			"Execute the assigned worker task.",
		],
		{
			cwd: workDir,
			env: { ...process.env, OMP_TEST_BASE_URL: baseUrl },
			stdio: ["ignore", "pipe", "pipe"],
		},
	);

	let stdout = "";
	let stderr = "";
	child.stdout.on("data", d => {
		stdout += d;
	});
	child.stderr.on("data", d => {
		stderr += d;
	});

	const exitCode = await new Promise(resolve => child.on("close", resolve));
	assert.equal(exitCode, 0, `omp exited with ${exitCode}\nstdout: ${stdout}\nstderr: ${stderr}`);
	if (verifyReqs.length !== 5) {
		console.error("Unexpected requests:", JSON.stringify(verifyReqs.map((r, i) => ({ i, role: r.lastRole, text: r.lastText.slice(0, 600) })), null, 2));
	}
	assert.equal(verifyReqs.length, 5, `expected 5 lead requests, got ${verifyReqs.length}`);

	// All persistent_* tools loaded cleanly via generated stub.
	assert.ok(verifyReqs[0].tools.includes("persistent_finish"), `missing persistent_finish in ${verifyReqs[0].tools}`);
	assert.ok(verifyReqs[0].tools.includes("persistent_team"), `missing persistent_team in ${verifyReqs[0].tools}`);

	// Premature persistent_finish rejected by real pi.exec (exit 1).
	const rejected = JSON.parse(verifyReqs[1].lastText);
	assert.equal(rejected.accepted, false);
	assert.equal(rejected.status, "active");
	assert.equal(rejected.last_verification.exit_code, 1);
	assert.match(rejected.last_verification.output, /missing ready\.txt/);

	// Round 1 prompt surfaced failure output.
	assert.match(verifyReqs[2].lastText, /Operator verification gate:/);
	assert.match(verifyReqs[2].lastText, /missing ready\.txt/);

	// Second persistent_finish succeeded via real pi.exec (exit 0).
	const accepted = JSON.parse(verifyReqs[4].lastText);
	assert.equal(accepted.accepted, true);
	assert.equal(accepted.status, "done");
	assert.equal(accepted.last_verification.passed, true);
	assert.match(accepted.last_verification.output, /ready\.txt ok/);

	// Real tern-bot omp-persistent-event callback wrote back to SQLite!
	const workers = runTernBot(["worker", "list", "--run", runId]);
	const disp = workers.workers.find(w => w.id === dispatchId);
	assert.ok(disp, `dispatch ${dispatchId} not found`);
	assert.match(disp.progress_note ?? "", /persistent done:/);
	assert.match(disp.progress_note ?? "", /finished \(verified\)/);

	console.log(`PASS: live tern-bot + OMP persistent E2E verified (dispatch=${dispatchId}, note="${disp.progress_note}")`);
} finally {
	server.close();
	try {
		fs.rmSync(tmpDir, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 });
	} catch {
		// Best-effort temp cleanup on Windows.
	}
}
