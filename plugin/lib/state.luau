--!strict
-- Single Source of Truth for Kanban sidebar & Overview state.
-- Backward-compatible with existing `<plugin.data>/sidebar_state.json` written by
-- the legacy Rune app (`src/state.rs`), preserving unknown fields for M2/legacy safety.

local M = {}

M.STAGES = { "todo", "doing", "review", "paused", "stuck", "done" }

M.STAGE_META = {
	todo = { label = "TODO", tone = "info" },
	doing = { label = "WORKING", tone = "warning" },
	review = { label = "REVIEW", tone = "info" },
	paused = { label = "PAUSED", tone = "neutral" },
	stuck = { label = "STUCK", tone = "warning" },
	done = { label = "DONE", tone = "success" },
}

local VALID_STAGES: { [string]: boolean } = {
	todo = true,
	doing = true,
	review = true,
	paused = true,
	stuck = true,
	done = true,
}

M.DEFAULT_WIDTH_PX = 340
M.MIN_WIDTH_PX = 220
M.MAX_WIDTH_PX = 760
M.OVERVIEW_COL_DEFAULT_W = 240
M.OVERVIEW_COL_MIN_W = 170
M.OVERVIEW_COL_MAX_W = 520
M.OVERVIEW_WAIT_DEFAULT_W = 320
M.OVERVIEW_WAIT_MIN_W = 240
M.OVERVIEW_WAIT_MAX_W = 520
M.TABLESS_PAUSE_SECS = 600
local CLOSING_TTL_SECS = 3

local STATUS_PRIO: { [string]: number } = {
	none = 0,
	read = 1,
	unread = 2,
	waiting = 3,
	working = 4,
}

export type PersistedState = {
	visible: boolean,
	side: string,
	auto_hide: boolean,
	dock_mode: string,
	width_px: number,
	groups: { [string]: string },
	manual_groups: { [string]: boolean },
	session_order: { [string]: number },
	saved_sessions: { [string]: { host_name: string, host_kind: string, name: string, last_cwd: string? } },
	fold_groups: { [string]: boolean },
	fold_sessions: { [string]: boolean },
	fold_tabs: { [string]: boolean },
	marked_tabs: { [string]: boolean },
	badge_vis: { total: boolean, running: boolean, idle: boolean, waiting: boolean, hide_zero: boolean },
	stage_vis: { [string]: boolean },
	hide_empty: boolean,
	show_cmd_tabs: boolean,
	bot_session_mode: string,
	session_bot_override: { [string]: boolean },
	expand_group_bots: { [string]: boolean },
	show_bots_in_sidebar: boolean,
	sidebar_tab: string,
	overview_col_widths: { [string]: number },
	overview_wait_width: number,
	[string]: any,
}

local function default_persisted(): PersistedState
	return {
		visible = true,
		side = "left",
		auto_hide = false,
		dock_mode = "inside",
		width_px = M.DEFAULT_WIDTH_PX,
		groups = {},
		manual_groups = {},
		session_order = {},
		saved_sessions = {},
		fold_groups = {},
		fold_sessions = {},
		fold_tabs = {},
		marked_tabs = {},
		badge_vis = {
			total = true,
			running = true,
			idle = true,
			waiting = true,
			hide_zero = false,
		},
		stage_vis = {},
		hide_empty = false,
		show_cmd_tabs = true,
		bot_session_mode = "grouped",
		session_bot_override = {},
		expand_group_bots = {},
		show_bots_in_sidebar = false,
		sidebar_tab = "sessions",
		overview_col_widths = {},
		overview_wait_width = M.OVERVIEW_WAIT_DEFAULT_W,
	}
end

local function clamp(n: number, lo: number, hi: number): number
	if n < lo then
		return lo
	end
	if n > hi then
		return hi
	end
	return n
end

local function ensure_table(t: any): { [any]: any }
	return if type(t) == "table" then t else {}
end

local function normalize_persisted(raw: { [string]: any }): PersistedState
	local p = table.clone(raw) :: any
	if type(p.visible) ~= "boolean" then
		p.visible = true
	end
	if p.side ~= "right" then
		p.side = "left"
	end
	if type(p.auto_hide) ~= "boolean" then
		p.auto_hide = (p.dock_mode == "floating")
	end
	p.dock_mode = if p.auto_hide then "floating" else "inside"
	local w = tonumber(p.width_px) or M.DEFAULT_WIDTH_PX
	p.width_px = clamp(math.floor(w + 0.5), M.MIN_WIDTH_PX, M.MAX_WIDTH_PX)
	p.groups = ensure_table(p.groups)
	p.manual_groups = ensure_table(p.manual_groups)
	p.session_order = ensure_table(p.session_order)
	p.saved_sessions = ensure_table(p.saved_sessions)
	p.fold_groups = ensure_table(p.fold_groups)
	p.fold_sessions = ensure_table(p.fold_sessions)
	p.fold_tabs = ensure_table(p.fold_tabs)
	p.marked_tabs = ensure_table(p.marked_tabs)
	p.stage_vis = ensure_table(p.stage_vis)
	p.session_bot_override = ensure_table(p.session_bot_override)
	p.expand_group_bots = ensure_table(p.expand_group_bots)
	p.overview_col_widths = ensure_table(p.overview_col_widths)

	local bv = ensure_table(p.badge_vis)
	p.badge_vis = {
		total = if type(bv.total) == "boolean" then bv.total else true,
		running = if type(bv.running) == "boolean" then bv.running else true,
		idle = if type(bv.idle) == "boolean" then bv.idle else true,
		waiting = if type(bv.waiting) == "boolean" then bv.waiting else true,
		hide_zero = bv.hide_zero == true,
	}

	if type(p.hide_empty) ~= "boolean" then
		p.hide_empty = false
	end
	if type(p.show_cmd_tabs) ~= "boolean" then
		p.show_cmd_tabs = true
	end
	if p.bot_session_mode ~= "grouped" and p.bot_session_mode ~= "mixed" and p.bot_session_mode ~= "hidden" then
		p.bot_session_mode = "grouped"
	end
	if type(p.show_bots_in_sidebar) ~= "boolean" then
		p.show_bots_in_sidebar = false
	end
	if p.sidebar_tab ~= "bots" then
		p.sidebar_tab = "sessions"
	end

	-- Normalize legacy or out-of-range group ids
	for k, g in pairs(p.groups) do
		if not VALID_STAGES[g] then
			p.groups[k] = "todo"
		end
	end
	local ow = tonumber(p.overview_wait_width) or M.OVERVIEW_WAIT_DEFAULT_W
	p.overview_wait_width = clamp(math.floor(ow + 0.5), M.OVERVIEW_WAIT_MIN_W, M.OVERVIEW_WAIT_MAX_W)
	for g, cw in pairs(p.overview_col_widths) do
		local n = tonumber(cw)
		if n then
			local clamped = clamp(math.floor(n + 0.5), M.OVERVIEW_COL_MIN_W, M.OVERVIEW_COL_MAX_W)
			if clamped == M.OVERVIEW_COL_DEFAULT_W then
				p.overview_col_widths[g] = nil
			else
				p.overview_col_widths[g] = clamped
			end
		else
			p.overview_col_widths[g] = nil
		end
	end

	return p :: PersistedState
end

local function normalize_cwd(p: string?): string?
	if type(p) ~= "string" or p == "" then
		return nil
	end
	local s = string.gsub(p, "\\", "/")
	while #s > 1 and string.sub(s, -1) == "/" do
		if #s == 3 and string.match(s, "^[A-Za-z]:/$") then
			break
		end
		s = string.sub(s, 1, #s - 1)
	end
	return string.lower(s)
end

local function cwd_is_bot_dir(p: string?): boolean
	local norm = normalize_cwd(p)
	if not norm then
		return false
	end
	return string.find(norm, "/.tern-bots", 1, true) ~= nil
		or string.find(norm, "/.tern/bots", 1, true) ~= nil
		or string.find(norm, "/tern-bots/", 1, true) ~= nil
		or string.match(norm, "/tern%-bots$") ~= nil
end

local function name_has_bot_prefix(name: string?): boolean
	if type(name) ~= "string" or name == "" then
		return false
	end
	local lower = string.lower(name)
	return string.sub(lower, 1, 4) == "bot:" or string.sub(lower, 1, 6) == "ttbot:"
end

local function build_bot_index(bots_snap: any): ({ [string]: boolean }, { [string]: boolean })
	local names: { [string]: boolean } = {}
	local cwds: { [string]: boolean } = {}
	if type(bots_snap) ~= "table" then
		return names, cwds
	end
	if type(bots_snap.bots) == "table" then
		for _, b in ipairs(bots_snap.bots) do
			if type(b) == "table" then
				local host = if type(b.host) == "string" and b.host ~= "" then b.host else "local"
				if type(b.session_name) == "string" and b.session_name ~= "" then
					names[host .. "::" .. b.session_name] = true
					names[string.lower(b.session_name)] = true
				end
				if type(b.slug) == "string" and b.slug ~= "" then
					names[string.lower("bot:" .. b.slug)] = true
				end
				if type(b.default_cwd) == "string" and b.default_cwd ~= "" then
					local nc = normalize_cwd(b.default_cwd)
					if nc then
						cwds[nc] = true
					end
				end
				if type(b.home_dir) == "string" and b.home_dir ~= "" then
					local nc = normalize_cwd(b.home_dir)
					if nc then
						cwds[nc] = true
					end
				end
			end
		end
	end
	if type(bots_snap.workers) == "table" then
		for _, w in ipairs(bots_snap.workers) do
			if type(w) == "table" and type(w.session_name) == "string" and w.session_name ~= "" then
				local host = if type(w.host) == "string" and w.host ~= "" then w.host else "local"
				names[host .. "::" .. w.session_name] = true
				names[string.lower(w.session_name)] = true
			end
		end
	end
	return names, cwds
end

local function best_session_cwd(sess: any): string?
	if type(sess.tabs) ~= "table" then
		return nil
	end
	local focused_cwd: string? = nil
	local first_cwd: string? = nil
	for _, t in ipairs(sess.tabs) do
		if type(t.panes) == "table" then
			for _, p in ipairs(t.panes) do
				if type(p.cwd) == "string" and p.cwd ~= "" then
					if p.focused == true then
						focused_cwd = p.cwd
					elseif not first_cwd then
						first_cwd = p.cwd
					end
				end
			end
		end
		if not first_cwd and type(t.cwd) == "string" and t.cwd ~= "" then
			first_cwd = t.cwd
		end
	end
	return focused_cwd or first_cwd
end

function M.skey_of(sess: any): string
	local host = if type(sess.host_name) == "string" and sess.host_name ~= "" then sess.host_name else "local"
	return host .. "::" .. tostring(sess.name or "")
end

local function is_overview_placeholder(sess: any): boolean
	return sess.name == "Kanban Tổng quan" and (sess.host_kind == "local" or sess.host_kind == "" or sess.host_kind == nil)
end

-- Runtime state instance
M.data_dir = nil :: string?
M.state_path = nil :: string?
M.persisted = default_persisted() :: PersistedState
local closing_skeys: { [string]: number } = {}
local agent_running_prev: { [string]: boolean } = {}
local tabless_since: { [string]: number } = {}

function M.reset_for_test()
	M.data_dir = nil
	M.state_path = nil
	M.persisted = default_persisted()
	closing_skeys = {}
	agent_running_prev = {}
	tabless_since = {}
end

function M.load(data_dir: string): PersistedState
	M.data_dir = data_dir
	M.state_path = data_dir .. "/sidebar_state.json"
	local ok_ex, exists = pcall(tern.fs.exists, M.state_path)
	if ok_ex and exists then
		local ok_r, raw = pcall(tern.fs.read, M.state_path, 2 * 1024 * 1024)
		if ok_r and type(raw) == "string" and raw ~= "" then
			local ok_d, parsed = pcall(tern.json.decode, raw)
			if ok_d and type(parsed) == "table" then
				M.persisted = normalize_persisted(parsed :: { [string]: any })
				return M.persisted
			end
		end
	end
	M.persisted = default_persisted()
	return M.persisted
end

function M.save()
	if not M.state_path or not M.data_dir then
		return
	end
	pcall(tern.fs.mkdir, M.data_dir)
	M.persisted.dock_mode = if M.persisted.auto_hide then "floating" else "inside"
	local ok_e, encoded = pcall(tern.json.encode, M.persisted)
	if not ok_e or type(encoded) ~= "string" then
		return
	end
	local tmp = M.state_path .. ".tmp"
	local ok_w = pcall(tern.fs.write, tmp, encoded)
	if ok_w then
		if type(tern.fs.rename) == "function" then
			local ok_mv = pcall(tern.fs.rename, tmp, M.state_path)
			if ok_mv then
				return
			end
		end
		pcall(tern.fs.write, M.state_path, encoded)
		if type(tern.fs.remove) == "function" then
			pcall(tern.fs.remove, tmp)
		end
	else
		pcall(tern.fs.write, M.state_path, encoded)
	end
end

function M.all_sessions(snap: any, now_sec: number?): { any }
	local now = now_sec or os.time()
	local out: { any } = {}
	local live_seen: { [string]: boolean } = {}
	local live_sessions = if snap and type(snap.sessions) == "table" then snap.sessions else {}

	for _, s in ipairs(live_sessions) do
		if not is_overview_placeholder(s) then
			local skey = M.skey_of(s)
			local closed_at = closing_skeys[skey]
			if not (closed_at and (now - closed_at) < CLOSING_TTL_SECS) then
				live_seen[skey] = true
				table.insert(out, s)
			end
		end
	end

	-- Deterministic order for dormant saved sessions
	local dormant_keys: { string } = {}
	for skey, saved in pairs(M.persisted.saved_sessions) do
		if not live_seen[skey] and type(saved) == "table" and type(saved.name) == "string" and saved.name ~= "" then
			if not (saved.name == "Kanban Tổng quan" and (saved.host_kind == "local" or saved.host_kind == "" or saved.host_kind == nil)) then
				table.insert(dormant_keys, skey)
			end
		end
	end
	table.sort(dormant_keys)
	for _, skey in ipairs(dormant_keys) do
		local saved = M.persisted.saved_sessions[skey]
		table.insert(out, {
			id = 0,
			name = saved.name,
			host_id = 0,
			host_name = if type(saved.host_name) == "string" and saved.host_name ~= "" then saved.host_name else "local",
			host_kind = if type(saved.host_kind) == "string" and saved.host_kind ~= "" then saved.host_kind else "local",
			host_state = "dormant",
			current = false,
			locked = false,
			busy = false,
			status = "none",
			tabs = {},
			dormant = true,
			last_cwd = saved.last_cwd,
		})
	end
	return out
end

local function auto_place_at_top(skey: string, target_group: string)
	local min_ord: number? = nil
	for k, g in pairs(M.persisted.groups) do
		if g == target_group and k ~= skey then
			local ord = M.persisted.session_order[k]
			if type(ord) == "number" and (min_ord == nil or ord < min_ord) then
				min_ord = ord
			end
		end
	end
	local order = if min_ord ~= nil then (min_ord - 1) else 0
	M.persisted.groups[skey] = target_group
	M.persisted.manual_groups[skey] = false
	M.persisted.session_order[skey] = order
end

function M.apply_auto_promotion(snap: any, now_sec: number?): boolean
	local changed = false
	local now_running: { [string]: boolean } = {}
	for _, s in ipairs(M.all_sessions(snap, now_sec)) do
		local skey = M.skey_of(s)
		local manual = M.persisted.manual_groups[skey] == true
		if not VALID_STAGES[M.persisted.groups[skey]] then
			M.persisted.groups[skey] = "todo"
			changed = true
		end
		local running = (s.dormant ~= true) and (s.status == "working")
		if running then
			now_running[skey] = true
			if not agent_running_prev[skey] and M.persisted.groups[skey] ~= "doing" then
				auto_place_at_top(skey, "doing")
				changed = true
			end
		end
		if s.dormant ~= true and not manual then
			local effective = M.persisted.groups[skey] or "todo"
			if effective == "todo" and (s.busy == true or s.status == "working") then
				M.persisted.groups[skey] = "doing"
				changed = true
			end
		end
	end
	agent_running_prev = now_running
	return changed
end

function M.sweep_tabless_working(snap: any, now_sec: number): boolean
	local live_has_tabs: { [string]: boolean } = {}
	if snap and type(snap.sessions) == "table" then
		for _, s in ipairs(snap.sessions) do
			local has_t = type(s.tabs) == "table" and #s.tabs > 0
			live_has_tabs[M.skey_of(s)] = has_t
		end
	end

	local next_since: { [string]: number } = {}
	local to_pause: { string } = {}
	for skey, g in pairs(M.persisted.groups) do
		if g == "doing" then
			local has_tabs = live_has_tabs[skey]
			local tabless = if has_tabs ~= nil then (not has_tabs) else (M.persisted.saved_sessions[skey] ~= nil)
			if tabless then
				local since = tabless_since[skey] or now_sec
				next_since[skey] = since
				if (now_sec - since) >= M.TABLESS_PAUSE_SECS then
					table.insert(to_pause, skey)
				end
			end
		end
	end
	tabless_since = next_since
	table.sort(to_pause)
	local changed = false
	for _, skey in ipairs(to_pause) do
		auto_place_at_top(skey, "paused")
		tabless_since[skey] = nil
		changed = true
	end
	if changed then
		M.save()
	end
	return changed
end

function M.apply_snapshot(snap: any, now_sec: number?): boolean
	local now = now_sec or os.time()
	local live_skeys: { [string]: boolean } = {}
	local live_sessions = if snap and type(snap.sessions) == "table" then snap.sessions else {}
	for _, s in ipairs(live_sessions) do
		live_skeys[M.skey_of(s)] = true
	end
	for k, closed_at in pairs(closing_skeys) do
		if (now - closed_at) >= CLOSING_TTL_SECS or not live_skeys[k] then
			closing_skeys[k] = nil
		end
	end

	local changed = false
	for _, s in ipairs(live_sessions) do
		if not is_overview_placeholder(s) then
			local skey = M.skey_of(s)
			if not closing_skeys[skey] then
				local hname = if type(s.host_name) == "string" and s.host_name ~= "" then s.host_name else "local"
				local hkind = if type(s.host_kind) == "string" and s.host_kind ~= "" then s.host_kind else "local"
				local prev = M.persisted.saved_sessions[skey]
				local next_cwd = best_session_cwd(s) or (if prev then prev.last_cwd else nil)
				if
					not prev
					or prev.host_name ~= hname
					or prev.host_kind ~= hkind
					or prev.name ~= s.name
					or prev.last_cwd ~= next_cwd
				then
					M.persisted.saved_sessions[skey] = {
						host_name = hname,
						host_kind = hkind,
						name = s.name,
						last_cwd = next_cwd,
					}
					changed = true
				end
			end
		end
	end

	if M.apply_auto_promotion(snap, now) then
		changed = true
	end
	if M.sweep_tabless_working(snap, now) then
		changed = true
	end
	if changed then
		M.save()
	end
	return changed
end

local function is_auto_bot_session(sess: any, bot_names: { [string]: boolean }, bot_cwds: { [string]: boolean }): boolean
	if name_has_bot_prefix(sess.name) then
		return true
	end
	local skey = M.skey_of(sess)
	if bot_names[skey] or bot_names[string.lower(tostring(sess.name or ""))] then
		return true
	end
	local saved = M.persisted.saved_sessions[skey]
	if saved and saved.last_cwd then
		if cwd_is_bot_dir(saved.last_cwd) then
			return true
		end
		local nc = normalize_cwd(saved.last_cwd)
		if nc and bot_cwds[nc] then
			return true
		end
	end
	if type(sess.tabs) == "table" then
		for _, t in ipairs(sess.tabs) do
			if t.cwd then
				if cwd_is_bot_dir(t.cwd) then
					return true
				end
				local nc = normalize_cwd(t.cwd)
				if nc and bot_cwds[nc] then
					return true
				end
			end
			if type(t.panes) == "table" then
				for _, p in ipairs(t.panes) do
					if p.cwd then
						if cwd_is_bot_dir(p.cwd) then
							return true
						end
						local nc = normalize_cwd(p.cwd)
						if nc and bot_cwds[nc] then
							return true
						end
					end
				end
			end
		end
	end
	return false
end

function M.is_bot_session(sess: any, bots_snap: any): boolean
	local skey = M.skey_of(sess)
	local ov = M.persisted.session_bot_override[skey]
	if type(ov) == "boolean" then
		return ov
	end
	local bnames, bcwds = build_bot_index(bots_snap)
	return is_auto_bot_session(sess, bnames, bcwds)
end

local function new_counts()
	return { total = 0, running = 0, idle = 0, unread = 0, waiting = 0, marked = 0 }
end

local function accumulate_counts(sess: any, gc: { [string]: number })
	if type(sess.tabs) ~= "table" then
		return
	end
	for _, t in ipairs(sess.tabs) do
		if M.persisted.marked_tabs[tostring(t.id)] == true then
			gc.marked += 1
		end
		if type(t.panes) == "table" then
			for _, p in ipairs(t.panes) do
				if p.is_agent == true then
					gc.total += 1
					local st = p.status
					if st == "working" then
						gc.running += 1
					elseif st == "waiting" then
						gc.waiting += 1
						gc.idle += 1
					elseif st == "unread" then
						gc.unread += 1
						gc.idle += 1
					else
						gc.idle += 1
					end
				end
			end
		end
	end
end

local function sort_group_list(list: { any })
	table.sort(list, function(a, b)
		local ta = (a.group == "doing") and (#(a.info.tabs or {}) == 0)
		local tb = (b.group == "doing") and (#(b.info.tabs or {}) == 0)
		if ta ~= tb then
			return not ta
		end
		local oa = M.persisted.session_order[a.skey]
		local ob = M.persisted.session_order[b.skey]
		local na = if type(oa) == "number" then oa else 1e18
		local nb = if type(ob) == "number" then ob else 1e18
		if na ~= nb then
			return na < nb
		end
		local la = (a.info.host_kind == "local")
		local lb = (b.info.host_kind == "local")
		if la ~= lb then
			return la
		end
		local ha = tostring(a.info.host_name or "")
		local hb = tostring(b.info.host_name or "")
		if ha ~= hb then
			return ha < hb
		end
		local da = (a.info.dormant == true)
		local db = (b.info.dormant == true)
		if da ~= db then
			return not da
		end
		if a.info.id ~= b.info.id then
			return (a.info.id or 0) < (b.info.id or 0)
		end
		return tostring(a.info.name or "") < tostring(b.info.name or "")
	end)
	for i, item in ipairs(list) do
		item.pos = i
	end
end

function M.partitioned_groups(snap: any, bots_snap: any): { [string]: any }
	local mode = M.persisted.bot_session_mode
	local bnames, bcwds = build_bot_index(bots_snap)
	local raw_by_group: { [string]: { any } } = {}
	local parts: { [string]: any } = {}
	for _, g in ipairs(M.STAGES) do
		raw_by_group[g] = {}
		parts[g] = {
			regular = {},
			bots = {},
			regular_counts = new_counts(),
			bot_counts = new_counts(),
		}
	end

	for _, s in ipairs(M.all_sessions(snap)) do
		local skey = M.skey_of(s)
		local g = M.persisted.groups[skey]
		if not VALID_STAGES[g] then
			g = "todo"
		end
		local ov = M.persisted.session_bot_override[skey]
		local is_bot = if type(ov) == "boolean" then ov else is_auto_bot_session(s, bnames, bcwds)
		local part = parts[g]
		if mode == "mixed" then
			accumulate_counts(s, part.regular_counts)
		elseif mode == "grouped" then
			if is_bot then
				accumulate_counts(s, part.bot_counts)
			else
				accumulate_counts(s, part.regular_counts)
			end
		elseif mode == "hidden" then
			if not is_bot then
				accumulate_counts(s, part.regular_counts)
			end
		end
		table.insert(raw_by_group[g], {
			info = s,
			skey = skey,
			group = g,
			pos = 0,
			is_bot = is_bot,
		})
	end

	for _, g in ipairs(M.STAGES) do
		local list = raw_by_group[g]
		sort_group_list(list)
		local part = parts[g]
		for _, item in ipairs(list) do
			if mode == "mixed" then
				table.insert(part.regular, item)
			elseif mode == "grouped" then
				if item.is_bot then
					table.insert(part.bots, item)
				else
					table.insert(part.regular, item)
				end
			elseif mode == "hidden" then
				if not item.is_bot then
					table.insert(part.regular, item)
				end
			end
		end
	end
	return parts
end

function M.move_session_to(skey: string, target_group: string, target_pos: number?, snap: any, bots_snap: any)
	if not VALID_STAGES[target_group] or skey == "" then
		return
	end
	local old_group = M.persisted.groups[skey]
	local parts = M.partitioned_groups(snap, bots_snap)
	local target_keys: { string } = {}
	local target_part = parts[target_group]
	local combined: { any } = {}
	for _, it in ipairs(target_part.regular) do
		table.insert(combined, it)
	end
	for _, it in ipairs(target_part.bots) do
		table.insert(combined, it)
	end
	sort_group_list(combined)
	for _, it in ipairs(combined) do
		if it.skey ~= skey then
			table.insert(target_keys, it.skey)
		end
	end
	local ins = #target_keys + 1
	if type(target_pos) == "number" then
		ins = clamp(math.floor(target_pos), 1, #target_keys + 1)
	end
	table.insert(target_keys, ins, skey)

	M.persisted.groups[skey] = target_group
	M.persisted.manual_groups[skey] = true
	for i, k in ipairs(target_keys) do
		M.persisted.session_order[k] = i
	end

	if old_group and old_group ~= target_group and parts[old_group] then
		local old_combined: { any } = {}
		for _, it in ipairs(parts[old_group].regular) do
			table.insert(old_combined, it)
		end
		for _, it in ipairs(parts[old_group].bots) do
			table.insert(old_combined, it)
		end
		sort_group_list(old_combined)
		local n = 0
		for _, it in ipairs(old_combined) do
			if it.skey ~= skey then
				n += 1
				M.persisted.session_order[it.skey] = n
			end
		end
	end
	M.save()
end

function M.assign_session_stage(skey: string, stage: string)
	if not VALID_STAGES[stage] or skey == "" then
		return
	end
	M.persisted.groups[skey] = stage
	M.persisted.manual_groups[skey] = true
	M.save()
end

function M.mark_session_closing(skey: string, now_sec: number?)
	if skey == "" then
		return
	end
	closing_skeys[skey] = now_sec or os.time()
	M.persisted.saved_sessions[skey] = nil
	M.persisted.groups[skey] = nil
	M.persisted.manual_groups[skey] = nil
	M.persisted.session_order[skey] = nil
	M.persisted.fold_sessions[skey] = nil
	M.persisted.session_bot_override[skey] = nil
	M.save()
end

function M.handle_session_renamed(old_skey: string, new_skey: string, new_name: string)
	if old_skey == "" or new_skey == "" or old_skey == new_skey then
		return
	end
	if M.persisted.groups[old_skey] ~= nil then
		M.persisted.groups[new_skey] = M.persisted.groups[old_skey]
		M.persisted.groups[old_skey] = nil
	end
	if M.persisted.manual_groups[old_skey] ~= nil then
		M.persisted.manual_groups[new_skey] = M.persisted.manual_groups[old_skey]
		M.persisted.manual_groups[old_skey] = nil
	end
	if M.persisted.session_order[old_skey] ~= nil then
		M.persisted.session_order[new_skey] = M.persisted.session_order[old_skey]
		M.persisted.session_order[old_skey] = nil
	end
	if M.persisted.fold_sessions[old_skey] ~= nil then
		M.persisted.fold_sessions[new_skey] = M.persisted.fold_sessions[old_skey]
		M.persisted.fold_sessions[old_skey] = nil
	end
	if M.persisted.session_bot_override[old_skey] ~= nil then
		M.persisted.session_bot_override[new_skey] = M.persisted.session_bot_override[old_skey]
		M.persisted.session_bot_override[old_skey] = nil
	end
	local saved = M.persisted.saved_sessions[old_skey]
	if saved then
		M.persisted.saved_sessions[new_skey] = {
			host_name = saved.host_name,
			host_kind = saved.host_kind,
			name = new_name,
			last_cwd = saved.last_cwd,
		}
		M.persisted.saved_sessions[old_skey] = nil
	end
	M.save()
end

-- Simple mutations
function M.toggle_visible(explicit: boolean?): boolean
	if type(explicit) == "boolean" then
		M.persisted.visible = explicit
	else
		M.persisted.visible = not M.persisted.visible
	end
	M.save()
	return M.persisted.visible
end

function M.flip_side(): string
	M.persisted.side = if M.persisted.side == "right" then "left" else "right"
	M.save()
	return M.persisted.side
end

function M.toggle_auto_hide(explicit: boolean?): boolean
	if type(explicit) == "boolean" then
		M.persisted.auto_hide = explicit
	else
		M.persisted.auto_hide = not M.persisted.auto_hide
	end
	M.persisted.dock_mode = if M.persisted.auto_hide then "floating" else "inside"
	M.save()
	return M.persisted.auto_hide
end

function M.set_width(w: number): number
	local clamped = clamp(math.floor(w + 0.5), M.MIN_WIDTH_PX, M.MAX_WIDTH_PX)
	M.persisted.width_px = clamped
	M.save()
	return clamped
end

function M.toggle_fold_group(g: string)
	if not VALID_STAGES[g] then
		return
	end
	M.persisted.fold_groups[g] = if M.persisted.fold_groups[g] then nil else true
	M.save()
end

function M.toggle_fold_session(skey: string)
	M.persisted.fold_sessions[skey] = if M.persisted.fold_sessions[skey] then nil else true
	M.save()
end

function M.toggle_fold_tab(tid: any)
	local k = tostring(tid)
	M.persisted.fold_tabs[k] = if M.persisted.fold_tabs[k] then nil else true
	M.save()
end

function M.toggle_mark_tab(tid: any)
	local k = tostring(tid)
	M.persisted.marked_tabs[k] = if M.persisted.marked_tabs[k] then nil else true
	M.save()
end

function M.toggle_stage_vis(g: string)
	if not VALID_STAGES[g] then
		return
	end
	local cur = M.persisted.stage_vis[g] ~= false
	M.persisted.stage_vis[g] = if cur then false else nil
	M.save()
end

function M.toggle_badge_vis(field: string)
	local bv: any = M.persisted.badge_vis
	if type(bv[field]) == "boolean" then
		bv[field] = not bv[field]
		M.save()
	end
end

function M.toggle_hide_empty()
	M.persisted.hide_empty = not M.persisted.hide_empty
	M.save()
end

function M.toggle_show_cmd_tabs()
	M.persisted.show_cmd_tabs = not M.persisted.show_cmd_tabs
	M.save()
end

function M.cycle_bot_session_mode()
	local m = M.persisted.bot_session_mode
	if m == "grouped" then
		M.persisted.bot_session_mode = "hidden"
	elseif m == "hidden" then
		M.persisted.bot_session_mode = "mixed"
	else
		M.persisted.bot_session_mode = "grouped"
	end
	M.save()
end

function M.toggle_group_bots_expanded(g: string)
	if not VALID_STAGES[g] then
		return
	end
	M.persisted.expand_group_bots[g] = if M.persisted.expand_group_bots[g] then nil else true
	M.save()
end

function M.set_session_bot_override(skey: string, is_bot: boolean, snap: any, bots_snap: any)
	local bnames, bcwds = build_bot_index(bots_snap)
	local auto_val = false
	for _, s in ipairs(M.all_sessions(snap)) do
		if M.skey_of(s) == skey then
			auto_val = is_auto_bot_session(s, bnames, bcwds)
			break
		end
	end
	if is_bot == auto_val then
		M.persisted.session_bot_override[skey] = nil
	else
		M.persisted.session_bot_override[skey] = is_bot
	end
	M.save()
end

function M.toggle_show_bots_in_sidebar()
	M.persisted.show_bots_in_sidebar = not M.persisted.show_bots_in_sidebar
	if not M.persisted.show_bots_in_sidebar then
		M.persisted.sidebar_tab = "sessions"
	end
	M.save()
end

function M.set_sidebar_tab(tab: string)
	M.persisted.sidebar_tab = if tab == "bots" then "bots" else "sessions"
	M.save()
end

function M.toggle_fold_bot(bot_ref: string)
	if bot_ref == "" then
		return
	end
	M.persisted.fold_bots[bot_ref] = if M.persisted.fold_bots[bot_ref] then nil else true
	M.save()
end

function M.toggle_fold_bot_host(host_name: string)
	if host_name == "" then
		return
	end
	M.persisted.fold_bot_hosts[host_name] = if M.persisted.fold_bot_hosts[host_name] then nil else true
	M.save()
end

function M.set_overview_col_width(g: string, w: number)
	if not VALID_STAGES[g] then
		return
	end
	local clamped = clamp(math.floor(w + 0.5), M.OVERVIEW_COL_MIN_W, M.OVERVIEW_COL_MAX_W)
	if clamped == M.OVERVIEW_COL_DEFAULT_W then
		M.persisted.overview_col_widths[g] = nil
	else
		M.persisted.overview_col_widths[g] = clamped
	end
	M.save()
end

function M.set_overview_wait_width(w: number)
	M.persisted.overview_wait_width = clamp(math.floor(w + 0.5), M.OVERVIEW_WAIT_MIN_W, M.OVERVIEW_WAIT_MAX_W)
	M.save()
end

function M.reset_overview_widths()
	M.persisted.overview_col_widths = {}
	M.persisted.overview_wait_width = M.OVERVIEW_WAIT_DEFAULT_W
	M.save()
end

function M.collect_attention(snap: any, bots_snap: any): { waiting: { any }, unread: { any }, marked: { any } }
	local bnames, bcwds = build_bot_index(bots_snap)
	local waiting: { any } = {}
	local unread: { any } = {}
	local marked: { any } = {}
	local sessions = if snap and type(snap.sessions) == "table" then snap.sessions else {}

	for _, s in ipairs(sessions) do
		local skey = M.skey_of(s)
		local stage = M.persisted.groups[skey] or "todo"
		local stage_meta = M.STAGE_META[stage] or M.STAGE_META.todo
		local ov = M.persisted.session_bot_override[skey]
		local is_bot = if type(ov) == "boolean" then ov else is_auto_bot_session(s, bnames, bcwds)
		local host_name = if type(s.host_name) == "string" and s.host_name ~= "" then s.host_name else "local"
		for _, t in ipairs(s.tabs or {}) do
			if M.persisted.marked_tabs[tostring(t.id)] == true then
				table.insert(marked, {
					key = "m_" .. tostring(t.id),
					host_id = s.host_id or 0,
					host_name = host_name,
					session_id = s.id or 0,
					session_name = s.name or "",
					tab_id = t.id or 0,
					tab_pos = t.pos or 1,
					tab_title = t.title or "",
					pane_id = nil,
					detail = "đánh dấu · " .. stage_meta.label,
					is_plan = false,
					is_bot = is_bot,
					icon = t.icon or "terminal",
				})
			end
			for _, p in ipairs(t.panes or {}) do
				if p.is_agent == true then
					if p.status == "waiting" then
						local is_plan = (p.plan_pending == true) or (p.waiting_kind == "plan")
						local detail = if is_plan
							then "chờ duyệt plan"
							elseif p.waiting_kind == "permission" then "chờ cấp quyền"
							else "chờ trả lời"
						table.insert(waiting, {
							key = "w_" .. tostring(p.id),
							host_id = s.host_id or 0,
							host_name = host_name,
							session_id = s.id or 0,
							session_name = s.name or "",
							tab_id = t.id or 0,
							tab_pos = t.pos or 1,
							tab_title = t.title or "",
							pane_id = p.id,
							detail = detail,
							is_plan = is_plan,
							is_bot = is_bot,
							icon = p.icon or "app-omp",
							agent_kind = p.agent_kind or "",
							waiting_kind = p.waiting_kind or "waiting_input",
							waiting_prompt = p.waiting_prompt or "",
							waiting_options = p.waiting_options or {},
						})
					elseif p.status == "unread" then
						table.insert(unread, {
							key = "u_" .. tostring(p.id),
							host_id = s.host_id or 0,
							host_name = host_name,
							session_id = s.id or 0,
							session_name = s.name or "",
							tab_id = t.id or 0,
							tab_pos = t.pos or 1,
							tab_title = t.title or "",
							pane_id = p.id,
							detail = "làm xong · chưa xem",
							is_plan = false,
							is_bot = is_bot,
							icon = p.icon or "app-omp",
							agent_kind = p.agent_kind or "",
						})
					end
				end
			end
		end
	end
	return { waiting = waiting, unread = unread, marked = marked }
end

local function is_tab_cmd_only(t: any): boolean
	if t.has_agent == true then
		return false
	end
	local panes = t.panes or {}
	if #panes == 0 then
		return t.icon == nil or t.icon == "" or t.icon == "terminal"
	end
	for _, p in ipairs(panes) do
		if p.is_agent == true then
			return false
		end
		local pk = p.kind
		if pk ~= nil and pk ~= "" and pk ~= "terminal" then
			return false
		end
	end
	return true
end

local function project_pane(p: any): { [string]: any }
	return {
		id = p.id,
		title = p.title or "",
		subtitle = p.subtitle or "",
		kind = p.kind or "terminal",
		cwd = p.cwd or "",
		focused = p.focused == true,
		busy = p.busy == true,
		floating = p.floating == true,
		is_agent = p.is_agent == true,
		agent_kind = p.agent_kind or "",
		plan_pending = p.plan_pending == true,
		unread = p.unread == true,
		icon = p.icon or "terminal",
		status = p.status or "none",
		waiting_kind = p.waiting_kind or "",
		waiting_prompt = p.waiting_prompt or "",
		waiting_options = p.waiting_options or {},
	}
end

local function project_tab(t: any): { [string]: any }
	local panes_out: { any } = {}
	for _, p in ipairs(t.panes or {}) do
		table.insert(panes_out, project_pane(p))
	end
	local tid_str = tostring(t.id)
	return {
		id = t.id,
		pos = t.pos or 1,
		title = t.title or "",
		name = t.name or "",
		cwd = t.cwd or "",
		active = t.active == true,
		busy = t.busy == true,
		icon = t.icon or "terminal",
		has_agent = t.has_agent == true,
		cmd_only = is_tab_cmd_only(t),
		status = t.status or "none",
		marked = M.persisted.marked_tabs[tid_str] == true,
		folded = M.persisted.fold_tabs[tid_str] == true,
		panes = panes_out,
	}
end

local function project_session_item(item: any): { [string]: any }
	local s = item.info
	local tabs_out: { any } = {}
	local agent_count = 0
	local working_count = 0
	local waiting_count = 0
	for _, t in ipairs(s.tabs or {}) do
		table.insert(tabs_out, project_tab(t))
		for _, p in ipairs(t.panes or {}) do
			if p.is_agent == true then
				agent_count += 1
				if p.status == "working" then
					working_count += 1
				elseif p.status == "waiting" then
					waiting_count += 1
				end
			end
		end
	end
	return {
		id = s.id or 0,
		skey = item.skey,
		name = s.name or "",
		host_id = s.host_id or 0,
		host_name = s.host_name or "local",
		host_kind = s.host_kind or "local",
		host_state = s.host_state or "connected",
		current = s.current == true,
		locked = s.locked == true,
		busy = s.busy == true,
		dormant = s.dormant == true,
		status = s.status or "none",
		last_cwd = s.last_cwd or (if M.persisted.saved_sessions[item.skey] then M.persisted.saved_sessions[item.skey].last_cwd else "") or "",
		stage = item.group,
		pos = item.pos,
		is_bot = item.is_bot == true,
		folded = M.persisted.fold_sessions[item.skey] == true,
		agent_count = agent_count,
		working_count = working_count,
		waiting_count = waiting_count,
		tabs = tabs_out,
	}
end

local function build_groups_payload(snap: any, bots_snap: any): ({ any }, { running: number, waiting: number, unread: number, total_agents: number, total_sessions: number, bot_sessions: number })
	local parts = M.partitioned_groups(snap, bots_snap)
	local groups_out: { any } = {}
	local totals = {
		running = 0,
		waiting = 0,
		unread = 0,
		total_agents = 0,
		total_sessions = 0,
		bot_sessions = 0,
	}

	for _, g in ipairs(M.STAGES) do
		local part = parts[g]
		local reg_out: { any } = {}
		local bot_out: { any } = {}
		for _, it in ipairs(part.regular) do
			table.insert(reg_out, project_session_item(it))
		end
		for _, it in ipairs(part.bots) do
			table.insert(bot_out, project_session_item(it))
		end
		totals.running += part.regular_counts.running
		totals.waiting += part.regular_counts.waiting
		totals.unread += part.regular_counts.unread
		totals.total_agents += part.regular_counts.total
		totals.total_sessions += #reg_out
		totals.bot_sessions += #bot_out

		local visible = M.persisted.stage_vis[g] ~= false
		table.insert(groups_out, {
			id = g,
			label = M.STAGE_META[g].label,
			tone = M.STAGE_META[g].tone,
			visible = visible,
			folded = M.persisted.fold_groups[g] == true,
			bots_expanded = M.persisted.expand_group_bots[g] == true,
			regular = reg_out,
			bots = bot_out,
			counts = part.regular_counts,
			bot_counts = part.bot_counts,
			col_w = M.persisted.overview_col_widths[g] or M.OVERVIEW_COL_DEFAULT_W,
		})
	end
	return groups_out, totals
end

local function project_host_status(h: any, bot_count: number): { [string]: any }
	local hname = if type(h.host_name) == "string" and h.host_name ~= "" then h.host_name else tostring(h.name or "")
	return {
		host_name = hname,
		host_kind = tostring(h.host_kind or "local"),
		address = if type(h.address) == "string" then h.address else nil,
		transport = tostring(h.transport or "unknown"),
		online = h.online == true,
		rtt_ms = tonumber(h.rtt_ms),
		daemon_version = if type(h.daemon_version) == "string" then h.daemon_version else nil,
		max_concurrent_workers = tonumber(h.max_concurrent_workers) or 0,
		active_workers = tonumber(h.active_workers) or 0,
		last_error = if type(h.last_error) == "string" and h.last_error ~= "" then h.last_error else nil,
		enabled = h.enabled ~= false,
		auto_update = h.auto_update == true,
		install_state = tostring(h.install_state or "disabled"),
		install_step = if type(h.install_step) == "string" and h.install_step ~= "" then h.install_step else nil,
		remote_os = if type(h.remote_os) == "string" then h.remote_os else nil,
		remote_arch = if type(h.remote_arch) == "string" then h.remote_arch else nil,
		installed_build_id = if type(h.installed_build_id) == "string" then h.installed_build_id else nil,
		update_available = h.update_available == true,
		installed_plugin_version = if type(h.installed_plugin_version) == "string" then h.installed_plugin_version else nil,
		plugin_update_available = h.plugin_update_available == true,
		bots_count = bot_count,
	}
end

local function project_bot_summary(b: any): { [string]: any }
	local hname = tostring(b.host_name or "local")
	local slug = tostring(b.slug or "")
	local bref = hname .. "/" .. slug
	local chats_out: { any } = {}
	if type(b.chats) == "table" then
		for _, c in ipairs(b.chats) do
			if type(c) == "table" then
				table.insert(chats_out, {
					id = tostring(c.id or ""),
					bot_id = tostring(c.bot_id or ""),
					kind = tostring(c.kind or ""),
					title = tostring(c.title or "Chat"),
					tern_session_name = if type(c.tern_session_name) == "string" then c.tern_session_name else nil,
					tern_pane_id = tonumber(c.tern_pane_id),
					agent = tostring(c.agent or b.agent or "omp"),
					status = tostring(c.status or "idle"),
					last_ask = if type(c.last_ask) == "string" and c.last_ask ~= "" then c.last_ask else nil,
					last_answer = if type(c.last_answer) == "string" and c.last_answer ~= "" then c.last_answer else nil,
					updated_at = tonumber(c.updated_at) or 0,
				})
			end
		end
	end
	local workers_out: { any } = {}
	if type(b.workers) == "table" then
		for _, w in ipairs(b.workers) do
			if type(w) == "table" then
				table.insert(workers_out, {
					dispatch_id = tostring(w.dispatch_id or ""),
					task_id = tostring(w.task_id or ""),
					title = tostring(w.title or "Worker"),
					host_name = tostring(w.host_name or hname),
					agent = tostring(w.agent or "omp"),
					status = tostring(w.status or "running"),
					tern_session_name = if type(w.tern_session_name) == "string" then w.tern_session_name else nil,
					tern_pane_id = tonumber(w.tern_pane_id),
					worktree_branch = if type(w.worktree_branch) == "string" and w.worktree_branch ~= "" then w.worktree_branch else nil,
					progress_note = if type(w.progress_note) == "string" and w.progress_note ~= "" then w.progress_note else nil,
					started_at = tonumber(w.started_at) or 0,
				})
			end
		end
	end
	return {
		id = tostring(b.id or ""),
		slug = slug,
		bot_ref = bref,
		name = tostring(b.name or slug),
		host_name = hname,
		agent = tostring(b.agent or "omp"),
		model = if type(b.model) == "string" and b.model ~= "" then b.model else nil,
		effort = if type(b.effort) == "string" and b.effort ~= "" then b.effort else nil,
		automation_config = if type(b.automation_config) == "table" then b.automation_config else {},
		role = tostring(b.role or "worker_bot"),
		purpose = tostring(b.purpose or ""),
		paused = b.paused == true,
		status = tostring(b.status or "idle"),
		avatar_color = tostring(b.avatar_color or ""),
		home_chat_id = if type(b.home_chat_id) == "string" and b.home_chat_id ~= "" then b.home_chat_id else nil,
		chats = chats_out,
		workers = workers_out,
		needs_you_count = tonumber(b.needs_you_count) or 0,
		open_items_count = tonumber(b.open_items_count) or 0,
		updated_at = tonumber(b.updated_at) or 0,
	}
end

local function build_bots_summary(bots_snap: any): { [string]: any }
	if type(bots_snap) ~= "table" then
		return { available = false, daemon_connected = false, bots = 0, needs_you = 0, active_workers = 0, hosts = {} }
	end
	local counts_by_host: { [string]: number } = {}
	for _, b in ipairs(bots_snap.bots or {}) do
		if type(b) == "table" then
			local key = string.lower(tostring(b.host_name or "local"))
			counts_by_host[key] = (counts_by_host[key] or 0) + 1
		end
	end
	local hosts_out: { any } = {}
	for _, h in ipairs(bots_snap.hosts or {}) do
		if type(h) == "table" then
			local hname = tostring(h.host_name or h.name or "")
			table.insert(hosts_out, project_host_status(h, counts_by_host[string.lower(hname)] or 0))
		end
	end
	return {
		available = true,
		daemon_connected = bots_snap.daemon_connected == true,
		bots = if type(bots_snap.bots) == "table" then #bots_snap.bots else 0,
		needs_you = tonumber(bots_snap.needs_you_total) or 0,
		active_workers = tonumber(bots_snap.active_workers_total) or 0,
		hosts = hosts_out,
	}
end

local function build_sidebar_bots_model(bots_snap: any): { [string]: any }
	if type(bots_snap) ~= "table" then
		return {
			available = false,
			daemon_connected = false,
			needs_you_total = 0,
			active_workers_total = 0,
			local_build_id = nil,
			local_plugin_version = nil,
			hosts = {},
			bots = {},
		}
	end
	local counts_by_host: { [string]: number } = {}
	local bots_out: { any } = {}
	for _, b in ipairs(bots_snap.bots or {}) do
		if type(b) == "table" then
			local proj = project_bot_summary(b)
			table.insert(bots_out, proj)
			local key = string.lower(proj.host_name)
			counts_by_host[key] = (counts_by_host[key] or 0) + 1
		end
	end
	local hosts_out: { any } = {}
	for _, h in ipairs(bots_snap.hosts or {}) do
		if type(h) == "table" then
			local hname = tostring(h.host_name or h.name or "")
			table.insert(hosts_out, project_host_status(h, counts_by_host[string.lower(hname)] or 0))
		end
	end
	return {
		available = true,
		daemon_connected = bots_snap.daemon_connected == true,
		needs_you_total = tonumber(bots_snap.needs_you_total) or 0,
		active_workers_total = tonumber(bots_snap.active_workers_total) or 0,
		local_build_id = if type(bots_snap.local_build_id) == "string" then bots_snap.local_build_id else nil,
		local_plugin_version = if type(bots_snap.local_plugin_version) == "string" then bots_snap.local_plugin_version else nil,
		hosts = hosts_out,
		bots = bots_out,
	}
end

local function build_overview_bots_model(
	bots_snap: any,
	inspected_bot_ref: string?,
	home_files: { soul: string, memory: string, updated_at: number }?
): { [string]: any }
	local base = build_sidebar_bots_model(bots_snap)
	if type(bots_snap) ~= "table" then
		base.items = {}
		base.live_needs_you = {}
		base.runs = {}
		base.automations = {}
		base.groups = {}
		base.connectors = {}
		base.members = {}
		base.automation_defaults = {}
		base.agent_catalog = {}
		base.home_files = nil
		return base
	end

	-- Cap group messages to newest 60 per group to keep UI packets lightweight
	local groups_out: { any } = {}
	for _, g in ipairs(bots_snap.groups or {}) do
		if type(g) == "table" then
			local msgs = if type(g.messages) == "table" then g.messages else {}
			local start_idx = math.max(1, #msgs - 59)
			local capped: { any } = {}
			for i = start_idx, #msgs do
				table.insert(capped, msgs[i])
			end
			local gc = table.clone(g)
			gc.messages = capped
			table.insert(groups_out, gc)
		end
	end

	base.items = if type(bots_snap.items) == "table" then bots_snap.items else {}
	base.live_needs_you = if type(bots_snap.live_needs_you) == "table" then bots_snap.live_needs_you else {}
	base.runs = if type(bots_snap.runs) == "table" then bots_snap.runs else {}
	base.automations = if type(bots_snap.automations) == "table" then bots_snap.automations else {}
	base.groups = groups_out
	base.connectors = if type(bots_snap.connectors) == "table" then bots_snap.connectors else {}
	base.members = if type(bots_snap.members) == "table" then bots_snap.members else {}
	base.automation_defaults = if type(bots_snap.automation_defaults) == "table" then bots_snap.automation_defaults else {}
	base.agent_catalog = if type(bots_snap.agent_catalog) == "table" then bots_snap.agent_catalog else {}
	base.home_files = if type(inspected_bot_ref) == "string" and inspected_bot_ref ~= "" and home_files
		then {
			bot_ref = inspected_bot_ref,
			soul = home_files.soul,
			memory = home_files.memory,
		}
		else nil
	return base
end

function M.build_sidebar_model(snap: any, bots_snap: any): { [string]: any }
	local groups_out, totals = build_groups_payload(snap, bots_snap)
	local att = M.collect_attention(snap, bots_snap)
	return {
		side = M.persisted.side,
		auto_hide = M.persisted.auto_hide,
		width_px = M.persisted.width_px,
		hide_empty = M.persisted.hide_empty,
		show_cmd_tabs = M.persisted.show_cmd_tabs,
		bot_session_mode = M.persisted.bot_session_mode,
		show_bots_in_sidebar = M.persisted.show_bots_in_sidebar,
		sidebar_tab = if M.persisted.show_bots_in_sidebar then M.persisted.sidebar_tab else "sessions",
		badge_vis = M.persisted.badge_vis,
		totals = totals,
		groups = groups_out,
		attention = att,
		bots_summary = build_bots_summary(bots_snap),
		bots = build_sidebar_bots_model(bots_snap),
		fold_bots = M.persisted.fold_bots,
		fold_bot_hosts = M.persisted.fold_bot_hosts,
		now_sec = os.time(),
		focused_pane = if snap then snap.focused_pane else nil,
		focused_tab = if snap then snap.focused_tab else nil,
		focused_session = if snap then snap.focused_session else nil,
	}
end

function M.build_overview_model(
	snap: any,
	bots_snap: any,
	inspected_bot_ref: string?,
	home_files: { soul: string, memory: string, updated_at: number }?
): { [string]: any }
	local groups_out, totals = build_groups_payload(snap, bots_snap)
	local att = M.collect_attention(snap, bots_snap)
	return {
		bot_session_mode = M.persisted.bot_session_mode,
		show_cmd_tabs = M.persisted.show_cmd_tabs,
		badge_vis = M.persisted.badge_vis,
		hide_empty = M.persisted.hide_empty,
		wait_w = M.persisted.overview_wait_width,
		has_custom_widths = (M.persisted.overview_wait_width ~= M.OVERVIEW_WAIT_DEFAULT_W)
			or (next(M.persisted.overview_col_widths) ~= nil),
		totals = totals,
		groups = groups_out,
		attention = att,
		bots_summary = build_bots_summary(bots_snap),
		bots = build_overview_bots_model(bots_snap, inspected_bot_ref, home_files),
		now_sec = os.time(),
	}
end

function M.build_chrome_summary(snap: any, bots_snap: any): ({ [string]: any }, { any }, { [string]: any })
	local cur_sess = nil
	if snap and type(snap.sessions) == "table" then
		for _, s in ipairs(snap.sessions) do
			if s.current == true or (snap.focused_session ~= nil and s.id == snap.focused_session) then
				cur_sess = s
				break
			end
		end
	end
	local cur_stage = if cur_sess then (M.persisted.groups[M.skey_of(cur_sess)] or "todo") else "todo"
	local meta = M.STAGE_META[cur_stage] or M.STAGE_META.todo

	local total_agents = 0
	local working_count = 0
	local waiting_count = 0
	local unread_count = 0
	if snap and type(snap.sessions) == "table" then
		for _, s in ipairs(snap.sessions) do
			for _, t in ipairs(s.tabs or {}) do
				for _, p in ipairs(t.panes or {}) do
					if p.is_agent == true then
						total_agents += 1
						if p.status == "working" then
							working_count += 1
						elseif p.status == "waiting" then
							waiting_count += 1
						elseif p.status == "unread" then
							unread_count += 1
						end
					end
				end
			end
		end
	end

	local att = M.collect_attention(snap, bots_snap)
	local rows: { any } = {}
	local targets: { [string]: any } = {}
	local function push_rows(list: { any }, tone: string)
		for _, item in ipairs(list) do
			if #rows >= 24 then
				return
			end
			local id = item.key
			table.insert(rows, {
				id = id,
				label = item.host_name .. " · " .. item.session_name,
				text = "#" .. tostring(item.tab_pos) .. " " .. item.tab_title .. " — " .. item.detail,
				tone = tone,
				actions = { { id = "open", label = "Mở" } },
			})
			targets[id] = {
				host_id = item.host_id,
				session_id = item.session_id,
				tab_id = item.tab_id,
				pane_id = item.pane_id,
			}
		end
	end
	push_rows(att.waiting, "error")
	push_rows(att.unread, "ok")

	local summary = {
		visible = M.persisted.visible,
		stage_label = meta.label,
		stage_tone = meta.tone,
		working = working_count,
		waiting = waiting_count,
		unread = unread_count,
		total_agents = total_agents,
	}
	return summary, rows, targets
end

function M.merge_status(a: string, b: string): string
	if (STATUS_PRIO[b] or 0) > (STATUS_PRIO[a] or 0) then
		return b
	end
	return a
end

return M
