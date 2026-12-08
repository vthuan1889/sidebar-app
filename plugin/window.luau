--!strict
-- Thin Luau Bridge for Sidebar Kanban (Rune Companion App).
-- Zero canvas panes, zero fake sessions, zero polling drag helpers.
-- Streams state snapshots and receives commands over `tern.process.spawn` NDJSON stdio.

local APP_NAME = "tern-sidebar.exe"
local PLAN_SWEEP_MAX = 2

local SIDEBAR_TITLE = "Kanban"
local OVERVIEW_TITLE = "Tổng quan"
local WAITING_TITLE = "Agent chờ"
local OVERVIEW_SESSION = "Kanban Tổng quan"
local EMPTY_TITLE = "Không có pane"

local function is_overview_title(title: string?): boolean
	return title == OVERVIEW_TITLE or title == WAITING_TITLE
end

local function is_empty_title(title: string?): boolean
	return title == EMPTY_TITLE
end

local function is_ignored_pane_info(p: PaneInfo): boolean
	if p.parked == true or is_overview_title(p.title) or is_empty_title(p.title) then
		return true
	end
	local block = p.block
	local is_canvas = (
		p.kind == "canvas"
		or p.kind == "plugin"
		or p.program == "tern.canvas"
		or block == "tern.canvas"
		or block == "plugin.tern.canvas"
		or (type(block) == "string" and string.sub(block, 1, 9) == "sidebar2.")
		or (p.kind == nil and (p.program == nil or p.program == ""))
	)
	if is_canvas and (p.title == SIDEBAR_TITLE or p.title == "Canvas" or p.title == "TestRemoteCanvas") then
		return true
	end
	return false
end

local function collect_ignored_panes(cx: WindowCx, plist: { PaneInfo }?): { [number]: boolean }
	local ignored: { [number]: boolean } = {}
	local ok_c, clist = pcall(function()
		return cx.canvas:list()
	end)
	if ok_c and type(clist) == "table" then
		for _, c in ipairs(clist) do
			if
				c.owner == "sidebar2"
				or c.title == SIDEBAR_TITLE
				or is_overview_title(c.title)
				or is_empty_title(c.title)
			then
				ignored[c.pane] = true
			end
		end
	end
	local panes_list: { PaneInfo }? = plist
	if panes_list == nil then
		local ok_p, fetched = pcall(function()
			return cx.session:panes()
		end)
		if ok_p and type(fetched) == "table" then
			panes_list = fetched
		end
	end
	if panes_list then
		for _, p in ipairs(panes_list) do
			if is_ignored_pane_info(p) then
				ignored[p.pane] = true
			end
		end
	end
	return ignored
end

local function tab_agent_icon_of(panes: { any }): string?
	for _, p in ipairs(panes) do
		if p.is_agent == true and p.busy == true and type(p.icon) == "string" then
			return p.icon
		end
	end
	for _, p in ipairs(panes) do
		if p.is_agent == true and p.focused == true and type(p.icon) == "string" then
			return p.icon
		end
	end
	for _, p in ipairs(panes) do
		if p.is_agent == true and type(p.icon) == "string" then
			return p.icon
		end
	end
	return nil
end

type ItemStatus = "none" | "read" | "unread" | "waiting" | "working"

local STATUS_PRIO: { [ItemStatus]: number } = {
	none = 0,
	read = 1,
	unread = 2,
	waiting = 3,
	working = 4,
}

local function merge_status(a: ItemStatus, b: ItemStatus): ItemStatus
	if (STATUS_PRIO[b] or 0) > (STATUS_PRIO[a] or 0) then
		return b
	end
	return a
end

local AGENT_ICONS: { { string } } = {
	{ "opencode", "provider-opencode" },
	{ "omp", "app-omp" },
	{ "claude", "app-claude" },
	{ "codex", "app-codex" },
	{ "hermes", "app-hermes" },
	{ "gemini", "mi-gemini-ai" },
	{ "copilot", "mi-copilot" },
	{ "cursor", "mi-cursor" },
	{ "cline", "mi-cline" },
	{ "devin", "provider-devin" },
	{ "kilo", "provider-kilo" },
	{ "kimi", "provider-kimi-code" },
	{ "qwen", "provider-qwen-portal" },
	{ "deepseek", "provider-deepseek" },
	{ "aider", "sparkle" },
	{ "goose", "sparkle" },
	{ "carly", "sparkle" },
}

local function agent_kind_from_text(s: string?): (string?, string?)
	if not s or s == "" then
		return nil, nil
	end
	local lower = string.lower(s)
	for _, pair in ipairs(AGENT_ICONS) do
		if string.find(lower, "%f[%w]" .. pair[1] .. "%f[%W]") then
			return pair[1], pair[2]
		end
	end
	return nil, nil
end

local function is_ai_agent_pane(pinfo: PaneInfo, astate: string?, acmd: string?, tab_prog: string?): boolean
	if astate ~= nil or pinfo.kind == "agent" or pinfo.kind == "carly" then
		return true
	end
	local k1 = agent_kind_from_text(pinfo.program)
	local k2 = agent_kind_from_text(acmd)
	local k3 = agent_kind_from_text(tab_prog)
	if k1 or k2 or k3 then
		return true
	end
	if pinfo.running then
		local k4 = agent_kind_from_text(pinfo.running.line)
		if k4 then
			return true
		end
	end
	local ttl = pinfo.title or ""
	if string.find(ttl, "✦", 1, true) then
		return true
	end
	return false
end

local function strip_leading_title_icon(s: string): string
	local out = string.gsub(s, "^%s+", "")
	while out ~= "" do
		local ok, cp = pcall(utf8.codepoint, out, 1)
		if not ok or type(cp) ~= "number" then
			break
		end
		local glyph = (cp >= 0xE000 and cp <= 0xF8FF)
			or (cp >= 0xF0000 and cp <= 0xFFFFD)
			or (cp >= 0x100000 and cp <= 0x10FFFD)
			or cp == 0x2726
		if not glyph then
			break
		end
		local byte_len = if cp < 0x80 then 1 elseif cp < 0x800 then 2 elseif cp < 0x10000 then 3 else 4
		out = string.sub(out, byte_len + 1)
		out = string.gsub(out, "^%s+", "")
	end
	return out
end

local function short_text(s: string?, max_len: number): string
	if not s or s == "" then
		return ""
	end
	local clean = string.gsub(s, "[\r\n\t]+", " ")
	if #clean <= max_len then
		return clean
	end
	return string.sub(clean, 1, max_len - 1) .. "…"
end

local function resolve_pane_icon(pinfo: PaneInfo, is_agent: boolean, acmd: string?, tab_prog: string?): (string, string?)
	if is_agent then
		local k, ic = agent_kind_from_text(acmd)
		if not ic then
			k, ic = agent_kind_from_text(pinfo.running and pinfo.running.line)
		end
		if not ic then
			k, ic = agent_kind_from_text(pinfo.program)
		end
		if not ic then
			k, ic = agent_kind_from_text(tab_prog)
		end
		if not ic then
			k, ic = agent_kind_from_text(pinfo.last and pinfo.last.line)
		end
		if not ic then
			k, ic = agent_kind_from_text(pinfo.title)
		end
		if ic then
			return ic, k
		end
		if pinfo.kind == "carly" then
			return "sparkle", "carly"
		end
		return "app-omp", "omp"
	end
	local kind = pinfo.kind or "terminal"
	if kind == "file" then
		return "file-code", nil
	elseif kind == "git" then
		return "branch", nil
	elseif kind == "browser" then
		return "globe", nil
	elseif kind == "database" then
		return "database", nil
	elseif kind == "notebook" then
		return "note", nil
	elseif kind == "board" then
		return "kanban", nil
	elseif kind == "procs" or kind == "profile" then
		return "cpu", nil
	elseif kind == "screen" then
		return "monitor", nil
	elseif kind == "canvas" then
		return "canvas", nil
	end
	return "terminal", nil
end

local function collect_tree_panes(node: TabTree?, out: { number })
	if not node then
		return
	end
	if type(node.pane) == "number" then
		table.insert(out, node.pane)
		return
	end
	collect_tree_panes(node[1], out)
	collect_tree_panes(node[2], out)
end

local function tab_all_panes(cx: WindowCx, tab_id: number): { number }
	local out: { number } = {}
	local ok, lay = pcall(function()
		return cx.session:layout(tab_id)
	end)
	if ok and lay then
		collect_tree_panes(lay.root, out)
		if type(lay.floats) == "table" then
			for _, f in ipairs(lay.floats) do
				if type(f.pane) == "number" then
					table.insert(out, f.pane)
				end
			end
		end
	end
	return out
end

-- ---------------------------------------------------------------------------
-- Bridge runtime state
-- ---------------------------------------------------------------------------
local child: Child? = nil
local app_ready = false
local unloading = false
local last_css_src = ""
local last_snapshot_fp = ""
local push_timer: TimerHandle? = nil
local restart_timestamps: { number } = {}

local pane_notif: { [number]: "waiting" | "done" | "error" } = {}
local plan_pending: { [number]: boolean } = {}
local prev_pane_busy: { [number]: boolean } = {}
local known_agents: { [number]: boolean } = {}
local ack_alerts: { [number]: boolean } = {}
local focus_rank: { [number]: number } = {}
local focus_rank_seq = 0
local last_user_pane_by_tab: { [number]: number } = {}
local last_active_tab_by_session: { [number]: number } = {}
local chrome_tab_titles: { [number]: string } = {}

-- Cached chrome values fed back from Companion App
local chrome_state = {
	visible = true,
	stage_label = "TODO",
	stage_tone = "info",
	working = 0,
	waiting = 0,
	unread = 0,
	total_agents = 0,
}
local widget_card_rows: { WidgetCardRow } = {}
local widget_card_targets: { [string]: { host_id: number, session_id: number, tab_id: number?, pane_id: number? } } = {}

local function resolve_app_exe(): string?
	local base = tern.plugin.dir
	local candidates = {
		base .. "/../target/release/" .. APP_NAME,
		base .. "/" .. APP_NAME,
		base .. "/../target/debug/" .. APP_NAME,
	}
	for _, p in ipairs(candidates) do
		if tern.fs.exists(p) then
			return p
		end
	end
	return nil
end

local function apply_dock_css(visible: boolean, side: string, width_px: number, reserve_space: boolean)
	local src = ""
	if visible and reserve_space then
		local w = math.max(220, math.min(760, math.floor(width_px + 0.5)))
		if side == "right" then
			src = string.format("main#panel > div.tn-stage { margin-right: %dpx !important; }", w)
		else
			src = string.format("main#panel > div.tn-stage { margin-left: %dpx !important; }", w)
		end
	end
	if src == last_css_src then
		return
	end
	last_css_src = src
	pcall(tern.css, "dock_space", src)
end

local function send_msg(msg: { [string]: any }): boolean
	if not child then
		return false
	end
	local ok_enc, encoded = pcall(tern.json.encode, msg)
	if not ok_enc or type(encoded) ~= "string" then
		return false
	end
	local ok_w = pcall(function()
		if child then
			child:write(encoded .. "\n")
		end
	end)
	return ok_w
end

local function is_theme_dark(cx: WindowCx): boolean
	local ok, val = pcall(function()
		return cx.settings:get("theme")
	end)
	if ok and type(val) == "string" then
		local lower = string.lower(val)
		if lower == "light" or lower == "alabaster" then
			return false
		end
	end
	return true
end

local function collect_snapshot(cx: WindowCx): { [string]: any }
	local focused = cx.session:focused()

	-- 1. Hosts
	local host_by_id: { [number]: ManagedHost } = {}
	local hosts_out = tern.json.array()
	local current_host_id = 0
	local ok_h, hlist = pcall(function()
		return cx.hosts:list()
	end)
	if ok_h and type(hlist) == "table" then
		for _, h in ipairs(hlist) do
			host_by_id[h.id] = h
			if h.current then
				current_host_id = h.id
			end
			table.insert(hosts_out, {
				id = h.id,
				name = h.name,
				kind = h.kind or "local",
				state = h.state or "connected",
				current = h.current == true,
				rtt_ms = h.rtt_ms,
			})
		end
	end

	-- 2. Agent states
	local agent_state_by_pane: { [number]: string } = {}
	local agent_cmd_by_pane: { [number]: string } = {}
	local ok_a, alist = pcall(function()
		return cx.agents:list()
	end)
	if ok_a and type(alist) == "table" then
		for _, a in ipairs(alist) do
			if type(a.pane) == "number" then
				if type(a.state) == "string" then
					agent_state_by_pane[a.pane] = a.state
				end
				if type(a.command) == "string" and a.command ~= "" then
					agent_cmd_by_pane[a.pane] = a.command
				end
			end
		end
	end

	-- 3. Panes
	local pane_info_by_id: { [number]: PaneInfo } = {}
	local panes_by_tab_fallback: { [number]: { number } } = {}
	local ok_p, plist = pcall(function()
		return cx.session:panes()
	end)
	local raw_plist: { PaneInfo }? = if ok_p and type(plist) == "table" then plist else nil
	local ignored = collect_ignored_panes(cx, raw_plist)
	if raw_plist then
		for _, p in ipairs(raw_plist) do
			if not ignored[p.pane] then
				pane_info_by_id[p.pane] = p
				if type(p.tab) == "number" then
					local arr = panes_by_tab_fallback[p.tab]
					if not arr then
						arr = {}
						panes_by_tab_fallback[p.tab] = arr
					end
					table.insert(arr, p.pane)
				end
			end
		end
	end

	-- 4. Current session & active tab
	local active_session_id: number? = nil
	local ok_cs, cur_sess = pcall(function()
		return cx.sessions:current()
	end)
	if ok_cs and cur_sess and type(cur_sess.id) == "number" then
		active_session_id = cur_sess.id
	end

	local user_focused: number? = if focused and not ignored[focused] then focused else nil
	local active_tab_id: number? = nil
	if focused then
		active_tab_id = cx.session:tab_of(focused)
		if active_tab_id and user_focused then
			last_user_pane_by_tab[active_tab_id] = user_focused
		end
	end

	-- 5. Tabs grouped by session
	local raw_tabs_by_sess: { [number]: { TabInfo } } = {}
	local ok_t, tlist = pcall(function()
		return cx.session:tabs()
	end)
	if ok_t and type(tlist) == "table" then
		for _, t in ipairs(tlist) do
			local arr = raw_tabs_by_sess[t.session]
			if not arr then
				arr = {}
				raw_tabs_by_sess[t.session] = arr
			end
			table.insert(arr, t)
		end
	end
	for _, arr in pairs(raw_tabs_by_sess) do
		table.sort(arr, function(a, b)
			if a.position ~= b.position then
				return a.position < b.position
			end
			return a.id < b.id
		end)
	end

	if active_session_id and raw_tabs_by_sess[active_session_id] then
		local belongs = false
		if active_tab_id then
			for _, t in ipairs(raw_tabs_by_sess[active_session_id]) do
				if t.id == active_tab_id then
					belongs = true
					break
				end
			end
		end
		if not belongs then
			local remembered = last_active_tab_by_session[active_session_id]
			if remembered then
				for _, t in ipairs(raw_tabs_by_sess[active_session_id]) do
					if t.id == remembered then
						active_tab_id = remembered
						belongs = true
						break
					end
				end
			end
			if not belongs then
				local first_t = raw_tabs_by_sess[active_session_id][1]
				active_tab_id = if first_t then first_t.id else nil
			end
		end
		if active_tab_id then
			last_active_tab_by_session[active_session_id] = active_tab_id
		end
	end

	-- 6. Managed sessions across all hosts
	local raw_sessions: { ManagedSession } = {}
	local ok_s, slist = pcall(function()
		return cx.sessions:list()
	end)
	if ok_s and type(slist) == "table" and #slist > 0 then
		raw_sessions = slist
	else
		local ok_ls, ls = pcall(function()
			return cx.session:sessions()
		end)
		if ok_ls and type(ls) == "table" then
			for _, s in ipairs(ls) do
				table.insert(raw_sessions, {
					id = s.id,
					name = s.name,
					host = current_host_id,
					current = s.current,
					locked = s.locked,
					tabs = #s.tabs,
				})
			end
		end
	end

	local sessions_out = tern.json.array()
	local next_chrome_tab_titles: { [number]: string } = {}
	for _, s in ipairs(raw_sessions) do
		local h = host_by_id[s.host]
		local host_name = if h and h.name ~= "" then h.name else "local"
		local host_kind = if h and h.kind then h.kind else "local"
		local host_state = if h and h.state then h.state else "connected"
		if s.name == OVERVIEW_SESSION and host_kind == "local" then
			continue
		end
		local is_cur_sess = (s.current == true) or (active_session_id == s.id)
		if is_cur_sess and not active_session_id then
			active_session_id = s.id
		end

		local stabs = raw_tabs_by_sess[s.id] or {}
		local tabs_out = tern.json.array()
		local sess_busy = false
		local sess_status: ItemStatus = "none"

		for _idx, t in ipairs(stabs) do
			local fb_panes = panes_by_tab_fallback[t.id]
			local ordered_ids: { number }
			if fb_panes and #fb_panes > 1 then
				ordered_ids = tab_all_panes(cx, t.id)
				if #ordered_ids == 0 then
					ordered_ids = fb_panes
				end
			else
				ordered_ids = fb_panes or {}
			end

			local seen_p: { [number]: boolean } = {}
			local user_ids: { number } = {}
			for _, pid in ipairs(ordered_ids) do
				if not seen_p[pid] and not ignored[pid] and pane_info_by_id[pid] ~= nil then
					seen_p[pid] = true
					table.insert(user_ids, pid)
				end
			end

			local panes_out = tern.json.array()
			local tab_busy = false
			local tab_status: ItemStatus = "none"
			local primary_user_title: string? = nil
			local tab_has_agent = false
			local safe_tab_prog: string? = if t.program ~= "tern.canvas" then t.program else nil

			for _, pid in ipairs(user_ids) do
				local pinfo = pane_info_by_id[pid]
				if pinfo then
					local astate = agent_state_by_pane[pid]
					local acmd = agent_cmd_by_pane[pid]
					local tab_prog = if t.pane == pid or #user_ids <= 1 then safe_tab_prog else nil
					local is_agent = is_ai_agent_pane(pinfo, astate, acmd, tab_prog)
					local picon, akind = resolve_pane_icon(pinfo, is_agent, acmd, tab_prog)
					local pbusy = if astate ~= nil then (astate == "working") else (pinfo.busy == true)
					local is_visible_tab = is_cur_sess and (t.id == active_tab_id)
					local rem_pane = last_user_pane_by_tab[t.id]
					if rem_pane and ignored[rem_pane] then
						rem_pane = nil
					end
					local pfocused = (user_focused == pid)
						or (is_visible_tab and (rem_pane == pid or rem_pane == nil))
					local pviewed = pfocused or is_visible_tab
					local pwaiting = not pbusy
						and ((astate == "waiting_input" and pinfo.busy == true) or plan_pending[pid] == true)

					if pane_notif[pid] == "waiting" and not pwaiting then
						pane_notif[pid] = nil
					end
					if is_agent then
						known_agents[pid] = true
						tab_has_agent = true
					end
					if pbusy then
						pane_notif[pid] = nil
						ack_alerts[pid] = false
						prev_pane_busy[pid] = true
					else
						if prev_pane_busy[pid] == true then
							prev_pane_busy[pid] = false
							if not pfocused then
								pane_notif[pid] = "done"
							end
						end
						if pinfo.alert ~= true then
							ack_alerts[pid] = false
						end
						if pfocused then
							pane_notif[pid] = nil
							if pinfo.alert == true then
								ack_alerts[pid] = true
							end
						elseif pviewed and pinfo.alert == true then
							ack_alerts[pid] = true
						end
					end

					local punread = is_agent and ((pinfo.alert == true and not ack_alerts[pid]) or pane_notif[pid] ~= nil)
					local pstatus: ItemStatus = "none"
					if is_agent then
						if pbusy then
							pstatus = "working"
						elseif pwaiting then
							pstatus = "waiting"
						elseif punread then
							pstatus = "unread"
						elseif known_agents[pid] then
							pstatus = "read"
						end
					end

					local raw_title = if pinfo.title and pinfo.title ~= "" and pinfo.title ~= SIDEBAR_TITLE
						then pinfo.title
						elseif pinfo.program and pinfo.program ~= "" and pinfo.program ~= "tern.canvas" then pinfo.program
						else (pinfo.kind or "shell")
					local stripped = strip_leading_title_icon(raw_title)
					if stripped ~= "" then
						raw_title = stripped
					end
					if not primary_user_title then
						primary_user_title = raw_title
					end
					local sub: string? = nil
					if pinfo.running and pinfo.running.line and pinfo.running.line ~= "" then
						sub = short_text(pinfo.running.line, 48)
					elseif astate and astate ~= "idle" then
						sub = astate
					end

					if pbusy then
						tab_busy = true
					end
					tab_status = merge_status(tab_status, pstatus)

					table.insert(panes_out, {
						id = pid,
						title = short_text(raw_title, 90),
						subtitle = sub,
						program = pinfo.program or "",
						kind = pinfo.kind or "terminal",
						cwd = pinfo.cwd,
						focused = pfocused,
						busy = pbusy,
						floating = pinfo.floating == true,
						is_agent = is_agent,
						agent_kind = akind,
						agent_state = astate,
						plan_pending = plan_pending[pid] == true,
						unread = punread,
						alert = pinfo.alert == true,
						icon = picon,
						status = pstatus,
					})
				end
			end

			if tab_busy then
				sess_busy = true
			end
			sess_status = merge_status(sess_status, tab_status)

			local first_label: string? = if t.name and t.name ~= "" and t.name ~= SIDEBAR_TITLE
				then t.name
				elseif primary_user_title and primary_user_title ~= "" then primary_user_title
				else nil
			local next_pos = #tabs_out + 1
			local tab_title = first_label or ("Tab " .. tostring(next_pos))
			local tab_stripped = strip_leading_title_icon(tab_title)
			if tab_stripped ~= "" then
				tab_title = tab_stripped
			end
			if first_label then
				next_chrome_tab_titles[t.id] = tab_title
			end

			local _, fallback_agent_icon = agent_kind_from_text(safe_tab_prog)
			local resolved_agent_icon = tab_agent_icon_of(panes_out) or fallback_agent_icon
			local tab_icon = resolved_agent_icon
			if not tab_icon then
				for _, pe in ipairs(panes_out) do
					if pe.focused == true and type(pe.icon) == "string" then
						tab_icon = pe.icon
						break
					end
				end
				local first_pane: any = panes_out[1]
				tab_icon = tab_icon or (if first_pane and type(first_pane.icon) == "string" then first_pane.icon else nil) or "terminal"
			end

			if #panes_out > 0 then
				table.insert(tabs_out, {
					id = t.id,
					pos = next_pos,
					title = short_text(tab_title, 90),
					name = t.name,
					cwd = t.cwd,
					active = is_cur_sess and (t.id == active_tab_id),
					busy = tab_busy,
					icon = tab_icon,
					has_agent = tab_has_agent or (resolved_agent_icon ~= nil),
					status = tab_status,
					panes = panes_out,
				})
			end
		end

		table.insert(sessions_out, {
			id = s.id,
			name = s.name,
			host_id = s.host,
			host_name = host_name,
			host_kind = host_kind,
			host_state = host_state,
			current = is_cur_sess,
			locked = s.locked == true,
			busy = sess_busy,
			status = sess_status,
			tabs = tabs_out,
		})
	end

	local titles_changed = false
	for tid, ttl in pairs(next_chrome_tab_titles) do
		if chrome_tab_titles[tid] ~= ttl then
			titles_changed = true
			break
		end
	end
	if not titles_changed then
		for tid, ttl in pairs(chrome_tab_titles) do
			if next_chrome_tab_titles[tid] ~= ttl then
				titles_changed = true
				break
			end
		end
	end
	chrome_tab_titles = next_chrome_tab_titles
	if titles_changed then
		pcall(tern.chrome.refresh)
	end

	return {
		hosts = hosts_out,
		sessions = sessions_out,
		focused_pane = user_focused,
		focused_tab = active_tab_id,
		focused_session = active_session_id,
		theme_dark = is_theme_dark(cx),
	}
end

local function push_snapshot_now(cx: WindowCx, force: boolean?)
	if not child or not app_ready then
		return
	end
	local snap = collect_snapshot(cx)
	local ok_e, snap_json = pcall(tern.json.encode, snap)
	if not ok_e or type(snap_json) ~= "string" then
		return
	end
	if not force and snap_json == last_snapshot_fp then
		return
	end
	last_snapshot_fp = snap_json
	send_msg({
		type = "snapshot",
		hosts = snap.hosts,
		sessions = snap.sessions,
		focused_pane = snap.focused_pane,
		focused_tab = snap.focused_tab,
		focused_session = snap.focused_session,
		theme_dark = snap.theme_dark,
	})
end

local function schedule_push(_cx: WindowCx?)
	if push_timer then
		return
	end
	push_timer = tern.timer(30, function(tcx: WindowCx?)
		push_timer = nil
		if tcx and not unloading then
			pcall(push_snapshot_now, tcx, false)
		end
	end)
end

-- ---------------------------------------------------------------------------
-- Action helpers (host switching, tab creation, focus)
-- ---------------------------------------------------------------------------
local function session_host_of(cx: WindowCx, sess_id: number): (number?, string?)
	local host_id: number? = nil
	local ok_s, slist = pcall(function()
		return cx.sessions:list()
	end)
	if ok_s and type(slist) == "table" then
		for _, s in ipairs(slist) do
			if s.id == sess_id then
				host_id = s.host
				break
			end
		end
	end
	if not host_id then
		return nil, nil
	end
	local ok_h, hlist = pcall(function()
		return cx.hosts:list()
	end)
	if ok_h and type(hlist) == "table" then
		for _, h in ipairs(hlist) do
			if h.id == host_id then
				return host_id, h.name
			end
		end
	end
	return host_id, nil
end

local function run_in_session(cx: WindowCx, sess_id: number?, fn: (WindowCx) -> ())
	if not sess_id then
		fn(cx)
		return
	end
	local want_host, want_name = session_host_of(cx, sess_id)
	local ok_ch, cur_host = pcall(function()
		return cx.hosts:current()
	end)
	if want_host and want_name and want_name ~= "" and ok_ch and cur_host and cur_host.id ~= want_host then
		pcall(function()
			cx.hosts:switch(want_name)
		end)
		local tries = 0
		local function hop(tcx: WindowCx?)
			if not tcx then
				return
			end
			tries += 1
			local ok_h2, h2 = pcall(function()
				return tcx.hosts:current()
			end)
			if ok_h2 and h2 and h2.id == want_host then
				pcall(function()
					tcx.sessions:switch(sess_id)
				end)
				tern.timer(30, function(scx: WindowCx?)
					if scx then
						fn(scx)
					end
				end)
			elseif tries < 40 then
				tern.timer(30, hop)
			end
		end
		tern.timer(30, hop)
		return
	end
	local ok_cs, cur = pcall(function()
		return cx.sessions:current()
	end)
	if not ok_cs or not cur or cur.id ~= sess_id then
		pcall(function()
			cx.sessions:switch(sess_id)
		end)
	end
	fn(cx)
end

local function new_tab_cwd(cx: WindowCx, sess_id: number?): string?
	local ok_p, plist = pcall(function()
		return cx.session:panes()
	end)
	if not ok_p or type(plist) ~= "table" then
		return nil
	end
	local ok_t, tlist = pcall(function()
		return cx.session:tabs()
	end)
	local in_sess: { [number]: boolean } = {}
	if ok_t and type(tlist) == "table" then
		for _, t in ipairs(tlist) do
			if sess_id == nil or t.session == sess_id then
				in_sess[t.id] = true
			end
		end
	end
	local best: string? = nil
	local best_rank = -2
	for _, p in ipairs(plist) do
		local k = p.kind
		if (k == nil or k == "terminal" or k == "agent") and type(p.cwd) == "string" and p.cwd ~= "" then
			if p.tab ~= nil and in_sess[p.tab] then
				local r = if p.focused then math.huge else (focus_rank[p.pane] or -1)
				if r > best_rank then
					best = p.cwd
					best_rank = r
				end
			end
		end
	end
	return best
end

local function focus_session_tab_pane(cx: WindowCx, sess_id: number?, tab_id: number?, pane_id: number?)
	run_in_session(cx, sess_id, function(tcx: WindowCx)
		if pane_id then
			pane_notif[pane_id] = nil
			ack_alerts[pane_id] = true
			if tab_id then
				last_user_pane_by_tab[tab_id] = pane_id
			end
			pcall(function()
				tcx.layout:focus(pane_id)
			end)
		elseif tab_id then
			local ignored = collect_ignored_panes(tcx, nil)
			local panes = tab_all_panes(tcx, tab_id)
			local user_panes: { number } = {}
			local is_user: { [number]: boolean } = {}
			for _, p in ipairs(panes) do
				if not ignored[p] then
					table.insert(user_panes, p)
					is_user[p] = true
					pane_notif[p] = nil
					ack_alerts[p] = true
				end
			end
			local rem = last_user_pane_by_tab[tab_id]
			local target = if rem and is_user[rem] then rem else user_panes[1]
			if target then
				last_user_pane_by_tab[tab_id] = target
				pcall(function()
					tcx.layout:focus(target)
				end)
			end
		end
		push_snapshot_now(tcx, true)
	end)
end

local function close_tab_panes(cx: WindowCx, tab_id: number)
	local to_close: { [number]: boolean } = {}
	for _, pid in ipairs(tab_all_panes(cx, tab_id)) do
		to_close[pid] = true
	end
	local ok_p, plist = pcall(function()
		return cx.session:panes()
	end)
	if ok_p and type(plist) == "table" then
		for _, p in ipairs(plist) do
			if p.tab == tab_id then
				to_close[p.pane] = true
			end
		end
	end
	for pid, _ in pairs(to_close) do
		pcall(function()
			cx.layout:close(pid)
		end)
	end
	last_user_pane_by_tab[tab_id] = nil
	push_snapshot_now(cx, true)
end

-- ---------------------------------------------------------------------------
-- Inbound commands from Companion App
-- ---------------------------------------------------------------------------
local function handle_app_command(msg: { [string]: any }, cx: WindowCx)
	local kind = msg.type
	if kind == "ready" then
		app_ready = true
		push_snapshot_now(cx, true)
	elseif kind == "set_dock_css" then
		apply_dock_css(
			msg.visible == true,
			if msg.side == "right" then "right" else "left",
			if type(msg.width_px) == "number" then msg.width_px else 340,
			msg.reserve_space ~= false
		)
	elseif kind == "focus_session" then
		focus_session_tab_pane(cx, msg.session_id, nil, nil)
	elseif kind == "focus_tab" then
		focus_session_tab_pane(cx, msg.session_id, msg.tab_id, msg.pane_id)
	elseif kind == "focus_pane" then
		focus_session_tab_pane(cx, msg.session_id, msg.tab_id, msg.pane_id)
	elseif kind == "new_session" then
		local stage = if type(msg.stage) == "string" then msg.stage else "todo"
		local function create_with_name(name_val: string?, ccx: WindowCx)
			local trimmed = if name_val then string.gsub(name_val, "^%s*(.-)%s*$", "%1") else ""
			local ok_c, created = pcall(function()
				if trimmed ~= "" then
					return ccx.sessions:create({ name = trimmed })
				else
					return ccx.sessions:create()
				end
			end)
			if ok_c and created then
				local ok_h, cur_h = pcall(function()
					return ccx.hosts:current()
				end)
				local hname = if ok_h and cur_h and cur_h.name ~= "" then cur_h.name else "local"
				send_msg({
					type = "assign_session_stage",
					skey = hname .. "::" .. created.name,
					stage = stage,
				})
				push_snapshot_now(ccx, true)
			end
		end
		if msg.prompt_name then
			cx:prompt({
				placeholder = "New session name (leave blank for auto)…",
				icon = "kanban",
				action = "create",
			}):next(function(name, _err, prompt_cx)
				if name ~= nil and prompt_cx then
					create_with_name(name, prompt_cx)
				end
			end)
		else
			create_with_name(msg.name, cx)
		end
	elseif kind == "rename_session" then
		local sid = msg.session_id
		if type(sid) == "number" then
			cx:prompt({
				placeholder = "Rename session…",
				icon = "kanban",
				action = "rename",
			}):next(function(new_name, _err, prompt_cx)
				if new_name and new_name ~= "" and prompt_cx then
					pcall(function()
						prompt_cx.sessions:rename(sid, new_name)
					end)
					push_snapshot_now(prompt_cx, true)
				end
			end)
		end
	elseif kind == "close_session" then
		local sid = msg.session_id
		if type(sid) == "number" then
			pcall(function()
				cx.sessions:close(sid)
			end)
			push_snapshot_now(cx, true)
		end
	elseif kind == "new_tab" then
		local sid = msg.session_id
		local with_omp = msg.omp == true
		local pre_cwd = msg.cwd or new_tab_cwd(cx, sid)
		run_in_session(cx, sid, function(tcx: WindowCx)
			local cwd = pre_cwd or new_tab_cwd(tcx, sid)
			pcall(function()
				tcx.layout:new_tab({
					command = if with_omp then "omp" else nil,
					cwd = cwd,
				}, { focus = true })
			end)
			push_snapshot_now(tcx, true)
		end)
	elseif kind == "rename_tab" then
		local tid = msg.tab_id
		if type(tid) == "number" then
			cx:prompt({
				placeholder = "Rename tab…",
				icon = "kanban",
				action = "rename",
			}):next(function(new_name, _err, prompt_cx)
				if new_name ~= nil and prompt_cx then
					pcall(function()
						prompt_cx.layout:name_tab(tid, if new_name ~= "" then new_name else nil)
					end)
					push_snapshot_now(prompt_cx, true)
				end
			end)
		end
	elseif kind == "close_tab" then
		if type(msg.tab_id) == "number" then
			close_tab_panes(cx, msg.tab_id)
		end
	elseif kind == "order_tab" then
		if type(msg.tab_id) == "number" and type(msg.position) == "number" then
			pcall(function()
				cx.layout:order_tab(msg.tab_id, msg.position)
			end)
			push_snapshot_now(cx, true)
		end
	elseif kind == "split_pane" then
		if type(msg.pane_id) == "number" then
			local dir: Dir = if msg.dir == "down" then "down" else "right"
			pcall(function()
				cx.layout:split(msg.pane_id, dir, nil, { focus = true })
			end)
			push_snapshot_now(cx, true)
		end
	elseif kind == "close_pane" then
		if type(msg.pane_id) == "number" then
			pcall(function()
				cx.layout:close(msg.pane_id)
			end)
			push_snapshot_now(cx, true)
		end
	elseif kind == "request_refresh" then
		push_snapshot_now(cx, true)
	elseif kind == "chrome_summary" then
		chrome_state.visible = msg.visible ~= false
		chrome_state.stage_label = if type(msg.current_stage_label) == "string" then msg.current_stage_label else "TODO"
		chrome_state.stage_tone = if type(msg.current_stage_tone) == "string" then msg.current_stage_tone else "info"
		chrome_state.working = if type(msg.working_count) == "number" then msg.working_count else 0
		chrome_state.waiting = if type(msg.waiting_count) == "number" then msg.waiting_count else 0
		chrome_state.unread = if type(msg.unread_count) == "number" then msg.unread_count else 0
		chrome_state.total_agents = if type(msg.total_agents) == "number" then msg.total_agents else 0

		local rows: { WidgetCardRow } = {}
		local targets: { [string]: { host_id: number, session_id: number, tab_id: number?, pane_id: number? } } = {}
		if type(msg.attention_rows) == "table" then
			for _, r in ipairs(msg.attention_rows) do
				if type(r.id) == "string" and type(r.text) == "string" then
					table.insert(rows, {
						id = r.id,
						label = if type(r.label) == "string" then r.label else nil,
						text = r.text,
						tone = if type(r.tone) == "string" then r.tone else nil,
						actions = { { id = "open", label = "Mở" } },
					})
					if type(r.session_id) == "number" then
						targets[r.id] = {
							host_id = if type(r.host_id) == "number" then r.host_id else 0,
							session_id = r.session_id,
							tab_id = if type(r.tab_id) == "number" then r.tab_id else nil,
							pane_id = if type(r.pane_id) == "number" then r.pane_id else nil,
						}
					end
				end
			end
		end
		widget_card_rows = rows
		widget_card_targets = targets
		pcall(tern.chrome.refresh)
	end
end

local function spawn_companion(cx: WindowCx)
	if child or unloading then
		return
	end
	local exe = resolve_app_exe()
	if not exe then
		tern.log.warn("sidebar-app: tern-sidebar.exe not found next to plugin")
		return
	end
	local wkey = ""
	pcall(function()
		wkey = cx:window_key()
	end)
	local argv = {
		exe,
		"--window-key",
		wkey,
		"--data-dir",
		tern.plugin.data,
	}
	local ok_sp, proc = pcall(tern.process.spawn, argv, {
		split = "lines",
		stdout = function(line: string, cb_cx: WindowCx?)
			if not cb_cx or line == "" then
				return
			end
			local ok_d, msg = pcall(tern.json.decode, line)
			if ok_d and type(msg) == "table" then
				local ok_h, err_h = pcall(handle_app_command, msg, cb_cx)
				if not ok_h then
					tern.log.warn("sidebar-app command error:", tostring(err_h))
				end
			end
		end,
		stderr = function(err_line: string, _cb_cx: WindowCx?)
			if err_line ~= "" then
				tern.log.warn("sidebar-app stderr:", err_line)
			end
		end,
		exit = function(res: SpawnExit, cb_cx: WindowCx?)
			child = nil
			app_ready = false
			apply_dock_css(false, "left", 340, false)
			if unloading then
				return
			end
			tern.log.warn("sidebar-app exited with status", tostring(res.status))
			local now = tern.now()
			local recent: { number } = {}
			for _, ts in ipairs(restart_timestamps) do
				if now - ts < 30000 then
					table.insert(recent, ts)
				end
			end
			table.insert(recent, now)
			restart_timestamps = recent
			if #recent <= 3 and cb_cx then
				tern.timer(500, function(tcx: WindowCx?)
					if tcx and not unloading then
						spawn_companion(tcx)
					end
				end)
			elseif cb_cx then
				cb_cx:toast("error", "Sidebar Kanban stopped", "Check tern.log for details")
			end
		end,
	})
	if ok_sp and proc then
		child = proc
		app_ready = false
		send_msg({
			type = "init",
			window_key = wkey,
			data_dir = tern.plugin.data,
			theme_dark = is_theme_dark(cx),
			active_pane = cx.session:focused(),
		})
	else
		tern.log.warn("sidebar-app spawn failed:", tostring(proc))
	end
end

-- ---------------------------------------------------------------------------
-- Background 2s plan_pending sweep (only active/waiting agent panes)
-- ---------------------------------------------------------------------------
local plan_cursor = 0
local function refresh_plan_pending(cx: WindowCx)
	local ok_a, alist = pcall(function()
		return cx.agents:list()
	end)
	if not ok_a or type(alist) ~= "table" then
		return
	end
	local cands: { number } = {}
	local is_cand: { [number]: boolean } = {}
	for _, a in ipairs(alist) do
		if (a.state == "idle" or a.state == "waiting_input") and type(a.pane) == "number" then
			table.insert(cands, a.pane)
			is_cand[a.pane] = true
		end
	end
	local next_pending: { [number]: boolean } = {}
	for pane, v in pairs(plan_pending) do
		if is_cand[pane] then
			next_pending[pane] = v
		end
	end
	local n = #cands
	local changed = false
	for _ = 1, math.min(n, PLAN_SWEEP_MAX) do
		plan_cursor = (plan_cursor % n) + 1
		local pane = cands[plan_cursor]
		local ok_t, msgs = pcall(function()
			return cx.agents:transcript(pane, { last = 12 })
		end)
		if ok_t and type(msgs) == "table" then
			next_pending[pane] = nil
			local pending = false
			for i = #msgs, 1, -1 do
				local m = msgs[i]
				if m.role == "user" then
					break
				end
				local proposals, others = 0, 0
				for _, t in ipairs(m.tools or {}) do
					if t.title == "propose" and t.status == "done" then
						proposals += 1
					elseif t.title ~= nil then
						others += 1
					end
				end
				if proposals > 0 or others > 0 then
					pending = (proposals > 0 and others == 0)
					break
				end
			end
			if pending then
				next_pending[pane] = true
			end
		end
	end
	for k, v in pairs(next_pending) do
		if plan_pending[k] ~= v then
			changed = true
			break
		end
	end
	if not changed then
		for k, v in pairs(plan_pending) do
			if next_pending[k] ~= v then
				changed = true
				break
			end
		end
	end
	plan_pending = next_pending
	if changed then
		push_snapshot_now(cx, false)
	end
end

local plan_sweep_started = false
local function schedule_plan_tick()
	tern.timer(2000, function(cx: WindowCx?)
		if not cx or unloading then
			plan_sweep_started = false
			return
		end
		pcall(refresh_plan_pending, cx)
		schedule_plan_tick()
	end)
end

local function schedule_plan_sweep()
	if plan_sweep_started then
		return
	end
	plan_sweep_started = true
	schedule_plan_tick()
end

-- ---------------------------------------------------------------------------
-- Tern Native Entry Points (Status Bar, Widget, Files Button, Commands)
-- ---------------------------------------------------------------------------
tern.chrome.status(function(_pane: StatusPaneInfo): { StatusSegment }?
	if chrome_state.visible then
		return {
			{
				text = "Kanban: ON · " .. chrome_state.stage_label,
				icon = "kanban",
				tone = chrome_state.stage_tone,
				command = "plugin.sidebar-app.toggle",
			},
		}
	end
	return {
		{
			text = "Kanban: OFF",
			icon = "kanban",
			tone = "muted",
			command = "plugin.sidebar-app.toggle",
		},
	}
end)

tern.chrome.widget("kanban", {
	name = "Kanban (Rune)",
	description = "Native sidebar stage & agent counts; click to toggle",
	icon = "kanban",
	styles = { "text" },
	render = function(_pane: StatusPaneInfo?): WidgetView?
		if not chrome_state.visible then
			return {
				text = "OFF",
				tone = "muted",
				command = "plugin.sidebar-app.toggle",
				title = "Kanban sidebar: click to show",
			}
		end
		return {
			text = chrome_state.stage_label
				.. " · "
				.. tostring(chrome_state.total_agents)
				.. " agent · "
				.. tostring(chrome_state.working)
				.. " chạy",
			tone = chrome_state.stage_tone,
			command = "plugin.sidebar-app.toggle",
			title = "Kanban sidebar: click to hide",
			card = if #widget_card_rows > 0 then widget_card_rows else nil,
		}
	end,
})

tern.on("widget_action", function(ev: WidgetActionEvent, cx: WindowCx): boolean?
	if ev.widget ~= "kanban" or ev.act ~= "open" then
		return nil
	end
	local target = widget_card_targets[ev.row]
	if not target then
		return nil
	end
	focus_session_tab_pane(cx, target.session_id, target.tab_id, target.pane_id)
	return true
end)

tern.chrome.tab_title(function(tab: TabInfo): string?
	return chrome_tab_titles[tab.id]
end)

tern.files.button({
	id = "toggle",
	title = "Toggle Kanban Sidebar (Ctrl+Alt+B)",
	icon = "kanban",
	run = function(_files: FilesInfo, _cx: WindowCx)
		send_msg({ type = "toggle_visibility" })
	end,
})

tern.command({
	id = "toggle",
	title = "Kanban Sidebar: Show / Hide Toggle",
	icon = "kanban",
	keys = { "ctrl+alt+b", "cmd+alt+b", "ctrl+alt+k", "cmd+alt+k" },
	run = function(cx: WindowCx)
		if not child then
			spawn_companion(cx)
		else
			send_msg({ type = "toggle_visibility" })
			push_snapshot_now(cx, true)
		end
	end,
})

tern.command({
	id = "show",
	title = "Kanban Sidebar: Show",
	icon = "kanban",
	run = function(cx: WindowCx)
		if not child then
			spawn_companion(cx)
		else
			send_msg({ type = "toggle_visibility", visible = true })
			push_snapshot_now(cx, true)
		end
	end,
})

tern.command({
	id = "hide",
	title = "Kanban Sidebar: Hide",
	icon = "kanban",
	run = function(_cx: WindowCx)
		send_msg({ type = "toggle_visibility", visible = false })
	end,
})

tern.command({
	id = "flip_side",
	title = "Kanban Sidebar: Switch Left / Right Side",
	icon = "kanban",
	run = function(_cx: WindowCx)
		send_msg({ type = "flip_side" })
	end,
})

tern.command({
	id = "overview",
	title = "Kanban Sidebar: Mở Tổng quan",
	icon = "eye",
	run = function(_cx: WindowCx)
		send_msg({ type = "open_overview" })
	end,
})

pcall(function()
	tern.bind("ctrl+alt+b", "plugin.sidebar-app.toggle")
	tern.bind("cmd+alt+b", "plugin.sidebar-app.toggle")
	tern.bind("ctrl+alt+k", "plugin.sidebar-app.toggle")
	tern.bind("cmd+alt+k", "plugin.sidebar-app.toggle")
end)

-- ---------------------------------------------------------------------------
-- Events
-- ---------------------------------------------------------------------------
tern.on("window_start", function(cx: WindowCx)
	unloading = false
	spawn_companion(cx)
	schedule_plan_sweep()
end)

tern.on("unload", function(_cx: WindowCx?)
	unloading = true
	plan_sweep_started = false
	if push_timer then
		push_timer:cancel()
		push_timer = nil
	end
	apply_dock_css(false, "left", 340, false)
	if child then
		send_msg({ type = "shutdown" })
		pcall(function()
			if child then
				child:kill("terminate")
			end
		end)
		child = nil
	end
end)

tern.on("focus", function(ev: FocusEvent, cx: WindowCx)
	local ok_p, pinfo = pcall(function()
		return cx.session:pane(ev.pane)
	end)
	if ok_p and pinfo and is_ignored_pane_info(pinfo) then
		return
	end
	pane_notif[ev.pane] = nil
	ack_alerts[ev.pane] = true
	focus_rank_seq += 1
	focus_rank[ev.pane] = focus_rank_seq
	last_user_pane_by_tab[ev.tab] = ev.pane
	schedule_push(cx)
end)

tern.on("agent_state", function(ev: AgentStateEvent, cx: WindowCx)
	if type(ev) == "table" and type(ev.pane) == "number" then
		if ev.new == "waiting_input" then
			pane_notif[ev.pane] = "waiting"
		elseif ev.new == "working" then
			pane_notif[ev.pane] = nil
		elseif ev.old == "working" and ev.new == "idle" then
			if cx.session:focused() ~= ev.pane then
				pane_notif[ev.pane] = "done"
			end
		end
	end
	schedule_push(cx)
end)

tern.on("agent_finished", function(ev: AgentFinishedEvent, cx: WindowCx)
	if type(ev) == "table" and type(ev.pane) == "number" then
		if ev.result == "failed" then
			pane_notif[ev.pane] = "error"
		elseif ev.result == "done" and cx.session:focused() ~= ev.pane then
			pane_notif[ev.pane] = "done"
		end
	end
	schedule_push(cx)
end)

for _, ev_name in ipairs({
	"pane_created",
	"pane_closed",
	"tab_created",
	"tab_closed",
	"command_started",
	"command_finished",
	"title",
	"cwd",
	"session_ended",
	"float_moved",
}) do
	tern.on(ev_name, function(_ev: any, cx: WindowCx)
		schedule_push(cx)
	end)
end

-- Initial timer for hot-reloads after window already started
tern.timer(30, function(cx: WindowCx?)
	if cx and not unloading then
		if not child then
			spawn_companion(cx)
		end
		schedule_plan_sweep()
	end
end)
