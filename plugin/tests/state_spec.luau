--!strict
-- Pure unit test suite for `plugin/lib/state.luau` (backward-compat schema,
-- auto-promotion, tabless 10m pause sweep, move/reorder, bot partitioning, attention).

local files: { [string]: string } = {}
local dirs: { [string]: boolean } = {}

-- Minimal JSON encoder/decoder for standalone mock environment if not provided by Tern.
local function mock_json_encode(val: any): string
	local t = type(val)
	if val == nil then
		return "null"
	elseif t == "boolean" then
		return if val then "true" else "false"
	elseif t == "number" then
		return tostring(val)
	elseif t == "string" then
		return '"' .. string.gsub(val, '["\\]', "\\%0") .. '"'
	elseif t == "table" then
		local n = 0
		for k in pairs(val) do
			if type(k) ~= "number" or k < 1 or k ~= math.floor(k) then
				n = -1
				break
			end
			n += 1
		end
		local parts = {}
		if n == #val and n >= 0 then
			for i = 1, #val do
				table.insert(parts, mock_json_encode(val[i]))
			end
			return "[" .. table.concat(parts, ",") .. "]"
		end
		for k, v in pairs(val) do
			if v ~= nil then
				table.insert(parts, '"' .. tostring(k) .. '":' .. mock_json_encode(v))
			end
		end
		return "{" .. table.concat(parts, ",") .. "}"
	end
	return "null"
end

-- Simple test harness assumes `tern` mock or host runtime
local fake_store: { [string]: any } = {}
if _G.tern == nil then
	_G.tern = {
		fs = {
			exists = function(p: string) return files[p] ~= nil end,
			read = function(p: string) return files[p] or "" end,
			write = function(p: string, s: string) files[p] = s end,
			rename = function(a: string, b: string)
				files[b] = files[a]
				files[a] = nil
			end,
			remove = function(p: string) files[p] = nil end,
			mkdir = function(p: string) dirs[p] = true end,
		},
		json = {
			encode = function(v: any)
				fake_store.__last = v
				return mock_json_encode(v)
			end,
			decode = function(s: string)
				-- Return injected fixture when testing load()
				return fake_store[s]
			end,
		},
	}
end

local state = require("../lib/state")

local passed = 0
local function check(cond: any, msg: string)
	assert(cond, "FAIL: " .. msg)
	passed += 1
end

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
		{ id = 2, name = "bot:coder", host_name = "local", host_kind = "local", status = "none", tabs = { { id = 2, pos = 1, title = "omp", has_agent = true, panes = { { id = 22, is_agent = true, status = "waiting", waiting_kind = "plan", plan_pending = true } } } } },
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
check(#att.waiting == 1 and att.waiting[1].is_plan == true, "collect_attention flags waiting plan pane")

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
						{ id = 1001, is_agent = true, status = "waiting", waiting_kind = "plan", plan_pending = true, focused = false },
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
	needs_you_total = 1,
	active_workers_total = 0,
	hosts = {
		{ host_name = "TT-PC-2", host_kind = "local", transport = "local", online = true, enabled = true, install_state = "ready" },
		{ host_name = "gpu-box", host_kind = "remote", transport = "ssh", online = false, enabled = true, install_state = "ready" },
	},
	bots = {
		{
			id = "b1", slug = "reviewer", name = "Reviewer", host_name = "TT-PC-2", agent = "agy",
			status = "idle", paused = false, needs_you_count = 0, updated_at = 100,
			chats = { { id = "c1", title = "Review PR", tern_session_name = "bot:reviewer", tern_pane_id = 1001, updated_at = 100 } },
			workers = {},
		},
		{
			id = "b2", slug = "orch", name = "Orch", host_name = "TT-PC-2", agent = "omp", role = "orchestrator",
			status = "working", paused = false, needs_you_count = 0, updated_at = 200,
			chats = { { id = "c2", title = "New Task Chat", tern_session_name = "bot:orch", tern_pane_id = 2001, updated_at = 200 } },
			workers = {
				{ dispatch_id = "d1", task_id = "t1", title = "Running Task", host_name = "TT-PC-2", agent = "omp", status = "running", started_at = 190 },
				{ dispatch_id = "d2", task_id = "t2", title = "Done Task", host_name = "TT-PC-2", agent = "omp", status = "completed", started_at = 100 },
			},
		},
		{
			id = "b3", slug = "ops", name = "Ops", host_name = "TT-PC-2", agent = "omp",
			status = "idle", paused = false, needs_you_count = 0, updated_at = 150,
			chats = { { id = "c3", title = "Ops Chat", tern_session_name = "bot:ops", tern_pane_id = 3001, updated_at = 150 } },
			workers = {},
		},
		{
			id = "b4", slug = "empty-shell", name = "Empty Shell", host_name = "TT-PC-2", agent = "omp",
			status = "idle", paused = false, needs_you_count = 0, updated_at = 120,
			chats = { { id = "c4", title = "Old Chat", tern_session_name = "bot:empty-shell", updated_at = 120 } },
			workers = {},
		},
		{
			id = "b5", slug = "paused-bot", name = "Paused Bot", host_name = "TT-PC-2", agent = "omp",
			status = "paused", paused = true, needs_you_count = 0, updated_at = 90,
			chats = {}, workers = {},
		},
		{
			id = "b6", slug = "gpu-trainer", name = "GPU Trainer", host_name = "gpu-box", agent = "omp",
			status = "offline", paused = false, needs_you_count = 0, updated_at = 80,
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
check(rev_bot.slug == "reviewer" and rev_bot.status_col == "active" and rev_bot.live_state == "active" and rev_bot.has_needs_you == true and rev_bot.waiting_badge_count == 1 and rev_bot.waiting_kind == "plan" and rev_bot.has_active_work == true, "waiting plan stays in active column with has_needs_you=true")
local ops_bot = bm.status_groups[2].bots[2]
check(ops_bot.live_tabs[1].title == "Ops Custom Name" and ops_bot.live_tabs[1].name == "Ops Custom Name", "user tab name always wins")
check(ops_bot.live_state == "active" and ops_bot.has_active_work == false, "idle live bot has_active_work=false")
check(bm.status_groups[3].id == "standby" and bm.status_groups[3].count == 2, "standby column has Empty Shell and Offline")
check(bm.status_groups[3].bots[1].slug == "empty-shell" and bm.status_groups[3].bots[1].has_live_session == false and #bm.status_groups[3].bots[1].live_tabs == 0 and #bm.status_groups[3].bots[1].active_workers == 0, "0-tab shell treated as standby with zero live tabs/workers")
check(bm.status_groups[3].bots[2].slug == "gpu-trainer" and bm.status_groups[3].bots[2].live_state == "offline", "offline sorts last in standby")
check(bm.status_groups[4].id == "paused" and bm.status_groups[4].count == 1, "paused column has Paused Bot")
check(bm.status_groups[4].bots[1].slug == "paused-bot" and bm.status_groups[4].bots[1].status_col == "paused" and bm.status_groups[4].bots[1].live_state == "paused", "paused bot is split into its own column")
check(#bm.attention.waiting == 1 and bm.attention.waiting[1].session_name == "Reviewer" and bm.attention.waiting[1].tab_title == "Review PR" and bm.attention.waiting[1].session_id == 10 and bm.attention.waiting[1].tab_id == 100 and bm.attention.waiting[1].pane_id == 1001 and bm.attention.waiting[1].is_plan == true, "bots.attention.waiting points directly to Reviewer waiting tab/pane")
check(#bm.attention.unread == 1 and bm.attention.unread[1].session_name == "Orch" and bm.attention.unread[1].tab_title == "Second Tab" and bm.attention.unread[1].session_id == 20 and bm.attention.unread[1].tab_id == 202 and bm.attention.unread[1].pane_id == 2003, "bots.attention.unread points directly to Orch unread tab/pane")
check(bm.needs_you_bots == 1 and sb_model.bots_summary.needs_you == 1, "needs_you_bots and bots_summary.needs_you match waiting alerts")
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

-- 8. Passive attention sync: live waiting panes deduplicate, DB needs_you items stay ignored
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
						{ id = 10001, is_agent = true, status = "waiting", waiting_kind = "waiting_input", waiting_prompt = "Focused question?", focused = true },
					},
				},
				{
					id = 1001,
					pos = 2,
					title = "Bg Tab",
					active = false,
					status = "waiting",
					panes = {
						{ id = 10002, is_agent = true, status = "waiting", waiting_kind = "permission", waiting_prompt = "Allow bash?", waiting_options = { "Yes", "No" }, focused = false },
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
						{ id = 20001, is_agent = true, status = "waiting", waiting_kind = "waiting_input", waiting_prompt = "Regular wait?", focused = false },
					},
				},
			},
		},
	},
}
local sync_bots = {
	daemon_connected = true,
	needs_you_total = 2,
	hosts = {
		{ host_name = "TT-PC-2", host_kind = "local", transport = "local", online = true, enabled = true, install_state = "ready" },
	},
	bots = {
		{
			id = "ba", slug = "alpha", name = "Alpha", host_name = "TT-PC-2", agent = "omp",
			status = "needs_you", paused = false, needs_you_count = 1, updated_at = 100,
			chats = { { id = "ca", title = "Main", tern_session_name = "bot:alpha", tern_pane_id = 10001, updated_at = 100 } },
			workers = {},
		},
		{
			id = "bb", slug = "closed-bot", name = "Closed Bot", host_name = "TT-PC-2", agent = "omp",
			status = "needs_you", paused = false, needs_you_count = 1, updated_at = 90,
			chats = {},
			workers = {},
		},
	},
	live_needs_you = {
		-- Duplicate of live pane 10001 already in sync_snap; must not double-count
		{ id = "dup1", bot_ref = "TT-PC-2/alpha", bot_name = "Alpha", host_name = "TT-PC-2", pane_id = 10001, waiting_kind = "waiting_input", prompt = "Focused question?" },
	},
	items = {
		{
			id = 41, uid = "it_alpha_41", bot_ref = "local/alpha", bot_name = "Alpha", host_name = "TT-PC-2",
			status = "needs_you", title = "Deploy prod", origin_chat_id = "ca", version = 1,
			pending_ask = { comment_id = "c41a", context = "Staging passed", question = "Approve deploy?", options = { { label = "Approve" }, { label = "Hold" } }, recommended = 1 },
		},
		{
			id = 42, uid = "it_closed_42", bot_ref = "TT-PC-2/closed-bot", bot_name = "Closed Bot", host_name = "TT-PC-2",
			status = "needs_you", title = "Closed ask", version = 1,
			pending_ask = { comment_id = "c42a", question = "Reopen to run?", options = { "Yes", "Later" } },
		},
	},
}

local sync_att = state.collect_attention(sync_snap, sync_bots)
check(#sync_att.live_bot_waiting == 2, "live_bot_waiting deduplicates pane 10001 and includes 10002")
check(#sync_att.session_waiting == 1 and sync_att.session_waiting[1].pane_id == 20001, "session_waiting excludes bot panes")
check(#sync_att.waiting == 3, "total attention.waiting contains only live waiting panes")

local wkeys = state.collect_active_waiting_keys(sync_att)
check(wkeys["pane:10001:waiting_input:focused question?"] == "pane:10001", "waiting_key tracks focused pane prompt")
check(wkeys["pane:10002:permission:allow bash?"] == "pane:10002", "waiting_key tracks bg permission prompt")

-- Unseen remote live_needs_you pane enters live_bot_waiting and bots.attention.waiting
local remote_bots = table.clone(sync_bots)
remote_bots.live_needs_you = {
	{ id = "dup1", bot_ref = "TT-PC-2/alpha", bot_name = "Alpha", host_name = "TT-PC-2", pane_id = 10001, waiting_kind = "waiting_input", prompt = "Focused question?" },
	{ id = "rem1", bot_ref = "devmain/beta", bot_name = "Beta", host_name = "devmain", pane_id = 30001, waiting_kind = "question", prompt = "Remote question?" },
}
local rem_att = state.collect_attention(sync_snap, remote_bots)
check(#rem_att.live_bot_waiting == 3, "unseen remote live_needs_you pane is included in live_bot_waiting")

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

-- 8b. Legacy DB needs_you Work Items do NOT alert, count, or suppress unread bot panes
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
check(#dup_att.waiting == 0, "legacy DB needs_you items do not enter attention.waiting")
check(#dup_att.unread == 1, "legacy DB needs_you items do not suppress unread pane row")
local dup_sb = state.build_sidebar_model(unread_dup_snap, sync_bots)
check(#dup_sb.bots.attention.unread == 1, "bots.attention.unread keeps unread bot pane even when DB item is needs_you")

-- 8c. A bot with only a DB needs_you Work Item stays working/idle without waiting badge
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
			needs_you_total = 0,
			active_workers_total = 0,
			hosts = {
				{ host_name = "TTKK1", host_kind = "remote", transport = "ssh", online = true, enabled = true, install_state = "ready" },
			},
			bots = {
				{
					id = "b-learn", slug = "learn-hoc-lam-phim", name = "Learn-Học làm Phim",
					host_name = "TTKK1", agent = "agy", status = bot_status, paused = false,
					needs_you_count = 0, updated_at = 300,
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
					host_name = "TTKK1", status = "needs_you",
					title = "Phim trường ảo Đạo Lão: Ải Hàm Cốc",
					origin_chat_id = "chat-home", version = 4,
					pending_ask = {
						comment_id = "cmt_d878cfadfe694f96ab5e07c679b796c7",
						question = "Duyệt chất hình cảnh 10 giây?",
						options = { { label = "Duyệt" }, { label = "Chưa duyệt" } },
					},
				},
			},
		},
	}
end

local working_case = learn_bot_fixture("working", "working")
local wb_att = state.collect_attention(working_case.snap, working_case.bots)
check(#wb_att.waiting == 0, "working pane with legacy DB needs_you item emits no waiting attention")
local wb_model = state.build_sidebar_model(working_case.snap, working_case.bots)
local wb_bot: any = nil
for _, b in ipairs(wb_model.bots.bots or {}) do
	if b.slug == "learn-hoc-lam-phim" then wb_bot = b end
end
check(
	wb_bot ~= nil and wb_bot.status_col == "working" and wb_bot.has_needs_you == false
		and wb_bot.waiting_badge_count == 0 and wb_bot.needs_you_count == 0,
	"working bot with DB item keeps working state without waiting badge"
)
check(
	wb_model.bots.needs_you_bots == 0 and wb_model.bots.needs_you_total == 0
		and wb_model.bots_summary.needs_you == 0,
	"DB item is never counted as a needs_you bot or total"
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
check(#st_att.waiting == 0 and #st_att.unread == 1, "settled unread pane stays unread even with DB needs_you item")
local st_model = state.build_sidebar_model(settled_case.snap, settled_case.bots)
local st_bot: any = nil
for _, b in ipairs(st_model.bots.bots or {}) do
	if b.slug == "learn-hoc-lam-phim" then st_bot = b end
end
check(
	st_bot ~= nil and st_bot.has_needs_you == false and st_bot.waiting_badge_count == 0
		and st_bot.needs_you_count == 0 and st_model.bots_summary.needs_you == 0,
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
	needs_you_total = 0,
	active_workers_total = 0,
	hosts = {
		{ host_name = "TT-PC-2", host_kind = "local", transport = "local", online = true, enabled = true, install_state = "ready" },
		{ host_name = "devmain", host_kind = "remote", transport = "relay", online = true, enabled = true, install_state = "ready" },
	},
	bots = {
		{
			id = "b-local", slug = "kkworkspace", name = "KKworkspace", host_name = "TT-PC-2", agent = "omp",
			status = "paused", paused = true, needs_you_count = 0, updated_at = 100,
			chats = { { id = "c-local", title = "KKworkspace Chat", tern_session_name = "bot:kkworkspace", updated_at = 100 } },
			workers = {},
		},
		{
			id = "b-dev", slug = "kkworkspace", name = "KKworkspace", host_name = "devmain", agent = "omp",
			status = "idle", paused = false, needs_you_count = 0, updated_at = 200,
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
			status = "offline", paused = true, needs_you_count = 0, updated_at = 100,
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

print("ALL " .. tostring(passed) .. " STATE SPEC CHECKS PASSED")
