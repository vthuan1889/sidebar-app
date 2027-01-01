--!strict
-- Pure unit test suite for `plugin/lib/state.luau` (backward-compat schema,
-- auto-promotion, tabless 10m pause sweep, move/reorder, bot partitioning, attention).

local files: { [string]: string } = {}
local dirs: { [string]: boolean } = {}

local function json_escape(s: string): string
	return '"' .. string.gsub(s, '[%c"\\]', function(c: string)
		if c == '"' then return '\\"' end
		if c == "\\" then return "\\\\" end
		if c == "\n" then return "\\n" end
		if c == "\r" then return "\\r" end
		if c == "\t" then return "\\t" end
		return string.format("\\u%04x", string.byte(c))
	end) .. '"'
end

-- Minimal JSON encoder/decoder mirroring Tern's JSON conversion for mocked tern.
local function mock_json_encode(val: any): string
	local t = type(val)
	if val == nil then
		return "null"
	elseif t == "boolean" then
		return if val then "true" else "false"
	elseif t == "number" then
		return tostring(val)
	elseif t == "string" then
		return json_escape(val)
	elseif t == "table" then
		local n = 0
		local is_array = true
		for k in pairs(val) do
			n += 1
			if type(k) ~= "number" or k < 1 or k ~= math.floor(k) then
				is_array = false
			end
		end
		if is_array and n > 0 then
			for i = 1, n do
				if val[i] == nil then
					is_array = false
					break
				end
			end
		end
		if is_array and n > 0 then
			local parts = {}
			for i = 1, n do
				parts[i] = mock_json_encode(val[i])
			end
			return "[" .. table.concat(parts, ",") .. "]"
		end
		local items = {}
		for k, v in pairs(val) do
			if type(k) == "number" or type(k) == "string" then
				table.insert(items, { tostring(k), v })
			end
		end
		table.sort(items, function(a: any, b: any) return a[1] < b[1] end)
		local parts = {}
		for _, kv in ipairs(items) do
			table.insert(parts, json_escape(kv[1]) .. ":" .. mock_json_encode(kv[2]))
		end
		return "{" .. table.concat(parts, ",") .. "}"
	end
	error("cannot encode " .. t)
end

local function mock_json_decode(s: string): any
	local pos = 1
	local function skip_ws()
		pos = string.find(s, "[^ \t\r\n]", pos) or (#s + 1)
	end
	local parse_value: () -> any
	local function parse_string(): string
		pos += 1
		local out = {}
		while true do
			local c = string.sub(s, pos, pos)
			if c == "" then error("unterminated string") end
			if c == '"' then
				pos += 1
				break
			end
			if c == "\\" then
				local esc = string.sub(s, pos + 1, pos + 1)
				pos += 2
				if esc == '"' or esc == "\\" or esc == "/" then
					table.insert(out, esc)
				elseif esc == "b" then
					table.insert(out, "\b")
				elseif esc == "f" then
					table.insert(out, "\f")
				elseif esc == "n" then
					table.insert(out, "\n")
				elseif esc == "r" then
					table.insert(out, "\r")
				elseif esc == "t" then
					table.insert(out, "\t")
				elseif esc == "u" then
					local hex = string.sub(s, pos, pos + 3)
					pos += 4
					local code = tonumber(hex, 16) :: number
					if code < 0x80 then
						table.insert(out, string.char(code))
					elseif code < 0x800 then
						table.insert(out, string.char(0xC0 + math.floor(code / 0x40), 0x80 + code % 0x40))
					else
						table.insert(out, string.char(
							0xE0 + math.floor(code / 0x1000),
							0x80 + math.floor(code / 0x40) % 0x40,
							0x80 + code % 0x40
						))
					end
				else
					error("bad escape")
				end
			else
				table.insert(out, c)
				pos += 1
			end
		end
		return table.concat(out)
	end
	local function parse_number(): number
		local start = pos
		local _, e = string.find(s, "-?%d+%.?%d*[eE]?[%+%-]?%d*", pos)
		if not e then error("bad number") end
		pos = e + 1
		return tonumber(string.sub(s, start, e)) :: number
	end
	local function parse_array(): { any }
		pos += 1
		local arr = {}
		skip_ws()
		if string.sub(s, pos, pos) == "]" then
			pos += 1
			return arr
		end
		while true do
			skip_ws()
			table.insert(arr, parse_value())
			skip_ws()
			local c = string.sub(s, pos, pos)
			if c == "," then
				pos += 1
			elseif c == "]" then
				pos += 1
				break
			else
				error("bad array")
			end
		end
		return arr
	end
	local function parse_object(): { [string]: any }
		pos += 1
		local obj = {}
		skip_ws()
		if string.sub(s, pos, pos) == "}" then
			pos += 1
			return obj
		end
		while true do
			skip_ws()
			if string.sub(s, pos, pos) ~= '"' then error("bad object key") end
			local k = parse_string()
			skip_ws()
			if string.sub(s, pos, pos) ~= ":" then error("bad colon") end
			pos += 1
			skip_ws()
			local v = parse_value()
			if v ~= nil then
				obj[k] = v
			end
			skip_ws()
			local c = string.sub(s, pos, pos)
			if c == "," then
				pos += 1
			elseif c == "}" then
				pos += 1
				break
			else
				error("bad object")
			end
		end
		return obj
	end
	parse_value = function(): any
		skip_ws()
		local c = string.sub(s, pos, pos)
		if c == "{" then
			return parse_object()
		elseif c == "[" then
			return parse_array()
		elseif c == '"' then
			return parse_string()
		elseif c == "t" then
			pos += 4
			return true
		elseif c == "f" then
			pos += 5
			return false
		elseif c == "n" then
			pos += 4
			return nil
		else
			return parse_number()
		end
	end
	local v = parse_value()
	skip_ws()
	if pos <= #s then error("trailing JSON") end
	return v
end

-- Simple test harness assumes `tern` mock or host runtime
local fake_store: { [string]: any } = {}
local kv_store: { [string]: string } = {}
local kv_get_error = false
local kv_set_error = false
local kv_set_calls = 0
local logs: { string } = {}
local fs_read_error: { [string]: boolean } = {}
local fs_exists_error: { [string]: boolean } = {}

local mock_tern = {
	fs = {
		exists = function(p: string)
			if fs_exists_error[p] then error("exists failed: " .. p) end
			return files[p] ~= nil
		end,
		read = function(p: string)
			if fs_read_error[p] then error("read failed: " .. p) end
			return files[p] or ""
		end,
		write = function(p: string, s: string) files[p] = s end,
		rename = function(a: string, b: string)
			files[b] = files[a]
			files[a] = nil
		end,
		remove = function(p: string) files[p] = nil end,
		mkdir = function(p: string) dirs[p] = true end,
	},
	kv = {
		get = function(key: string)
			if kv_get_error then error("kv read failed") end
			local raw = kv_store[key]
			if raw == nil then return nil end
			return mock_json_decode(raw)
		end,
		set = function(key: string, value: any)
			if kv_set_error then error("kv write failed") end
			if value == nil then
				kv_store[key] = nil
				return
			end
			kv_set_calls += 1
			kv_store[key] = mock_json_encode(value)
		end,
	},
	json = {
		encode = function(v: any)
			fake_store.__last = v
			return mock_json_encode(v)
		end,
		decode = function(s: string)
			-- Return injected fixture when testing load()
			if fake_store[s] ~= nil then return fake_store[s] end
			return mock_json_decode(s)
		end,
	},
	now = function() return 0 end,
	timer = function()
		return { cancel = function() end }
	end,
	log = {
		warn = function(msg: string)
			table.insert(logs, tostring(msg))
		end,
	},
}
_G.tern = mock_tern

local state = require("../lib/state")

local passed = 0
local function check(cond: any, msg: string)
	assert(cond, "FAIL: " .. msg)
	passed += 1
end
check(tern == mock_tern, "mock tern is installed")

-- 1. Backward-compatible schema load + legacy dock_mode="floating" -> auto_hide=true + unknown field preserved
state.reset_for_test()
files["/mock/sidebar_state.json"] = "__legacy__"
fake_store["__legacy__"] = {
	visible = true,
	side = "right",
	dock_mode = "floating",
	width_px = 410,
	groups = { ["local::alpha"] = "review", ["local::bad"] = "invalid_stage" },
	manual_groups = { ["local::alpha"] = true },
	future_field = { keep = true },
}
local p = state.load("/mock")
check(p.side == "right", "side loaded")
check(p.auto_hide == true, "legacy floating maps to auto_hide=true")
check(p.width_px == 410, "width loaded")
check(p.groups["local::alpha"] == "review", "valid stage kept")
check(p.groups["local::bad"] == "todo", "invalid stage normalized to todo")
check(p.future_field and p.future_field.keep == true, "unknown fields preserved")

-- 2. Auto-promotion: new -> todo, working transition -> top of doing, manual respected
state.reset_for_test()
local snap1 = {
	sessions = {
		{ id = 1, name = "a", host_name = "local", host_kind = "local", status = "none", busy = false, tabs = { { id = 10, pos = 1, title = "t", panes = {} } } },
		{ id = 2, name = "b", host_name = "local", host_kind = "local", status = "working", busy = true, tabs = { { id = 20, pos = 1, title = "t", panes = {} } } },
	},
}
state.apply_snapshot(snap1, 1000)
check(state.persisted.groups["local::a"] == "todo", "new idle session assigned todo")
check(state.persisted.groups["local::b"] == "doing", "working session auto-promoted to doing")

state.move_session_to("local::a", "review", 1, snap1, nil)
check(state.persisted.groups["local::a"] == "review", "move_session_to updates group")
check(state.persisted.manual_groups["local::a"] == true, "move_session_to sets manual_groups")

-- 3. Tabless 10m pause sweep
state.reset_for_test()
local snap_tabless = {
	sessions = {
		{ id = 3, name = "empty", host_name = "local", host_kind = "local", status = "working", busy = true, tabs = {} },
	},
}
state.apply_snapshot(snap_tabless, 1000)
check(state.persisted.groups["local::empty"] == "doing", "tabless session starts in doing")
local moved_early = state.sweep_tabless_working(snap_tabless, 1500)
check(not moved_early and state.persisted.groups["local::empty"] == "doing", "not paused before 600s")
local moved_due = state.sweep_tabless_working(snap_tabless, 1601)
check(moved_due and state.persisted.groups["local::empty"] == "paused", "paused after 600s tabless")

-- 4. Bot detection & partitioning (grouped / mixed / hidden)
state.reset_for_test()
local snap_bot = {
	sessions = {
		{ id = 1, name = "dev", host_name = "local", host_kind = "local", status = "none", tabs = { { id = 1, pos = 1, title = "omp", has_agent = true, panes = { { id = 11, is_agent = true, status = "working" } } } } },
		{ id = 2, name = "bot:coder", host_name = "local", host_kind = "local", status = "none", tabs = { { id = 2, pos = 1, title = "omp", has_agent = true, panes = { { id = 22, is_agent = true, status = "waiting" } } } } },
	},
}
state.persisted.bot_session_mode = "grouped"
local pg = state.partitioned_groups(snap_bot, nil)
check(#pg.todo.regular == 1 and #pg.todo.bots == 1, "grouped separates regular and bots")
state.persisted.bot_session_mode = "hidden"
local ph = state.partitioned_groups(snap_bot, nil)
check(#ph.todo.regular == 1 and #ph.todo.bots == 0, "hidden hides bot sessions")
state.persisted.bot_session_mode = "mixed"
local pm = state.partitioned_groups(snap_bot, nil)
check(#pm.todo.regular == 2 and #pm.todo.bots == 0, "mixed merges bot sessions")
check(pm.todo.regular_counts.total == 2 and pm.todo.regular_counts.running == 1 and pm.todo.regular_counts.waiting == 1 and pm.todo.regular_counts.done == 0, "counts split working, waiting, and done")
local done_snap = {
	sessions = {
		{
			id = 9,
			name = "mix",
			host_name = "local",
			host_kind = "local",
			status = "none",
			tabs = {
				{
					id = 90,
					pos = 1,
					title = "mix",
					panes = {
						{ id = 901, is_agent = true, status = "working" },
						{ id = 902, is_agent = true, status = "waiting" },
						{ id = 903, is_agent = true, status = "unread" },
						{ id = 904, is_agent = true, status = "read" },
					},
				},
			},
		},
	},
}
local pd = state.partitioned_groups(done_snap, nil)
local dc = pd.todo.regular_counts
check(dc.total == 4 and dc.running == 1 and dc.waiting == 1 and dc.done == 2 and dc.unread == 1, "counts separate working, waiting, done, and unread")

-- 5. Attention prioritization
local att = state.collect_attention(snap_bot, nil)
check(#att.waiting == 1 and att.waiting[1].detail == "đang chờ", "collect_attention flags passive waiting pane")

-- 6. Bots state persistence, live session enrichment & 3-column partitioning + bots.attention
state.reset_for_test()
check(type(state.persisted.fold_bots) == "table", "fold_bots initialized")
check(type(state.persisted.fold_bot_hosts) == "table", "fold_bot_hosts initialized")
check(type(state.persisted.fold_bot_stages) == "table", "fold_bot_stages initialized")
check(state.persisted.bots_group_by == "status", "bots_group_by defaults to status")
check(state.persisted.bots_hide_empty == false, "bots_hide_empty defaults false")
state.toggle_fold_bot("local/orch", false)
check(state.persisted.fold_bots["local/orch"] == false, "toggle_fold_bot stores explicit false")

local live_snap_bots = {
	hosts = {
		{ id = 1, name = "TT-PC-2", kind = "local", state = "connected" },
	},
	sessions = {
		{
			id = 10,
			name = "bot:reviewer",
			host_name = "TT-PC-2",
			host_kind = "local",
			current = false,
			tabs = {
				{
					id = 100,
					pos = 1,
					title = "Review PR",
					active = false,
					status = "waiting",
					panes = {
						{ id = 1001, is_agent = true, status = "waiting", focused = false },
					},
				},
			},
		},
		{
			id = 20,
			name = "bot:orch",
			host_name = "TT-PC-2",
			host_kind = "local",
			current = true,
			tabs = {
				{
					id = 201,
					pos = 1,
					title = "First Tab",
					active = false,
					status = "read",
					panes = {
						{ id = 2002, is_agent = true, status = "read", focused = false },
					},
				},
				{
					id = 202,
					pos = 2,
					title = "Second Tab",
					active = false,
					status = "unread",
					panes = {
						{ id = 2003, is_agent = true, status = "unread", focused = false },
					},
				},
				{
					id = 200,
					pos = 3,
					title = "Refactor Auth API",
					active = true,
					status = "working",
					panes = {
						{ id = 2001, is_agent = true, status = "working", focused = true },
					},
				},
			},
		},
		{
			id = 30,
			name = "bot:ops",
			host_name = "TT-PC-2",
			host_kind = "local",
			current = false,
			tabs = {
				{
					id = 300,
					pos = 1,
					title = "Ops Chat",
					name = "Ops Custom Name",
					active = false,
					status = "read",
					panes = {
						{ id = 3001, is_agent = true, status = "read", focused = false },
					},
				},
			},
		},
		{
			id = 40,
			name = "bot:empty-shell",
			host_name = "TT-PC-2",
			host_kind = "local",
			current = false,
			tabs = {},
		},
	},
}

local bots_fixture = {
	daemon_connected = true,
	active_workers_total = 0,
	hosts = {
		{ host_name = "TT-PC-2", host_kind = "local", transport = "local", online = true, enabled = true, install_state = "ready" },
		{ host_name = "gpu-box", host_kind = "remote", transport = "ssh", online = false, enabled = true, install_state = "ready" },
	},
	bots = {
		{
			id = "b1", slug = "reviewer", name = "Reviewer", host_name = "TT-PC-2", agent = "agy",
			status = "idle", paused = false, updated_at = 100,
			chats = { { id = "c1", title = "Review PR", tern_session_name = "bot:reviewer", tern_pane_id = 1001, updated_at = 100 } },
			workers = {},
		},
		{
			id = "b2", slug = "orch", name = "Orch", host_name = "TT-PC-2", agent = "omp", role = "orchestrator",
			status = "working", paused = false, updated_at = 200,
			chats = { { id = "c2", title = "New Task Chat", tern_session_name = "bot:orch", tern_pane_id = 2001, updated_at = 200 } },
			workers = {
				{ dispatch_id = "d1", task_id = "t1", title = "Running Task", host_name = "TT-PC-2", agent = "omp", status = "running", started_at = 190 },
				{ dispatch_id = "d2", task_id = "t2", title = "Done Task", host_name = "TT-PC-2", agent = "omp", status = "completed", started_at = 100 },
			},
		},
		{
			id = "b3", slug = "ops", name = "Ops", host_name = "TT-PC-2", agent = "omp",
			status = "idle", paused = false, updated_at = 150,
			chats = { { id = "c3", title = "Ops Chat", tern_session_name = "bot:ops", tern_pane_id = 3001, updated_at = 150 } },
			workers = {},
		},
		{
			id = "b4", slug = "empty-shell", name = "Empty Shell", host_name = "TT-PC-2", agent = "omp",
			status = "idle", paused = false, updated_at = 120,
			chats = { { id = "c4", title = "Old Chat", tern_session_name = "bot:empty-shell", updated_at = 120 } },
			workers = {},
		},
		{
			id = "b5", slug = "paused-bot", name = "Paused Bot", host_name = "TT-PC-2", agent = "omp",
			status = "paused", paused = true, updated_at = 90,
			chats = {}, workers = {},
		},
		{
			id = "b6", slug = "gpu-trainer", name = "GPU Trainer", host_name = "gpu-box", agent = "omp",
			status = "offline", paused = false, updated_at = 80,
			chats = {}, workers = {},
		},
	},
}

local sb_model = state.build_sidebar_model(live_snap_bots, bots_fixture)
local bm = sb_model.bots
check(#bm.status_groups == 4, "4 status groups generated")
check(bm.status_groups[1].id == "working" and bm.status_groups[1].count == 1, "working column has Orch")
check(bm.status_groups[1].bots[1].is_current == true and bm.status_groups[1].bots[1].primary_live_target.pane_id == 2001, "focused working bot enriched")
local orch_tabs = bm.status_groups[1].bots[1].live_tabs
check(#orch_tabs == 3 and orch_tabs[1].tab_id == 201 and orch_tabs[2].tab_id == 202 and orch_tabs[3].tab_id == 200, "live_tabs stay in fixed Tern pos order even when active/working")
check(orch_tabs[3].title == "Refactor Auth API", "live AI Agent tab title overrides generic New Task Chat")
check(#bm.status_groups[1].bots[1].active_workers == 1 and bm.status_groups[1].bots[1].active_workers[1].dispatch_id == "d1", "active_workers excludes completed workers")
check(#bm.status_groups[1].bots[1].workers == 2, "workers retains full list for Command Center")
check(bm.status_groups[2].id == "active" and bm.status_groups[2].count == 2, "active column has Reviewer and Ops")
local rev_bot = bm.status_groups[2].bots[1]
check(rev_bot.slug == "reviewer" and rev_bot.status_col == "active" and rev_bot.live_state == "active" and rev_bot.has_waiting == true and rev_bot.waiting_badge_count == 1 and rev_bot.has_active_work == true, "waiting pane stays in active column with has_waiting=true")
local ops_bot = bm.status_groups[2].bots[2]
check(ops_bot.live_tabs[1].title == "Ops Custom Name" and ops_bot.live_tabs[1].name == "Ops Custom Name", "user tab name always wins")
check(ops_bot.live_state == "active" and ops_bot.has_active_work == false, "idle live bot has_active_work=false")
check(bm.status_groups[3].id == "standby" and bm.status_groups[3].count == 2, "standby column has Empty Shell and Offline")
check(bm.status_groups[3].bots[1].slug == "empty-shell" and bm.status_groups[3].bots[1].has_live_session == false and #bm.status_groups[3].bots[1].live_tabs == 0 and #bm.status_groups[3].bots[1].active_workers == 0, "0-tab shell treated as standby with zero live tabs/workers")
check(bm.status_groups[3].bots[2].slug == "gpu-trainer" and bm.status_groups[3].bots[2].live_state == "offline", "offline sorts last in standby")
check(bm.status_groups[4].id == "paused" and bm.status_groups[4].count == 1, "paused column has Paused Bot")
check(bm.status_groups[4].bots[1].slug == "paused-bot" and bm.status_groups[4].bots[1].status_col == "paused" and bm.status_groups[4].bots[1].live_state == "paused", "paused bot is split into its own column")
check(#bm.attention.waiting == 1 and bm.attention.waiting[1].session_name == "Reviewer" and bm.attention.waiting[1].tab_title == "Review PR" and bm.attention.waiting[1].session_id == 10 and bm.attention.waiting[1].tab_id == 100 and bm.attention.waiting[1].pane_id == 1001 and bm.attention.waiting[1].detail == "đang chờ", "bots.attention.waiting points directly to Reviewer waiting tab/pane")
check(#bm.attention.unread == 1 and bm.attention.unread[1].session_name == "Orch" and bm.attention.unread[1].tab_title == "Second Tab" and bm.attention.unread[1].session_id == 20 and bm.attention.unread[1].tab_id == 202 and bm.attention.unread[1].pane_id == 2003, "bots.attention.unread points directly to Orch unread tab/pane")
check(bm.waiting_bots == 1 and sb_model.bots_summary.waiting == 1, "waiting_bots and bots_summary.waiting match waiting alerts")
check(bm.live_sessions_total == 3, "live_sessions_total counts 3 live bots")
check(sb_model.bots_summary.working_bots == 1 and sb_model.bots_summary.live_sessions == 3, "bots_summary matches live counts")

-- 7. Bot order stays fixed (no jumping on focus / activity) and respects manual reorder_bot
state.reset_for_test()
check(type(state.persisted.bot_order) == "table", "bot_order initialized")
local order_snap = {
	hosts = { { id = 1, name = "TT-PC-2", kind = "local", state = "connected" } },
	sessions = {
		{
			id = 50, name = "bot:ops-a", host_name = "TT-PC-2", host_kind = "local", current = false,
			tabs = { { id = 501, pos = 1, title = "A", active = false, status = "read", panes = { { id = 5001, is_agent = true, status = "read", focused = false } } } },
		},
		{
			id = 51, name = "bot:ops-b", host_name = "TT-PC-2", host_kind = "local", current = true,
			tabs = { { id = 502, pos = 1, title = "B", active = true, status = "read", panes = { { id = 5002, is_agent = true, status = "read", focused = true } } } },
		},
	},
}
local order_bots = {
	daemon_connected = true,
	hosts = { { host_name = "TT-PC-2", host_kind = "local", transport = "local", online = true, enabled = true, install_state = "ready" } },
	bots = {
		{ id = "oa", slug = "ops-a", name = "Ops A", host_name = "TT-PC-2", agent = "omp", status = "idle", paused = false, updated_at = 100, chats = {}, workers = {} },
		{ id = "ob", slug = "ops-b", name = "Ops B", host_name = "TT-PC-2", agent = "omp", status = "idle", paused = false, updated_at = 999, chats = {}, workers = {} },
	},
}
local om1 = state.build_sidebar_model(order_snap, order_bots)
check(om1.bots.status_groups[2].bots[1].slug == "ops-a" and om1.bots.status_groups[2].bots[2].slug == "ops-b", "bots do not jump when ops-b is focused and newer")
state.reorder_bot("TT-PC-2/ops-b", 1, { "TT-PC-2/ops-a", "TT-PC-2/ops-b" }, { "TT-PC-2/ops-a", "TT-PC-2/ops-b" })
check(state.persisted.bot_order["TT-PC-2/ops-b"] == 1 and state.persisted.bot_order["TT-PC-2/ops-a"] == 2, "reorder_bot persists bot_order")
local om2 = state.build_sidebar_model(order_snap, order_bots)
check(om2.bots.status_groups[2].bots[1].slug == "ops-b" and om2.bots.status_groups[2].bots[2].slug == "ops-a", "manual reorder_bot updates rendered order")

-- 8. Passive Tern-native attention: only live waiting panes in Tern snapshot count
state.reset_for_test()
local sync_snap = {
	focused_session = 100,
	focused_pane = 10001,
	hosts = {
		{ id = 1, name = "TT-PC-2", kind = "local", state = "connected" },
	},
	sessions = {
		{
			id = 100,
			name = "bot:alpha",
			host_name = "TT-PC-2",
			host_kind = "local",
			current = true,
			status = "waiting",
			tabs = {
				{
					id = 1000,
					pos = 1,
					title = "Main Tab",
					active = true,
					status = "waiting",
					panes = {
						{ id = 10001, is_agent = true, status = "waiting", focused = true },
					},
				},
				{
					id = 1001,
					pos = 2,
					title = "Bg Tab",
					active = false,
					status = "waiting",
					panes = {
						{ id = 10002, is_agent = true, status = "waiting", focused = false },
					},
				},
			},
		},
		{
			id = 200,
			name = "regular-dev",
			host_name = "TT-PC-2",
			host_kind = "local",
			current = false,
			status = "waiting",
			tabs = {
				{
					id = 2000,
					pos = 1,
					title = "Dev",
					active = false,
					status = "waiting",
					panes = {
						{ id = 20001, is_agent = true, status = "waiting", focused = false },
					},
				},
			},
		},
	},
}
local sync_bots = {
	daemon_connected = true,
	hosts = {
		{ host_name = "TT-PC-2", host_kind = "local", transport = "local", online = true, enabled = true, install_state = "ready" },
	},
	bots = {
		{
			id = "ba", slug = "alpha", name = "Alpha", host_name = "TT-PC-2", agent = "omp",
			status = "idle", paused = false, updated_at = 100,
			chats = { { id = "ca", title = "Main", tern_session_name = "bot:alpha", tern_pane_id = 10001, updated_at = 100 } },
			workers = {},
		},
		{
			id = "bb", slug = "closed-bot", name = "Closed Bot", host_name = "TT-PC-2", agent = "omp",
			status = "idle", paused = false, updated_at = 90,
			chats = {},
			workers = {},
		},
	},
	items = {
		{
			id = 41, uid = "it_alpha_41", bot_ref = "local/alpha", bot_name = "Alpha", host_name = "TT-PC-2",
			status = "waiting", title = "Deploy prod", origin_chat_id = "ca", version = 1,
		},
	},
}

local sync_att = state.collect_attention(sync_snap, sync_bots)
check(#sync_att.live_bot_waiting == 2, "live_bot_waiting includes both bot waiting panes")
check(#sync_att.session_waiting == 1 and sync_att.session_waiting[1].pane_id == 20001, "session_waiting excludes bot panes")
check(#sync_att.waiting == 3, "total attention.waiting contains only live waiting panes")

local sync_sb = state.build_sidebar_model(sync_snap, sync_bots)
local has_stub = false
for _, w in ipairs(sync_sb.bots.attention.waiting) do
	if type(w.key) == "string" and string.sub(w.key, 1, 3) == "bi_" then
		has_stub = true
	end
end
check(not has_stub, "passive attention never emits bi_ fallback stubs")
local alpha_sess_wait = 0
for _, g in ipairs(sync_sb.groups) do
	for _, s in ipairs(g.bots or {}) do
		if s.name == "bot:alpha" then
			alpha_sess_wait = s.waiting_count
		end
	end
end
check(alpha_sess_wait == 2, "Kanban bot:alpha waiting_count reflects only live waiting panes")

-- 8b. DB waiting Work Items do NOT alert, count, or suppress unread bot panes
local unread_dup_snap = {
	focused_session = 200,
	focused_pane = 20001,
	hosts = { { id = 1, name = "TT-PC-2", kind = "local", state = "connected" } },
	sessions = {
		{
			id = 100,
			name = "bot:alpha",
			host_name = "TT-PC-2",
			host_kind = "local",
			current = false,
			status = "unread",
			tabs = {
				{
					id = 1000,
					pos = 1,
					title = "Main Tab",
					active = false,
					status = "unread",
					panes = {
						{ id = 10001, is_agent = true, status = "unread", focused = false },
					},
				},
			},
		},
	},
}
local dup_att = state.collect_attention(unread_dup_snap, sync_bots)
check(#dup_att.waiting == 0, "DB waiting items do not enter attention.waiting")
check(#dup_att.unread == 1, "DB waiting items do not suppress unread pane row")
local dup_sb = state.build_sidebar_model(unread_dup_snap, sync_bots)
check(#dup_sb.bots.attention.unread == 1, "bots.attention.unread keeps unread bot pane even when DB item is waiting")

-- 8c. A bot with only a DB waiting Work Item stays working/idle without waiting badge
state.reset_for_test()
local function learn_bot_fixture(pane_status: string, bot_status: string)
	return {
		snap = {
			hosts = {
				{ id = 1, name = "TT-PC-2", kind = "local", state = "connected" },
				{ id = 5, name = "TTKK1", kind = "remote", state = "connected" },
			},
			sessions = {
				{
					id = 600,
					name = "bot:learn-hoc-lam-phim",
					host_id = 5,
					host_name = "TTKK1",
					host_kind = "remote",
					current = false,
					status = pane_status,
					tabs = {
						{
							id = 6000,
							pos = 1,
							title = "DAOLAO: Build Daoist virtual stage studio",
							active = false,
							status = pane_status,
							panes = {
								{
									id = 6001,
									is_agent = true,
									agent_kind = "agy",
									status = pane_status,
									busy = (pane_status == "working"),
									focused = false,
								},
							},
						},
					},
				},
			},
		},
		bots = {
			daemon_connected = true,
			active_workers_total = 0,
			hosts = {
				{ host_name = "TTKK1", host_kind = "remote", transport = "ssh", online = true, enabled = true, install_state = "ready" },
			},
			bots = {
				{
					id = "b-learn", slug = "learn-hoc-lam-phim", name = "Learn-Học làm Phim",
					host_name = "TTKK1", agent = "agy", status = bot_status, paused = false,
					updated_at = 300,
					chats = {
						{
							id = "chat-home", title = "Learn-Học làm Phim Chat",
							tern_session_name = "bot:learn-hoc-lam-phim", tern_pane_id = 6001,
							status = (if pane_status == "working" then "working" else "open"),
							updated_at = 300,
						},
					},
					workers = {},
				},
			},
			items = {
				{
					id = 4, uid = "it_95088517a5074fb4b84d8d683445293b",
					bot_ref = "TTKK1/learn-hoc-lam-phim", bot_name = "Learn-Học làm Phim",
					host_name = "TTKK1", status = "waiting",
					title = "Phim trường ảo Đạo Lão: Ải Hàm Cốc",
					origin_chat_id = "chat-home", version = 4,
				},
			},
		},
	}
end

local working_case = learn_bot_fixture("working", "working")
local wb_att = state.collect_attention(working_case.snap, working_case.bots)
check(#wb_att.waiting == 0, "working pane with DB waiting item emits no waiting attention")
local wb_model = state.build_sidebar_model(working_case.snap, working_case.bots)
local wb_bot: any = nil
for _, b in ipairs(wb_model.bots.bots or {}) do
	if b.slug == "learn-hoc-lam-phim" then wb_bot = b end
end
check(
	wb_bot ~= nil and wb_bot.status_col == "working" and wb_bot.has_waiting == false
		and wb_bot.waiting_badge_count == 0,
	"working bot with DB item keeps working state without waiting badge"
)
check(
	wb_model.bots.waiting_bots == 0 and wb_model.bots.waiting_total == 0
		and wb_model.bots_summary.waiting == 0,
	"DB item is never counted as a waiting bot or total"
)
local wb_sess_wait: any = nil
for _, g in ipairs(wb_model.groups or {}) do
	for _, s in ipairs(g.bots or {}) do
		if s.name == "bot:learn-hoc-lam-phim" then wb_sess_wait = s.waiting_count end
	end
end
check(wb_sess_wait == 0, "DB item does not add a waiting count on the Kanban bot session")

local settled_case = learn_bot_fixture("unread", "idle")
local st_att = state.collect_attention(settled_case.snap, settled_case.bots)
check(#st_att.waiting == 0 and #st_att.unread == 1, "settled unread pane stays unread even with DB waiting item")
local st_model = state.build_sidebar_model(settled_case.snap, settled_case.bots)
local st_bot: any = nil
for _, b in ipairs(st_model.bots.bots or {}) do
	if b.slug == "learn-hoc-lam-phim" then st_bot = b end
end
check(
	st_bot ~= nil and st_bot.has_waiting == false and st_bot.waiting_badge_count == 0
		and st_model.bots_summary.waiting == 0,
	"settled unread bot with DB item stays unread without waiting badge"
)

-- 9. A live tab bound to one bot's chat must not also match a same-slug bot on another host
state.reset_for_test()
local shared_slug_snap = {
	hosts = {
		{ id = 1, name = "TT-PC-2", kind = "local", state = "connected" },
	},
	sessions = {
		{
			id = 500,
			name = "bot:kkworkspace",
			host_name = "TT-PC-2",
			host_kind = "local",
			current = false,
			tabs = {
				{
					id = 5000,
					pos = 1,
					title = "KKVID: Check KKVideo control on TTKK1",
					active = false,
					status = "unread",
					panes = { { id = 5001, is_agent = true, status = "unread", focused = false } },
				},
				{
					id = 5002,
					pos = 2,
					title = "KKV: Debug KKVideo upload",
					active = false,
					status = "unread",
					panes = { { id = 5003, is_agent = true, status = "unread", focused = false } },
				},
			},
		},
	},
}
local shared_slug_bots = {
	daemon_connected = true,
	active_workers_total = 0,
	hosts = {
		{ host_name = "TT-PC-2", host_kind = "local", transport = "local", online = true, enabled = true, install_state = "ready" },
		{ host_name = "devmain", host_kind = "remote", transport = "relay", online = true, enabled = true, install_state = "ready" },
	},
	bots = {
		{
			id = "b-local", slug = "kkworkspace", name = "KKworkspace", host_name = "TT-PC-2", agent = "omp",
			status = "paused", paused = true, updated_at = 100,
			chats = { { id = "c-local", title = "KKworkspace Chat", tern_session_name = "bot:kkworkspace", updated_at = 100 } },
			workers = {},
		},
		{
			id = "b-dev", slug = "kkworkspace", name = "KKworkspace", host_name = "devmain", agent = "omp",
			status = "idle", paused = false, updated_at = 200,
			chats = {
				{ id = "c-dev-1", title = "KKworkspace Chat", tern_session_name = "bot:kkworkspace", tern_pane_id = 5001, updated_at = 200 },
				{ id = "c-dev-2", title = "New Task Chat", tern_session_name = "bot:kkworkspace", tern_pane_id = 5003, updated_at = 210 },
			},
			workers = {},
		},
	},
}
local shared_model = state.build_sidebar_model(shared_slug_snap, shared_slug_bots)
local local_bot, dev_bot = nil, nil
local seen_tab_ids: { [number]: number } = {}
local dup_tab_ids: { number } = {}
for _, grp in ipairs(shared_model.bots.status_groups) do
	for _, b in ipairs(grp.bots) do
		if b.host_name == "TT-PC-2" and b.slug == "kkworkspace" then
			local_bot = b
		elseif b.host_name == "devmain" and b.slug == "kkworkspace" then
			dev_bot = b
		end
		for _, t in ipairs(b.live_tabs or {}) do
			if seen_tab_ids[t.tab_id] then
				table.insert(dup_tab_ids, t.tab_id)
			end
			seen_tab_ids[t.tab_id] = b.bot_ref
		end
	end
end
check(local_bot ~= nil and dev_bot ~= nil, "same-slug bots on two hosts both appear")
check(#local_bot.live_tabs == 0 and local_bot.has_live_session == false, "local same-slug bot does not claim a tab bound to the remote bot's chat")
check(#dev_bot.live_tabs == 2 and dev_bot.live_tabs[1].tab_id == 5000 and dev_bot.live_tabs[2].tab_id == 5002, "devmain bot keeps its bound live tabs")
check(#dup_tab_ids == 0, "no live tab is rendered under two bots")
check(dev_bot.primary_live_target.pane_id == 5001, "bound tab remains the bot's primary focus target")

-- 10. build_bot_index reads host_name, chat tern_session_name, worker tern_session_name; offline overrides paused live_state
state.reset_for_test()
local idx_bots = {
	bots = {
		{
			id = "bi1", slug = "alpha", name = "Alpha", host_name = "devmain", agent = "omp",
			status = "offline", paused = true, updated_at = 100,
			chats = { { id = "ci1", tern_session_name = "custom:alpha-chat" } },
			workers = { { dispatch_id = "wi1", host_name = "TTKK1", tern_session_name = "orch:run-9" } },
		},
	},
}
check(state.is_bot_session({ host_name = "devmain", host_kind = "remote", name = "custom:alpha-chat" }, idx_bots) == true, "is_bot_session matches chat tern_session_name")
check(state.is_bot_session({ host_name = "TTKK1", host_kind = "remote", name = "orch:run-9" }, idx_bots) == true, "is_bot_session matches worker tern_session_name")
local off_paused_model = state.build_sidebar_model({ hosts = {}, sessions = {} }, idx_bots)
check(off_paused_model.bots.bots[1].live_state == "offline", "paused bot on offline host exposes live_state=offline")
check(off_paused_model.bots.bots[1].status_col == "paused", "paused bot on offline host stays in paused column")

-- 11. PAUSED sessions auto-sort ignores negative session_order: Bot -> local-first Host -> Dept -> Name; Regular after bots
state.reset_for_test()
state.set_office_depts_for_test({
	version = 1,
	departments = {
		{ id = "eng", name = "Phòng Kỹ Thuật", color = "#3b82f6", order = 1 },
		{ id = "studio", name = "Xưởng Phim 3D", color = "#f59e0b", order = 2 },
		{ id = "ops", name = "Phòng Core & Hạ Tầng", color = "#10b981", order = 3 },
		{ id = "rnd", name = "Phòng R-D", color = "#8b5cf6", order = 4 },
	},
	placements = {
		["TT-PC-2/kkworkspace"] = "eng",
		["TT-PC-2/video-hoi-an"] = "studio",
		["local/core-config"] = "ops",
		["TT-PC-2/tro-ly"] = "rnd",
		["devmain/kkworkspace"] = "eng",
		["devmain/learn3d"] = "studio",
		["TTKK1/kkvideo"] = "eng",
	},
})
state.persisted.bot_session_mode = "mixed"
state.persisted.groups = {
	["TTKK1::KKVideo"] = "paused",
	["TT-PC-2::KKAgent"] = "paused",
	["devmain::bot:learn3d"] = "paused",
	["TT-PC-2::bot:tro-ly"] = "paused",
	["TT-PC-2::bot:core-config"] = "paused",
	["TTKK1::bot:kkvideo"] = "paused",
	["devmain::bot:kkworkspace"] = "paused",
	["TT-PC-2::bot:video-hoi-an"] = "paused",
	["TT-PC-2::bot:kkworkspace"] = "paused",
}
state.persisted.session_order = {
	["TTKK1::KKVideo"] = -99,
	["devmain::bot:learn3d"] = -90,
	["TT-PC-2::bot:tro-ly"] = -80,
	["TT-PC-2::bot:kkworkspace"] = 10,
}
local paused_snap = {
	hosts = {
		{ id = 1, name = "TT-PC-2", kind = "local", state = "connected" },
		{ id = 2, name = "devmain", kind = "remote", state = "connected" },
		{ id = 3, name = "TTKK1", kind = "remote", state = "connected" },
	},
	sessions = {
		{ id = 1, host_id = 3, host_name = "TTKK1", host_kind = "remote", name = "KKVideo", tabs = {} },
		{ id = 2, host_id = 1, host_name = "TT-PC-2", host_kind = "local", name = "KKAgent", tabs = {} },
		{ id = 3, host_id = 2, host_name = "devmain", host_kind = "remote", name = "bot:learn3d", tabs = {} },
		{ id = 4, host_id = 1, host_name = "TT-PC-2", host_kind = "local", name = "bot:tro-ly", tabs = {} },
		{ id = 5, host_id = 1, host_name = "TT-PC-2", host_kind = "local", name = "bot:core-config", tabs = {} },
		{ id = 6, host_id = 3, host_name = "TTKK1", host_kind = "remote", name = "bot:kkvideo", tabs = {} },
		{ id = 7, host_id = 2, host_name = "devmain", host_kind = "remote", name = "bot:kkworkspace", tabs = {} },
		{ id = 8, host_id = 1, host_name = "TT-PC-2", host_kind = "local", name = "bot:video-hoi-an", tabs = {} },
		{ id = 9, host_id = 1, host_name = "TT-PC-2", host_kind = "local", name = "bot:kkworkspace", tabs = {} },
	},
}
local p_model = state.build_sidebar_model(paused_snap, { hosts = {}, bots = {} })
local p_reg = nil
for _, grp in ipairs(p_model.groups) do
	if grp.id == "paused" then
		p_reg = grp.regular
		break
	end
end
check(p_reg ~= nil and #p_reg == 9, "paused group has all 9 test sessions")
local got_order: { string } = {}
for _, it in ipairs(p_reg) do
	table.insert(got_order, it.skey)
end
local exp_order = {
	"TT-PC-2::bot:kkworkspace",
	"TT-PC-2::bot:video-hoi-an",
	"TT-PC-2::bot:core-config",
	"TT-PC-2::bot:tro-ly",
	"devmain::bot:kkworkspace",
	"devmain::bot:learn3d",
	"TTKK1::bot:kkvideo",
	"TT-PC-2::KKAgent",
	"TTKK1::KKVideo",
}
for i, ek in ipairs(exp_order) do
	check(got_order[i] == ek, "paused order[" .. tostring(i) .. "] = " .. tostring(got_order[i]) .. " expected " .. ek)
end
check(p_reg[3].dept_id == "ops", "local/core-config alias resolves TT-PC-2::bot:core-config to ops")

-- 12. STANDBY and TẠM DỪNG bots ignore bot_order and sort local-first Host -> Dept -> Name; working still honors bot_order
state.persisted.bot_order = {
	["TTKK1/kkvideo"] = 1,
	["devmain/learn3d"] = 2,
	["TT-PC-2/kkworkspace"] = 99,
	["devmain/w-b"] = 1,
	["TT-PC-2/w-a"] = 2,
}
local sort_bots_fixture = {
	hosts = {
		{ host_name = "TT-PC-2", host_kind = "local", online = true, enabled = true },
		{ host_name = "devmain", host_kind = "remote", online = true, enabled = true },
		{ host_name = "TTKK1", host_kind = "remote", online = true, enabled = true },
	},
	bots = {
		{ id = "sb1", slug = "kkvideo", name = "KKVideo", host_name = "TTKK1", status = "idle", paused = false, chats = {}, workers = {} },
		{ id = "sb2", slug = "learn3d", name = "Learn3D", host_name = "devmain", status = "idle", paused = false, chats = {}, workers = {} },
		{ id = "sb3", slug = "kkworkspace", name = "KKworkspace", host_name = "TT-PC-2", status = "idle", paused = false, chats = {}, workers = {} },
		{ id = "sb4", slug = "kkworkspace", name = "KKworkspace", host_name = "devmain", status = "idle", paused = false, chats = {}, workers = {} },
		{ id = "pb1", slug = "z-bot", name = "ZBot", host_name = "TTKK1", status = "paused", paused = true, chats = {}, workers = {} },
		{ id = "pb2", slug = "a-bot", name = "ABot", host_name = "TT-PC-2", status = "paused", paused = true, chats = {}, workers = {} },
		{ id = "wb1", slug = "w-a", name = "WA", host_name = "TT-PC-2", status = "working", paused = false, chats = {}, workers = {} },
		{ id = "wb2", slug = "w-b", name = "WB", host_name = "devmain", status = "working", paused = false, chats = {}, workers = {} },
	},
}
local b_model = state.build_sidebar_model({ hosts = {}, sessions = {} }, sort_bots_fixture)
local sb_col, pb_col, wk_col = nil, nil, nil
for _, col in ipairs(b_model.bots.status_groups) do
	if col.id == "standby" then
		sb_col = col.bots
	elseif col.id == "paused" then
		pb_col = col.bots
	elseif col.id == "working" then
		wk_col = col.bots
	end
end
check(sb_col[1].bot_ref == "TT-PC-2/kkworkspace", "standby sorts local host first despite bot_order")
check(sb_col[2].bot_ref == "devmain/kkworkspace", "standby sorts devmain eng before devmain studio")
check(sb_col[3].bot_ref == "devmain/learn3d", "standby sorts devmain studio after eng")
check(sb_col[4].bot_ref == "TTKK1/kkvideo", "standby sorts TTKK1 after devmain")
check(pb_col[1].bot_ref == "TT-PC-2/a-bot" and pb_col[2].bot_ref == "TTKK1/z-bot", "paused bots sort local host first")
check(wk_col[1].bot_ref == "devmain/w-b" and wk_col[2].bot_ref == "TT-PC-2/w-a", "working bots still honor bot_order")

-- 13. Bot home_dir & working_dirs propagate to both Bots model and Sessions model (live + dormant + fallback)
local wd_bots_fixture = {
	hosts = {
		{ host_name = "TT-PC-2", host_kind = "local", online = true, enabled = true },
		{ host_name = "TTKK1", host_kind = "remote", online = true, enabled = true },
	},
	bots = {
		{
			id = "wd1",
			slug = "alpha",
			name = "Alpha",
			host_name = "TT-PC-2",
			status = "idle",
			paused = false,
			home_dir = "C:\\Users\\thuan\\.tern-bots\\bots\\alpha",
			working_dirs = { "D:\\Work\\repo-a", "  ", "D:\\Work\\repo-b" },
			chats = {},
			workers = {},
		},
		{
			id = "wd2",
			slug = "legacy",
			name = "Legacy",
			host_name = "TTKK1",
			status = "idle",
			paused = false,
			chats = {},
			workers = {},
		},
	},
}
local wd_live_snap = {
	hosts = {
		{ id = 0, name = "TT-PC-2", kind = "local", state = "connected" },
		{ id = 5, name = "TTKK1", kind = "remote", state = "connected" },
	},
	sessions = {
		{
			id = 10,
			name = "bot:alpha",
			host_id = 0,
			host_name = "TT-PC-2",
			host_kind = "local",
			host_state = "connected",
			last_cwd = "C:\\Users\\thuan\\.tern-bots\\bots\\alpha",
			tabs = { { id = 101, pos = 1, panes = { { id = 1001, kind = "agent", cwd = "C:\\Users\\thuan\\.tern-bots\\bots\\alpha" } } } },
		},
		{
			id = 20,
			name = "bot:legacy",
			host_id = 5,
			host_name = "TTKK1",
			host_kind = "remote",
			host_state = "connected",
			last_cwd = "C:\\Users\\thuanvo\\.tern-bots\\bots\\legacy",
			tabs = { { id = 201, pos = 1, panes = { { id = 2001, kind = "agent", cwd = "C:\\Users\\thuanvo\\.tern-bots\\bots\\legacy" } } } },
		},
	},
}
state.persisted.saved_sessions["TT-PC-2::bot:alpha-dormant"] = nil
local wd_model = state.build_sidebar_model(wd_live_snap, wd_bots_fixture)
local wd_bot_alpha, wd_bot_legacy = nil, nil
for _, col in ipairs(wd_model.bots.status_groups) do
	for _, b in ipairs(col.bots) do
		if b.bot_ref == "TT-PC-2/alpha" then
			wd_bot_alpha = b
		elseif b.bot_ref == "TTKK1/legacy" then
			wd_bot_legacy = b
		end
	end
end
check(wd_bot_alpha ~= nil and wd_bot_alpha.home_dir == "C:\\Users\\thuan\\.tern-bots\\bots\\alpha", "bot alpha preserves home_dir")
check(wd_bot_alpha ~= nil and #wd_bot_alpha.working_dirs == 2 and wd_bot_alpha.working_dirs[1] == "D:\\Work\\repo-a" and wd_bot_alpha.working_dirs[2] == "D:\\Work\\repo-b", "bot alpha sanitizes working_dirs")
check(wd_bot_legacy ~= nil and wd_bot_legacy.home_dir == "C:\\Users\\thuanvo\\.tern-bots\\bots\\legacy", "legacy bot falls back home_dir from live session last_cwd")

local wd_sess_alpha, wd_sess_legacy = nil, nil
for _, g in ipairs(wd_model.groups) do
	for _, s in ipairs(g.bots) do
		if s.skey == "TT-PC-2::bot:alpha" then
			wd_sess_alpha = s
		elseif s.skey == "TTKK1::bot:legacy" then
			wd_sess_legacy = s
		end
	end
	for _, s in ipairs(g.regular) do
		if s.skey == "TT-PC-2::bot:alpha" then
			wd_sess_alpha = s
		elseif s.skey == "TTKK1::bot:legacy" then
			wd_sess_legacy = s
		end
	end
end
check(wd_sess_alpha ~= nil and wd_sess_alpha.bot_home_dir == "C:\\Users\\thuan\\.tern-bots\\bots\\alpha", "session alpha receives bot_home_dir")
check(wd_sess_alpha ~= nil and #wd_sess_alpha.working_dirs == 2 and wd_sess_alpha.working_dirs[2] == "D:\\Work\\repo-b", "session alpha receives working_dirs")
check(wd_sess_legacy ~= nil and wd_sess_legacy.bot_home_dir == "C:\\Users\\thuanvo\\.tern-bots\\bots\\legacy", "session legacy falls back bot_home_dir from last_cwd")

-- Dormant bot session matching via bot_ref
state.persisted.saved_sessions["TT-PC-2::bot:alpha"] = { name = "bot:alpha", host_name = "TT-PC-2", stage = "paused", is_bot = true, last_cwd = "" }
local wd_dormant_model = state.build_sidebar_model({ hosts = {}, sessions = {} }, wd_bots_fixture)
local wd_dorm_alpha = nil
for _, g in ipairs(wd_dormant_model.groups) do
	for _, s in ipairs(g.bots) do
		if s.skey == "TT-PC-2::bot:alpha" then
			wd_dorm_alpha = s
		end
	end
	for _, s in ipairs(g.regular) do
		if s.skey == "TT-PC-2::bot:alpha" then
			wd_dorm_alpha = s
		end
	end
end
check(wd_dorm_alpha ~= nil and wd_dorm_alpha.bot_home_dir == "C:\\Users\\thuan\\.tern-bots\\bots\\alpha", "dormant bot session receives bot_home_dir")
check(wd_dorm_alpha ~= nil and #wd_dorm_alpha.working_dirs == 2, "dormant bot session receives working_dirs")

-- 14. best_session_cwd ignores focused files/file blocks and prefers bot home on bot sessions
local s14_snap = {
	hosts = {
		{ id = 5, name = "TTKK1", kind = "remote", state = "connected" },
	},
	sessions = {
		{
			id = 42,
			name = "bot:studio-series-bible",
			host_id = 5,
			host_name = "TTKK1",
			host_kind = "remote",
			host_state = "connected",
			tabs = {
				{
					id = 420,
					pos = 1,
					panes = {
						{ id = 4201, kind = "agent", focused = false, cwd = "C:\\Users\\thuanvo\\.tern-bots\\bots\\studio-series-bible" },
						{ id = 4202, kind = "files", focused = true, cwd = "D:\\Developer\\Studio\\duong-xua-may-trang-productions\\sets" },
					},
				},
			},
		},
	},
}
local s14_bots = {
	hosts = {
		{ host_name = "TTKK1", host_kind = "remote", online = true, enabled = true },
	},
	bots = {
		{
			id = "b14",
			slug = "studio-series-bible",
			name = "Studio-series bible",
			host_name = "TTKK1",
			status = "idle",
			paused = false,
			home_dir = "C:\\Users\\thuanvo\\.tern-bots\\bots\\studio-series-bible",
			working_dirs = { "D:\\Developer\\Studio\\sattapanni-stage" },
			chats = {},
			workers = {},
		},
	},
}
state.apply_snapshot(s14_snap, 1000)
local saved_s14 = state.persisted.saved_sessions["TTKK1::bot:studio-series-bible"]
check(saved_s14 ~= nil and saved_s14.last_cwd == "C:\\Users\\thuanvo\\.tern-bots\\bots\\studio-series-bible", "best_session_cwd skips focused files block and saves bot home")
local s14_model = state.build_sidebar_model(s14_snap, s14_bots)
local s14_sess = nil
for _, g in ipairs(s14_model.groups) do
	for _, s in ipairs(g.bots) do
		if s.skey == "TTKK1::bot:studio-series-bible" then s14_sess = s end
	end
	for _, s in ipairs(g.regular) do
		if s.skey == "TTKK1::bot:studio-series-bible" then s14_sess = s end
	end
end
check(s14_sess ~= nil and s14_sess.bot_home_dir == "C:\\Users\\thuanvo\\.tern-bots\\bots\\studio-series-bible", "s14 session exposes authoritative bot_home_dir")

-- 15. Background `hl:*` headless sessions stay hidden from kanban/saved/attention/live_tabs while headless_pane_id is preserved
state.reset_for_test()
local s15_snap = {
	hosts = {
		{ id = 1, name = "TT-PC-2", kind = "local", state = "connected" },
	},
	sessions = {
		{
			id = 90,
			name = "hl:kkworkspace",
			host_id = 1,
			host_name = "TT-PC-2",
			host_kind = "local",
			status = "waiting",
			busy = true,
			tabs = {
				{
					id = 900,
					pos = 1,
					title = "chat:hl_chat_1",
					panes = {
						{ id = 9001, is_agent = true, agent_kind = "omp", status = "waiting", busy = true, focused = false },
					},
				},
			},
		},
		{
			id = 91,
			name = "Regular",
			host_id = 1,
			host_name = "TT-PC-2",
			host_kind = "local",
			status = "none",
			busy = false,
			tabs = {
				{ id = 910, pos = 1, title = "Shell", panes = { { id = 9101, kind = "terminal", focused = true } } },
			},
		},
	},
}
local s15_bots = {
	daemon_connected = true,
	hosts = {
		{ host_name = "TT-PC-2", host_kind = "local", transport = "local", online = true, enabled = true, install_state = "ready" },
	},
	bots = {
		{
			id = "b15",
			slug = "kkworkspace",
			name = "KKWorkspace",
			host_name = "TT-PC-2",
			agent = "omp",
			status = "working",
			paused = false,
			updated_at = 500,
			chats = {
				{
					id = "hl_chat_1",
					kind = "thread",
					title = "Daily Check",
					agent = "omp",
					status = "working",
					headless_state = "running",
					headless_pid = 12345,
					headless_pane_id = 9001,
					headless_started_at = 400,
					updated_at = 500,
				},
			},
			workers = {},
		},
	},
}
state.apply_snapshot(s15_snap, 2000)
local s15_all = state.all_sessions(s15_snap, 2000)
check(#s15_all == 1 and s15_all[1].name == "Regular", "all_sessions excludes hl:* background sessions")
check(state.persisted.saved_sessions["TT-PC-2::hl:kkworkspace"] == nil, "apply_snapshot does not persist hl:* sessions")
local s15_att = state.collect_attention(s15_snap, s15_bots)
check(#s15_att.waiting == 0, "collect_attention excludes hl:* waiting panes from regular session alerts")
local s15_groups = state.partitioned_groups(s15_snap, s15_bots)
local found_hl_group = false
for _, g in pairs(s15_groups) do
	for _, s in ipairs(g.regular) do if s.info.name == "hl:kkworkspace" then found_hl_group = true end end
	for _, s in ipairs(g.bots) do if s.info.name == "hl:kkworkspace" then found_hl_group = true end end
end
check(not found_hl_group, "partitioned_groups excludes hl:* sessions")
local s15_model = state.build_sidebar_model(s15_snap, s15_bots)
local s15_bot = s15_model.bots.status_groups[1].bots[1]
check(s15_bot ~= nil and #s15_bot.live_tabs == 0, "hl:* pane is not projected into bot live_tabs")
check(s15_bot ~= nil and #s15_bot.headless_running == 1 and s15_bot.headless_running[1].headless_pane_id == 9001, "headless_running preserves headless_pane_id")

-- 16. sanitize_working_dirs prunes subfolders, bare roots, and bot_home children across Bots & Sessions models
local function same_list(a: { string }, b: { string }): boolean
	if #a ~= #b then
		return false
	end
	for i = 1, #a do
		if a[i] ~= b[i] then
			return false
		end
	end
	return true
end

check(
	same_list(
		state.sanitize_working_dirs({
			"D:\\Work\\repo",
			"D:\\Work\\repo\\src",
			"D:\\Work\\repo\\src\\nested",
		}),
		{ "D:\\Work\\repo" }
	),
	"sanitize_working_dirs parent-first collapses nested subfolders"
)
check(
	same_list(
		state.sanitize_working_dirs({
			"D:\\Work\\repo\\src\\nested",
			"D:\\Work\\repo-v2",
			"D:\\Work\\repo",
		}),
		{ "D:\\Work\\repo-v2", "D:\\Work\\repo" }
	),
	"sanitize_working_dirs child-first keeps sibling prefix and preserves order"
)
check(
	same_list(
		state.sanitize_working_dirs({
			"D:\\Developer\\Studio\\Libraries",
			"D:\\Developer\\Studio",
			"D:\\",
			"D:\\Developer\\Studio\\Libraries\\_catalog\\stages",
		}),
		{ "D:\\Developer\\Studio" }
	),
	"sanitize_working_dirs studio-producer pattern collapses to main folder"
)
check(
	same_list(
		state.sanitize_working_dirs({
			"D:\\Developer\\Studio\\loi-co-nhan-productions",
			"D:\\Developer\\Studio\\dao-duc-kinh-productions",
			"D:\\Developer\\Studio\\dao-lao-stage",
			"D:\\Developer\\Studio\\loi-co-nhan-productions\\video\\loi-co-nhan",
			"D:\\Developer\\Studio\\loi-co-nhan-productions\\video\\intro-chung",
			"D:\\Developer\\Studio\\loi-co-nhan-productions\\video\\outro-chung",
		}),
		{
			"D:\\Developer\\Studio\\loi-co-nhan-productions",
			"D:\\Developer\\Studio\\dao-duc-kinh-productions",
			"D:\\Developer\\Studio\\dao-lao-stage",
		}
	),
	"sanitize_working_dirs video-channel-loi-co-nhan pattern drops video subfolders"
)
check(
	same_list(
		state.sanitize_working_dirs({
			"D:\\Work\\app",
			"D:\\Work\\app-v2",
			"C:\\",
			"/",
		}),
		{ "D:\\Work\\app", "D:\\Work\\app-v2" }
	),
	"sanitize_working_dirs preserves sibling prefix dirs and drops bare roots"
)
check(
	same_list(
		state.sanitize_working_dirs({
			"C:\\Users\\thuan\\.tern-bots\\bots\\alpha",
			"C:\\Users\\thuan\\.tern-bots\\bots\\alpha\\skills",
			"D:\\Work\\proj",
		}, "C:\\Users\\thuan\\.tern-bots\\bots\\alpha"),
		{ "D:\\Work\\proj" }
	),
	"sanitize_working_dirs excludes bot home and bot home subfolders"
)
check(
	same_list(
		state.sanitize_working_dirs({
			"/home/user/repo",
			"/home/user/repo/sub",
			"/home/user/Repo/sub",
		}),
		{ "/home/user/repo", "/home/user/Repo/sub" }
	),
	"sanitize_working_dirs keeps POSIX paths case-sensitive"
)
check(
	same_list(
		state.sanitize_working_dirs({
			"d:/Work/App/sub",
			"D:\\work\\app",
			"D:\\work\\app-v2",
		}),
		{ "D:\\work\\app", "D:\\work\\app-v2" }
	),
	"sanitize_working_dirs compares Windows paths case-insensitively across slash styles"
)

-- End-to-end build_sidebar_model propagation (Bots + Sessions)
state.reset_for_test()
local s16_bots = {
	hosts = { { host_name = "TTKK1", host_kind = "remote", online = true, enabled = true } },
	bots = {
		{
			id = "s16b",
			slug = "studio-producer",
			name = "Studio Producer",
			host_name = "TTKK1",
			status = "idle",
			paused = false,
			home_dir = "C:\\Users\\thuanvo\\.tern-bots\\bots\\studio-producer",
			working_dirs = {
				"D:\\Developer\\Studio\\Libraries",
				"D:\\Developer\\Studio",
				"D:\\",
				"D:\\Developer\\Studio\\Libraries\\_catalog\\stages",
				"C:\\Users\\thuanvo\\.tern-bots\\bots\\studio-producer\\skills",
			},
			chats = {},
			workers = {},
		},
	},
}
local s16_snap = {
	hosts = { { id = 5, name = "TTKK1", kind = "remote", state = "connected" } },
	sessions = {
		{
			id = 160,
			name = "bot:studio-producer",
			host_id = 5,
			host_name = "TTKK1",
			host_kind = "remote",
			host_state = "connected",
			last_cwd = "C:\\Users\\thuanvo\\.tern-bots\\bots\\studio-producer",
			tabs = { { id = 161, pos = 1, panes = { { id = 1601, kind = "agent", cwd = "C:\\Users\\thuanvo\\.tern-bots\\bots\\studio-producer" } } } },
		},
	},
}
local s16_model = state.build_sidebar_model(s16_snap, s16_bots)
local s16_bot, s16_sess = nil, nil
for _, col in ipairs(s16_model.bots.status_groups) do
	for _, b in ipairs(col.bots) do
		if b.bot_ref == "TTKK1/studio-producer" then s16_bot = b end
	end
end
for _, g in ipairs(s16_model.groups) do
	for _, s in ipairs(g.bots) do
		if s.skey == "TTKK1::bot:studio-producer" then s16_sess = s end
	end
	for _, s in ipairs(g.regular) do
		if s.skey == "TTKK1::bot:studio-producer" then s16_sess = s end
	end
end
check(s16_bot ~= nil and same_list(s16_bot.working_dirs, { "D:\\Developer\\Studio" }), "s16 bot model exposes only main working dir")
check(s16_sess ~= nil and same_list(s16_sess.working_dirs, { "D:\\Developer\\Studio" }), "s16 session model exposes only main working dir")

-- 17. Placeholder "New Task Chat" tab names fall back to live pane titles everywhere while real custom/item names persist
state.reset_for_test()
check(state.is_generic_chat_title("New Task Chat") == true, "is_generic_chat_title matches New Task Chat")
check(state.is_generic_chat_title("Item #8") == false, "is_generic_chat_title preserves Item #8")
check(state.is_placeholder_tab_name("New Task Chat") == true, "is_placeholder_tab_name matches New Task Chat")
check(state.is_placeholder_tab_name("Home") == false, "is_placeholder_tab_name does not match Home")

local s17_snap = {
	hosts = { { id = 5, name = "TTKK1", kind = "remote", state = "connected" } },
	sessions = {
		{
			id = 170,
			name = "bot:video-channel-loi-co-nhan",
			host_id = 5,
			host_name = "TTKK1",
			host_kind = "remote",
			host_state = "connected",
			tabs = {
				{
					id = 171,
					pos = 1,
					name = "New Task Chat",
					title = "New Task Chat",
					status = "waiting",
					panes = {
						{
							id = 1701,
							is_agent = true,
							status = "waiting",
							focused = false,
							title = "GROUP: Configure Tĩnh Thư Tử Vân group",
						},
					},
				},
				{
					id = 172,
					pos = 2,
					name = "Phim trường Lão Tử",
					title = "Phim trường Lão Tử",
					status = "unread",
					panes = {
						{
							id = 1702,
							is_agent = true,
							status = "unread",
							focused = false,
							title = "CANH3: Continue handoff",
						},
					},
				},
				{
					id = 173,
					pos = 3,
					name = "Item #8",
					title = "Item #8",
					status = "unread",
					panes = {
						{
							id = 1703,
							is_agent = true,
							status = "unread",
							focused = false,
							title = "env",
						},
					},
				},
			},
		},
	},
}
local s17_bots = {
	daemon_connected = true,
	hosts = { { host_name = "TTKK1", host_kind = "remote", online = true, enabled = true } },
	bots = {
		{
			id = "b17",
			slug = "video-channel-loi-co-nhan",
			name = "Video Channel",
			host_name = "TTKK1",
			agent = "omp",
			status = "idle",
			paused = false,
			chats = {
				{ id = "c17", title = "New Task Chat", tern_session_name = "bot:video-channel-loi-co-nhan", tern_pane_id = 1701, updated_at = 100 },
			},
			workers = {},
		},
	},
}
local s17_model = state.build_sidebar_model(s17_snap, s17_bots)
local s17_sess = nil
for _, g in ipairs(s17_model.groups) do
	for _, s in ipairs(g.bots) do
		if s.skey == "TTKK1::bot:video-channel-loi-co-nhan" then s17_sess = s end
	end
	for _, s in ipairs(g.regular) do
		if s.skey == "TTKK1::bot:video-channel-loi-co-nhan" then s17_sess = s end
	end
end
check(s17_sess ~= nil, "s17 session present in groups")
check(s17_sess.tabs[1].title == "GROUP: Configure Tĩnh Thư Tử Vân group" and s17_sess.tabs[1].name == "", "s17 project_tab replaces placeholder New Task Chat with live pane title")
check(s17_sess.tabs[2].title == "Phim trường Lão Tử" and s17_sess.tabs[2].name == "Phim trường Lão Tử", "s17 project_tab keeps custom tab name")
check(s17_sess.tabs[3].title == "Item #8" and s17_sess.tabs[3].name == "Item #8", "s17 project_tab keeps Item #8 tab name")

local s17_bot = s17_model.bots.bots[1]
check(s17_bot ~= nil and s17_bot.live_tabs[1].title == "GROUP: Configure Tĩnh Thư Tử Vân group" and s17_bot.live_tabs[1].name == nil, "s17 bot live_tabs replaces placeholder New Task Chat and clears name")
check(s17_bot.live_tabs[2].title == "Phim trường Lão Tử" and s17_bot.live_tabs[2].name == "Phim trường Lão Tử", "s17 bot live_tabs preserves custom tab name")
check(s17_bot.live_tabs[3].title == "Item #8" and s17_bot.live_tabs[3].name == "Item #8", "s17 bot live_tabs preserves Item #8")

local s17_wait = s17_model.attention.waiting[1]
check(s17_wait ~= nil and s17_wait.tab_title == "GROUP: Configure Tĩnh Thư Tử Vân group", "s17 attention waiting uses live pane title instead of New Task Chat")
local s17_unread_titles: { [number]: string } = {}
for _, u in ipairs(s17_model.attention.unread) do
	s17_unread_titles[u.tab_id] = u.tab_title
end
check(s17_unread_titles[172] == "Phim trường Lão Tử" and s17_unread_titles[173] == "Item #8", "s17 attention unread preserves real tab names")

-- Also verify unread placeholder tab falls back to pane title in attention.unread
local s17_snap_unread = {
	hosts = s17_snap.hosts,
	sessions = {
		{
			id = 170,
			name = "bot:video-channel-loi-co-nhan",
			host_id = 5,
			host_name = "TTKK1",
			host_kind = "remote",
			host_state = "connected",
			tabs = {
				{
					id = 174,
					pos = 1,
					name = "New Task Chat",
					title = "New Task Chat",
					status = "unread",
					panes = {
						{ id = 1704, is_agent = true, status = "unread", focused = false, title = "Unread Real Title" },
					},
				},
			},
		},
	},
}
local s17_att_u = state.collect_attention(s17_snap_unread, s17_bots)
check(#s17_att_u.unread == 1 and s17_att_u.unread[1].tab_title == "Unread Real Title", "s17 collect_attention unread replaces placeholder New Task Chat with pane title")

-- 18. Durable state in tern.kv: roundtrip keeps table shapes and unknown fields
local function clear_state_env()
	for k in pairs(files) do files[k] = nil end
	for k in pairs(kv_store) do kv_store[k] = nil end
	for k in pairs(fs_read_error) do fs_read_error[k] = nil end
	for k in pairs(fs_exists_error) do fs_exists_error[k] = nil end
	for i = #logs, 1, -1 do logs[i] = nil end
	kv_get_error = false
	kv_set_error = false
	kv_set_calls = 0
	state.reset_for_test()
end

clear_state_env()
state.load("/mock")
state.persisted.groups["local::kv"] = "review"
state.persisted.saved_sessions["local::kv"] = { host_name = "local", host_kind = "local", name = "kv", last_cwd = "d:/kv" }
state.persisted.future_field = { keep = true, list = { "a", "b" }, mixed = { [1] = "one", a = "two" } }
state.save()
check(kv_store["sidebar_state"] ~= nil, "save writes state into tern.kv")
check(files["/mock/sidebar_state.json"] == nil, "save no longer writes legacy sidebar_state.json")
state.reset_for_test()
local kv_reloaded = state.load("/mock")
check(kv_reloaded.groups["local::kv"] == "review", "kv roundtrip keeps groups")
check(kv_reloaded.saved_sessions["local::kv"].name == "kv", "kv roundtrip keeps saved_sessions")
check(type(kv_reloaded.fold_groups) == "table" and next(kv_reloaded.fold_groups) == nil, "kv roundtrip keeps empty table shape")
check(kv_reloaded.future_field.keep == true and kv_reloaded.future_field.list[2] == "b", "kv roundtrip keeps unknown fields and arrays")
check(kv_reloaded.future_field.mixed["1"] == "one" and kv_reloaded.future_field.mixed.a == "two", "kv roundtrip turns numeric keys into text like JSON")

-- 19. Migration from legacy sidebar_state.json into kv
clear_state_env()
local legacy_raw = mock_json_encode({
	visible = false,
	side = "right",
	dock_mode = "floating",
	width_px = 420,
	groups = { ["local::legacy"] = "done" },
	saved_sessions = { ["local::legacy"] = { host_name = "local", host_kind = "local", name = "legacy" } },
})
files["/mock/sidebar_state.json"] = legacy_raw
local migrated = state.load("/mock")
check(migrated.side == "right" and migrated.groups["local::legacy"] == "done", "legacy state loads")
check(kv_store["sidebar_state"] ~= nil, "legacy state migrated into kv")
check(files["/mock/sidebar_state.json"] == legacy_raw, "legacy file left in place as rollback copy")

-- 20. Truncated legacy main falls back to intact .tmp and migrates
clear_state_env()
local good_raw = mock_json_encode({
	side = "right",
	groups = { ["local::tmp"] = "review" },
	saved_sessions = { ["local::tmp"] = { host_name = "local", host_kind = "local", name = "tmp" } },
})
files["/mock/sidebar_state.json"] = string.sub(good_raw, 1, math.floor(#good_raw / 2))
files["/mock/sidebar_state.json.tmp"] = good_raw
local from_tmp = state.load("/mock")
check(from_tmp.side == "right" and from_tmp.groups["local::tmp"] == "review", "truncated legacy falls back to .tmp")
check(kv_store["sidebar_state"] ~= nil, ".tmp fallback migrated into kv")

-- 21. Corrupt legacy with no fallback: defaults, warn once, saves continue
clear_state_env()
local corrupt_raw = string.sub(good_raw, 1, 30)
files["/mock/sidebar_state.json"] = corrupt_raw
local corrupt_loaded = state.load("/mock")
check(corrupt_loaded.side == "left", "corrupt legacy loads defaults")
check(#logs == 1 and string.find(logs[1], "/mock/sidebar_state.json", 1, true) ~= nil, "corrupt legacy logs one warning naming the left-in-place path")
state.apply_snapshot({
	sessions = {
		{ id = 1, name = "new", host_name = "local", host_kind = "local", status = "none", tabs = {} },
	},
}, 1000)
state.save()
check(files["/mock/sidebar_state.json"] == corrupt_raw, "corrupt legacy file untouched by apply_snapshot/save")
check(kv_store["sidebar_state"] ~= nil and kv_set_calls > 0, "corrupt legacy does not block saving defaults to kv")
state.reset_for_test()
files["/mock/sidebar_state.json"] = nil
local saved_defaults = state.load("/mock")
check(saved_defaults.saved_sessions["local::new"] ~= nil, "defaults saved to kv remain loadable")

-- 22. Empty legacy file: defaults, warn once, saves continue
clear_state_env()
files["/mock/sidebar_state.json"] = ""
local empty_loaded = state.load("/mock")
check(empty_loaded.side == "left", "empty legacy loads defaults")
check(#logs == 1 and string.find(logs[1], "/mock/sidebar_state.json", 1, true) ~= nil, "empty legacy logs one warning naming the path")
state.persisted.groups["local::empty"] = "doing"
state.save()
check(kv_store["sidebar_state"] ~= nil and kv_set_calls == 1, "empty legacy does not block saves")

-- 23. kv read error keeps store untouched until it reads again
clear_state_env()
local original_kv = mock_json_encode({ side = "right", groups = { ["local::keep"] = "done" } })
kv_store["sidebar_state"] = original_kv
kv_get_error = true
local failed_read = state.load("/mock")
check(failed_read.side == "left", "kv read error loads defaults")
check(#logs == 1 and string.find(logs[1], "blocked", 1, true) ~= nil, "kv read error logs one blocked warning")
state.persisted.groups["local::new"] = "doing"
state.save()
state.save()
check(kv_store["sidebar_state"] == original_kv, "kv read error does not overwrite store")
check(kv_set_calls == 0, "kv read error blocks kv.set")
check(#logs == 1, "blocked retries do not warn again")
kv_get_error = false
state.save()
check(state.persisted.groups["local::keep"] == "done", "recovered kv state restored")
check(kv_store["sidebar_state"] ~= original_kv, "recovered kv read allows save")

-- 24. fs.read raising on legacy blocks, then migrates when readable with nothing lost
clear_state_env()
local recover_raw = mock_json_encode({
	side = "right",
	groups = { ["local::recover"] = "review" },
	saved_sessions = { ["local::recover"] = { host_name = "local", host_kind = "local", name = "recover" } },
})
files["/mock/sidebar_state.json"] = recover_raw
fs_read_error["/mock/sidebar_state.json"] = true
local unreadable = state.load("/mock")
check(unreadable.side == "left", "unreadable legacy loads defaults")
check(#logs == 1 and string.find(logs[1], "blocked", 1, true) ~= nil, "unreadable legacy logs one blocked warning")
state.persisted.groups["local::temp"] = "doing"
state.save()
check(kv_store["sidebar_state"] == nil and kv_set_calls == 0, "unreadable legacy blocks save")
check(files["/mock/sidebar_state.json"] == recover_raw, "unreadable legacy file untouched")
check(#logs == 1, "blocked save retry does not warn again")
fs_read_error["/mock/sidebar_state.json"] = nil
state.save()
check(kv_store["sidebar_state"] ~= nil, "readable legacy migrates on retry")
check(state.persisted.groups["local::recover"] == "review", "readable legacy group restored")
check(state.persisted.saved_sessions["local::recover"].name == "recover", "readable legacy saved session restored")

-- 25. fs.exists raising on legacy blocks instead of treating it as absent
clear_state_env()
local exists_raw = mock_json_encode({ side = "right", groups = { ["local::exists"] = "review" } })
files["/mock/sidebar_state.json"] = exists_raw
fs_exists_error["/mock/sidebar_state.json"] = true
local exists_failed = state.load("/mock")
check(exists_failed.side == "left", "fs.exists error loads defaults")
check(kv_store["sidebar_state"] == nil, "fs.exists error does not treat legacy as absent")
state.save()
check(kv_store["sidebar_state"] == nil, "fs.exists error blocks save")
fs_exists_error["/mock/sidebar_state.json"] = nil
state.save()
check(kv_store["sidebar_state"] ~= nil and state.persisted.groups["local::exists"] == "review", "fs.exists recovery migrates legacy")

-- 26. Unreadable main does not migrate older .tmp; later readable main wins
clear_state_env()
local main_raw = mock_json_encode({ side = "right", groups = { ["local::main"] = "done" } })
local old_tmp_raw = mock_json_encode({ side = "right", groups = { ["local::tmp-old"] = "done" } })
files["/mock/sidebar_state.json"] = main_raw
files["/mock/sidebar_state.json.tmp"] = old_tmp_raw
fs_read_error["/mock/sidebar_state.json"] = true
local blocked_main = state.load("/mock")
check(blocked_main.side == "left", "unreadable main with valid tmp loads defaults")
check(kv_store["sidebar_state"] == nil, "unreadable main does not migrate older tmp")
state.save()
check(kv_store["sidebar_state"] == nil, "unreadable main blocks save")
fs_read_error["/mock/sidebar_state.json"] = nil
state.save()
check(kv_store["sidebar_state"] ~= nil and state.persisted.groups["local::main"] == "done", "readable main migrates main not tmp")
check(state.persisted.groups["local::tmp-old"] == nil, "older tmp not migrated after main recovers")

-- 27. Failed save logs one warning with the error and does not raise
clear_state_env()
state.load("/mock")
kv_set_error = true
local ok_save = pcall(state.save)
check(ok_save, "failed kv save does not raise into caller")
check(
	#logs == 1 and string.find(logs[1], "save failed", 1, true) ~= nil and string.find(logs[1], "kv write failed", 1, true) ~= nil,
	"failed save logs one warning with the error"
)
kv_set_error = false

print("ALL " .. tostring(passed) .. " STATE SPEC CHECKS PASSED")
