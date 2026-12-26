--!strict
-- Live Tern window snapshot collector with notification/unread tracking,
-- focus ranking, transient session suppression, and chrome tab-title overrides.

local agy = require("./agy")
local state = require("./state")

local M = {}

local pane_notif: { [number]: string } = {}
local prev_pane_busy: { [number]: boolean } = {}
local known_agents: { [number]: boolean } = {}
local ack_alerts: { [number]: boolean } = {}
local focus_rank: { [number]: number } = {}
local focus_rank_seq = 0
local last_user_pane_by_tab: { [number]: number } = {}
local last_active_tab_by_session: { [number]: number } = {}
local chrome_tab_titles: { [number]: string } = {}
local ignored_transient_sids: { [number]: number } = {}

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

function M.ignore_transient_session(sid: number, ttl_secs: number)
	ignored_transient_sids[sid] = os.clock() + ttl_secs
end

function M.get_chrome_tab_title(tab_id: number): string?
	return chrome_tab_titles[tab_id]
end

function M.last_user_pane(tab_id: number): number?
	return last_user_pane_by_tab[tab_id]
end

function M.set_last_user_pane(tab_id: number, pid: number?)
	last_user_pane_by_tab[tab_id] = pid
end

function M.get_focus_rank(pid: number): number
	return focus_rank[pid] or -1
end

function M.ack_pane(pid: number)
	pane_notif[pid] = nil
	ack_alerts[pid] = true
end

function M.on_focus(ev: FocusEvent, cx: WindowCx): boolean
	local ok_p, pinfo = pcall(function()
		return cx.session:pane(ev.pane)
	end)
	if ok_p and pinfo and agy.is_ignored_pane_info(pinfo) then
		return false
	end
	pane_notif[ev.pane] = nil
	ack_alerts[ev.pane] = true
	focus_rank_seq += 1
	focus_rank[ev.pane] = focus_rank_seq
	last_user_pane_by_tab[ev.tab] = ev.pane
	return true
end

function M.on_agent_state(ev: AgentStateEvent, cx: WindowCx)
	if ev.new == "exited" then
		agy.on_agent_exited(ev.pane)
	elseif ev.new == "waiting_input" then
		local meta = agy.get_pane_meta(ev.pane)
		if not (meta ~= nil and meta.is_agy == true) then
			pane_notif[ev.pane] = "waiting"
		end
	elseif ev.new == "working" then
		pane_notif[ev.pane] = nil
		agy.clear_waiting_preview(ev.pane)
	elseif ev.old == "working" and ev.new == "idle" then
		if cx.session:focused() ~= ev.pane then
			pane_notif[ev.pane] = "done"
		end
	end
end

function M.on_agent_finished(ev: AgentFinishedEvent, cx: WindowCx)
	if ev.result == "failed" then
		pane_notif[ev.pane] = "error"
	elseif ev.result == "done" and cx.session:focused() ~= ev.pane then
		pane_notif[ev.pane] = "done"
	end
end

function M.collect(cx: WindowCx): { [string]: any }
	local focused = cx.session:focused()

	local host_by_id: { [number]: ManagedHost } = {}
	local hosts_out: { any } = {}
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
				address = h.address,
				state = h.state or "connected",
				current = h.current == true,
				rtt_ms = h.rtt_ms,
			})
		end
	end

	local agent_state_by_pane: { [number]: string } = {}
	local agent_cmd_by_pane: { [number]: string } = {}
	local agent_last_msg_by_pane: { [number]: string } = {}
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
				if type(a.last_message) == "string" and a.last_message ~= "" then
					agent_last_msg_by_pane[a.pane] = a.last_message
				end
			end
		end
	end

	local pane_info_by_id: { [number]: PaneInfo } = {}
	local panes_by_tab_fallback: { [number]: { number } } = {}
	local ok_p, plist = pcall(function()
		return cx.session:panes()
	end)
	local raw_plist: { PaneInfo }? = if ok_p and type(plist) == "table" then plist else nil
	local ignored = agy.collect_ignored_panes(cx, raw_plist)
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

	local sessions_out: { any } = {}
	local next_chrome_tab_titles: { [number]: string } = {}
	for _, s in ipairs(raw_sessions) do
		local transient_exp = ignored_transient_sids[s.id]
		if transient_exp then
			if transient_exp > os.clock() then
				continue
			else
				ignored_transient_sids[s.id] = nil
			end
		end
		local h = host_by_id[s.host]
		local host_name = if h and h.name ~= "" then h.name else "local"
		local host_kind = if h and h.kind then h.kind else "local"
		local host_state = if h and h.state then h.state else "connected"
		if s.name == agy.OVERVIEW_SESSION and host_kind == "local" then
			continue
		end
		local is_cur_sess = (s.current == true) or (active_session_id == s.id)
		if is_cur_sess and not active_session_id then
			active_session_id = s.id
		end

		local stabs = raw_tabs_by_sess[s.id] or {}
		local tabs_out: { any } = {}
		local sess_busy = false
		local sess_status = "none"

		for _, t in ipairs(stabs) do
			local fb_panes = panes_by_tab_fallback[t.id]
			local ordered_ids: { number }
			if fb_panes and #fb_panes > 1 then
				ordered_ids = agy.tab_all_panes(cx, t.id)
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

			local panes_out: { any } = {}
			local tab_busy = false
			local tab_status = "none"
			local primary_user_title: string? = nil
			local tab_has_agent = false
			local tab_has_agy_pane = false
			local safe_tab_prog: string? = if t.program ~= "tern.canvas" then t.program else nil
			local safe_tab_title: string? = if type(t.title) == "string"
					and t.title ~= ""
					and t.title ~= agy.SIDEBAR_TITLE
				then t.title
				else nil

			local tab_has_user_focus = false
			if user_focused ~= nil then
				for _, upid in ipairs(user_ids) do
					if upid == user_focused then
						tab_has_user_focus = true
						break
					end
				end
			end

			for _, pid in ipairs(user_ids) do
				local pinfo = pane_info_by_id[pid]
				if pinfo then
					local astate = agent_state_by_pane[pid]
					local acmd = agent_cmd_by_pane[pid]
					local agy_meta = agy.get_pane_meta(pid)
					if
						pinfo.at_prompt == true
						and agy.is_shell_program(pinfo.program)
						and (astate == nil or astate == "exited")
					then
						agy_meta = nil
					end
					local is_agy = agy_meta ~= nil and agy_meta.is_agy == true
					if is_agy then
						tab_has_agy_pane = true
					end
					local is_agy_acp = is_agy and ((agy_meta ~= nil and agy_meta.is_acp == true) or (astate ~= nil and astate ~= "exited"))
					local tab_prog = if t.pane == pid or #user_ids <= 1 then safe_tab_prog else nil
					local tab_title_for_pane = if t.pane == pid or #user_ids <= 1 then safe_tab_title else nil
					local surf = agy.get_acp_surface(pid)
					local surf_title = if surf then surf.surface_title else nil
					local is_agent = agy.is_ai_agent_pane(pinfo, astate, acmd, tab_prog) or is_agy
					local picon, akind = agy.resolve_pane_icon(pinfo, is_agent, acmd, tab_prog, surf_title)
					if is_agy then
						picon = "provider-google-antigravity"
						akind = "agy"
					end
					local agy_waiting = is_agy and agy_meta ~= nil and agy_meta.state == "waiting"
					local agy_plan_waiting = agy_waiting and agy_meta ~= nil and agy_meta.waiting_kind == "plan"
					local mid_turn_idle = (not is_agy)
						and pinfo.kind == "agent"
						and astate == "idle"
						and pinfo.busy == true
					local effective_astate = if mid_turn_idle then "working" else astate
					local pbusy = if astate ~= nil then ((astate == "working") or mid_turn_idle) else (pinfo.busy == true)
					if is_agy and agy_meta then
						local agy_st = agy_meta.state or "idle"
						if agy_st == "waiting" then
							pbusy = false
							effective_astate = "waiting_input"
						elseif agy_st == "working" or astate == "working" then
							pbusy = true
							effective_astate = "working"
						else
							pbusy = false
							effective_astate = "idle"
						end
					end
					local is_visible_tab = is_cur_sess and (t.id == active_tab_id)
					local rem_pane = last_user_pane_by_tab[t.id]
					if rem_pane and ignored[rem_pane] then
						rem_pane = nil
					end
					local pfocused = (user_focused == pid)
						or (is_visible_tab and not tab_has_user_focus and (rem_pane == pid or (rem_pane == nil and pid == user_ids[1])))
					local pviewed = pfocused or is_visible_tab
					local is_plan_pending = agy.is_plan_pending(pid) or agy_plan_waiting
					local pwaiting = not pbusy
						and (
							agy_waiting
							or (
								not is_agy
								and astate == "waiting_input"
								and (pinfo.busy == true or (pinfo.kind == "agent" and pinfo.at_prompt ~= true))
							)
							or is_plan_pending
						)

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
							if pwaiting then
								pane_notif[pid] = "waiting"
							elseif not pfocused then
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
					local pstatus = "none"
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

					local raw_title: string
					if is_agy_acp then
						local live_acp_title = agy.pick_live_non_generic_title(pinfo.title, tab_title_for_pane, pinfo.cwd)
						if live_acp_title then
							agy.set_acp_title(pid, live_acp_title)
						end
						local agy_title = if agy_meta and type(agy_meta.title) == "string" and agy_meta.title ~= ""
							then agy_meta.title
							else nil
						local p_title = if pinfo.title and pinfo.title ~= "" and pinfo.title ~= agy.SIDEBAR_TITLE
							then pinfo.title
							else nil
						local prog_title = if pinfo.program and pinfo.program ~= "" and pinfo.program ~= "tern.canvas"
							then pinfo.program
							else nil
						raw_title = live_acp_title
							or agy_title
							or agy.get_acp_title(pid)
							or p_title
							or tab_title_for_pane
							or prog_title
							or (pinfo.kind or "shell")
					else
						raw_title = if is_agy and agy_meta and type(agy_meta.title) == "string" and agy_meta.title ~= ""
							then agy_meta.title
							elseif pinfo.title and pinfo.title ~= "" and pinfo.title ~= agy.SIDEBAR_TITLE then pinfo.title
							elseif tab_title_for_pane then tab_title_for_pane
							elseif pinfo.program and pinfo.program ~= "" and pinfo.program ~= "tern.canvas" then pinfo.program
							else (pinfo.kind or "shell")
					end
					local stripped = agy.strip_leading_title_icon(raw_title)
					if stripped ~= "" then
						raw_title = stripped
					end
					if not primary_user_title then
						primary_user_title = raw_title
					end
					local sub: string? = nil
					if is_agy and pwaiting then
						if is_plan_pending then
							sub = "chờ duyệt plan"
						elseif agy_meta and agy_meta.waiting_kind == "permission" then
							sub = "chờ cấp quyền"
						else
							sub = "chờ trả lời"
						end
					elseif pinfo.running and pinfo.running.line and pinfo.running.line ~= "" then
						sub = agy.short_text(pinfo.running.line, 48)
					elseif effective_astate and effective_astate ~= "idle" then
						sub = effective_astate
					end

					if pbusy then
						tab_busy = true
					end
					tab_status = state.merge_status(tab_status, pstatus)

					local pwaiting_kind: string? = nil
					local pwaiting_prompt: string? = nil
					local pwaiting_options: { string }? = nil
					if pwaiting then
						local wprev = agy.get_waiting_preview(pid)
						if agy_waiting and agy_meta then
							pwaiting_kind = if type(agy_meta.waiting_kind) == "string" and agy_meta.waiting_kind ~= ""
								then agy_meta.waiting_kind
								else "question"
							if type(agy_meta.waiting_prompt) == "string" and agy_meta.waiting_prompt ~= "" then
								pwaiting_prompt = agy_meta.waiting_prompt
							end
							if type(agy_meta.waiting_options) == "table" and #agy_meta.waiting_options > 0 then
								pwaiting_options = agy_meta.waiting_options
							end
						elseif is_plan_pending then
							pwaiting_kind = "plan"
							if wprev and type(wprev.prompt) == "string" and wprev.prompt ~= "" then
								pwaiting_prompt = wprev.prompt
							end
							if wprev and type(wprev.options) == "table" and #wprev.options > 0 then
								pwaiting_options = wprev.options
							end
						elseif wprev then
							pwaiting_kind = wprev.kind or "waiting_input"
							if type(wprev.prompt) == "string" and wprev.prompt ~= "" then
								pwaiting_prompt = wprev.prompt
							end
							if type(wprev.options) == "table" and #wprev.options > 0 then
								pwaiting_options = wprev.options
							end
						else
							pwaiting_kind = "waiting_input"
						end
						if not pwaiting_prompt then
							local last_msg = agent_last_msg_by_pane[pid]
							if type(last_msg) == "string" and last_msg ~= "" then
								local flat_msg = agy.trim_text(string.gsub(last_msg, "%s+", " "))
								if flat_msg ~= "" then
									pwaiting_prompt = agy.short_utf8(flat_msg, 260)
								end
							end
						end
					end

					table.insert(panes_out, {
						id = pid,
						title = agy.short_utf8(raw_title, 90),
						subtitle = sub,
						program = pinfo.program or "",
						kind = pinfo.kind or "terminal",
						cwd = agy.normalize_cwd_for_host(pinfo.cwd, host_kind),
						focused = pfocused,
						busy = pbusy,
						floating = pinfo.floating == true,
						is_agent = is_agent,
						agent_kind = akind,
						agent_state = effective_astate,
						plan_pending = is_plan_pending,
						waiting_kind = pwaiting_kind,
						waiting_prompt = pwaiting_prompt,
						waiting_options = pwaiting_options,
						provider_session_id = if agy_meta and type(agy_meta.conversation_id) == "string" and #agy_meta.conversation_id >= 8
							then agy_meta.conversation_id
							else nil,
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
			sess_status = state.merge_status(sess_status, tab_status)

			local first_label: string? = if t.name and t.name ~= "" and t.name ~= agy.SIDEBAR_TITLE
				then t.name
				elseif primary_user_title and primary_user_title ~= "" then primary_user_title
				elseif safe_tab_title then safe_tab_title
				else nil
			local next_pos = #tabs_out + 1
			local tab_title = first_label or ("Tab " .. tostring(next_pos))
			local tab_stripped = agy.strip_leading_title_icon(tab_title)
			if tab_stripped ~= "" then
				tab_title = tab_stripped
			end
			local has_user_tab_name = type(t.name) == "string" and t.name ~= "" and t.name ~= agy.SIDEBAR_TITLE
			if not has_user_tab_name and first_label then
				local native_tab_title = agy.strip_leading_title_icon(t.title or "")
				local needs_override = tab_has_agy_pane
					or native_tab_title == ""
					or native_tab_title == agy.SIDEBAR_TITLE
				if needs_override and tab_title ~= "" and tab_title ~= native_tab_title then
					next_chrome_tab_titles[t.id] = tab_title
				end
			end

			local _, fallback_agent_icon = agy.agent_kind_from_text(safe_tab_prog)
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
					title = agy.short_utf8(tab_title, 90),
					name = t.name,
					cwd = agy.normalize_cwd_for_host(t.cwd, host_kind),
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

return M
