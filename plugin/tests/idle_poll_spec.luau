--!strict
-- Idle-polling decisions: popout poll lifecycle, agy refresh interval, model clock fingerprints.

local files: { [string]: string } = {}
local dirs: { [string]: boolean } = {}
local write_count = 0
local now_ms = 100000

local function stable_encode(v: any): string
	local t = type(v)
	if t == "table" then
		local parts: { string } = {}
		for k, val in pairs(v) do
			if val ~= nil then
				table.insert(parts, tostring(k) .. "=" .. stable_encode(val))
			end
		end
		table.sort(parts)
		return "{" .. table.concat(parts, ",") .. "}"
	elseif t == "string" then
		return '"' .. string.gsub(v, '"', '\\"') .. '"'
	end
	return tostring(v)
end

local mock_tern = {
	plugin = { data = "/mock" },
	runtime = { os = "windows" },
	getenv = function(k: string)
		if k == "ANTIGRAVITY_APP_DATA_DIR" then
			return "C:/mockhome/.gemini/antigravity-cli"
		end
		if k == "USERPROFILE" or k == "HOME" then
			return "C:/mockhome"
		end
		return nil
	end,
	now = function() return now_ms end,
	timer = function()
		return { cancel = function() end }
	end,
	log = {
		warn = function() end,
		info = function() end,
		error = function() end,
	},
	json = {
		encode = function(v: any)
			return stable_encode(v)
		end,
		decode = function(s: string)
			if s == "__hook__" then
				return { pane = 3, title = "Agy Hook", state = "idle", event = "Stop" }
			end
			if s == "__cmd_open__" then
				return { act = "open_overview", payload = {}, ts = os.time() }
			end
			return {}
		end,
	},
	fs = {
		exists = function(p: string) return files[p] ~= nil or dirs[p] == true end,
		read = function(p: string) return files[p] or "" end,
		write = function(p: string, s: string)
			write_count += 1
			files[p] = s
		end,
		remove = function(p: string) files[p] = nil end,
		mkdir = function(p: string) dirs[p] = true end,
		list = function(p: string)
			local out: { string } = {}
			local prefix = p .. "/"
			for f in pairs(files) do
				if string.sub(f, 1, #prefix) == prefix then
					local rest = string.sub(f, #prefix + 1)
					if not string.find(rest, "/", 1, true) then
						table.insert(out, rest)
					end
				end
			end
			table.sort(out)
			return out
		end,
	},
	kv = {
		get = function() return nil end,
		set = function() end,
	},
}
_G.tern = mock_tern

local popout = require("../lib/popout")
local agy = require("../lib/agy")
local state = require("../lib/state")
local shared = require("../ui/ui_shared")

local passed = 0
local function check(cond: any, msg: string)
	assert(cond, "FAIL: " .. msg)
	passed += 1
end
check(tern == mock_tern, "mock tern is installed")

-- 1. Popout poll lifecycle: never opened -> no poll, no drain
local poll = popout.new_poll_state()
check(popout.poll_boot(poll, false, nil, 1000) == nil, "boot with no popout does not start polling")
local decision = popout.poll_tick(poll, false, nil, 1000, 1000)
check(not decision.drain and not decision.clear_cache and decision.poll_ms == nil, "idle tick does nothing")

-- 1b. Dead-but-active stale state file must not start a loop
poll = popout.new_poll_state()
check(popout.poll_boot(poll, false, { active = true, ts = 1, reload_grace_until = 0 }, 1000) == nil, "stale active file does not start a loop")
check(not poll.known_alive, "stale active file leaves poll idle")

-- 2. Pending start: polls until heartbeat or bounded timeout
poll = popout.new_poll_state()
popout.poll_mark_pending(poll, 1000)
decision = popout.poll_tick(poll, false, nil, 1100, 1001)
check(decision.drain and decision.poll_ms == 100 and not decision.clear_cache, "pending start keeps polling at 100 ms")
decision = popout.poll_tick(poll, true, { active = true }, 1200, 1002)
check(poll.known_alive and decision.drain and decision.poll_ms == 100, "heartbeat promotes pending popout to alive")
decision = popout.poll_tick(poll, false, { active = false }, 1300, 1003)
check(decision.drain and decision.clear_cache and decision.poll_ms == nil and not poll.known_alive, "closed popout does one final drain, clears cache once and stops")
decision = popout.poll_tick(poll, false, nil, 1400, 1004)
check(not decision.drain and not decision.clear_cache and decision.poll_ms == nil, "closed popout stays stopped")

-- 2b. A new pending start keeps polling after the old popout closes
poll = popout.new_poll_state()
check(popout.poll_boot(poll, true, { active = true }, 1000) == 100, "old popout alive")
popout.poll_mark_pending(poll, 1050)
decision = popout.poll_tick(poll, false, { active = false }, 1100, 1001)
check(decision.drain and decision.clear_cache and decision.poll_ms == 100 and not poll.known_alive, "closing old popout keeps polling for pending new start")
decision = popout.poll_tick(poll, false, nil, 1200, 1002)
check(decision.poll_ms == 100 and not decision.clear_cache, "pending new start continues after old close")

-- 2c. A1: alive -> dead with reload grace enters retry window
poll = popout.new_poll_state()
check(popout.poll_boot(poll, true, { active = true }, 1000) == 100, "main sees popout alive before popout unload")
decision = popout.poll_tick(poll, false, { active = false, reload_grace_until = 1005 }, 1100, 1001)
check(
	decision.clear_cache and decision.poll_ms == 100 and poll.retry_until_sec == 1005 and not poll.known_alive,
	"alive to dead with reload grace enters retry window"
)
decision = popout.poll_tick(poll, false, nil, 1200, 1002)
check(decision.poll_ms == 100 and not decision.drain, "reload retry keeps checking")
decision = popout.poll_tick(poll, true, { active = true }, 1300, 1003)
check(poll.known_alive and decision.poll_ms == 100, "resumed popout is rediscovered after reload")

-- 3. Pending start expires after its bounded timeout
poll = popout.new_poll_state()
popout.poll_mark_pending(poll, 1000)
decision = popout.poll_tick(poll, false, nil, 15999, 1001)
check(decision.drain and decision.poll_ms == 100, "pending start still polls just before timeout")
decision = popout.poll_tick(poll, false, nil, 16000, 1002)
check(decision.drain and decision.poll_ms == nil, "pending start stops after timeout")

-- 4. Closed popout final drain still delivers its pending command
poll = popout.new_poll_state()
check(popout.poll_boot(poll, true, { active = true }, 1000) == 100 and poll.known_alive, "boot rediscovers alive popout")
local cmd_file = "/mock/popout-cmds/000000000100_0001.json"
files[cmd_file] = "__cmd_open__"
decision = popout.poll_tick(poll, false, { active = false }, 1100, 1001)
check(decision.drain and decision.clear_cache, "close requests final drain")
local cmds = popout.drain_cmds()
check(#cmds == 1 and cmds[1].act == "open_overview", "final drain delivers dock command pushed before alive=false")
check(files[cmd_file] == nil, "final drain removes delivered command")

-- 5. Popout surviving plugin reload: grace window polls until it heartbeats
poll = popout.new_poll_state()
local boot_delay = popout.poll_boot(poll, false, { active = false, reload_grace_until = 1005 }, 1000)
check(boot_delay == 100 and poll.retry_until_sec == 1005, "boot starts bounded retry while reload grace is active")
decision = popout.poll_tick(poll, false, nil, 1100, 1001)
check(decision.poll_ms == 100 and not decision.drain, "grace retry keeps checking without draining")
decision = popout.poll_tick(poll, true, { active = true }, 1200, 1002)
check(poll.known_alive and decision.poll_ms == 100, "reloaded popout is rediscovered")
check(popout.poll_boot(popout.new_poll_state(), false, { active = false, reload_grace_until = 0 }, 1000) == nil, "expired grace does not poll")
poll = popout.new_poll_state()
check(popout.poll_boot(poll, false, { active = false, reload_grace_until = 1002 }, 1000) == 100, "grace retry starts")
decision = popout.poll_tick(poll, false, nil, 1100, 1003)
check(decision.drain and decision.poll_ms == nil, "grace retry stops after grace expires")

-- 5b. A2/A3: stale heartbeat stops loop, 30 s ensure rediscovers resumed/other-window popout
poll = popout.new_poll_state()
check(popout.poll_boot(poll, true, { active = true }, 1000) == 100, "popout alive before stall")
decision = popout.poll_tick(poll, false, { active = true, ts = 1, reload_grace_until = 0 }, 1100, 1001)
check(decision.clear_cache and decision.poll_ms == nil and not poll.known_alive, "stale heartbeat stops the loop")
local rediscovered = popout.poll_boot(poll, true, { active = true, ts = 1001 }, 1030)
check(rediscovered == 100 and poll.known_alive, "30 s ensure rediscovers resumed popout from another window too")

-- 6. agy refresh gate: idle 12 s, cached agy/hook/scan candidate every tick
local agy_panes: { any } = {}
local agy_tabs: { any } = {}
local agy_agents: { any } = {}
local agy_cx = {
	session = {
		panes = function() return agy_panes end,
		tabs = function() return agy_tabs end,
		focused = function() return 1 end,
		layout = function() return nil end,
		read = function() return { lines = {} } end,
		surface = function() return nil end,
	},
	hosts = { list = function() return {} end, current = function() return nil end },
	sessions = { list = function() return {} end, current = function() return { id = 1 } end },
	agents = { list = function() return agy_agents end },
	db = { open = function() return nil end, query = function() return nil end },
}

agy_panes = { { pane = 1, tab = 1, kind = "terminal", program = "powershell.exe", title = "PowerShell", cwd = "D:/w", at_prompt = true } }
agy_tabs = { { id = 1, session = 1, pane = 1, panes = 1, title = "PowerShell", program = "powershell.exe" } }
agy.refresh(agy_cx)
check(agy.should_refresh(0, 1000), "first agy refresh always runs")
check(not agy.should_refresh(1000, 11999), "idle gate waits until 12 s")
check(agy.should_refresh(1000, 13000), "idle gate refreshes at 12 s")

agy_panes = { { pane = 2, tab = 2, kind = "terminal", program = "agy", title = "agy", cwd = "D:/w", at_prompt = false } }
agy_tabs = { { id = 2, session = 1, pane = 2, panes = 1, title = "agy", program = "agy" } }
agy.refresh(agy_cx)
check(agy.should_refresh(1000, 1001), "fast gate refreshes on the next 2 s tick despite jitter")
check(agy.should_refresh(1000, 1000), "fast gate refreshes even with zero elapsed")

agy_panes = { { pane = 3, tab = 3, kind = "terminal", program = "cmd.exe", title = "cmd", cwd = "D:/w", at_prompt = false } }
agy_tabs = { { id = 3, session = 1, pane = 3, panes = 1, title = "cmd", program = "cmd.exe" } }
files["/mock/agy-panes/3.json"] = "__hook__"
agy.refresh(agy_cx)
check(agy.should_refresh(1000, 1001), "hook file keeps fast gate")

agy_panes = { { pane = 1, tab = 1, kind = "terminal", program = "powershell.exe", title = "PowerShell", cwd = "D:/w", at_prompt = true } }
agy_tabs = { { id = 1, session = 1, pane = 1, panes = 1, title = "PowerShell", program = "powershell.exe" } }
agy.refresh(agy_cx)
check(not agy.should_refresh(1000, 11999), "window returns to 12 s when agy activity is gone")

-- 7. Sidebar fingerprint: same minute equal, next minute differs, other change differs, exact model clock
state.reset_for_test()
local snap = { hosts = {}, sessions = {} }
local function make_bots(opts: { updated_at: number, rtt: number?, chats: { any }?, automations: { any }? }): any
	return {
		daemon_connected = true,
		hosts = { { host_name = "local", host_kind = "local", online = true, enabled = true, rtt_ms = opts.rtt or 5 } },
		bots = {
			{
				id = "b1",
				slug = "bot1",
				name = "Bot 1",
				host_name = "local",
				agent = "omp",
				status = "idle",
				paused = false,
				updated_at = opts.updated_at,
				chats = opts.chats or {},
				workers = {},
			},
		},
		automations = opts.automations or {},
		groups = {},
		connectors = {},
		members = {},
	}
end

local old_bots = make_bots({ updated_at = 100 })
local t0 = os.time()
local sb_model = state.build_sidebar_model(snap, old_bots)
local t1 = os.time()
check(sb_model.now_sec >= t0 and sb_model.now_sec <= t1, "sidebar model keeps exact now_sec")

local function sb_fp_at(model: any, now_sec: number): string?
	model.now_sec = now_sec
	local fp = state.sidebar_fingerprint(model)
	check(model.now_sec == now_sec, "sidebar fingerprint preserves exact now_sec")
	return fp
end

local fp_1000 = sb_fp_at(sb_model, 1000)
local fp_1001 = sb_fp_at(sb_model, 1001)
local fp_1019 = sb_fp_at(sb_model, 1019)
check(type(fp_1000) == "string" and fp_1000 == fp_1001 and fp_1000 == fp_1019, "same-minute now_sec keeps sidebar fingerprint")
local fp_1020 = sb_fp_at(sb_model, 1020)
check(fp_1000 ~= fp_1020, "next minute changes sidebar fingerprint")
sb_model.side = if sb_model.side == "right" then "left" else "right"
local fp_changed = sb_fp_at(sb_model, 1000)
check(fp_changed ~= fp_1000, "other sidebar field change changes fingerprint")

local rtt_a = state.build_sidebar_model(snap, make_bots({ updated_at = 100, rtt = 5 }))
local rtt_b = state.build_sidebar_model(snap, make_bots({ updated_at = 100, rtt = 450 }))
rtt_a.now_sec = 1000
rtt_b.now_sec = 1000
check(state.sidebar_fingerprint(rtt_a) == state.sidebar_fingerprint(rtt_b), "rtt_ms no longer defeats sidebar fingerprint")

check(shared.format_rel_time(1000, 1019) == "vừa xong", "sidebar past label has no seconds unit")
check(shared.format_rel_time(1000, 1060) == "1p trước", "sidebar past label uses minutes")

-- 8. Overview and popout keep exact now_sec as on main
local ov_t0 = os.time()
local ov_model = state.build_overview_model(snap, old_bots)
local ov_t1 = os.time()
check(ov_model.now_sec >= ov_t0 and ov_model.now_sec <= ov_t1, "overview model keeps exact now_sec")

popout.clear_model_cache()
write_count = 0
now_ms = 100000
files["/mock/popout-model.json"] = nil
local pm1 = state.build_overview_model(snap, old_bots)
pm1.now_sec = 1000
local pm2 = state.build_overview_model(snap, old_bots)
pm2.now_sec = 1001
local wrote1 = popout.write_model(pm1, true)
now_ms += 1000
local wrote2 = popout.write_model(pm2, false)
check(wrote1 and wrote2 and write_count == 2, "popout fingerprint stays per-second as on main")

print("ALL " .. tostring(passed) .. " IDLE POLL SPEC CHECKS PASSED")
