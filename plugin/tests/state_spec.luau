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

-- 5. Attention prioritization
local att = state.collect_attention(snap_bot, nil)
check(#att.waiting == 1 and att.waiting[1].is_plan == true, "collect_attention flags waiting plan pane")

print("ALL " .. tostring(passed) .. " STATE SPEC CHECKS PASSED")
