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
	badge_vis: { total: boolean, running: boolean, done: boolean, waiting: boolean, hide_zero: boolean },
	stage_vis: { [string]: boolean },
	hide_empty: boolean,
	show_cmd_tabs: boolean,
	bot_session_mode: string,
	session_bot_override: { [string]: boolean },
	expand_group_bots: { [string]: boolean },
	show_bots_in_sidebar: boolean,
	sidebar_tab: string,
	fold_bots: { [string]: boolean },
	fold_bot_hosts: { [string]: boolean },
	fold_bot_stages: { [string]: boolean },
	bot_order: { [string]: number },
	bots_group_by: string,
	bots_hide_empty: boolean,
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
			done = true,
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
		fold_bots = {},
		fold_bot_hosts = {},
		fold_bot_stages = {},
		bot_order = {},
		bots_group_by = "status",
		bots_hide_empty = false,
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
	p.fold_bots = ensure_table(p.fold_bots)
	p.fold_bot_hosts = ensure_table(p.fold_bot_hosts)
	p.fold_bot_stages = ensure_table(p.fold_bot_stages)
	p.bot_order = ensure_table(p.bot_order)
	if p.bots_group_by ~= "host" then
		p.bots_group_by = "status"
	end
	if type(p.bots_hide_empty) ~= "boolean" then
		p.bots_hide_empty = false
	end
	p.overview_col_widths = ensure_table(p.overview_col_widths)

	local bv = ensure_table(p.badge_vis)
	p.badge_vis = {
		total = if type(bv.total) == "boolean" then bv.total else true,
		running = if type(bv.running) == "boolean" then bv.running else true,
		-- Older state used `idle` for the non-working badge; keep its visibility when migrating.
		done = if type(bv.done) == "boolean"
			then bv.done
			elseif type(bv.idle) == "boolean" then bv.idle
			else true,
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
				local host = if type(b.host_name) == "string" and b.host_name ~= ""
					then b.host_name
					elseif type(b.host) == "string" and b.host ~= "" then b.host
					else "local"
				if type(b.session_name) == "string" and b.session_name ~= "" then
					names[host .. "::" .. b.session_name] = true
					names[string.lower(b.session_name)] = true
				end
				if type(b.slug) == "string" and b.slug ~= "" then
					local bs = "bot:" .. b.slug
					names[host .. "::" .. bs] = true
					names[string.lower(bs)] = true
				end
				if type(b.chats) == "table" then
					for _, c in ipairs(b.chats) do
						if type(c) == "table" and type(c.tern_session_name) == "string" and c.tern_session_name ~= "" then
							names[host .. "::" .. c.tern_session_name] = true
							names[string.lower(c.tern_session_name)] = true
						end
					end
				end
				if type(b.workers) == "table" then
					for _, w in ipairs(b.workers) do
						if type(w) == "table" and type(w.tern_session_name) == "string" and w.tern_session_name ~= "" then
							local whost = if type(w.host_name) == "string" and w.host_name ~= "" then w.host_name else host
							names[whost .. "::" .. w.tern_session_name] = true
							names[string.lower(w.tern_session_name)] = true
						end
					end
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
			if type(w) == "table" then
				local ws = if type(w.tern_session_name) == "string" and w.tern_session_name ~= ""
					then w.tern_session_name
					elseif type(w.session_name) == "string" and w.session_name ~= "" then w.session_name
					else nil
				if ws then
					local host = if type(w.host_name) == "string" and w.host_name ~= ""
						then w.host_name
						elseif type(w.host) == "string" and w.host ~= "" then w.host
						else "local"
					names[host .. "::" .. ws] = true
					names[string.lower(ws)] = true
				end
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
	return { total = 0, running = 0, done = 0, unread = 0, waiting = 0, marked = 0 }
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
					elseif st == "unread" then
						gc.unread += 1
						gc.done += 1
					else
						gc.done += 1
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
	local folded = M.persisted.fold_tabs[k] ~= false
	M.persisted.fold_tabs[k] = not folded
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

function M.toggle_fold_bot(bot_ref: string, explicit_folded: boolean?)
	if bot_ref == "" then
		return
	end
	if type(explicit_folded) == "boolean" then
		M.persisted.fold_bots[bot_ref] = explicit_folded
	else
		M.persisted.fold_bots[bot_ref] = not (M.persisted.fold_bots[bot_ref] == true)
	end
	M.save()
end

function M.toggle_fold_bot_host(host_name: string)
	if host_name == "" then
		return
	end
	M.persisted.fold_bot_hosts[host_name] = if M.persisted.fold_bot_hosts[host_name] then nil else true
	M.save()
end

function M.toggle_fold_bot_stage(stage: string)
	if stage == "" then
		return
	end
	M.persisted.fold_bot_stages[stage] = if M.persisted.fold_bot_stages[stage] then nil else true
	M.save()
end

function M.set_bots_group_by(mode: string)
	M.persisted.bots_group_by = if mode == "host" then "host" else "status"
	M.save()
end

function M.toggle_bots_hide_empty()
	M.persisted.bots_hide_empty = not M.persisted.bots_hide_empty
	M.save()
end

function M.set_all_bots_folded(brefs: { string }, folded: boolean)
	for _, bref in ipairs(brefs) do
		if type(bref) == "string" and bref ~= "" then
			M.persisted.fold_bots[bref] = folded
		end
	end
	M.save()
end

function M.reorder_bot(bot_ref: string, target_pos: number, scope_brefs: { string }, all_brefs: { string }?)
	if bot_ref == "" then
		return
	end
	local seen_scope: { [string]: boolean } = {}
	local new_scope: { string } = {}
	for _, ref in ipairs(scope_brefs) do
		if type(ref) == "string" and ref ~= "" and ref ~= bot_ref and not seen_scope[ref] then
			seen_scope[ref] = true
			table.insert(new_scope, ref)
		end
	end
	local ins = clamp(math.floor(target_pos), 1, #new_scope + 1)
	table.insert(new_scope, ins, bot_ref)

	local scope_set: { [string]: boolean } = {}
	for _, ref in ipairs(new_scope) do
		scope_set[ref] = true
	end

	local base = if type(all_brefs) == "table" and #all_brefs > 0 then all_brefs else new_scope
	local merged: { string } = {}
	local placed: { [string]: boolean } = {}
	local scope_cursor = 1
	for _, ref in ipairs(base) do
		if type(ref) == "string" and ref ~= "" then
			if scope_set[ref] then
				local next_ref = new_scope[scope_cursor]
				if next_ref and not placed[next_ref] then
					table.insert(merged, next_ref)
					placed[next_ref] = true
				end
				scope_cursor += 1
			elseif not placed[ref] then
				table.insert(merged, ref)
				placed[ref] = true
			end
		end
	end
	for i = scope_cursor, #new_scope do
		local next_ref = new_scope[i]
		if next_ref and not placed[next_ref] then
			table.insert(merged, next_ref)
			placed[next_ref] = true
		end
	end

	for i, ref in ipairs(merged) do
		M.persisted.bot_order[ref] = i
	end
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

local build_bot_sync_context: (snap: any, bots_snap: any) -> any

local function prompt_fingerprint(raw: any): string
	if type(raw) ~= "string" then
		return ""
	end
	local flat = string.gsub(raw, "%s+", " ")
	flat = string.gsub(flat, "^%s*(.-)%s*$", "%1")
	flat = string.lower(flat)
	if #flat > 80 then
		return string.sub(flat, 1, 80)
	end
	return flat
end

local function normalize_ask_options(raw_opts: any): { string }
	local out: { string } = {}
	if type(raw_opts) ~= "table" then
		return out
	end
	for oi, opt in ipairs(raw_opts) do
		if oi > 8 then
			break
		end
		local lbl = if type(opt) == "table" then tostring(opt.label or "") else tostring(opt)
		lbl = string.gsub(lbl, "^%s*(.-)%s*$", "%1")
		if lbl ~= "" then
			table.insert(out, lbl)
		end
	end
	return out
end

-- Work Item ids are per host (TTKK1 #4 and devmain #4 are different items), so
-- attention/dismiss keys carry uid when present; host scoping covers old snapshots.
local function bot_item_identity(it: any): string
	local uid = if type(it) == "table" and type(it.uid) == "string" then it.uid else ""
	if uid ~= "" then
		return uid
	end
	local host = if type(it) == "table" then tostring(it.host_name or "") else ""
	if host == "" and type(it) == "table" then
		host = string.gsub(tostring(it.bot_ref or ""), "/", ":")
	end
	local iid = if type(it) == "table" then tostring(it.id or "") else ""
	return host .. ":" .. iid
end

local function index_needs_you_items(bots_snap: any): ({ [string]: { any } }, { any })
	local by_bot: { [string]: { any } } = {}
	local all_ny: { any } = {}
	if type(bots_snap) ~= "table" or type(bots_snap.items) ~= "table" then
		return by_bot, all_ny
	end
	local seen: { [string]: boolean } = {}
	for _, it in ipairs(bots_snap.items) do
		if type(it) == "table" and it.status == "needs_you" then
			local ikey = bot_item_identity(it)
			if not seen[ikey] then
				seen[ikey] = true
				table.insert(all_ny, it)
				local bref = string.lower(tostring(it.bot_ref or ""))
				if bref ~= "" then
					local arr = by_bot[bref]
					if not arr then
						arr = {}
						by_bot[bref] = arr
					end
					table.insert(arr, it)
				end
			end
		end
	end
	return by_bot, all_ny
end

local function lookup_bot_ny_items(
	by_bot: { [string]: { any } }?,
	host_name: string,
	slug: string,
	bot_is_local: boolean
): { any }
	if not by_bot or slug == "" then
		return {}
	end
	local out: { any } = {}
	local seen: { [number]: boolean } = {}
	local function add_list(list: { any }?)
		if not list then
			return
		end
		for _, it in ipairs(list) do
			local iid = tonumber(it.id) or 0
			if not seen[iid] then
				seen[iid] = true
				table.insert(out, it)
			end
		end
	end
	local slower = string.lower(slug)
	add_list(by_bot[string.lower(host_name) .. "/" .. slower])
	if bot_is_local then
		add_list(by_bot["local/" .. slower])
	end
	return out
end

local function collect_attention_with_ctx(
	snap: any,
	bots_snap: any,
	pushed_map: { [string]: boolean }?,
	sync_ctx: any?
): {
	waiting: { any },
	bot_waiting: { any },
	live_bot_waiting: { any },
	bot_item_waiting: { any },
	session_waiting: { any },
	unread: { any },
	marked: { any },
}
	local ctx = sync_ctx or build_bot_sync_context(snap, bots_snap)
	local bnames, bcwds = build_bot_index(bots_snap)
	local waiting: { any } = {}
	local bot_waiting: { any } = {}
	local live_bot_waiting: { any } = {}
	local bot_item_waiting: { any } = {}
	local session_waiting: { any } = {}
	local unread: { any } = {}
	local marked: { any } = {}
	local seen_waiting_panes: { [number]: boolean } = {}
	local sessions = if snap and type(snap.sessions) == "table" then snap.sessions else {}
	local focused_sid: number? = if snap and type(snap.focused_session) == "number" then snap.focused_session else nil
	local focused_pid: number? = if snap and type(snap.focused_pane) == "number" then snap.focused_pane else nil

	local function push_waiting(item: any)
		table.insert(waiting, item)
		if item.is_bot == true then
			table.insert(bot_waiting, item)
			if item.source_kind == "bot_item" then
				table.insert(bot_item_waiting, item)
			else
				table.insert(live_bot_waiting, item)
			end
		else
			table.insert(session_waiting, item)
		end
	end

	-- 1. Live waiting/unread/marked tabs & panes from Tern window snapshot
	for _, s in ipairs(sessions) do
		local skey = M.skey_of(s)
		local stage = M.persisted.groups[skey] or "todo"
		local stage_meta = M.STAGE_META[stage] or M.STAGE_META.todo
		local ov = M.persisted.session_bot_override[skey]
		local is_bot = if type(ov) == "boolean" then ov else is_auto_bot_session(s, bnames, bcwds)
		local host_name = if type(s.host_name) == "string" and s.host_name ~= "" then s.host_name else "local"
		local in_foc_sess = if focused_sid ~= nil then (s.id == focused_sid) else (s.current == true)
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
						local pid = tonumber(p.id) or 0
						if pid > 0 and not seen_waiting_panes[pid] then
							seen_waiting_panes[pid] = true
							local bot_proj = if ctx then (ctx.bot_by_pane[pid] or ctx.bot_by_skey[skey]) else nil
							local effective_is_bot = is_bot or (bot_proj ~= nil)
							local is_plan = (p.plan_pending == true) or (p.waiting_kind == "plan")
							local wkind = if is_plan
								then "plan"
								elseif p.waiting_kind == "permission" then "permission"
								else tostring(p.waiting_kind or "waiting_input")
							local detail = if is_plan
								then "chờ duyệt plan"
								elseif wkind == "permission" then "chờ cấp quyền"
								else "chờ trả lời"
							local wprompt = if type(p.waiting_prompt) == "string" then p.waiting_prompt else ""
							local wopts = normalize_ask_options(p.waiting_options)
							local dkey = "pane:" .. tostring(pid) .. ":" .. wkind .. ":" .. prompt_fingerprint(wprompt)
							local pane_foc = if focused_pid ~= nil then (pid == focused_pid) else (p.focused == true)
							push_waiting({
								key = "pane:" .. tostring(pid),
								dismiss_key = dkey,
								source_kind = "live_pane",
								host_id = s.host_id or 0,
								host_name = host_name,
								bot_ref = if bot_proj then bot_proj.bot_ref else "",
								bot_name = if bot_proj then bot_proj.name else "",
								agent = tostring(p.agent_kind or (if bot_proj then bot_proj.agent else "omp")),
								session_running = true,
								session_id = s.id or 0,
								session_name = s.name or "",
								tab_id = t.id or 0,
								tab_pos = t.pos or 1,
								tab_title = t.title or "",
								pane_id = pid,
								pane_focused = pane_foc,
								in_focused_session = in_foc_sess,
								detail = detail,
								is_plan = is_plan,
								is_bot = effective_is_bot,
								icon = p.icon or "app-omp",
								agent_kind = p.agent_kind or "",
								waiting_kind = wkind,
								waiting_prompt = wprompt,
								waiting_options = wopts,
								pushed_to_notif = (pushed_map ~= nil and pushed_map[dkey] == true),
								overview_bot_ref = if bot_proj then bot_proj.bot_ref else nil,
							})
						end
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

	-- 2. Remote/unseen live waiting bot panes reported by tern-bot hub
	if type(bots_snap) == "table" and type(bots_snap.live_needs_you) == "table" then
		for _, live in ipairs(bots_snap.live_needs_you) do
			if type(live) == "table" then
				local pid = tonumber(live.pane_id) or 0
				if pid > 0 and not seen_waiting_panes[pid] then
					seen_waiting_panes[pid] = true
					local wkind = tostring(live.waiting_kind or "waiting_input")
					local is_plan = (wkind == "plan")
					local wprompt = if type(live.prompt) == "string" then live.prompt else ""
					local wopts = normalize_ask_options(live.options)
					local dkey = "pane:" .. tostring(pid) .. ":" .. wkind .. ":" .. prompt_fingerprint(wprompt)
					local detail = if is_plan
						then "chờ duyệt plan"
						elseif wkind == "permission" then "chờ cấp quyền"
						else "chờ trả lời"
					local bname = tostring(live.bot_name or live.bot_ref or "")
					local bref = tostring(live.bot_ref or "")
					push_waiting({
						key = "pane:" .. tostring(pid),
						dismiss_key = dkey,
						source_kind = "live_pane",
						host_id = 0,
						host_name = tostring(live.host_name or "local"),
						bot_ref = bref,
						bot_name = bname,
						agent = tostring(live.agent or "omp"),
						session_running = true,
						session_id = 0,
						session_name = tostring(live.session_name or bname),
						tab_id = 0,
						tab_pos = 1,
						tab_title = tostring(live.title or ""),
						pane_id = pid,
						pane_focused = false,
						in_focused_session = false,
						detail = detail,
						is_plan = is_plan,
						is_bot = true,
						icon = if type(live.agent) == "string" and live.agent ~= "" then ("app-" .. string.lower(live.agent)) else "app-omp",
						agent_kind = tostring(live.agent or ""),
						waiting_kind = wkind,
						waiting_prompt = wprompt,
						waiting_options = wopts,
						pushed_to_notif = (pushed_map ~= nil and pushed_map[dkey] == true),
						overview_bot_ref = bref,
					})
				end
			end
		end
	end

	-- 3. Bot Work Items with status == "needs_you" (synced to running session if live)
	if ctx and type(ctx.all_ny_items) == "table" then
		for _, it in ipairs(ctx.all_ny_items) do
			local iid = tonumber(it.id) or 0
			if iid > 0 then
				local ikey = bot_item_identity(it)
				local bref = tostring(it.bot_ref or "")
				local bname = tostring(it.bot_name or bref)
				local ask = if type(it.pending_ask) == "table" then it.pending_ask else nil
				local question = if ask and type(ask.question) == "string" and ask.question ~= ""
					then ask.question
					else tostring(it.title or "")
				local ask_ctx = if ask and type(ask.context) == "string" then ask.context else ""
				local opts = if ask then normalize_ask_options(ask.options) else {}
				local rec_idx = if ask and type(ask.recommended) == "number" then ask.recommended else nil
				local comment_id = if ask and type(ask.comment_id) == "string" and ask.comment_id ~= "" then ask.comment_id else nil
				local dkey = "item:" .. ikey .. ":" .. tostring(comment_id or it.version or 1) .. ":" .. prompt_fingerprint(question)
				local binding = ctx.item_bindings[ikey]
				-- A bot asking mid-turn on its own working pane has not stopped to wait;
				-- the ask resurfaces once that pane settles (hub reports status working too).
				if not (binding ~= nil and binding.origin_working == true) then
					local sess_running = (binding ~= nil and binding.session_running == true)
					local in_foc_sess = sess_running
						and (if focused_sid ~= nil then (binding.session_id == focused_sid) else (binding.sess_current == true))
					local detail = if sess_running
						then "cần duyệt"
						else "session đã tắt · trả lời sẽ mở mới"
					push_waiting({
						key = "item:" .. ikey,
						dismiss_key = dkey,
						source_kind = "bot_item",
						host_id = if sess_running then (binding.host_id or 0) else 0,
						host_name = tostring(it.host_name or (if binding then binding.host_name else "local")),
						bot_ref = bref,
						bot_name = bname,
						agent = if binding and binding.agent then binding.agent else "omp",
						item_id = iid,
						item_title = tostring(it.title or ""),
						comment_id = comment_id,
						ask_context = ask_ctx,
						recommended = rec_idx,
						session_running = sess_running,
						session_id = if sess_running then (binding.session_id or 0) else 0,
						session_name = if sess_running and binding.session_name and binding.session_name ~= "" then binding.session_name else bname,
						tab_id = if sess_running then (binding.tab_id or 0) else 0,
						tab_pos = if sess_running then (binding.tab_pos or 1) else 1,
						tab_title = "#" .. tostring(iid) .. " " .. tostring(it.title or ""),
						live_tab_title = if sess_running then (binding.tab_title or "") else "",
						pane_id = if sess_running then binding.pane_id else nil,
						pane_focused = if sess_running then (binding.pane_focused == true) else false,
						pane_working = if sess_running then (binding.pane_working == true) else false,
						in_focused_session = in_foc_sess,
						detail = detail,
						is_plan = false,
						is_bot = true,
						icon = "list-checks",
						agent_kind = "",
						waiting_kind = "item",
						waiting_prompt = question,
						waiting_options = opts,
						pushed_to_notif = (pushed_map ~= nil and pushed_map[dkey] == true),
						overview_bot_ref = bref,
					})
				end
			end
		end
	end

	-- Suppress duplicate unread rows for panes that already carry an active bot needs_you item.
	local bot_item_pane_ids: { [number]: boolean } = {}
	for _, it in ipairs(bot_item_waiting) do
		local pid = tonumber(it.pane_id)
		if pid and pid > 0 then
			bot_item_pane_ids[pid] = true
		end
	end
	if next(bot_item_pane_ids) ~= nil then
		local filtered_unread: { any } = {}
		for _, u in ipairs(unread) do
			local pid = tonumber(u.pane_id)
			if not (pid and bot_item_pane_ids[pid]) then
				table.insert(filtered_unread, u)
			end
		end
		unread = filtered_unread
	end

	return {
		waiting = waiting,
		bot_waiting = bot_waiting,
		live_bot_waiting = live_bot_waiting,
		bot_item_waiting = bot_item_waiting,
		session_waiting = session_waiting,
		unread = unread,
		marked = marked,
	}
end

function M.collect_attention(snap: any, bots_snap: any, pushed_map: { [string]: boolean }?): {
	waiting: { any },
	bot_waiting: { any },
	live_bot_waiting: { any },
	bot_item_waiting: { any },
	session_waiting: { any },
	unread: { any },
	marked: { any },
}
	return collect_attention_with_ctx(snap, bots_snap, pushed_map, nil)
end

function M.collect_active_dismiss_keys(att: any): { [string]: string }
	local out: { [string]: string } = {}
	if type(att) == "table" and type(att.waiting) == "table" then
		for _, item in ipairs(att.waiting) do
			if type(item) == "table" and type(item.dismiss_key) == "string" and item.dismiss_key ~= "" then
				out[item.dismiss_key] = tostring(item.key or item.dismiss_key)
			end
		end
	end
	return out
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
		folded = M.persisted.fold_tabs[tid_str] ~= false,
		panes = panes_out,
	}
end

local function project_session_item(item: any, ny_items_by_skey: { [string]: number }?, sync_ctx: any?): { [string]: any }
	local s = item.info
	local bot_proj = if sync_ctx and type(sync_ctx.bot_by_skey) == "table" then sync_ctx.bot_by_skey[item.skey] else nil
	if not bot_proj and item.is_bot == true and sync_ctx and type(sync_ctx.bot_by_ref) == "table" then
		local slug = string.match(string.lower(tostring(s.name or "")), "^bot:(.+)$")
		if slug then
			local hlower = string.lower(tostring(s.host_name or "local"))
			bot_proj = sync_ctx.bot_by_ref[hlower .. "/" .. slug]
				or sync_ctx.bot_by_ref[slug]
				or sync_ctx.bot_by_ref["local/" .. slug]
		end
	end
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
	local ny_item_cnt = if s.dormant ~= true and ny_items_by_skey then (ny_items_by_skey[item.skey] or 0) else 0
	waiting_count += ny_item_cnt
	local sess_status = s.status or "none"
	if ny_item_cnt > 0 and (sess_status == "none" or sess_status == "read" or sess_status == "unread") then
		sess_status = "waiting"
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
		status = sess_status,
		last_cwd = s.last_cwd or (if M.persisted.saved_sessions[item.skey] then M.persisted.saved_sessions[item.skey].last_cwd else "") or "",
		stage = item.group,
		pos = item.pos,
		is_bot = item.is_bot == true,
		bot_ref = if item.is_bot == true and bot_proj then tostring(bot_proj.bot_ref or "") else "",
		folded = M.persisted.fold_sessions[item.skey] == true,
		agent_count = agent_count,
		working_count = working_count,
		waiting_count = waiting_count,
		needs_you_items_count = ny_item_cnt,
		tabs = tabs_out,
	}
end

local function build_groups_payload(snap: any, bots_snap: any, sync_ctx: any?): ({ any }, { running: number, waiting: number, unread: number, total_agents: number, total_sessions: number, bot_sessions: number })
	local parts = M.partitioned_groups(snap, bots_snap)
	local ny_by_skey: { [string]: number }? = if sync_ctx then sync_ctx.ny_items_by_skey else nil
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
		local extra_reg_wait = 0
		local extra_bot_wait = 0
		for _, it in ipairs(part.regular) do
			local proj = project_session_item(it, ny_by_skey, sync_ctx)
			extra_reg_wait += proj.needs_you_items_count or 0
			table.insert(reg_out, proj)
		end
		for _, it in ipairs(part.bots) do
			local proj = project_session_item(it, ny_by_skey, sync_ctx)
			extra_bot_wait += proj.needs_you_items_count or 0
			table.insert(bot_out, proj)
		end
		if extra_reg_wait > 0 then
			part.regular_counts.waiting = (part.regular_counts.waiting or 0) + extra_reg_wait
		end
		if extra_bot_wait > 0 then
			part.bot_counts.waiting = (part.bot_counts.waiting or 0) + extra_bot_wait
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

local BOT_STATUS_COLS = {
	{ id = "working", label = "WORKING", auto_hide_empty = false },
	{ id = "active", label = "ĐANG MỞ", auto_hide_empty = false },
	{ id = "standby", label = "STANDBY", auto_hide_empty = false },
	{ id = "paused", label = "TẠM DỪNG", auto_hide_empty = true },
}

local function index_live_snap(snap: any, bots_snap: any): {
	pane_map: { [number]: { pane: any, tab: any, sess: any, skey: string } },
	sessions_by_name: { [string]: { { sess: any, skey: string } } },
	local_hosts: { [string]: boolean },
}
	local pane_map: { [number]: { pane: any, tab: any, sess: any, skey: string } } = {}
	local sessions_by_name: { [string]: { { sess: any, skey: string } } } = {}
	local local_hosts: { [string]: boolean } = { ["local"] = true }

	if type(bots_snap) == "table" and type(bots_snap.hosts) == "table" then
		for _, h in ipairs(bots_snap.hosts) do
			if type(h) == "table" and h.host_kind == "local" then
				local hn = tostring(h.host_name or h.name or "")
				if hn ~= "" then
					local_hosts[string.lower(hn)] = true
				end
			end
		end
	end
	if type(snap) == "table" and type(snap.hosts) == "table" then
		for _, h in ipairs(snap.hosts) do
			if type(h) == "table" and h.kind == "local" then
				local hn = tostring(h.name or "")
				if hn ~= "" then
					local_hosts[string.lower(hn)] = true
				end
			end
		end
	end

	if type(snap) == "table" and type(snap.sessions) == "table" then
		for _, s in ipairs(snap.sessions) do
			if type(s) == "table" then
				local skey = M.skey_of(s)
				local tabs = s.tabs
				if type(tabs) == "table" and #tabs > 0 then
					local sname = string.lower(tostring(s.name or ""))
					if sname ~= "" then
						local arr = sessions_by_name[sname]
						if not arr then
							arr = {}
							sessions_by_name[sname] = arr
						end
						table.insert(arr, { sess = s, skey = skey })
					end
					for _, t in ipairs(tabs) do
						if type(t) == "table" and type(t.panes) == "table" then
							for _, p in ipairs(t.panes) do
								if type(p) == "table" and type(p.id) == "number" then
									pane_map[p.id] = { pane = p, tab = t, sess = s, skey = skey }
								end
							end
						end
					end
				end
			end
		end
	end

	return {
		pane_map = pane_map,
		sessions_by_name = sessions_by_name,
		local_hosts = local_hosts,
	}
end

local function hosts_match(
	sess_host_name: string?,
	sess_host_kind: string?,
	bot_host_name: string,
	bot_is_local: boolean
): boolean
	local sh = string.lower(tostring(sess_host_name or "local"))
	local bh = string.lower(bot_host_name)
	if sh == bh then
		return true
	end
	if sess_host_kind == "local" and bot_is_local then
		return true
	end
	return false
end

local function sort_bots(list: { any }, standby_group_paused: boolean?)
	table.sort(list, function(a, b)
		local oa = M.persisted.bot_order[tostring(a.bot_ref or "")]
		local ob = M.persisted.bot_order[tostring(b.bot_ref or "")]
		local has_oa = (type(oa) == "number")
		local has_ob = (type(ob) == "number")
		if has_oa and has_ob and oa ~= ob then
			return oa < ob
		elseif has_oa ~= has_ob then
			return has_oa
		end
		if standby_group_paused == true then
			local pa = if a.live_state == "offline" then 2 elseif a.live_state == "paused" then 1 else 0
			local pb = if b.live_state == "offline" then 2 elseif b.live_state == "paused" then 1 else 0
			if pa ~= pb then
				return pa < pb
			end
		end
		local ia = tonumber(a.orig_idx) or 1e9
		local ib = tonumber(b.orig_idx) or 1e9
		if ia ~= ib then
			return ia < ib
		end
		local na = string.lower(tostring(a.name or a.slug or ""))
		local nb = string.lower(tostring(b.name or b.slug or ""))
		if na ~= nb then
			return na < nb
		end
		return tostring(a.bot_ref or "") < tostring(b.bot_ref or "")
	end)
end

local function trim_str(s: any): string
	if type(s) ~= "string" then
		return ""
	end
	return (string.gsub(s, "^%s*(.-)%s*$", "%1"))
end

local GENERIC_TAB_TITLES: { [string]: boolean } = {
	[""] = true,
	["chat"] = true,
	["shell"] = true,
	["pwsh"] = true,
	["pwsh.exe"] = true,
	["powershell"] = true,
	["cmd"] = true,
	["cmd.exe"] = true,
	["bash"] = true,
	["zsh"] = true,
	["fish"] = true,
	["sh"] = true,
	["terminal"] = true,
}

local function is_generic_tab_title(s: string): boolean
	local lower = string.lower(trim_str(s))
	if GENERIC_TAB_TITLES[lower] then
		return true
	end
	return string.match(lower, "^tab%s+%d+$") ~= nil
end

local GENERIC_CHAT_TITLES: { [string]: boolean } = {
	[""] = true,
	["new task chat"] = true,
	["chat"] = true,
	["home"] = true,
}

local function is_generic_chat_title(s: string): boolean
	return GENERIC_CHAT_TITLES[string.lower(trim_str(s))] == true
end

local function resolve_live_tab_title(tab: any, best_pane: any?, chat_meta: any?): string
	local t_name = trim_str(tab.name)
	if t_name ~= "" then
		return t_name
	end
	local t_title = trim_str(tab.title)
	if t_title ~= "" and not is_generic_tab_title(t_title) then
		return t_title
	end
	local p_title = if best_pane then trim_str(best_pane.title) else ""
	if p_title ~= "" and not is_generic_tab_title(p_title) then
		return p_title
	end
	local c_title = if chat_meta then trim_str(chat_meta.title) else ""
	if c_title ~= "" and not is_generic_chat_title(c_title) then
		return c_title
	end
	if t_title ~= "" then
		return t_title
	end
	if p_title ~= "" then
		return p_title
	end
	if c_title ~= "" then
		return c_title
	end
	return "Tab " .. tostring(tonumber(tab.pos) or 1)
end

local function project_bot_summary(
	b: any,
	live_idx: any?,
	ny_items_by_bot: { [string]: { any } }?,
	pane_owner: { [number]: string }?
): ({ [string]: any }, { [number]: any }, { [string]: number })
	local hname = tostring(b.host_name or "local")
	local hlower = string.lower(hname)
	local slug = tostring(b.slug or "")
	local slower = string.lower(slug)
	local bref = hname .. "/" .. slug
	local bref_lower = string.lower(bref)
	local function tab_claimed_by_other(tab: any): boolean
		if not pane_owner then
			return false
		end
		for _, p in ipairs(tab.panes or {}) do
			local owner = if type(p) == "table" then pane_owner[tonumber(p.id) or 0] else nil
			if owner and owner ~= bref_lower then
				return true
			end
		end
		return false
	end
	local bot_is_local = (hlower == "local") or (live_idx ~= nil and live_idx.local_hosts[hlower] == true)
	local ny_items = lookup_bot_ny_items(ny_items_by_bot, hname, slug, bot_is_local)

	local chats_out: { any } = {}
	local last_activity_at = tonumber(b.updated_at) or 0
	local candidate_snames: { [string]: boolean } = {}
	if slower ~= "" then
		candidate_snames["bot:" .. slower] = true
		candidate_snames["bot:" .. hlower .. "/" .. slower] = true
	end

	if type(b.chats) == "table" then
		for _, c in ipairs(b.chats) do
			if type(c) == "table" then
				local upd = tonumber(c.updated_at) or 0
				if upd > last_activity_at then
					last_activity_at = upd
				end
				local tsname = if type(c.tern_session_name) == "string" and c.tern_session_name ~= "" then c.tern_session_name else nil
				if tsname then
					candidate_snames[string.lower(tsname)] = true
				end
				table.insert(chats_out, {
					id = tostring(c.id or ""),
					bot_id = tostring(c.bot_id or ""),
					kind = tostring(c.kind or ""),
					title = tostring(c.title or "Chat"),
					tern_session_name = tsname,
					tern_pane_id = tonumber(c.tern_pane_id),
					agent = tostring(c.agent or b.agent or "omp"),
					status = tostring(c.status or "idle"),
					last_ask = if type(c.last_ask) == "string" and c.last_ask ~= "" then c.last_ask else nil,
					last_answer = if type(c.last_answer) == "string" and c.last_answer ~= "" then c.last_answer else nil,
					updated_at = upd,
				})
			end
		end
	end

	-- Match live Tern sessions, tabs, and panes for this bot
	local matched_sess_ids: { [number]: boolean } = {}
	local matched_skeys: { [string]: boolean } = {}
	local matched_pane_ids: { [number]: boolean } = {}
	local live_tab_map: { [number]: any } = {}
	local chat_by_tab_id: { [number]: any } = {}
	local live_chat_ids: { [string]: boolean } = {}
	local any_sess_current = false

	local function register_tab(sess: any, skey: string, tab: any, preferred_pane: any?, linked_chat: any?)
		local tid = tonumber(tab.id)
		if not tid then
			return
		end
		local sid = tonumber(sess.id) or 0
		if sid > 0 then
			matched_sess_ids[sid] = true
		end
		if skey ~= "" then
			matched_skeys[skey] = true
		end
		if sess.current == true then
			any_sess_current = true
		end
		if linked_chat and linked_chat.id ~= "" then
			live_chat_ids[linked_chat.id] = true
			if not chat_by_tab_id[tid] then
				chat_by_tab_id[tid] = linked_chat
			end
		end
		local panes = if type(tab.panes) == "table" then tab.panes else {}
		local best_pane: any = preferred_pane
		for _, p in ipairs(panes) do
			if type(p) == "table" and type(p.id) == "number" then
				matched_pane_ids[p.id] = true
				if not best_pane then
					best_pane = p
				elseif p.status == "waiting" and best_pane.status ~= "waiting" then
					best_pane = p
				elseif p.focused == true and best_pane.status ~= "waiting" then
					best_pane = p
				elseif p.status == "working" and best_pane.status ~= "waiting" and best_pane.focused ~= true then
					best_pane = p
				end
			end
		end
		local wkind: string? = nil
		local att_panes: { any } = {}
		local seen_ap: { [number]: boolean } = {}
		for _, p in ipairs(panes) do
			if type(p) == "table" and type(p.id) == "number" then
				if p.status == "waiting" then
					local is_plan = (p.plan_pending == true) or (p.waiting_kind == "plan")
					local pwk = if is_plan
						then "plan"
						elseif p.waiting_kind == "permission" then "permission"
						else tostring(p.waiting_kind or "waiting_input")
					if not wkind then
						wkind = if is_plan
							then "plan"
							elseif p.waiting_kind == "permission" then "permission"
							else "question"
					end
					if not seen_ap[p.id] then
						seen_ap[p.id] = true
						table.insert(att_panes, {
							pane_id = p.id,
							status = "waiting",
							host_id = tonumber(sess.host_id) or 0,
							is_plan = is_plan,
							waiting_kind = pwk,
							waiting_prompt = if type(p.waiting_prompt) == "string" then p.waiting_prompt else "",
							waiting_options = if type(p.waiting_options) == "table" then p.waiting_options else {},
							icon = tostring(p.icon or tab.icon or ""),
							agent_kind = tostring(p.agent_kind or ""),
						})
					end
				elseif p.status == "unread" then
					if not seen_ap[p.id] then
						seen_ap[p.id] = true
						table.insert(att_panes, {
							pane_id = p.id,
							status = "unread",
							host_id = tonumber(sess.host_id) or 0,
							is_plan = false,
							waiting_kind = "",
							waiting_prompt = "",
							waiting_options = {},
							icon = tostring(p.icon or tab.icon or ""),
							agent_kind = tostring(p.agent_kind or ""),
						})
					end
				end
			end
		end
		local chat_meta = chat_by_tab_id[tid] or linked_chat
		local tab_count_in_sess = if type(sess.tabs) == "table" then #sess.tabs else 0
		local sname = tostring(sess.name or "")
		local existing = live_tab_map[tid]
		local tstatus = tostring(tab.status or "none")
		local title = resolve_live_tab_title(tab, best_pane, chat_meta)
		local tab_name = if type(tab.name) == "string" and tab.name ~= "" then tab.name else nil
		if existing then
			if chat_meta and (existing.chat_id == nil or existing.chat_id == "") then
				existing.chat_id = chat_meta.id
				if existing.updated_at == 0 then
					existing.updated_at = chat_meta.updated_at or 0
				end
			end
			if wkind and not existing.waiting_kind then
				existing.waiting_kind = wkind
			end
			existing.title = title
			if tab_name then
				existing.name = tab_name
			end
			if #att_panes > 0 then
				local ex_aps = existing.att_panes or {}
				local ex_seen: { [number]: boolean } = {}
				for _, eap in ipairs(ex_aps) do
					ex_seen[eap.pane_id] = true
				end
				for _, ap in ipairs(att_panes) do
					if not ex_seen[ap.pane_id] then
						ex_seen[ap.pane_id] = true
						table.insert(ex_aps, ap)
					end
				end
				existing.att_panes = ex_aps
			end
			return
		end
		live_tab_map[tid] = {
			tab_id = tid,
			session_id = sid,
			skey = skey,
			session_name = sname,
			pos = tonumber(tab.pos) or 1,
			pane_id = if best_pane and type(best_pane.id) == "number" then best_pane.id else nil,
			chat_id = if chat_meta and chat_meta.id ~= "" then chat_meta.id else nil,
			name = tab_name,
			title = title,
			active = (tab.active == true) or (best_pane ~= nil and best_pane.focused == true),
			status = tstatus,
			waiting_kind = wkind,
			icon = tostring(tab.icon or (if best_pane then best_pane.icon else nil) or "message"),
			updated_at = if chat_meta then (chat_meta.updated_at or 0) else 0,
			is_last_tab_in_bot_sess = (tab_count_in_sess <= 1) and name_has_bot_prefix(sname),
			att_panes = att_panes,
		}
	end

	if live_idx ~= nil then
		-- 1. Match exact chat.tern_pane_id
		for _, c in ipairs(chats_out) do
			if c.tern_pane_id then
				local hit = live_idx.pane_map[c.tern_pane_id]
				if hit then
					matched_pane_ids[c.tern_pane_id] = true
					register_tab(hit.sess, hit.skey, hit.tab, hit.pane, c)
				end
			end
		end
		-- 2. Match live non-empty sessions by bot session names + host match
		for sname in pairs(candidate_snames) do
			local matches = live_idx.sessions_by_name[sname]
			if matches then
				for _, entry in ipairs(matches) do
					if hosts_match(entry.sess.host_name, entry.sess.host_kind, hname, bot_is_local) then
						local tabs_free: { any } = {}
						for _, t in ipairs(entry.sess.tabs or {}) do
							if not tab_claimed_by_other(t) then
								table.insert(tabs_free, t)
							end
						end
						if #tabs_free > 0 then
							local sid = tonumber(entry.sess.id) or 0
							if sid > 0 then
								matched_sess_ids[sid] = true
							end
							if entry.skey ~= "" then
								matched_skeys[entry.skey] = true
							end
							if entry.sess.current == true then
								any_sess_current = true
							end
							for _, t in ipairs(tabs_free) do
								register_tab(entry.sess, entry.skey, t, nil, nil)
							end
						end
					end
				end
			end
		end
	end

	local live_session_ids: { number } = {}
	for sid in pairs(matched_sess_ids) do
		table.insert(live_session_ids, sid)
	end
	table.sort(live_session_ids)

	local live_skeys: { string } = {}
	for sk in pairs(matched_skeys) do
		table.insert(live_skeys, sk)
	end
	table.sort(live_skeys)

	local live_pane_ids: { number } = {}
	for pid in pairs(matched_pane_ids) do
		table.insert(live_pane_ids, pid)
	end
	table.sort(live_pane_ids)

	local live_tabs: { any } = {}
	for _, t in pairs(live_tab_map) do
		table.insert(live_tabs, t)
	end
	table.sort(live_tabs, function(a, b)
		if a.session_id ~= b.session_id then
			return a.session_id < b.session_id
		end
		if a.pos ~= b.pos then
			return a.pos < b.pos
		end
		return a.tab_id < b.tab_id
	end)

	local history_chats: { any } = {}
	for _, c in ipairs(chats_out) do
		if not live_chat_ids[c.id] then
			table.insert(history_chats, c)
		end
	end
	table.sort(history_chats, function(a, b)
		if (a.updated_at or 0) ~= (b.updated_at or 0) then
			return (a.updated_at or 0) > (b.updated_at or 0)
		end
		return string.lower(tostring(a.title or "")) < string.lower(tostring(b.title or ""))
	end)

	local workers_out: { any } = {}
	local active_workers: { any } = {}
	local any_worker_waiting = false
	local waiting_workers_count = 0
	local any_worker_focused = false
	local first_waiting_worker: any = nil
	if type(b.workers) == "table" then
		for _, w in ipairs(b.workers) do
			if type(w) == "table" then
				local wpid = tonumber(w.tern_pane_id)
				local wstatus = string.lower(tostring(w.status or "running"))
				local is_live = false
				local is_focused = false
				local live_sid: number? = nil
				local live_tid: number? = nil
				local live_host_id = 0
				local live_tab_pos = 1
				local live_icon = "bolt"
				local live_agent_kind = ""
				local w_is_plan = false
				local w_waiting_kind = "waiting_input"
				local w_waiting_prompt = ""
				local w_waiting_options: { any } = {}
				local live_wstatus = if wstatus == "waiting_input" or wstatus == "waiting_reply"
					then "waiting"
					elseif wstatus == "running" or wstatus == "spawning" then "working"
					else "idle"
				if live_idx ~= nil and wpid then
					local hit = live_idx.pane_map[wpid]
					if hit then
						is_live = true
						is_focused = (hit.pane.focused == true)
						live_sid = tonumber(hit.sess.id)
						live_tid = tonumber(hit.tab.id)
						live_host_id = tonumber(hit.sess.host_id) or 0
						live_tab_pos = tonumber(hit.tab.pos) or 1
						live_icon = tostring(hit.pane.icon or hit.tab.icon or "bolt")
						live_agent_kind = tostring(hit.pane.agent_kind or "")
						w_is_plan = (hit.pane.plan_pending == true) or (hit.pane.waiting_kind == "plan")
						w_waiting_kind = if w_is_plan
							then "plan"
							elseif hit.pane.waiting_kind == "permission" then "permission"
							else tostring(hit.pane.waiting_kind or "waiting_input")
						w_waiting_prompt = if type(hit.pane.waiting_prompt) == "string" then hit.pane.waiting_prompt else ""
						w_waiting_options = if type(hit.pane.waiting_options) == "table" then hit.pane.waiting_options else {}
						if hit.pane.status == "waiting" then
							live_wstatus = "waiting"
						elseif hit.pane.status == "working" then
							live_wstatus = "working"
						elseif hit.pane.status == "unread" then
							live_wstatus = "unread"
						end
					end
				end
				if live_wstatus == "waiting" then
					any_worker_waiting = true
					waiting_workers_count += 1
					if not first_waiting_worker and is_live then
						first_waiting_worker = { session_id = live_sid, tab_id = live_tid, pane_id = wpid }
					end
				end
				if is_focused then
					any_worker_focused = true
				end
				local w_entry = {
					dispatch_id = tostring(w.dispatch_id or ""),
					task_id = tostring(w.task_id or ""),
					title = tostring(w.title or "Worker"),
					host_name = tostring(w.host_name or hname),
					agent = tostring(w.agent or "omp"),
					status = tostring(w.status or "running"),
					tern_session_name = if type(w.tern_session_name) == "string" then w.tern_session_name else nil,
					tern_pane_id = wpid,
					worktree_branch = if type(w.worktree_branch) == "string" and w.worktree_branch ~= "" then w.worktree_branch else nil,
					progress_note = if type(w.progress_note) == "string" and w.progress_note ~= "" then w.progress_note else nil,
					started_at = tonumber(w.started_at) or 0,
					is_live = is_live,
					is_focused = is_focused,
					live_session_id = live_sid,
					live_tab_id = live_tid,
					live_host_id = live_host_id,
					live_tab_pos = live_tab_pos,
					live_icon = live_icon,
					live_agent_kind = live_agent_kind,
					is_plan = w_is_plan,
					waiting_kind = w_waiting_kind,
					waiting_prompt = w_waiting_prompt,
					waiting_options = w_waiting_options,
					live_status = live_wstatus,
				}
				table.insert(workers_out, w_entry)
				local is_active_worker = is_live
					or live_wstatus == "waiting"
					or live_wstatus == "working"
					or wstatus == "spawning"
					or wstatus == "running"
					or wstatus == "waiting_reply"
					or wstatus == "waiting_input"
				if is_active_worker then
					table.insert(active_workers, w_entry)
				end
			end
		end
	end
	local active_workers_count = #active_workers

	local live_tab_count = #live_tabs
	local has_live_session = live_tab_count > 0
	local live_working_count = 0
	local live_waiting_count = 0
	local live_unread_count = 0
	local any_tab_active = false
	local first_waiting_tab: any = nil
	local first_active_tab: any = nil
	local first_working_tab: any = nil
	local first_waiting_kind: string? = nil

	for _, t in ipairs(live_tabs) do
		if t.active == true then
			any_tab_active = true
			if not first_active_tab then
				first_active_tab = t
			end
		end
		if t.status == "waiting" then
			live_waiting_count += 1
			if not first_waiting_tab then
				first_waiting_tab = t
				first_waiting_kind = t.waiting_kind or "question"
			end
		elseif t.status == "working" then
			live_working_count += 1
			if not first_working_tab then
				first_working_tab = t
			end
		elseif t.status == "unread" then
			live_unread_count += 1
		end
	end

	local is_current = any_tab_active or (has_live_session and any_sess_current) or any_worker_focused
	local raw_status = string.lower(tostring(b.status or "idle"))
	local needs_you_count = tonumber(b.needs_you_count) or 0

	local primary_live_target: any = nil
	if first_waiting_tab then
		primary_live_target = {
			session_id = first_waiting_tab.session_id,
			tab_id = first_waiting_tab.tab_id,
			pane_id = first_waiting_tab.pane_id,
		}
	elseif first_waiting_worker then
		primary_live_target = first_waiting_worker
	elseif first_active_tab then
		primary_live_target = {
			session_id = first_active_tab.session_id,
			tab_id = first_active_tab.tab_id,
			pane_id = first_active_tab.pane_id,
		}
	elseif first_working_tab then
		primary_live_target = {
			session_id = first_working_tab.session_id,
			tab_id = first_working_tab.tab_id,
			pane_id = first_working_tab.pane_id,
		}
	elseif live_tabs[1] then
		primary_live_target = {
			session_id = live_tabs[1].session_id,
			tab_id = live_tabs[1].tab_id,
			pane_id = live_tabs[1].pane_id,
		}
	end

	-- Match this bot's needs_you Work Items to its running session/tab/pane (never open closed sessions here).
	local item_bindings: { [string]: any } = {}
	local ny_skeys: { [string]: number } = {}
	local ny_waiting_count = 0
	if #ny_items > 0 then
		local chat_by_id: { [string]: any } = {}
		for _, c in ipairs(chats_out) do
			if c.id ~= "" then
				chat_by_id[c.id] = c
			end
		end
		for _, it in ipairs(ny_items) do
			local iid = tonumber(it.id) or 0
			if iid > 0 then
				local ikey = bot_item_identity(it)
				local origin_hit: any = nil
				local origin_cid = if type(it.origin_chat_id) == "string" and it.origin_chat_id ~= "" then it.origin_chat_id else nil
				if origin_cid and live_idx ~= nil then
					local oc = chat_by_id[origin_cid]
					if oc and oc.tern_pane_id then
						origin_hit = live_idx.pane_map[oc.tern_pane_id]
					end
				end
				local bound_hit = origin_hit
				if not bound_hit and primary_live_target and live_idx ~= nil then
					if primary_live_target.pane_id then
						bound_hit = live_idx.pane_map[primary_live_target.pane_id]
					end
				end
				if bound_hit then
					local tid = tonumber(bound_hit.tab.id) or 0
					local b_working = (bound_hit.pane.status == "working") or (bound_hit.pane.busy == true)
					-- Only the origin chat's working pane means the hub also reports the bot Working;
					-- a fallback-bound working pane belongs to another chat, so keep that ask visible.
					local origin_working = (origin_hit ~= nil and b_working)
					if not b_working and tid > 0 and live_tab_map[tid] then
						live_tab_map[tid].has_item_needs_you = true
						live_tab_map[tid].item_needs_you_count = (live_tab_map[tid].item_needs_you_count or 0) + 1
					end
					if not origin_working then
						ny_waiting_count += 1
						if bound_hit.skey and bound_hit.skey ~= "" then
							ny_skeys[bound_hit.skey] = (ny_skeys[bound_hit.skey] or 0) + 1
						end
					end
					item_bindings[ikey] = {
						session_running = true,
						host_id = tonumber(bound_hit.sess.host_id) or 0,
						host_name = tostring(bound_hit.sess.host_name or hname),
						session_id = tonumber(bound_hit.sess.id) or 0,
						session_name = tostring(bound_hit.sess.name or ""),
						sess_current = bound_hit.sess.current == true,
						skey = tostring(bound_hit.skey or ""),
						tab_id = tid,
						tab_pos = tonumber(bound_hit.tab.pos) or 1,
						tab_title = tostring(bound_hit.tab.title or ""),
						pane_id = tonumber(bound_hit.pane.id),
						pane_focused = bound_hit.pane.focused == true,
						pane_working = b_working,
						origin_working = origin_working,
						agent = tostring(b.agent or "omp"),
					}
				elseif has_live_session and primary_live_target then
					local fallback_tab = live_tab_map[tonumber(primary_live_target.tab_id) or 0]
					local fb_skey = if fallback_tab then tostring(fallback_tab.skey or "") else ""
					local fb_working = (fallback_tab ~= nil and fallback_tab.status == "working")
					ny_waiting_count += 1
					if not fb_working and fallback_tab then
						fallback_tab.has_item_needs_you = true
						fallback_tab.item_needs_you_count = (fallback_tab.item_needs_you_count or 0) + 1
					end
					if fb_skey ~= "" then
						ny_skeys[fb_skey] = (ny_skeys[fb_skey] or 0) + 1
					end
					item_bindings[ikey] = {
						session_running = true,
						host_id = 0,
						host_name = hname,
						session_id = tonumber(primary_live_target.session_id) or 0,
						session_name = if fallback_tab then tostring(fallback_tab.session_name or "") else "",
						sess_current = any_sess_current,
						skey = fb_skey,
						tab_id = tonumber(primary_live_target.tab_id) or 0,
						tab_pos = if fallback_tab then (fallback_tab.pos or 1) else 1,
						tab_title = if fallback_tab then tostring(fallback_tab.title or "") else "",
						pane_id = tonumber(primary_live_target.pane_id),
						pane_focused = false,
						pane_working = fb_working,
						origin_working = false,
						agent = tostring(b.agent or "omp"),
					}
				else
					ny_waiting_count += 1
					item_bindings[ikey] = {
						session_running = false,
						host_name = hname,
						agent = tostring(b.agent or "omp"),
					}
				end
			end
		end
	end

	-- Items bound to a working pane are mid-turn, not awaiting the owner; they surface
	-- once the pane settles. Subtract them from the daemon's combined needs_you count.
	local ny_working_count = math.max(0, #ny_items - ny_waiting_count)
	local effective_needs_you_count = math.max(0, needs_you_count - ny_working_count)
	local has_needs_you = (effective_needs_you_count > 0)
		or (ny_waiting_count > 0)
		or (live_waiting_count > 0)
		or any_worker_waiting
		or (raw_status == "needs_you" and ny_working_count == 0)
	local waiting_badge_count = math.max(effective_needs_you_count, live_waiting_count + waiting_workers_count + ny_waiting_count)
	if has_needs_you and waiting_badge_count == 0 then
		waiting_badge_count = 1
	end
	local waiting_kind: string? = nil
	if first_waiting_kind then
		waiting_kind = first_waiting_kind
	elseif any_worker_waiting then
		waiting_kind = "question"
	elseif effective_needs_you_count > 0 then
		waiting_kind = "item"
	end

	local has_active_work = live_working_count > 0
		or live_waiting_count > 0
		or (has_live_session and raw_status == "working" and active_workers_count == 0)

	local live_state = "standby"
	local status_col = "standby"
	local sort_rank = 5
	if raw_status == "offline" then
		live_state = "offline"
		status_col = if b.paused == true then "paused" else "standby"
		sort_rank = 8
	elseif b.paused == true then
		live_state = "paused"
		status_col = "paused"
		sort_rank = 7
	elseif raw_status == "working" or live_working_count > 0 or active_workers_count > 0 then
		live_state = "working"
		status_col = "working"
		sort_rank = 2
	elseif has_live_session then
		if live_unread_count > 0 then
			live_state = "unread"
			sort_rank = 3
		else
			live_state = "active"
			sort_rank = 4
		end
		status_col = "active"
	elseif raw_status == "error" then
		live_state = "error"
		status_col = "standby"
		sort_rank = 6
	else
		live_state = "standby"
		status_col = "standby"
		sort_rank = 5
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
		history_chats = history_chats,
		workers = workers_out,
		active_workers = active_workers,
		needs_you_count = effective_needs_you_count,
		has_needs_you = has_needs_you,
		waiting_badge_count = waiting_badge_count,
		open_items_count = tonumber(b.open_items_count) or 0,
		updated_at = tonumber(b.updated_at) or 0,
		last_activity_at = last_activity_at,
		-- Live Tern session enrichment
		has_live_session = has_live_session,
		is_current = is_current,
		live_state = live_state,
		status_col = status_col,
		sort_rank = sort_rank,
		has_active_work = has_active_work,
		live_session_ids = live_session_ids,
		live_skeys = live_skeys,
		live_pane_ids = live_pane_ids,
		live_tab_count = live_tab_count,
		live_working_count = live_working_count,
		live_waiting_count = live_waiting_count,
		live_unread_count = live_unread_count,
		active_workers_count = active_workers_count,
		waiting_kind = waiting_kind,
		primary_live_target = primary_live_target,
		live_tabs = live_tabs,
		needs_you_items_count = ny_waiting_count,
	}, item_bindings, ny_skeys
end

build_bot_sync_context = function(snap: any, bots_snap: any): any
	if type(bots_snap) ~= "table" then
		return nil
	end
	local live_idx = index_live_snap(snap, bots_snap)
	local ny_by_bot, all_ny_items = index_needs_you_items(bots_snap)
	local pane_owner: { [number]: string } = {}
	for _, b in ipairs(bots_snap.bots or {}) do
		if type(b) == "table" and type(b.chats) == "table" then
			local owner = string.lower(tostring(b.host_name or "local") .. "/" .. tostring(b.slug or ""))
			for _, c in ipairs(b.chats) do
				local pid = if type(c) == "table" then tonumber(c.tern_pane_id) else nil
				if pid then
					pane_owner[pid] = owner
				end
			end
		end
	end
	local counts_by_host: { [string]: number } = {}
	local bots_out: { any } = {}
	local by_col: { [string]: { any } } = {
		working = {},
		active = {},
		standby = {},
		paused = {},
	}
	local bot_by_ref: { [string]: any } = {}
	local bot_by_pane: { [number]: any } = {}
	local bot_by_skey: { [string]: any } = {}
	local item_bindings: { [string]: any } = {}
	local ny_items_by_skey: { [string]: number } = {}
	local live_sessions_total = 0
	local needs_you_bots = 0

	for idx, b in ipairs(bots_snap.bots or {}) do
		if type(b) == "table" then
			local proj, b_bindings, b_ny_skeys = project_bot_summary(b, live_idx, ny_by_bot, pane_owner)
			proj.orig_idx = idx
			table.insert(bots_out, proj)
			local hkey = string.lower(proj.host_name)
			counts_by_host[hkey] = (counts_by_host[hkey] or 0) + 1
			if proj.has_live_session then
				live_sessions_total += 1
			end
			if proj.has_needs_you == true then
				needs_you_bots += 1
			end
			local bucket = by_col[proj.status_col] or by_col.standby
			table.insert(bucket, proj)

			bot_by_ref[string.lower(proj.bot_ref)] = proj
			if live_idx.local_hosts[hkey] then
				bot_by_ref["local/" .. string.lower(proj.slug)] = proj
			end
			for _, pid in ipairs(proj.live_pane_ids or {}) do
				bot_by_pane[pid] = proj
			end
			for _, w in ipairs(proj.active_workers or {}) do
				if type(w.tern_pane_id) == "number" then
					bot_by_pane[w.tern_pane_id] = proj
				end
			end
			for _, sk in ipairs(proj.live_skeys or {}) do
				bot_by_skey[sk] = proj
			end
			for ikey, bind in pairs(b_bindings) do
				item_bindings[ikey] = bind
			end
			for sk, cnt in pairs(b_ny_skeys) do
				ny_items_by_skey[sk] = (ny_items_by_skey[sk] or 0) + cnt
			end
		end
	end
	sort_bots(bots_out, false)

	return {
		live_idx = live_idx,
		counts_by_host = counts_by_host,
		bots_out = bots_out,
		by_col = by_col,
		bot_by_ref = bot_by_ref,
		bot_by_pane = bot_by_pane,
		bot_by_skey = bot_by_skey,
		item_bindings = item_bindings,
		ny_items_by_skey = ny_items_by_skey,
		all_ny_items = all_ny_items,
		live_sessions_total = live_sessions_total,
		needs_you_bots = needs_you_bots,
	}
end

local function build_sidebar_bots_model(
	bots_snap: any,
	snap: any?,
	pushed_map: { [string]: boolean }?,
	sync_ctx: any?,
	att_override: any?
): { [string]: any }
	if type(bots_snap) ~= "table" then
		return {
			available = false,
			daemon_connected = false,
			needs_you_total = 0,
			active_workers_total = 0,
			needs_you_bots = 0,
			working_bots = 0,
			active_bots = 0,
			standby_bots = 0,
			live_sessions_total = 0,
			total_bots = 0,
			local_build_id = nil,
			local_plugin_version = nil,
			hosts = {},
			bots = {},
			status_groups = {},
			attention = { waiting = {}, unread = {} },
		}
	end
	local ctx = sync_ctx or build_bot_sync_context(snap, bots_snap)
	local counts_by_host = ctx.counts_by_host
	local bots_out = ctx.bots_out
	local by_col = ctx.by_col
	local live_sessions_total = ctx.live_sessions_total
	local needs_you_bots = ctx.needs_you_bots
	local att = att_override or collect_attention_with_ctx(snap, bots_snap, pushed_map, ctx)

	local bot_attention: { waiting: { any }, unread: { any } } = { waiting = {}, unread = {} }
	local emitted_bot_refs: { [string]: boolean } = {}
	for _, w in ipairs(att.bot_waiting or {}) do
		local entry = table.clone(w)
		if type(entry.bot_name) == "string" and entry.bot_name ~= "" then
			entry.session_name = entry.bot_name
		end
		table.insert(bot_attention.waiting, entry)
		if type(entry.bot_ref) == "string" and entry.bot_ref ~= "" then
			local lref = string.lower(entry.bot_ref)
			emitted_bot_refs[lref] = true
			local bproj = ctx.bot_by_ref[lref]
			if bproj and type(bproj.bot_ref) == "string" and bproj.bot_ref ~= "" then
				emitted_bot_refs[string.lower(bproj.bot_ref)] = true
			end
		end
	end

	local bot_item_pane_ids: { [number]: boolean } = {}
	for _, it in ipairs(att.bot_item_waiting or {}) do
		local pid = tonumber(it.pane_id)
		if pid and pid > 0 then
			bot_item_pane_ids[pid] = true
		end
	end

	local seen_att_panes: { [number]: boolean } = {}
	for _, proj in ipairs(bots_out) do
		for _, t in ipairs(proj.live_tabs or {}) do
			for _, ap in ipairs(t.att_panes or {}) do
				if not seen_att_panes[ap.pane_id] then
					seen_att_panes[ap.pane_id] = true
					if ap.status == "unread" and not bot_item_pane_ids[ap.pane_id] then
						table.insert(bot_attention.unread, {
							key = "bu_" .. tostring(ap.pane_id),
							host_id = ap.host_id or 0,
							host_name = proj.host_name,
							session_id = t.session_id,
							session_name = proj.name,
							tab_id = t.tab_id,
							tab_pos = t.pos or 1,
							tab_title = t.title,
							pane_id = ap.pane_id,
							detail = "làm xong · chưa xem",
							is_plan = false,
							is_bot = true,
							icon = if ap.icon ~= "" then ap.icon else t.icon,
							agent_kind = ap.agent_kind or "",
						})
					end
				end
			end
			t.att_panes = nil
		end

		for _, w in ipairs(proj.active_workers or {}) do
			if w.is_live == true and type(w.tern_pane_id) == "number" and not seen_att_panes[w.tern_pane_id] then
				if w.live_status == "unread" and not bot_item_pane_ids[w.tern_pane_id] then
					seen_att_panes[w.tern_pane_id] = true
					table.insert(bot_attention.unread, {
						key = "bwu_" .. tostring(w.tern_pane_id),
						host_id = w.live_host_id or 0,
						host_name = w.host_name or proj.host_name,
						session_id = w.live_session_id or 0,
						session_name = proj.name,
						tab_id = w.live_tab_id or 0,
						tab_pos = w.live_tab_pos or 1,
						tab_title = w.title,
						pane_id = w.tern_pane_id,
						detail = "làm xong · chưa xem",
						is_plan = false,
						is_bot = true,
						icon = if type(w.live_icon) == "string" and w.live_icon ~= "" then w.live_icon else "bolt",
						agent_kind = w.live_agent_kind or "",
					})
				end
			end
		end

		-- Fallback stub only when daemon reports needs_you_count > 0 without any item/pane entry.
		if proj.has_needs_you == true and not emitted_bot_refs[string.lower(proj.bot_ref)] then
			table.insert(bot_attention.waiting, {
				key = "bi_" .. proj.bot_ref,
				host_id = 0,
				host_name = proj.host_name,
				session_id = 0,
				session_name = proj.name,
				tab_id = 0,
				tab_pos = 1,
				tab_title = if proj.needs_you_count > 1 then (tostring(proj.needs_you_count) .. " quyết định") else "Cần duyệt",
				pane_id = nil,
				overview_bot_ref = proj.bot_ref,
				detail = "chờ duyệt quyết định",
				is_plan = false,
				is_bot = true,
				icon = "warn",
				agent_kind = "",
				waiting_kind = "item",
				waiting_prompt = "",
				waiting_options = {},
			})
		end
	end

	local status_groups: { any } = {}
	for _, col in ipairs(BOT_STATUS_COLS) do
		local list = by_col[col.id] or {}
		sort_bots(list, col.id == "standby")
		local has_cur = false
		local cur_bot_name: string? = nil
		for _, b in ipairs(list) do
			if b.is_current == true then
				has_cur = true
				cur_bot_name = b.name
				break
			end
		end
		table.insert(status_groups, {
			id = col.id,
			label = col.label,
			auto_hide_empty = col.auto_hide_empty,
			folded = M.persisted.fold_bot_stages[col.id] == true,
			has_cur = has_cur,
			cur_bot_name = cur_bot_name,
			count = #list,
			bots = list,
		})
	end

	local hosts_out: { any } = {}
	for _, h in ipairs(bots_snap.hosts or {}) do
		if type(h) == "table" then
			local hname = tostring(h.host_name or h.name or "")
			table.insert(hosts_out, project_host_status(h, counts_by_host[string.lower(hname)] or 0))
		end
	end
	-- bot_attention already excludes needs_you items whose bound pane is still working.
	local needs_you_total = #bot_attention.waiting
	return {
		available = true,
		daemon_connected = bots_snap.daemon_connected == true,
		needs_you_total = needs_you_total,
		active_workers_total = tonumber(bots_snap.active_workers_total) or 0,
		needs_you_bots = needs_you_bots,
		working_bots = #by_col.working,
		active_bots = #by_col.active,
		standby_bots = #by_col.standby,
		live_sessions_total = live_sessions_total,
		total_bots = #bots_out,
		local_build_id = if type(bots_snap.local_build_id) == "string" then bots_snap.local_build_id else nil,
		local_plugin_version = if type(bots_snap.local_plugin_version) == "string" then bots_snap.local_plugin_version else nil,
		hosts = hosts_out,
		bots = bots_out,
		status_groups = status_groups,
		attention = bot_attention,
	}
end

local function build_bots_summary(bots_snap: any, snap: any?, sb_override: any?): { [string]: any }
	if type(bots_snap) ~= "table" then
		return {
			available = false,
			daemon_connected = false,
			bots = 0,
			needs_you = 0,
			active_workers = 0,
			working_bots = 0,
			live_sessions = 0,
			hosts = {},
		}
	end
	local sb = sb_override or build_sidebar_bots_model(bots_snap, snap)
	return {
		available = true,
		daemon_connected = sb.daemon_connected == true,
		bots = sb.total_bots or 0,
		needs_you = sb.needs_you_total or 0,
		active_workers = sb.active_workers_total or 0,
		working_bots = sb.working_bots or 0,
		live_sessions = sb.live_sessions_total or 0,
		hosts = sb.hosts or {},
	}
end

local function build_overview_bots_model(
	bots_snap: any,
	inspected_bot_ref: string?,
	home_files: { soul: string, memory: string, updated_at: number }?,
	snap: any?,
	sb_override: any?
): { [string]: any }
	local base = sb_override or build_sidebar_bots_model(bots_snap, snap)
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

function M.build_sidebar_model(snap: any, bots_snap: any, pushed_map: { [string]: boolean }?): { [string]: any }
	local sync_ctx = build_bot_sync_context(snap, bots_snap)
	local groups_out, totals = build_groups_payload(snap, bots_snap, sync_ctx)
	local att = collect_attention_with_ctx(snap, bots_snap, pushed_map, sync_ctx)
	local sb_bots = build_sidebar_bots_model(bots_snap, snap, pushed_map, sync_ctx, att)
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
		bots_summary = build_bots_summary(bots_snap, snap, sb_bots),
		bots = sb_bots,
		fold_bots = M.persisted.fold_bots,
		fold_bot_hosts = M.persisted.fold_bot_hosts,
		fold_bot_stages = M.persisted.fold_bot_stages,
		bots_group_by = M.persisted.bots_group_by,
		bots_hide_empty = M.persisted.bots_hide_empty,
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
	home_files: { soul: string, memory: string, updated_at: number }?,
	pushed_map: { [string]: boolean }?
): { [string]: any }
	local sync_ctx = build_bot_sync_context(snap, bots_snap)
	local groups_out, totals = build_groups_payload(snap, bots_snap, sync_ctx)
	local att = collect_attention_with_ctx(snap, bots_snap, pushed_map, sync_ctx)
	local sb_bots = build_sidebar_bots_model(bots_snap, snap, pushed_map, sync_ctx, att)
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
		bots_summary = build_bots_summary(bots_snap, snap, sb_bots),
		bots = build_overview_bots_model(bots_snap, inspected_bot_ref, home_files, snap, sb_bots),
		now_sec = os.time(),
	}
end

function M.build_session_ask_model(
	snap: any,
	bots_snap: any,
	dismissed_map: { [string]: boolean }?,
	pushed_map: { [string]: boolean }?,
	att_override: any?
): { [string]: any }
	local att = att_override or M.collect_attention(snap, bots_snap, pushed_map)
	local focused_sess_name = ""
	if snap and type(snap.sessions) == "table" then
		for _, s in ipairs(snap.sessions) do
			if (snap.focused_session ~= nil and s.id == snap.focused_session) or s.current == true then
				focused_sess_name = tostring(s.name or "")
				break
			end
		end
	end
	local queue: { any } = {}
	for _, item in ipairs(att.waiting or {}) do
		local is_eligible = item.in_focused_session == true
			and ((item.source_kind == "bot_item" and item.pane_working ~= true) or (item.source_kind == "live_pane" and item.pane_focused ~= true))
		local is_dismissed = (dismissed_map ~= nil and type(item.dismiss_key) == "string" and dismissed_map[item.dismiss_key] == true)
		if is_eligible and not is_dismissed then
			table.insert(queue, item)
		end
	end
	return {
		active = #queue > 0,
		side = M.persisted.side,
		auto_hide = M.persisted.auto_hide,
		visible = M.persisted.visible,
		width_px = M.persisted.width_px,
		session_name = focused_sess_name,
		items = queue,
		total_notif_waiting = #(att.waiting or {}),
	}
end

function M.build_chrome_summary(
	snap: any,
	bots_snap: any,
	pushed_map: { [string]: boolean }?
): ({ [string]: any }, { any }, { [string]: any })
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

	local att = M.collect_attention(snap, bots_snap, pushed_map)
	local rows: { any } = {}
	local targets: { [string]: any } = {}
	local function push_rows(list: { any }, tone: string)
		for _, item in ipairs(list) do
			if #rows >= 24 then
				return
			end
			local id = item.key
			local label = if item.source_kind == "bot_item" and item.session_running == false
				then (tostring(item.bot_name or item.session_name) .. " · đã tắt")
				else (tostring(item.host_name) .. " · " .. tostring(item.session_name))
			local text = if item.source_kind == "bot_item"
				then (tostring(item.tab_title) .. " — " .. tostring(item.detail))
				else ("#" .. tostring(item.tab_pos) .. " " .. tostring(item.tab_title) .. " — " .. tostring(item.detail))
			table.insert(rows, {
				id = id,
				label = label,
				text = text,
				tone = tone,
				actions = { { id = "open", label = "Mở" } },
			})
			targets[id] = {
				host_id = item.host_id,
				session_id = item.session_id,
				tab_id = item.tab_id,
				pane_id = item.pane_id,
				source_kind = item.source_kind,
				session_running = item.session_running,
				bot_ref = item.bot_ref,
				item_id = item.item_id,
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
		waiting = math.max(waiting_count, #(att.waiting or {})),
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
