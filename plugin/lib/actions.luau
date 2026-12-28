--!strict
-- Direct in-process Tern window actions: focus (with cross-host hop), session/tab/pane CRUD,
-- dormant session resurrection, tab reordering, and inline Quick-Reply.

local agy = require("./agy")
local snapshot = require("./snapshot")
local state = require("./state")

local M = {}

local resurrect_inflight: { [string]: number } = {}
local suppress_snapshot_depth = 0
local unloading = false
local open_files_inflight = false

function M.set_unloading(v: boolean)
	unloading = v
end

function M.is_snapshot_suppressed(): boolean
	return suppress_snapshot_depth > 0
end

function M.bump_suppress(delta: number)
	suppress_snapshot_depth = math.max(0, suppress_snapshot_depth + delta)
end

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

function M.run_in_session(cx: WindowCx, sess_id: number?, fn: (WindowCx) -> ())
	if not sess_id or sess_id <= 0 then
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
			if not tcx or unloading then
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
					if scx and not unloading then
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
		if ok_ch and cur_host and cur_host.kind == "remote" then
			tern.timer(30, function(scx: WindowCx?)
				if scx and not unloading then
					fn(scx)
				end
			end)
			return
		end
	end
	fn(cx)
end

export type HostSwitchInfo = {
	target_id: number,
	target_kind: string,
	switched_empty: boolean,
	before_sids: { [number]: boolean },
	release_suppress: () -> (),
}

function M.run_on_host(
	cx: WindowCx,
	want_host_name: string?,
	fn: (WindowCx, HostSwitchInfo) -> (),
	on_abort: (() -> ())?,
	on_after_abort: ((WindowCx) -> ())?
)
	local ok_h, hlist = pcall(function()
		return cx.hosts:list()
	end)
	local ok_ch, cur_host = pcall(function()
		return cx.hosts:current()
	end)
	local target: ManagedHost? = nil
	if ok_h and type(hlist) == "table" then
		if want_host_name == nil or want_host_name == "" or want_host_name == "local" then
			for _, h in ipairs(hlist) do
				if h.kind == "local" then
					target = h
					break
				end
			end
		else
			local want_low = string.lower(want_host_name)
			for _, h in ipairs(hlist) do
				if string.lower(h.name) == want_low then
					target = h
					break
				end
			end
		end
	end
	if not target and (want_host_name == nil or want_host_name == "" or want_host_name == "local") then
		if ok_ch and cur_host and cur_host.kind == "local" then
			target = cur_host
		end
	end
	if not target or (target.kind == "remote" and target.state ~= "connected") then
		pcall(function()
			cx:toast(
				"error",
				"Host chưa kết nối",
				"Không thể mở tab trên host '" .. tostring(want_host_name or "local") .. "'"
			)
		end)
		if on_abort then
			on_abort()
		end
		return
	end
	if ok_ch and cur_host and cur_host.id == target.id then
		fn(cx, {
			target_id = target.id,
			target_kind = target.kind,
			switched_empty = false,
			before_sids = {},
			release_suppress = function() end,
		})
		return
	end

	local target_id = target.id
	local target_kind = target.kind
	local before_sids: { [number]: boolean } = {}
	local before_count = 0
	local ok_bs, bs_list = pcall(function()
		return cx.sessions:list()
	end)
	if ok_bs and type(bs_list) == "table" then
		for _, s in ipairs(bs_list) do
			if s.host == target_id and not before_sids[s.id] then
				before_sids[s.id] = true
				before_count += 1
			end
		end
	end
	if type(target.sessions) == "table" then
		for _, sid in ipairs(target.sessions) do
			if not before_sids[sid] then
				before_sids[sid] = true
				before_count += 1
			end
		end
	end

	local switched_empty = (before_count == 0)
	local released = false
	local function release_suppress()
		if switched_empty and not released then
			released = true
			M.bump_suppress(-1)
		end
	end
	if switched_empty then
		M.bump_suppress(1)
		tern.timer(2500, function(_scx: WindowCx?)
			release_suppress()
		end)
	end

	local switch_spec: HostSpec = if target.name ~= "" then target.name else target.id
	pcall(function()
		cx.hosts:switch(switch_spec)
	end)
	local tries = 0
	local function hop(tcx: WindowCx?)
		if not tcx or unloading then
			release_suppress()
			if on_abort then
				on_abort()
			end
			return
		end
		tries += 1
		local ok_h2, h2 = pcall(function()
			return tcx.hosts:current()
		end)
		if ok_h2 and h2 and h2.id == target_id then
			if switched_empty and tries < 10 then
				local seen_any = false
				local ok_sl, sl = pcall(function()
					return tcx.sessions:list()
				end)
				if ok_sl and type(sl) == "table" then
					for _, s in ipairs(sl) do
						if s.host == target_id then
							seen_any = true
							break
						end
					end
				end
				if not seen_any then
					tern.timer(30, hop)
					return
				end
			end
			fn(tcx, {
				target_id = target_id,
				target_kind = target_kind,
				switched_empty = switched_empty,
				before_sids = before_sids,
				release_suppress = release_suppress,
			})
		elseif tries < 40 then
			tern.timer(30, hop)
		else
			release_suppress()
			if on_abort then
				on_abort()
			end
			pcall(function()
				tcx:toast(
					"error",
					"Không chuyển được host",
					"Quá thời gian chờ chuyển sang host '" .. tostring(want_host_name or target.name) .. "'"
				)
			end)
			if on_after_abort then
				on_after_abort(tcx)
			end
		end
	end
	tern.timer(30, hop)
end

local function cwd_looks_like_bot_home(p: string?): boolean
	if type(p) ~= "string" or p == "" then
		return false
	end
	local norm = string.lower(string.gsub(p, "\\", "/"))
	return string.find(norm, "/.tern-bots/", 1, true) ~= nil
		or string.find(norm, "/.tern/bots/", 1, true) ~= nil
end

local function new_tab_cwd(cx: WindowCx, sess_id: number?, prefer_bot_home: boolean?): string?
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
	local best_bot: string? = nil
	local best_bot_rank = -2
	for _, p in ipairs(plist) do
		local k = p.kind
		if (k == nil or k == "terminal" or k == "agent") and type(p.cwd) == "string" and p.cwd ~= "" then
			if p.tab ~= nil and in_sess[p.tab] then
				local r = if p.focused then math.huge else snapshot.get_focus_rank(p.pane)
				if prefer_bot_home == true and cwd_looks_like_bot_home(p.cwd) and r > best_bot_rank then
					best_bot = p.cwd
					best_bot_rank = r
				end
				if r > best_rank then
					best = p.cwd
					best_rank = r
				end
			end
		end
	end
	if prefer_bot_home == true and best_bot ~= nil then
		return best_bot
	end
	return best
end

function M.focus_session_tab_pane(
	cx: WindowCx,
	sess_id: number?,
	tab_id: number?,
	pane_id: number?,
	on_done: (WindowCx) -> ()
)
	M.run_in_session(cx, sess_id, function(tcx: WindowCx)
		if pane_id and pane_id > 0 then
			snapshot.ack_pane(pane_id)
			if tab_id and tab_id > 0 then
				snapshot.set_last_user_pane(tab_id, pane_id)
			end
			pcall(function()
				tcx.layout:focus(pane_id)
			end)
		elseif tab_id and tab_id > 0 then
			local ignored = agy.collect_ignored_panes(tcx, nil)
			local panes = agy.tab_all_panes(tcx, tab_id)
			local user_panes: { number } = {}
			local is_user: { [number]: boolean } = {}
			for _, p in ipairs(panes) do
				if not ignored[p] then
					table.insert(user_panes, p)
					is_user[p] = true
					snapshot.ack_pane(p)
				end
			end
			local rem = snapshot.last_user_pane(tab_id)
			local target = if rem and is_user[rem] then rem else user_panes[1]
			if target then
				snapshot.set_last_user_pane(tab_id, target)
				pcall(function()
					tcx.layout:focus(target)
				end)
			end
		end
		on_done(tcx)
		tern.timer(60, function(scx: WindowCx?)
			if scx and not unloading then
				pcall(on_done, scx)
			end
		end)
	end)
end

function M.close_tab_panes(cx: WindowCx, tab_id: number, on_done: (WindowCx) -> ())
	local to_close: { [number]: boolean } = {}
	for _, pid in ipairs(agy.tab_all_panes(cx, tab_id)) do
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
	for pid in pairs(to_close) do
		pcall(function()
			cx.layout:close(pid)
		end)
	end
	snapshot.set_last_user_pane(tab_id, nil)
	on_done(cx)
end

function M.new_session(cx: WindowCx, stage: string, name_opt: string?, prompt_name: boolean, on_done: (WindowCx) -> ())
	local function create_with_name(name_val: string?, ccx: WindowCx)
		local trimmed = if type(name_val) == "string" then agy.trim_text(name_val) else ""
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
			state.assign_session_stage(hname .. "::" .. created.name, stage)
			on_done(ccx)
		end
	end
	if prompt_name then
		cx:prompt({
			placeholder = "Tên session mới (để trống để tự đặt)…",
			icon = "kanban",
			action = "Tạo",
		}):next(function(name, _err, prompt_cx)
			if name ~= nil and prompt_cx then
				create_with_name(name, prompt_cx)
			end
		end)
	else
		create_with_name(name_opt, cx)
	end
end

function M.rename_session(cx: WindowCx, sid: number, old_skey_arg: string?, old_name_arg: string?, on_done: (WindowCx) -> ())
	local is_live = false
	local host_prefix = "local"
	local old_skey = old_skey_arg or ""
	local old_name = old_name_arg or ""
	if sid > 0 then
		local ok_s, slist = pcall(function()
			return cx.sessions:list()
		end)
		if ok_s and type(slist) == "table" then
			for _, s in ipairs(slist) do
				if s.id == sid then
					is_live = true
					old_name = s.name
					local ok_h, hlist = pcall(function()
						return cx.hosts:list()
					end)
					if ok_h and type(hlist) == "table" then
						for _, h in ipairs(hlist) do
							if h.id == s.host then
								if h.name ~= "" then
									host_prefix = h.name
								end
								break
							end
						end
					end
					old_skey = host_prefix .. "::" .. old_name
					break
				end
			end
		end
	end
	if not is_live then
		local sep = string.find(old_skey, "::", 1, true)
		if sep then
			host_prefix = string.sub(old_skey, 1, sep - 1)
		elseif old_name ~= "" then
			old_skey = host_prefix .. "::" .. old_name
		end
	end
	if old_skey == "" then
		return
	end
	cx:prompt({
		value = if old_name ~= "" then old_name else nil,
		placeholder = if old_name ~= "" then ("Đổi tên " .. old_name .. "…") else "Đổi tên session…",
		icon = "kanban",
		action = "Lưu",
	}):next(function(new_name, _err, prompt_cx)
		if new_name ~= nil and prompt_cx then
			local trimmed = agy.trim_text(new_name)
			if trimmed ~= "" and trimmed ~= old_name then
				if is_live then
					pcall(function()
						prompt_cx.sessions:rename(sid, trimmed)
					end)
				end
				state.handle_session_renamed(old_skey, host_prefix .. "::" .. trimmed, trimmed)
				on_done(prompt_cx)
			end
		end
	end)
end

function M.close_session(cx: WindowCx, sid: number, skey: string?, on_done: (WindowCx) -> ())
	if skey and skey ~= "" then
		state.mark_session_closing(skey)
	end
	if sid > 0 then
		pcall(function()
			cx.sessions:close(sid)
		end)
	end
	on_done(cx)
end

local function is_bot_session_name(name: string?): boolean
	if type(name) ~= "string" or name == "" then
		return false
	end
	local lower = string.lower(name)
	return string.sub(lower, 1, 4) == "bot:" or string.sub(lower, 1, 6) == "ttbot:"
end

local function collect_panes_in_sessions(cx: WindowCx, sid_set: { [number]: boolean }): { number }
	local out: { number } = {}
	local seen: { [number]: boolean } = {}
	local tab_set: { [number]: boolean } = {}
	local function add(pid: any)
		if type(pid) == "number" and pid > 0 and not seen[pid] then
			seen[pid] = true
			table.insert(out, pid)
		end
	end
	local ok_t, tlist = pcall(function()
		return cx.session:tabs()
	end)
	if ok_t and type(tlist) == "table" then
		for _, t in ipairs(tlist) do
			if sid_set[t.session] then
				tab_set[t.id] = true
				add(t.pane)
				for _, pid in ipairs(agy.tab_all_panes(cx, t.id)) do
					add(pid)
				end
			end
		end
	end
	local ok_p, plist = pcall(function()
		return cx.session:panes()
	end)
	if ok_p and type(plist) == "table" then
		for _, p in ipairs(plist) do
			if p.tab ~= nil and tab_set[p.tab] then
				add(p.pane)
			end
		end
	end
	return out
end

local function close_pane_hard(cx: WindowCx, pid: number)
	pcall(function()
		cx.layout:close(pid)
	end)
	local ok_p, pinfo = pcall(function()
		return cx.session:pane(pid)
	end)
	if ok_p and pinfo then
		pcall(function()
			cx.agents:stop(pid)
		end)
		pcall(function()
			cx.layout:close(pid)
		end)
	end
end

function M.close_bot_session(
	cx: WindowCx,
	msg: { [string]: any },
	on_pane_closed: ((number) -> ())?,
	on_done: (WindowCx) -> ()
)
	local sid_set: { [number]: boolean } = {}
	local sids: { number } = {}
	if type(msg.session_ids) == "table" then
		for _, raw_id in ipairs(msg.session_ids) do
			local sid = tonumber(raw_id)
			if sid and sid > 0 and not sid_set[sid] then
				sid_set[sid] = true
				table.insert(sids, sid)
			end
		end
	end
	local skeys: { string } = {}
	local seen_skey: { [string]: boolean } = {}
	if type(msg.skeys) == "table" then
		for _, raw_sk in ipairs(msg.skeys) do
			if type(raw_sk) == "string" and raw_sk ~= "" and not seen_skey[raw_sk] then
				seen_skey[raw_sk] = true
				table.insert(skeys, raw_sk)
			end
		end
	end
	local explicit_pids: { number } = {}
	local notify_set: { [number]: boolean } = {}
	if type(msg.pane_ids) == "table" then
		for _, raw_pid in ipairs(msg.pane_ids) do
			local pid = tonumber(raw_pid)
			if pid and pid > 0 and not notify_set[pid] then
				notify_set[pid] = true
				table.insert(explicit_pids, pid)
			end
		end
	end

	for _, pid in ipairs(collect_panes_in_sessions(cx, sid_set)) do
		notify_set[pid] = true
	end

	local notify_list: { number } = {}
	for pid in pairs(notify_set) do
		table.insert(notify_list, pid)
	end
	table.sort(notify_list)
	if on_pane_closed then
		for _, pid in ipairs(notify_list) do
			pcall(on_pane_closed, pid)
		end
	end

	for _, skey in ipairs(skeys) do
		state.mark_session_closing(skey)
	end
	for _, pid in ipairs(notify_list) do
		close_pane_hard(cx, pid)
	end
	for _, sid in ipairs(sids) do
		pcall(function()
			cx.sessions:close(sid)
		end)
	end

	on_done(cx)
	tern.timer(120, function(scx: WindowCx?)
		if scx and not unloading then
			pcall(on_done, scx)
		end
	end)
end

function M.close_bot_chat_tab(
	cx: WindowCx,
	msg: { [string]: any },
	on_pane_closed: ((number) -> ())?,
	on_done: (WindowCx) -> ()
)
	local tab_id = tonumber(msg.tab_id)
	local pane_id = tonumber(msg.pane_id)
	local session_id = tonumber(msg.session_id) or 0
	local skey = if type(msg.skey) == "string" then msg.skey else ""
	local session_name = if type(msg.session_name) == "string" then msg.session_name else ""

	local tabs_in_session = 0
	if session_id > 0 then
		local ok_t, tlist = pcall(function()
			return cx.session:tabs()
		end)
		if ok_t and type(tlist) == "table" then
			for _, t in ipairs(tlist) do
				if t.session == session_id then
					tabs_in_session += 1
				end
			end
		end
	end

	local notify_set: { [number]: boolean } = {}
	if pane_id and pane_id > 0 then
		notify_set[pane_id] = true
	end
	if tab_id and tab_id > 0 then
		for _, pid in ipairs(agy.tab_all_panes(cx, tab_id)) do
			notify_set[pid] = true
		end
		local ok_p, plist = pcall(function()
			return cx.session:panes()
		end)
		if ok_p and type(plist) == "table" then
			for _, p in ipairs(plist) do
				if p.tab == tab_id then
					notify_set[p.pane] = true
				end
			end
		end
	end

	local pids: { number } = {}
	for pid in pairs(notify_set) do
		table.insert(pids, pid)
	end
	table.sort(pids)
	if on_pane_closed then
		for _, pid in ipairs(pids) do
			pcall(on_pane_closed, pid)
		end
	end

	for _, pid in ipairs(pids) do
		close_pane_hard(cx, pid)
	end
	if tab_id and tab_id > 0 then
		snapshot.set_last_user_pane(tab_id, nil)
	end

	if session_id > 0 and is_bot_session_name(session_name) and tabs_in_session <= 1 then
		state.mark_session_closing(skey)
		pcall(function()
			cx.sessions:close(session_id)
		end)
	end

	on_done(cx)
	tern.timer(120, function(scx: WindowCx?)
		if scx and not unloading then
			pcall(on_done, scx)
		end
	end)
end

local AGY_NEW_TAB_COMMAND = "agy '--dangerously-skip-permissions'"

local function resolve_new_tab_command(msg: { [string]: any }): string?
	if msg.agy == true or msg.agent == "agy" then
		return AGY_NEW_TAB_COMMAND
	end
	if msg.omp == true or msg.agent == "omp" then
		return "omp"
	end
	return nil
end

function M.new_tab(cx: WindowCx, msg: { [string]: any }, on_done: (WindowCx) -> ())
	local sid = tonumber(msg.session_id) or 0
	local launch_cmd = resolve_new_tab_command(msg)
	local live_exists = false
	local live_host_kind: string? = nil
	if sid > 0 then
		local ok_s, slist = pcall(function()
			return cx.sessions:list()
		end)
		if ok_s and type(slist) == "table" then
			for _, s in ipairs(slist) do
				if s.id == sid then
					live_exists = true
					local ok_h, hlist = pcall(function()
						return cx.hosts:list()
					end)
					if ok_h and type(hlist) == "table" then
						for _, h in ipairs(hlist) do
							if h.id == s.host then
								live_host_kind = h.kind
								break
							end
						end
					end
					break
				end
			end
		end
	end

	if live_exists then
		local sname_low = if type(msg.session_name) == "string" then string.lower(msg.session_name) else ""
		local is_bot_target = (msg.is_bot == true)
			or string.sub(sname_low, 1, 4) == "bot:"
			or string.sub(sname_low, 1, 6) == "ttbot:"
		local explicit_cwd = agy.normalize_cwd_for_host(
			if type(msg.cwd) == "string" and msg.cwd ~= "" then msg.cwd else nil,
			live_host_kind
		)
		M.run_in_session(cx, sid, function(tcx: WindowCx)
			local cwd = explicit_cwd or new_tab_cwd(tcx, sid, is_bot_target)
			pcall(function()
				tcx.layout:new_tab({
					command = launch_cmd,
					cwd = cwd,
				}, { focus = true })
			end)
			on_done(tcx)
		end)
	elseif type(msg.session_name) == "string" and msg.session_name ~= "" then
		local target_sess_name: string = msg.session_name
		local want_host_name: string? = if type(msg.host_name) == "string" and msg.host_name ~= "" then msg.host_name else nil
		local want_cwd: string? = if type(msg.cwd) == "string" and msg.cwd ~= "" then msg.cwd else nil
		local resurrect_key = (want_host_name or "local") .. "::" .. target_sess_name
		local inflight_exp = resurrect_inflight[resurrect_key]
		if inflight_exp and inflight_exp > os.clock() then
			return
		end
		resurrect_inflight[resurrect_key] = os.clock() + 3.0
		local function clear_inflight()
			resurrect_inflight[resurrect_key] = nil
		end
		local function finish(fcx: WindowCx?, release_fn: () -> ())
			release_fn()
			clear_inflight()
			if fcx then
				on_done(fcx)
				tern.timer(120, function(scx: WindowCx?)
					if scx and not unloading then
						pcall(on_done, scx)
					end
				end)
			end
		end

		M.run_on_host(cx, want_host_name, function(tcx: WindowCx, info: HostSwitchInfo)
			local norm_cwd = agy.normalize_cwd_for_host(want_cwd, info.target_kind)
			local existing_sid: number? = nil
			local auto_sids: { number } = {}
			local ok_sl, sl = pcall(function()
				return tcx.sessions:list()
			end)
			if ok_sl and type(sl) == "table" then
				for _, s in ipairs(sl) do
					if s.host == info.target_id then
						if s.name == target_sess_name then
							existing_sid = existing_sid or s.id
						elseif info.switched_empty and not info.before_sids[s.id] then
							table.insert(auto_sids, s.id)
						end
					end
				end
			end

			local function close_transient(ids: { number }, keep_id: number?)
				for _, aid in ipairs(ids) do
					if aid ~= keep_id then
						snapshot.ignore_transient_session(aid, 4.0)
						pcall(function()
							tcx.sessions:close(aid)
						end)
					end
				end
			end

			if existing_sid then
				close_transient(auto_sids, existing_sid)
				pcall(function()
					tcx.sessions:switch(existing_sid)
				end)
				pcall(function()
					tcx.layout:new_tab({
						command = launch_cmd,
						cwd = norm_cwd,
					}, { focus = true })
				end)
				finish(tcx, info.release_suppress)
				return
			end

			if #auto_sids > 0 and norm_cwd == nil and launch_cmd == nil then
				local keep_id = auto_sids[1]
				close_transient(auto_sids, keep_id)
				pcall(function()
					tcx.sessions:rename(keep_id, target_sess_name)
				end)
				pcall(function()
					tcx.sessions:switch(keep_id)
				end)
				finish(tcx, info.release_suppress)
				return
			end

			local ok_c, created = pcall(function()
				if norm_cwd then
					return tcx.sessions:create({ name = target_sess_name, cwd = norm_cwd })
				else
					return tcx.sessions:create({ name = target_sess_name })
				end
			end)
			if (not ok_c or not created) and norm_cwd ~= nil then
				local ok_sl2, sl2 = pcall(function()
					return tcx.sessions:list()
				end)
				if ok_sl2 and type(sl2) == "table" then
					for _, s in ipairs(sl2) do
						if s.host == info.target_id and s.name == target_sess_name and not info.before_sids[s.id] then
							ok_c = true
							created = s
							break
						end
					end
				end
				if not ok_c or not created then
					ok_c, created = pcall(function()
						return tcx.sessions:create({ name = target_sess_name })
					end)
				end
			end
			if ok_c and created then
				close_transient(auto_sids, created.id)
				pcall(function()
					tcx.sessions:switch(created.id)
				end)
				if launch_cmd ~= nil then
					local created_id = created.id
					tern.timer(40, function(scx: WindowCx?)
						if not scx or unloading then
							return
						end
						local initial_panes: { number } = {}
						local in_sess_tabs: { [number]: boolean } = {}
						local ok_t, tlist = pcall(function()
							return scx.session:tabs()
						end)
						if ok_t and type(tlist) == "table" then
							for _, t in ipairs(tlist) do
								if t.session == created_id then
									in_sess_tabs[t.id] = true
								end
							end
						end
						local ok_p, plist = pcall(function()
							return scx.session:panes()
						end)
						if ok_p and type(plist) == "table" then
							for _, p in ipairs(plist) do
								if p.tab ~= nil and in_sess_tabs[p.tab] then
									table.insert(initial_panes, p.pane)
								end
							end
						end
						local ok_nt, new_pane = pcall(function()
							return scx.layout:new_tab({ command = launch_cmd, cwd = norm_cwd }, { focus = true })
						end)
						if ok_nt then
							for _, pid in ipairs(initial_panes) do
								if pid ~= new_pane then
									pcall(function()
										scx.layout:close(pid)
									end)
								end
							end
						end
						on_done(scx)
					end)
				end
				finish(tcx, info.release_suppress)
			elseif #auto_sids > 0 then
				local keep_id = auto_sids[1]
				close_transient(auto_sids, keep_id)
				pcall(function()
					tcx.sessions:rename(keep_id, target_sess_name)
				end)
				pcall(function()
					tcx.sessions:switch(keep_id)
				end)
				finish(tcx, info.release_suppress)
			else
				finish(tcx, info.release_suppress)
			end
		end, clear_inflight, on_done)
	end
end

function M.rename_tab(cx: WindowCx, tid: number, current_title: string?, on_done: (WindowCx) -> ())
	cx:prompt({
		value = if type(current_title) == "string" and current_title ~= "" then current_title else nil,
		placeholder = "Đổi tên tab…",
		icon = "kanban",
		action = "Lưu",
	}):next(function(new_name, _err, prompt_cx)
		if new_name ~= nil and prompt_cx then
			pcall(function()
				prompt_cx.layout:name_tab(tid, if new_name ~= "" then new_name else nil)
			end)
			on_done(prompt_cx)
		end
	end)
end

function M.order_tab(cx: WindowCx, tid: number, pos: number, on_done: (WindowCx) -> ())
	pcall(function()
		cx.layout:order_tab(tid, pos)
	end)
	on_done(cx)
end

function M.split_pane(cx: WindowCx, pid: number, dir: string, on_done: (WindowCx) -> ())
	local d: Dir = if dir == "down" then "down" else "right"
	pcall(function()
		cx.layout:split(pid, d, nil, { focus = true })
	end)
	on_done(cx)
end

function M.close_pane(cx: WindowCx, pid: number, on_done: (WindowCx) -> ())
	pcall(function()
		cx.layout:close(pid)
	end)
	on_done(cx)
end

local function dir_norm_key(p: string?): string
	if type(p) ~= "string" then
		return ""
	end
	local s = string.gsub(p, "\\", "/")
	s = string.gsub(s, "/+$", "")
	if s == "" then
		s = "/"
	end
	return string.lower(s)
end

function M.open_files_dir(cx: WindowCx, msg: { [string]: any }, on_done: (WindowCx) -> ())
	local raw_path = if type(msg.path) == "string" then string.gsub(msg.path, "^%s*(.-)%s*$", "%1") else ""
	if raw_path == "" then
		return
	end
	local sess_id = tonumber(msg.session_id) or 0
	local host_kind_hint = if type(msg.host_kind) == "string" then msg.host_kind else nil

	local function open_files_block(
		tcx: WindowCx,
		raw_p: string,
		host_kind: string,
		target_sess_id: number?,
		release_host_suppress: (() -> ())?
	)
		local p = agy.normalize_cwd_for_host(raw_p, host_kind) or raw_p
		local want_key = dir_norm_key(p)

		local ok_ps, plist = pcall(function()
			return tcx.session:panes()
		end)
		local in_sess_tabs: { [number]: boolean }? = nil
		if target_sess_id and target_sess_id > 0 then
			local ok_t, tlist = pcall(function()
				return tcx.session:tabs()
			end)
			if ok_t and type(tlist) == "table" then
				in_sess_tabs = {}
				for _, t in ipairs(tlist) do
					if t.session == target_sess_id and type(t.id) == "number" then
						in_sess_tabs[t.id] = true
					end
				end
			end
		end

		-- 1. Dedupe / focus existing native Files block for the same folder in this session.
		if ok_ps and type(plist) == "table" then
			for _, item in ipairs(plist) do
				if item.kind == "files" and item.pane ~= nil and type(item.cwd) == "string" and item.cwd ~= "" then
					local tab_ok = (in_sess_tabs == nil) or (type(item.tab) == "number" and in_sess_tabs[item.tab] == true)
					if tab_ok and dir_norm_key(item.cwd) == want_key then
						pcall(function()
							tcx.layout:focus(item.pane)
						end)
						if release_host_suppress then
							release_host_suppress()
						end
						on_done(tcx)
						return
					end
				end
			end
		end

		-- 2. Locate current pane to split from (or anchor fast-path).
		local orig: Pane? = nil
		local orig_cwd = ""
		if ok_ps and type(plist) == "table" then
			local first_term: Pane? = nil
			local first_term_cwd = ""
			local first_any: Pane? = nil
			local first_any_cwd = ""
			for _, item in ipairs(plist) do
				local icwd = if type(item.cwd) == "string" then item.cwd else ""
				if item.focused == true and item.pane ~= nil then
					orig = item.pane
					orig_cwd = icwd
					break
				end
				if (item.kind == nil or item.kind == "terminal" or item.kind == "agent") and not first_term and item.pane ~= nil then
					first_term = item.pane
					first_term_cwd = icwd
				end
				if not first_any and item.pane ~= nil then
					first_any = item.pane
					first_any_cwd = icwd
				end
			end
			if not orig then
				orig = first_term or first_any
				orig_cwd = if first_term then first_term_cwd else first_any_cwd
			end
		end

		-- 3. Fast-path: target matches orig's cwd -> open native Files block (Ctrl+Alt+Shift+X) directly.
		if orig ~= nil and orig_cwd ~= "" and dir_norm_key(orig_cwd) == want_key then
			pcall(function()
				tcx.layout:focus(orig)
			end)
			local ok_cmd, err_cmd = pcall(function()
				tcx:command("new_files_block")
			end)
			if not ok_cmd then
				pcall(function()
					tcx:toast("error", "Không mở được Files block", tostring(err_cmd or p))
				end)
			end
			if release_host_suppress then
				release_host_suppress()
			end
			on_done(tcx)
			return
		end

		-- 4. Ephemeral pane flow (different dir or host currently has 0 panes).
		if open_files_inflight then
			if release_host_suppress then
				release_host_suppress()
			end
			return
		end
		open_files_inflight = true
		local released = false
		M.bump_suppress(1)
		local function release_all()
			if not released then
				released = true
				open_files_inflight = false
				M.bump_suppress(-1)
				if release_host_suppress then
					release_host_suppress()
				end
			end
		end
		tern.timer(3500, function(_scx: WindowCx?)
			release_all()
		end)

		local ok_sp, tmp = pcall(function()
			if orig ~= nil then
				return tcx.layout:split(orig, "right", { cwd = p }, { focus = true })
			end
			return tcx.layout:new_tab({ cwd = p }, { focus = true })
		end)
		if not ok_sp or tmp == nil then
			release_all()
			pcall(function()
				tcx:toast("error", "Không mở được Files block", tostring(tmp or p))
			end)
			on_done(tcx)
			return
		end

		local cwd_tries = 0
		local function spawn_and_cleanup(fcx: WindowCx)
			local before_set: { [any]: boolean } = {}
			local ok_bp, bp_list = pcall(function()
				return fcx.session:panes()
			end)
			if ok_bp and type(bp_list) == "table" then
				for _, item in ipairs(bp_list) do
					if item.pane ~= nil then
						before_set[item.pane] = true
					end
				end
			end
			pcall(function()
				fcx.layout:focus(tmp)
			end)
			local ok_cmd, err_cmd = pcall(function()
				fcx:command("new_files_block")
			end)
			if not ok_cmd then
				pcall(function()
					fcx.layout:close(tmp)
				end)
				if orig ~= nil then
					pcall(function()
						fcx.layout:focus(orig)
					end)
				end
				release_all()
				pcall(function()
					fcx:toast("error", "Không mở được Files block", tostring(err_cmd or p))
				end)
				on_done(fcx)
				return
			end

			local find_tries = 0
			local function wait_files_pane(wcx: WindowCx?)
				if not wcx or unloading then
					release_all()
					return
				end
				find_tries += 1
				local created_files_pane: Pane? = nil
				local ok_wp, wp_list = pcall(function()
					return wcx.session:panes()
				end)
				if ok_wp and type(wp_list) == "table" then
					for _, item in ipairs(wp_list) do
						if item.pane ~= nil and not before_set[item.pane] and item.kind == "files" then
							created_files_pane = item.pane
							break
						end
					end
				end
				if created_files_pane ~= nil or find_tries >= 20 then
					pcall(function()
						wcx.layout:close(tmp)
					end)
					if created_files_pane ~= nil then
						pcall(function()
							wcx.layout:focus(created_files_pane)
						end)
					elseif orig ~= nil then
						pcall(function()
							wcx.layout:focus(orig)
						end)
					end
					release_all()
					on_done(wcx)
				else
					tern.timer(40, wait_files_pane)
				end
			end
			tern.timer(40, wait_files_pane)
		end

		local function poll_cwd(pcx: WindowCx?)
			if not pcx or unloading then
				release_all()
				return
			end
			cwd_tries += 1
			local matched = false
			local non_empty = false
			local ok_p2, plist2 = pcall(function()
				return pcx.session:panes()
			end)
			if ok_p2 and type(plist2) == "table" then
				for _, item in ipairs(plist2) do
					if item.pane == tmp and type(item.cwd) == "string" and item.cwd ~= "" then
						non_empty = true
						if dir_norm_key(item.cwd) == want_key then
							matched = true
						end
						break
					end
				end
			end
			if matched or (cwd_tries >= 12 and non_empty) or cwd_tries >= 20 then
				spawn_and_cleanup(pcx)
			else
				tern.timer(40, poll_cwd)
			end
		end
		tern.timer(40, poll_cwd)
	end

	if sess_id > 0 then
		M.run_in_session(cx, sess_id, function(tcx: WindowCx)
			local ok_ch, cur_h = pcall(function()
				return tcx.hosts:current()
			end)
			local hkind = if ok_ch and cur_h and type(cur_h.kind) == "string"
				then cur_h.kind
				else (host_kind_hint or "remote")
			open_files_block(tcx, raw_path, hkind, sess_id, nil)
		end)
	else
		local want_host = if type(msg.host_name) == "string" and msg.host_name ~= "" then msg.host_name else "local"
		M.run_on_host(cx, want_host, function(tcx: WindowCx, info: HostSwitchInfo)
			open_files_block(tcx, raw_path, info.target_kind, nil, info.release_suppress)
		end)
	end
end

return M
