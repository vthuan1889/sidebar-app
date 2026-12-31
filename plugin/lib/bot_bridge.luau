--!strict
-- TTbot bridge (`tern-bot bridge-stdio`) extracted from legacy window.luau.
-- Keeps fleet snapshots, host status, and UI command serving working in M1
-- and supplies `last_snapshot` for M2 Bots UI.

local actions = require("./actions")
local agy = require("./agy")
local snapshot = require("./snapshot")
local state = require("./state")

local M = {}

local BOT_APP_NAME = if tern.runtime.os == "windows" then "tern-bot.exe" else "tern-bot"

local bot_child: Child? = nil
local bot_restart_timestamps: { number } = {}
local last_fleet_fp = ""
local last_bots_snapshot: any = nil
local last_agent_catalog: any = nil
local home_files_cache: { [string]: { soul: string, memory: string, updated_at: number } } = {}
local bot_mail_cache: { [string]: { messages: { any }, updated_at: number } } = {}
local bot_launched_panes: { [number]: boolean } = {}
local pending_open_agents: { [string]: { agent: string, expires: number } } = {}
local unloading = false
local on_bots_cb: ((WindowCx, any) -> ())? = nil
local on_dirty_cb: ((WindowCx) -> ())? = nil

function M.get_last_snapshot(): any
	return last_bots_snapshot
end

function M.get_home_files(bot_ref: string?): { soul: string, memory: string, updated_at: number }?
	if type(bot_ref) ~= "string" or bot_ref == "" then
		return nil
	end
	return home_files_cache[bot_ref]
end

function M.get_bot_mail(bot_ref: string?): { messages: { any }, updated_at: number }?
	if type(bot_ref) ~= "string" or bot_ref == "" then
		return nil
	end
	return bot_mail_cache[bot_ref]
end

function M.is_bot_launched_pane(pid: number): boolean
	return bot_launched_panes[pid] == true
end

function M.on_pane_closed(pid: number)
	bot_launched_panes[pid] = nil
end

local function installed_bot_bin_dir(): string?
	local home = if tern.runtime.os == "windows"
		then (tern.getenv("USERPROFILE") or tern.getenv("HOME"))
		else tern.getenv("HOME")
	if type(home) ~= "string" or home == "" then
		return nil
	end
	return string.gsub(home, "[/\\]+$", "") .. "/.tern-bots/bin"
end

local function resolve_bot_exe(): string?
	local base = tern.plugin.dir
	local candidates = {
		base .. "/../target/release/" .. BOT_APP_NAME,
		base .. "/" .. BOT_APP_NAME,
		base .. "/../target/debug/" .. BOT_APP_NAME,
	}
	local inst_dir = installed_bot_bin_dir()
	if inst_dir then
		table.insert(candidates, inst_dir .. "/" .. BOT_APP_NAME)
	end
	for _, p in ipairs(candidates) do
		local ok_ex, exists = pcall(tern.fs.exists, p)
		if ok_ex and exists then
			return p
		end
	end
	return nil
end

local function remember_open_agent(bot_ref: any, agent: any)
	if type(agent) ~= "string" or agent == "" then
		return
	end
	local ag = string.lower(string.gsub(agent, "^%s*(.-)%s*$", "%1"))
	if ag == "" then
		return
	end
	local exp = os.clock() + 10.0
	if type(bot_ref) == "string" and bot_ref ~= "" then
		local lower = string.lower(bot_ref)
		pending_open_agents[lower] = { agent = ag, expires = exp }
		local slug = string.match(lower, "/([^/]+)$") or lower
		if slug ~= "" then
			pending_open_agents["slug:" .. slug] = { agent = ag, expires = exp }
		end
	end
end

local function consume_open_agent(host: any, slug: any): string?
	local now = os.clock()
	local sl = if type(slug) == "string" then string.lower(slug) else ""
	local full = if type(host) == "string" and host ~= "" and sl ~= "" then (string.lower(host) .. "/" .. sl) else ""
	local skey = if sl ~= "" then ("slug:" .. sl) else ""
	local hit = (if full ~= "" then pending_open_agents[full] else nil)
		or (if skey ~= "" then pending_open_agents[skey] else nil)
	if full ~= "" then
		pending_open_agents[full] = nil
	end
	if skey ~= "" then
		pending_open_agents[skey] = nil
	end
	if hit and hit.expires >= now then
		return hit.agent
	end
	return nil
end

function M.send(msg: { [string]: any }): boolean
	if not bot_child then
		return false
	end
	if msg.type == "bot_open_chat" and type(msg.agent) == "string" and msg.agent ~= "" then
		remember_open_agent(msg.bot_ref, msg.agent)
	end
	local ok_enc, encoded = pcall(tern.json.encode, msg)
	if not ok_enc or type(encoded) ~= "string" then
		return false
	end
	return pcall(function()
		if bot_child then
			bot_child:write(encoded .. "\n")
		end
	end)
end

function M.push_fleet(snap: { [string]: any }, force: boolean?)
	if not bot_child then
		return
	end
	local payload = {
		type = "fleet_snapshot",
		hosts = snap.hosts,
		sessions = snap.sessions,
		focused_pane = snap.focused_pane,
		focused_tab = snap.focused_tab,
		focused_session = snap.focused_session,
	}
	local ok_e, encoded = pcall(tern.json.encode, payload)
	if not ok_e or type(encoded) ~= "string" then
		return
	end
	if not force and encoded == last_fleet_fp then
		return
	end
	last_fleet_fp = encoded
	pcall(function()
		if bot_child then
			bot_child:write(encoded .. "\n")
		end
	end)
end

local function ack_bot_ui(id: string, ok: boolean, pane_id: number?, session_id: number?, output: string?, err_msg: string?)
	M.send({
		type = "ui_command_ack",
		id = id,
		ok = ok,
		pane_id = pane_id,
		session_id = session_id,
		output = output,
		error = err_msg,
	})
end

local function quote_shell_arg(s: string, is_windows: boolean): string
	local clean = string.gsub(s, "[\r\n]+", " ")
	if is_windows then
		return "'" .. string.gsub(clean, "'", "''") .. "'"
	end
	return "'" .. string.gsub(clean, "'", "'\\''") .. "'"
end

local function is_valid_env_name(k: string): boolean
	return string.match(k, "^[A-Za-z_][A-Za-z0-9_]*$") ~= nil
end

local function queue_pending_bot_env(norm_cwd: string?, env_tbl: any)
	if type(norm_cwd) ~= "string" or norm_cwd == "" or type(env_tbl) ~= "table" then
		return
	end
	local filtered: { [string]: string } = {}
	local count = 0
	for k, v in pairs(env_tbl) do
		if type(k) == "string" and string.sub(k, 1, 9) == "TERN_BOT_" and is_valid_env_name(k) and type(v) == "string" then
			filtered[k] = v
			count += 1
		end
	end
	if count == 0 then
		return
	end
	pcall(function()
		pcall(tern.fs.mkdir, tern.plugin.data)
		local path = tern.plugin.data .. "/pending-bot-env.json"
		local now_sec = os.time()
		local arr: { any } = tern.json.array({})
		local ok_ex, exists = pcall(tern.fs.exists, path)
		if ok_ex and exists then
			local ok_r, raw = pcall(tern.fs.read, path, 65536)
			if ok_r and type(raw) == "string" and raw ~= "" then
				local ok_d, decoded = pcall(tern.json.decode, raw)
				if ok_d and type(decoded) == "table" then
					for _, item in ipairs(decoded :: { any }) do
						if type(item) == "table" and (tonumber(item.expires_at) or 0) >= now_sec then
							table.insert(arr, item)
						end
					end
				end
			end
		end
		table.insert(arr, {
			cwd = norm_cwd,
			env = filtered,
			expires_at = now_sec + 15,
		})
		local ok_e, enc = pcall(tern.json.encode, arr)
		if ok_e and type(enc) == "string" then
			tern.fs.write(path, enc)
		end
	end)
end

local function is_agy_program(prog: string): boolean
	local trimmed = string.gsub(prog, "^%s*(.-)%s*$", "%1")
	local lower = string.lower(trimmed)
	local base = string.match(lower, "([^/\\]+)$") or lower
	return base == "agy" or base == "agy.exe"
end

local function has_cli_flag(args: any, flag: string): boolean
	if type(args) ~= "table" then
		return false
	end
	local prefix = flag .. "="
	for _, a in ipairs(args) do
		local s = tostring(a)
		if s == flag or string.sub(s, 1, #prefix) == prefix then
			return true
		end
	end
	return false
end

local function build_launch_cmd_line(op: { [string]: any }, host_kind: string, cwd: string?, include_env: boolean?): string
	local prog = tostring(op.program or "omp")
	local env_home = if type(op.env) == "table" and type(op.env.TERN_BOT_HOME) == "string" then op.env.TERN_BOT_HOME else nil
	local is_win = (host_kind == "local" and tern.runtime.os == "windows")
		or (type(cwd) == "string" and string.match(cwd, "^[A-Za-z]:") ~= nil)
		or (env_home ~= nil and string.match(env_home, "^[A-Za-z]:") ~= nil)
	local parts: { string } = {}
	if include_env == true and type(op.env) == "table" then
		local keys: { string } = {}
		for k, v in pairs(op.env) do
			if type(k) == "string" and is_valid_env_name(k) and type(v) == "string" then
				table.insert(keys, k)
			end
		end
		table.sort(keys)
		if #keys > 0 then
			if is_win then
				local assigns: { string } = {}
				for _, k in ipairs(keys) do
					table.insert(assigns, "$env:" .. k .. "=" .. quote_shell_arg(tostring(op.env[k]), true))
				end
				table.insert(parts, table.concat(assigns, "; ") .. ";")
			else
				table.insert(parts, "env")
				for _, k in ipairs(keys) do
					table.insert(parts, k .. "=" .. quote_shell_arg(tostring(op.env[k]), false))
				end
			end
		end
	end
	if is_win and string.find(prog, "[%s/\\]") ~= nil then
		table.insert(parts, "& " .. quote_shell_arg(prog, true))
	elseif not is_win and string.find(prog, "[%s'\"\\]") ~= nil then
		table.insert(parts, quote_shell_arg(prog, false))
	else
		table.insert(parts, prog)
	end
	if is_agy_program(prog) and not has_cli_flag(op.args, "--dangerously-skip-permissions") then
		table.insert(parts, quote_shell_arg("--dangerously-skip-permissions", is_win))
	end
	if type(op.args) == "table" then
		for _, a in ipairs(op.args) do
			table.insert(parts, quote_shell_arg(tostring(a), is_win))
		end
	end
	return table.concat(parts, " ")
end

local function collect_session_panes(scx: WindowCx, sess_id: number): { number }
	local out: { number } = {}
	local seen: { [number]: boolean } = {}
	local in_sess_tabs: { [number]: boolean } = {}
	local function add_pane(pid: any)
		if type(pid) == "number" and not seen[pid] then
			seen[pid] = true
			table.insert(out, pid)
		end
	end
	local ok_t, tlist = pcall(function()
		return scx.session:tabs()
	end)
	if ok_t and type(tlist) == "table" then
		for _, t in ipairs(tlist) do
			if t.session == sess_id then
				in_sess_tabs[t.id] = true
				add_pane(t.pane)
				for _, pid in ipairs(agy.tab_all_panes(scx, t.id)) do
					add_pane(pid)
				end
			end
		end
	end
	local ok_p, plist = pcall(function()
		return scx.session:panes()
	end)
	if ok_p and type(plist) == "table" then
		for _, p in ipairs(plist) do
			if p.tab ~= nil and in_sess_tabs[p.tab] then
				add_pane(p.pane)
			end
		end
	end
	return out
end

local function collect_non_bot_session_panes(scx: WindowCx, sess_id: number): { number }
	local ignored = agy.collect_ignored_panes(scx, nil)
	local out: { number } = {}
	for _, pid in ipairs(collect_session_panes(scx, sess_id)) do
		if not ignored[pid] and not bot_launched_panes[pid] then
			table.insert(out, pid)
		end
	end
	return out
end

local function is_default_shell_pane_info(pinfo: PaneInfo?): boolean
	if not pinfo or agy.is_ignored_pane_info(pinfo) then
		return false
	end
	if pinfo.kind ~= nil and pinfo.kind ~= "terminal" then
		return false
	end
	if agy.is_ai_agent_pane(pinfo, nil, nil, nil) then
		return false
	end
	if pinfo.running and type(pinfo.running.line) == "string" and pinfo.running.line ~= "" then
		return false
	end
	if pinfo.program == nil or pinfo.program == "" then
		return true
	end
	return agy.is_shell_program(pinfo.program) or agy.is_generic_shell_title(pinfo.title)
end

local function notify_dirty(cx: WindowCx)
	if not unloading and on_dirty_cb then
		on_dirty_cb(cx)
	end
end

local function schedule_late_shell_cleanup(sess_id: number, keep_pane: number, want_focus: boolean)
	local delays = { 80, 200, 450 }
	local function step(idx: number)
		if idx > #delays then
			return
		end
		tern.timer(delays[idx], function(fcx: WindowCx?)
			if not fcx or unloading then
				return
			end
			local ok_keep, keep_info = pcall(function()
				return fcx.session:pane(keep_pane)
			end)
			if not ok_keep or not keep_info then
				return
			end
			local closed = false
			for _, pid in ipairs(collect_non_bot_session_panes(fcx, sess_id)) do
				if pid ~= keep_pane then
					local ok_pi, pinfo = pcall(function()
						return fcx.session:pane(pid)
					end)
					if is_default_shell_pane_info(if ok_pi then pinfo else nil) then
						pcall(function()
							fcx.layout:close(pid)
						end)
						closed = true
					end
				end
			end
			if closed then
				if want_focus then
					pcall(function()
						fcx.layout:focus(keep_pane)
					end)
				end
				notify_dirty(fcx)
			else
				step(idx + 1)
			end
		end)
	end
	step(1)
end

local function pane_matches_target_host(cx: WindowCx, pane_id: number, target_host: string): boolean
	local tid: number? = nil
	local ok_to, found_tid = pcall(function()
		return cx.session:tab_of(pane_id)
	end)
	if ok_to and type(found_tid) == "number" then
		tid = found_tid
	else
		local ok_pi, pinfo = pcall(function()
			return cx.session:pane(pane_id)
		end)
		if ok_pi and pinfo and type(pinfo.tab) == "number" then
			tid = pinfo.tab
		end
	end
	if not tid then
		return false
	end
	local sid: number? = nil
	local ok_t, tlist = pcall(function()
		return cx.session:tabs()
	end)
	if ok_t and type(tlist) == "table" then
		for _, t in ipairs(tlist) do
			if t.id == tid then
				sid = t.session
				break
			end
		end
	end
	if not sid then
		return false
	end
	local host_id: number? = nil
	local ok_s, slist = pcall(function()
		return cx.sessions:list()
	end)
	if ok_s and type(slist) == "table" then
		for _, s in ipairs(slist) do
			if s.id == sid then
				host_id = s.host
				break
			end
		end
	end
	if host_id == nil then
		return false
	end
	local ok_h, hlist = pcall(function()
		return cx.hosts:list()
	end)
	if ok_h and type(hlist) == "table" then
		local want_low = string.lower(target_host)
		for _, h in ipairs(hlist) do
			if h.id == host_id then
				if want_low == "" or want_low == "local" then
					return h.kind == "local"
				end
				return string.lower(h.name or "") == want_low
			end
		end
	end
	return false
end

local function is_scoped_gateway_host(host_name: string): boolean
	if type(last_bots_snapshot) ~= "table" or type(last_bots_snapshot.hosts) ~= "table" then
		return false
	end
	local target_low = string.lower(host_name)
	for _, h in ipairs(last_bots_snapshot.hosts) do
		if string.lower(tostring(h.host_name or "")) == target_low then
			return string.lower(tostring(h.transport or "")) == "scoped_gateway"
		end
	end
	return false
end

local function serve_bot_ui_command(cx: WindowCx, cmd: { [string]: any })
	local cmd_id = tostring(cmd.id or "")
	local op = cmd.op
	if type(op) ~= "table" then
		ack_bot_ui(cmd_id, false, nil, nil, nil, "missing op")
		return
	end
	local kind = op.kind
	if kind == "open_bot_chat" and type(op.host) == "string" and is_scoped_gateway_host(op.host) then
		local bot_ref = op.host .. "/" .. tostring(op.bot_slug or "bot")
		local bin_exe = resolve_bot_exe() or "tern-bot"
		local cmd_str = quote_shell_arg(bin_exe, tern.runtime.os == "windows") .. " chat-remote " .. quote_shell_arg(bot_ref, tern.runtime.os == "windows")
		local want_focus = (op.focus ~= false)
		local ok_gw, pid = pcall(function()
			return cx.layout:new_tab({ command = cmd_str }, { focus = want_focus })
		end)
		if ok_gw and type(pid) == "number" then
			ack_bot_ui(cmd_id, true, pid, nil, nil, nil)
		else
			ack_bot_ui(cmd_id, false, nil, nil, nil, "failed to open gateway chat tab")
		end
		return
	end
	if kind == "open_bot_chat" or kind == "spawn_worker_pane" then
		if kind == "open_bot_chat" then
			local override_ag = consume_open_agent(op.host, op.bot_slug)
			if override_ag == "omp" and string.lower(tostring(op.program or "")) ~= "omp" then
				op.program = "omp"
				op.args = {}
				op.use_tern_native_agent = true
			elseif override_ag == "agy" and not is_agy_program(tostring(op.program or "")) then
				op.program = "agy"
				op.args = { "--dangerously-skip-permissions" }
				op.use_tern_native_agent = false
			end
		end
		local target_host = if type(op.host) == "string" and op.host ~= "" then op.host else "local"
		local existing_pid = tonumber(op.existing_pane_id)
		if existing_pid then
			local ok_p, pinfo = pcall(function()
				return cx.session:pane(existing_pid)
			end)
			if ok_p and pinfo and pane_matches_target_host(cx, existing_pid, target_host) then
				if op.focus ~= false then
					actions.focus_session_tab_pane(cx, nil, nil, existing_pid, notify_dirty)
				end
				ack_bot_ui(cmd_id, true, existing_pid, nil, nil, nil)
				return
			end
		end
		local sess_name = tostring(op.session_name or ("bot:" .. tostring(op.bot_slug or "bot")))
		local want_focus = (op.focus ~= false)
		local prev_host_id: number? = nil
		local prev_host_spec: HostSpec? = nil
		local prev_sid: number? = nil
		local prev_pane: number? = nil
		if not want_focus then
			local ok_ch, ch = pcall(function()
				return cx.hosts:current()
			end)
			if ok_ch and ch then
				prev_host_id = ch.id
				prev_host_spec = if type(ch.name) == "string" and ch.name ~= "" then ch.name else ch.id
			end
			local ok_cs, cs = pcall(function()
				return cx.sessions:current()
			end)
			if ok_cs and cs and type(cs.id) == "number" then
				prev_sid = cs.id
			end
			local ok_pl, pl = pcall(function()
				return cx.session:panes()
			end)
			if ok_pl and type(pl) == "table" then
				for _, p in ipairs(pl) do
					if p.focused and not agy.is_ignored_pane_info(p) then
						prev_pane = p.pane
						break
					end
				end
			end
		end

		actions.run_on_host(cx, target_host, function(tcx: WindowCx, info: actions.HostSwitchInfo)
			local norm_cwd = agy.normalize_cwd_for_host(
				if type(op.cwd) == "string" and op.cwd ~= "" then op.cwd else nil,
				info.target_kind
			)
			local existing_sid: number? = nil
			local auto_sids: { number } = {}
			local ok_sl, sl = pcall(function()
				return tcx.sessions:list()
			end)
			if ok_sl and type(sl) == "table" then
				for _, s in ipairs(sl) do
					if s.host == info.target_id then
						if s.name == sess_name then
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

			local target_sid: number? = nil
			local created_new_session = false
			local switched_existing_remote = false
			if existing_sid then
				target_sid = existing_sid
				close_transient(auto_sids, target_sid)
				local ok_cs, cur_s = pcall(function()
					return tcx.sessions:current()
				end)
				if not ok_cs or not cur_s or cur_s.id ~= target_sid then
					pcall(function()
						tcx.sessions:switch(target_sid)
					end)
					if info.target_kind == "remote" then
						switched_existing_remote = true
					end
				end
			else
				local ok_c, created = pcall(function()
					if norm_cwd then
						return tcx.sessions:create({ name = sess_name, cwd = norm_cwd })
					else
						return tcx.sessions:create({ name = sess_name })
					end
				end)
				if (not ok_c or not created) and norm_cwd ~= nil then
					local ok_sl2, sl2 = pcall(function()
						return tcx.sessions:list()
					end)
					if ok_sl2 and type(sl2) == "table" then
						for _, s in ipairs(sl2) do
							if s.host == info.target_id and s.name == sess_name and not info.before_sids[s.id] then
								ok_c = true
								created = s
								break
							end
						end
					end
					if not ok_c or not created then
						ok_c, created = pcall(function()
							return tcx.sessions:create({ name = sess_name })
						end)
					end
				end
				if ok_c and created then
					target_sid = created.id
					created_new_session = true
					close_transient(auto_sids, target_sid)
					pcall(function()
						tcx.sessions:switch(target_sid)
					end)
				elseif #auto_sids > 0 then
					local keep_id = auto_sids[1]
					target_sid = keep_id
					created_new_session = true
					close_transient(auto_sids, keep_id)
					pcall(function()
						tcx.sessions:rename(keep_id, sess_name)
					end)
					pcall(function()
						tcx.sessions:switch(keep_id)
					end)
				end
			end

			if not target_sid then
				info.release_suppress()
				ack_bot_ui(cmd_id, false, nil, nil, nil, "failed to create/find session on target host '" .. target_host .. "'")
				return
			end

			local local_suppressed = false
			local local_released = false
			local function release_local_suppress()
				if local_suppressed and not local_released then
					local_released = true
					actions.bump_suppress(-1)
				end
			end
			if created_new_session then
				local_suppressed = true
				actions.bump_suppress(1)
				tern.timer(2500, function(_scx: WindowCx?)
					release_local_suppress()
				end)
			end

			local function launch_and_cleanup(scx: WindowCx, initial_panes: { number })
				if target_sid then
					pcall(function()
						scx.sessions:switch(target_sid)
					end)
				end
				local ok_ch2, ch2 = pcall(function()
					return scx.hosts:current()
				end)
				if not ok_ch2 or not ch2 or ch2.id ~= info.target_id then
					release_local_suppress()
					info.release_suppress()
					ack_bot_ui(
						cmd_id,
						false,
						nil,
						target_sid,
						nil,
						"host mismatch before launching tab (expected '" .. target_host .. "')"
					)
					return
				end
				local launched_pane: number? = nil
				if info.target_kind == "local" then
					queue_pending_bot_env(norm_cwd, op.env)
				end
				local native_cmd_line = build_launch_cmd_line(op, info.target_kind, norm_cwd, false)
				if op.use_tern_native_agent == true and type(op.initial_prompt) == "string" and op.initial_prompt ~= "" then
					local ok_st, pid = pcall(function()
						return scx.agents:start({
							prompt = op.initial_prompt,
							cwd = norm_cwd or "~",
							command = native_cmd_line,
							how = "tab",
						})
					end)
					if ok_st and type(pid) == "number" then
						launched_pane = pid
					end
				end
				if not launched_pane then
					local fallback_cmd = build_launch_cmd_line(op, info.target_kind, norm_cwd, true)
					if op.use_tern_native_agent == true and type(op.initial_prompt) == "string" and op.initial_prompt ~= "" then
						local is_win = (info.target_kind == "local" and tern.runtime.os == "windows")
							or (type(norm_cwd) == "string" and string.match(norm_cwd, "^[A-Za-z]:") ~= nil)
						fallback_cmd = fallback_cmd .. " " .. quote_shell_arg(op.initial_prompt, is_win)
					end
					local ok_nt, pid = pcall(function()
						return scx.layout:new_tab({ command = fallback_cmd, cwd = norm_cwd }, { focus = want_focus })
					end)
					if ok_nt and type(pid) == "number" then
						launched_pane = pid
					end
				end
				if launched_pane then
					local kept_pane: number = launched_pane
					bot_launched_panes[kept_pane] = true
					if type(op.tab_title) == "string" and op.tab_title ~= "" and not state.is_generic_chat_title(op.tab_title) then
						local tid: number? = nil
						local ok_to, found_tid = pcall(function()
							return scx.session:tab_of(kept_pane)
						end)
						if ok_to and type(found_tid) == "number" then
							tid = found_tid
						else
							local ok_pi, pinfo = pcall(function()
								return scx.session:pane(kept_pane)
							end)
							if ok_pi and pinfo and type(pinfo.tab) == "number" then
								tid = pinfo.tab
							end
						end
						if tid ~= nil then
							pcall(function()
								scx.layout:name_tab(tid, op.tab_title)
							end)
						end
					end
					if created_new_session then
						local closed_initial = false
						for _, pid in ipairs(initial_panes) do
							if pid ~= kept_pane and not bot_launched_panes[pid] then
								pcall(function()
									scx.layout:close(pid)
								end)
								closed_initial = true
							end
						end
						if not closed_initial and target_sid then
							for _, pid in ipairs(collect_non_bot_session_panes(scx, target_sid)) do
								if pid ~= kept_pane then
									local ok_pi, pinfo = pcall(function()
										return scx.session:pane(pid)
									end)
									if is_default_shell_pane_info(if ok_pi then pinfo else nil) then
										pcall(function()
											scx.layout:close(pid)
										end)
										closed_initial = true
									end
								end
							end
						end
						if want_focus then
							pcall(function()
								scx.layout:focus(kept_pane)
							end)
						end
						if not closed_initial and target_sid then
							schedule_late_shell_cleanup(target_sid, kept_pane, want_focus)
						end
					end
				end
				if not want_focus then
					local switched_host = prev_host_id ~= nil and prev_host_id ~= info.target_id and prev_host_spec ~= nil
					if switched_host and prev_host_spec then
						pcall(function()
							scx.hosts:switch(prev_host_spec)
						end)
						tern.timer(60, function(rcx: WindowCx?)
							if rcx and not unloading then
								if prev_sid then
									pcall(function()
										rcx.sessions:switch(prev_sid)
									end)
								end
								if prev_pane then
									pcall(function()
										rcx.layout:focus(prev_pane)
									end)
								end
							end
						end)
					else
						if prev_sid and prev_sid ~= target_sid then
							pcall(function()
								scx.sessions:switch(prev_sid)
							end)
						end
						if prev_pane then
							pcall(function()
								scx.layout:focus(prev_pane)
							end)
						end
					end
				end
				release_local_suppress()
				info.release_suppress()
				notify_dirty(scx)
				if created_new_session then
					tern.timer(120, function(fcx: WindowCx?)
						if fcx and not unloading then
							notify_dirty(fcx)
						end
					end)
				end
				if launched_pane then
					ack_bot_ui(cmd_id, true, launched_pane, target_sid, nil, nil)
				else
					ack_bot_ui(cmd_id, false, nil, target_sid, nil, "failed to open pane")
				end
			end

			if created_new_session and target_sid then
				local sid: number = target_sid
				local initial_panes = collect_non_bot_session_panes(tcx, sid)
				if #initial_panes > 0 then
					launch_and_cleanup(tcx, initial_panes)
				else
					local tries = 0
					local function wait_initial(scx: WindowCx?)
						if not scx or unloading then
							release_local_suppress()
							info.release_suppress()
							ack_bot_ui(cmd_id, false, nil, sid, nil, "window unloading")
							return
						end
						tries += 1
						local panes = collect_non_bot_session_panes(scx, sid)
						if #panes > 0 or tries >= 6 then
							launch_and_cleanup(scx, panes)
						else
							tern.timer(30, wait_initial)
						end
					end
					tern.timer(30, wait_initial)
				end
			elseif switched_existing_remote then
				tern.timer(30, function(scx: WindowCx?)
					if not scx or unloading then
						release_local_suppress()
						info.release_suppress()
						ack_bot_ui(cmd_id, false, nil, target_sid, nil, "window unloading")
						return
					end
					launch_and_cleanup(scx, {})
				end)
			else
				launch_and_cleanup(tcx, {})
			end
		end, function()
			ack_bot_ui(cmd_id, false, nil, nil, nil, "host unreachable")
		end)
	elseif kind == "promote_headless_pane" then
		local target_host = if type(op.host) == "string" and op.host ~= "" then op.host else "local"
		local source_pid = tonumber(op.source_pane_id)
		local source_sess_name = tostring(op.source_session_name or ("hl:" .. tostring(op.bot_slug or "bot")))
		local target_sess_name = tostring(op.target_session_name or ("bot:" .. tostring(op.bot_slug or "bot")))
		local chat_id = tostring(op.chat_id or "")
		local want_focus = (op.focus ~= false)

		actions.run_on_host(cx, target_host, function(tcx: WindowCx, info: actions.HostSwitchInfo)
			local function find_source_pane(scx: WindowCx): (number?, number?)
				local found_sid: number? = nil
				local ok_sl, sl = pcall(function()
					return scx.sessions:list()
				end)
				if ok_sl and type(sl) == "table" then
					for _, s in ipairs(sl) do
						if s.host == info.target_id and s.name == source_sess_name then
							found_sid = s.id
							break
						end
					end
				end
				if source_pid then
					local ok_p, pinfo = pcall(function()
						return scx.session:pane(source_pid)
					end)
					if ok_p and pinfo and pane_matches_target_host(scx, source_pid, target_host) then
						return source_pid, found_sid
					end
				end
				if not found_sid then
					return nil, nil
				end
				local cand_title: number? = nil
				local cand_needle: number? = nil
				local cand_low20: number? = nil
				local all_pids: { number } = {}
				local seen_pid: { [number]: boolean } = {}
				local title_tag = if chat_id ~= "" then ("chat:" .. chat_id) else ""
				local source_low20 = if source_pid then (source_pid % 1048576) else nil

				local ok_tl, tlist = pcall(function()
					return scx.session:tabs()
				end)
				local tab_title_by_id: { [number]: string } = {}
				local in_source_tab: { [number]: boolean } = {}
				if ok_tl and type(tlist) == "table" then
					for _, t in ipairs(tlist) do
						if t.session == found_sid then
							in_source_tab[t.id] = true
							if type(t.title) == "string" then
								tab_title_by_id[t.id] = t.title
							end
						end
					end
				end

				local ok_pl, plist = pcall(function()
					return scx.session:panes()
				end)
				if ok_pl and type(plist) == "table" then
					for _, p in ipairs(plist) do
						if p.tab ~= nil and in_source_tab[p.tab] and type(p.pane) == "number" then
							local pid = p.pane
							if not seen_pid[pid] then
								seen_pid[pid] = true
								table.insert(all_pids, pid)
							end
							local tab_ttl = tab_title_by_id[p.tab] or ""
							local p_ttl = tostring(p.title or "")
							if title_tag ~= "" and (tab_ttl == title_tag or p_ttl == title_tag) then
								cand_title = cand_title or pid
							end
							if chat_id ~= "" then
								local rline = if p.running and type(p.running.line) == "string" then p.running.line else ""
								local prog = tostring(p.program or "")
								if
									string.find(p_ttl, chat_id, 1, true) ~= nil
									or string.find(tab_ttl, chat_id, 1, true) ~= nil
									or string.find(rline, chat_id, 1, true) ~= nil
									or string.find(prog, chat_id, 1, true) ~= nil
								then
									cand_needle = cand_needle or pid
								end
							end
							if source_low20 ~= nil and (pid % 1048576) == source_low20 then
								cand_low20 = cand_low20 or pid
							end
						end
					end
				end

				local resolved = cand_title or cand_needle or cand_low20 or (if #all_pids == 1 then all_pids[1] else nil)
				return resolved, found_sid
			end

			local resolved_pid, source_sid = find_source_pane(tcx)
			if not resolved_pid then
				info.release_suppress()
				ack_bot_ui(cmd_id, false, nil, nil, nil, "headless_pane_gone")
				return
			end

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

			local target_sid: number? = nil
			local created_new_session = false
			if existing_sid then
				target_sid = existing_sid
				close_transient(auto_sids, target_sid)
			else
				local ok_c, created = pcall(function()
					return tcx.sessions:create({ name = target_sess_name })
				end)
				if ok_c and created then
					target_sid = created.id
					created_new_session = true
					close_transient(auto_sids, target_sid)
				elseif #auto_sids > 0 then
					target_sid = auto_sids[1]
					created_new_session = true
					close_transient(auto_sids, target_sid)
					pcall(function()
						tcx.sessions:rename(target_sid, target_sess_name)
					end)
				end
			end

			local function finish_move(scx: WindowCx, initial_panes: { number })
				local moved_tid: number? = nil
				if target_sid then
					local ok_mv, new_tid = pcall(function()
						return scx.layout:move_to_new_tab(resolved_pid, target_sid, { focus = want_focus })
					end)
					if ok_mv and type(new_tid) == "number" then
						moved_tid = new_tid
					end
				end
				if moved_tid ~= nil and target_sid then
					bot_launched_panes[resolved_pid] = true
					if type(op.tab_title) == "string" and op.tab_title ~= "" and not state.is_generic_chat_title(op.tab_title) then
						pcall(function()
							scx.layout:name_tab(moved_tid, op.tab_title)
						end)
					end
					if created_new_session then
						local closed_initial = false
						for _, pid in ipairs(initial_panes) do
							if pid ~= resolved_pid and not bot_launched_panes[pid] then
								pcall(function()
									scx.layout:close(pid)
								end)
								closed_initial = true
							end
						end
						if not closed_initial then
							for _, pid in ipairs(collect_non_bot_session_panes(scx, target_sid)) do
								if pid ~= resolved_pid then
									local ok_pi, pinfo = pcall(function()
										return scx.session:pane(pid)
									end)
									if is_default_shell_pane_info(if ok_pi then pinfo else nil) then
										pcall(function()
											scx.layout:close(pid)
										end)
										closed_initial = true
									end
								end
							end
						end
						if not closed_initial then
							schedule_late_shell_cleanup(target_sid, resolved_pid, want_focus)
						end
					end
					if want_focus then
						pcall(function()
							scx.sessions:switch(target_sid)
						end)
						pcall(function()
							scx.layout:focus(resolved_pid)
						end)
					end
					if source_sid and source_sid ~= target_sid then
						local rem_tabs = 0
						local ok_t2, tlist2 = pcall(function()
							return scx.session:tabs()
						end)
						if ok_t2 and type(tlist2) == "table" then
							for _, t in ipairs(tlist2) do
								if t.session == source_sid then
									rem_tabs += 1
								end
							end
						end
						if rem_tabs == 0 then
							snapshot.ignore_transient_session(source_sid, 4.0)
							pcall(function()
								scx.sessions:close(source_sid)
							end)
						end
					end
					info.release_suppress()
					notify_dirty(scx)
					ack_bot_ui(cmd_id, true, resolved_pid, target_sid, nil, nil)
				else
					-- Fallback: focus the live pane directly inside its source `hl:<slug>` session.
					bot_launched_panes[resolved_pid] = true
					if source_sid and want_focus then
						pcall(function()
							scx.sessions:switch(source_sid)
						end)
					end
					if want_focus then
						pcall(function()
							scx.layout:focus(resolved_pid)
						end)
					end
					info.release_suppress()
					notify_dirty(scx)
					ack_bot_ui(cmd_id, true, resolved_pid, source_sid, nil, nil)
				end
			end

			if created_new_session and target_sid then
				local sid: number = target_sid
				local initial_panes = collect_non_bot_session_panes(tcx, sid)
				if #initial_panes > 0 then
					finish_move(tcx, initial_panes)
				else
					local tries = 0
					local function wait_initial(scx: WindowCx?)
						if not scx or unloading then
							info.release_suppress()
							ack_bot_ui(cmd_id, false, nil, sid, nil, "window unloading")
							return
						end
						tries += 1
						local panes = collect_non_bot_session_panes(scx, sid)
						if #panes > 0 or tries >= 6 then
							finish_move(scx, panes)
						else
							tern.timer(30, wait_initial)
						end
					end
					tern.timer(30, wait_initial)
				end
			else
				finish_move(tcx, {})
			end
		end, function()
			ack_bot_ui(cmd_id, false, nil, nil, nil, "host unreachable")
		end)
	elseif kind == "focus_pane" then
		local pid = tonumber(op.pane_id)
		if pid then
			actions.focus_session_tab_pane(cx, nil, nil, pid, notify_dirty)
			ack_bot_ui(cmd_id, true, pid, nil, nil, nil)
			return
		end
		local sname = if type(op.session_name) == "string" then op.session_name else nil
		local hname = if type(op.host) == "string" then op.host else nil
		if sname and sname ~= "" then
			local found_sid: number? = nil
			local ok_s, slist = pcall(function()
				return cx.sessions:list()
			end)
			local host_id_by_name: { [number]: string } = {}
			local ok_h, hlist = pcall(function()
				return cx.hosts:list()
			end)
			if ok_h and type(hlist) == "table" then
				for _, h in ipairs(hlist) do
					host_id_by_name[h.id] = h.name
				end
			end
			if ok_s and type(slist) == "table" then
				local hname_low = if hname then string.lower(hname) else ""
				for _, s in ipairs(slist) do
					if s.name == sname and (hname_low == "" or string.lower(host_id_by_name[s.host] or "") == hname_low) then
						found_sid = s.id
						break
					end
				end
			end
			if found_sid then
				actions.focus_session_tab_pane(cx, found_sid, nil, nil, notify_dirty)
				ack_bot_ui(cmd_id, true, nil, found_sid, nil, nil)
				return
			end
		end
		ack_bot_ui(cmd_id, false, nil, nil, nil, "target pane/session not found")
	elseif kind == "send_to_pane" then
		local pid = tonumber(op.pane_id)
		local text = tostring(op.text or "")
		if not pid then
			ack_bot_ui(cmd_id, false, nil, nil, nil, "missing pane_id")
			return
		end
		local sent = false
		local ask_output: string? = nil
		local ask_block_reason: string? = nil
		if op.use_agent_ask == true then
			local agents_any = cx.agents :: any
			if type(agents_any.try_ask) == "function" then
				local ok_ta, res_ta = pcall(function()
					return cx.agents:try_ask(pid, text)
				end)
				if ok_ta and type(res_ta) == "table" then
					local st = tostring(res_ta.status or "")
					if st == "accepted" or st == "queued" then
						ack_bot_ui(cmd_id, true, pid, nil, "ask:" .. st, nil)
						return
					elseif st == "exited" then
						ack_bot_ui(cmd_id, false, pid, nil, nil, "agent_exited")
						return
					elseif st == "busy" then
						if op.allow_when_working == true then
							ack_bot_ui(cmd_id, false, pid, nil, nil, "agent_ask_busy")
							return
						end
						ask_block_reason = "agent_ask_busy"
					end
				end
			end
			if not sent and ask_block_reason == nil then
				sent = pcall(function()
					cx.agents:ask(pid, text)
				end)
				if sent then
					ask_output = "ask:ok"
				end
			end
		end
		if not sent and ask_block_reason == nil then
			local flat = agy.trim_text(string.gsub(text, "[\r\n]+", " "))
			sent = pcall(function()
				cx:run(pid, flat .. "\r")
			end)
		end
		ack_bot_ui(
			cmd_id,
			sent,
			pid,
			nil,
			ask_output,
			if sent then nil else (ask_block_reason or "send failed")
		)
	elseif kind == "read_pane" then
		local pid = tonumber(op.pane_id)
		if not pid then
			ack_bot_ui(cmd_id, false, nil, nil, nil, "missing pane_id")
			return
		end
		if op.transcript == true then
			local ok_t, msgs = pcall(function()
				return cx.agents:transcript(pid, { last = tonumber(op.lines) or 30 })
			end)
			if ok_t and msgs then
				local ok_e, enc = pcall(tern.json.encode, msgs)
				ack_bot_ui(cmd_id, ok_e, pid, nil, if ok_e then enc else nil, nil)
				return
			end
		end
		local ok_r, res = pcall(function()
			return cx.session:read(pid, { lines = tonumber(op.lines) or 60, scrollback = true })
		end)
		if ok_r and type(res) == "table" and type((res :: any).lines) == "table" then
			ack_bot_ui(cmd_id, true, pid, nil, table.concat((res :: any).lines, "\n"), nil)
		else
			ack_bot_ui(cmd_id, false, pid, nil, nil, "read failed")
		end
	elseif kind == "interrupt_pane" then
		local pid = tonumber(op.pane_id)
		if pid then
			local ok_i = pcall(function()
				cx.agents:interrupt(pid)
			end)
			if not ok_i then
				pcall(function()
					cx:run(pid, "\u{3}")
				end)
			end
			ack_bot_ui(cmd_id, true, pid, nil, nil, nil)
		else
			ack_bot_ui(cmd_id, false, nil, nil, nil, "missing pane_id")
		end
	elseif kind == "close_pane" then
		local pid = tonumber(op.pane_id)
		if pid then
			pcall(function()
				cx.layout:close(pid)
			end)
			ack_bot_ui(cmd_id, true, pid, nil, nil, nil)
		else
			ack_bot_ui(cmd_id, false, nil, nil, nil, "missing pane_id")
		end
	elseif kind == "remote_rpc_via_host_send" then
		local host = tostring(op.host or "")
		local method = tostring(op.method or "")
		local timeout_ms = tonumber(op.timeout_ms) or 15000
		if host == "" or method == "" then
			ack_bot_ui(cmd_id, false, nil, nil, nil, "missing host or method")
			return
		end
		local ok_s, awaitable = pcall(function()
			return cx.hosts:send(host, {
				kind = "tern_bot_rpc",
				method = method,
				params_b64 = if type(op.params_b64) == "string" then op.params_b64 else "",
				remote_bin = if type(op.remote_bin) == "string" and op.remote_bin ~= "" then op.remote_bin else nil,
				timeout_ms = timeout_ms,
			}, { timeout_ms = timeout_ms })
		end)
		if not ok_s or not awaitable then
			ack_bot_ui(cmd_id, false, nil, nil, nil, "host_send_failed: " .. tostring(awaitable))
			return
		end
		awaitable:next(function(resp: any, err: string?, _scx: WindowCx?)
			if err then
				ack_bot_ui(cmd_id, false, nil, nil, nil, tostring(err))
				return
			end
			if type(resp) == "table" then
				local stdout = if type(resp.stdout) == "string" then resp.stdout else ""
				local stderr = if type(resp.stderr) == "string" then resp.stderr else ""
				if resp.ok == true and stdout ~= "" then
					ack_bot_ui(cmd_id, true, nil, nil, stdout, nil)
				else
					local msg = if type(resp.error) == "string" and resp.error ~= ""
						then resp.error
						elseif stderr ~= "" then stderr
						else "remote_rpc_failed"
					ack_bot_ui(cmd_id, false, nil, nil, stdout, msg)
				end
			elseif type(resp) == "string" and resp ~= "" then
				ack_bot_ui(cmd_id, true, nil, nil, resp, nil)
			else
				ack_bot_ui(cmd_id, false, nil, nil, nil, "empty_host_send_response")
			end
		end)
	elseif kind == "remote_exec_via_tern_pane" then
		local host = tostring(op.host or "")
		local command = tostring(op.command or "")
		local timeout_ms = tonumber(op.timeout_ms) or 15000
		if host == "" or command == "" then
			ack_bot_ui(cmd_id, false, nil, nil, nil, "missing host or command")
			return
		end
		local ok_t, pane = pcall(function()
			return cx.hosts:terminal(host, {
				cwd = if type(op.cwd) == "string" and op.cwd ~= "" then op.cwd else nil,
			})
		end)
		if not ok_t or type(pane) ~= "number" then
			ack_bot_ui(cmd_id, false, nil, nil, nil, "cannot open remote relay terminal: " .. tostring(pane))
			return
		end
		tern.timer(450, function(tcx: WindowCx?)
			local live_cx = tcx or cx
			if unloading then
				pcall(function()
					live_cx.layout:close(pane)
				end)
				ack_bot_ui(cmd_id, false, pane, nil, nil, "window unloading")
				return
			end
			local ok_run, run_err = pcall(function()
				live_cx:run(pane, command .. "\r")
			end)
			if not ok_run then
				pcall(function()
					live_cx.layout:close(pane)
				end)
				ack_bot_ui(cmd_id, false, pane, nil, nil, "cannot run command in relay pane: " .. tostring(run_err))
				return
			end
			local ok_s, awaitable = pcall(function()
				return live_cx.session:settle(pane, timeout_ms)
			end)
			if not ok_s or not awaitable then
				pcall(function()
					live_cx.layout:close(pane)
				end)
				ack_bot_ui(cmd_id, false, pane, nil, nil, "failed to await remote terminal")
				return
			end
			awaitable:next(function(out: string?, err: string?, scx: WindowCx?)
				local live = scx or live_cx
				local text = if type(out) == "string" then out else ""
				if
					not string.find(text, "__TERN_BOT_RPC_BEGIN__", 1, true)
					and not string.find(text, "__TB_PROBE__", 1, true)
					and not string.find(text, "__TERN_BOT_INSTALL_OK__", 1, true)
				then
					local ok_r, res = pcall(function()
						return live.session:read(pane, { lines = 120, scrollback = true })
					end)
					if ok_r and type(res) == "table" and type((res :: any).lines) == "table" then
						text = table.concat((res :: any).lines, "\n")
					end
				end
				pcall(function()
					live.layout:close(pane)
				end)
				if err and text == "" then
					ack_bot_ui(cmd_id, false, pane, nil, nil, tostring(err))
				else
					ack_bot_ui(cmd_id, true, pane, nil, text, nil)
				end
			end)
		end)
	else
		ack_bot_ui(cmd_id, false, nil, nil, nil, "unsupported op: " .. tostring(kind))
	end
end

local function handle_msg(msg: { [string]: any }, cx: WindowCx)
	local kind = msg.type
	if kind == "agent_catalog" then
		last_agent_catalog = msg.catalog
		if type(last_bots_snapshot) == "table" then
			last_bots_snapshot.agent_catalog = last_agent_catalog
			if on_bots_cb then
				on_bots_cb(cx, last_bots_snapshot)
			end
		end
	elseif kind == "bots_snapshot" then
		local snap = msg.snapshot
		if type(snap) == "table" then
			if (snap.agent_catalog == nil or #snap.agent_catalog == 0) and type(last_agent_catalog) == "table" then
				snap.agent_catalog = last_agent_catalog
			end
		end
		last_bots_snapshot = snap
		if on_bots_cb then
			on_bots_cb(cx, last_bots_snapshot)
		end
	elseif kind == "bot_home_files" then
		local bref = tostring(msg.bot_ref or "")
		if bref ~= "" then
			home_files_cache[bref] = {
				soul = tostring(msg.soul or ""),
				memory = tostring(msg.memory or ""),
				updated_at = os.time(),
			}
			if on_bots_cb then
				on_bots_cb(cx, last_bots_snapshot)
			end
		end
	elseif kind == "bot_mail" then
		local bref = tostring(msg.bot_ref or "")
		if bref ~= "" then
			bot_mail_cache[bref] = {
				messages = if type(msg.messages) == "table" then msg.messages else {},
				updated_at = os.time(),
			}
			if on_bots_cb then
				on_bots_cb(cx, last_bots_snapshot)
			end
		end
	elseif kind == "ui_command" then
		serve_bot_ui_command(cx, msg)
	elseif kind == "notice" then
		local lvl: ToastLevel = if msg.level == "error"
			then "error"
			elseif msg.level == "success" then "success"
			else "info"
		pcall(function()
			cx:toast(lvl, tostring(msg.title or "TTbot"), if type(msg.detail) == "string" then msg.detail else nil)
		end)
	end
end

function M.spawn(cx: WindowCx, on_bots_snapshot: (WindowCx, any) -> (), on_dirty: (WindowCx) -> ())
	unloading = false
	on_bots_cb = on_bots_snapshot
	on_dirty_cb = on_dirty
	if bot_child then
		return
	end
	local exe = resolve_bot_exe()
	if not exe then
		tern.log.info("sidebar-app: tern-bot executable not found next to plugin")
		return
	end
	local ok_sp, proc = pcall(tern.process.spawn, { exe, "bridge-stdio" }, {
		split = "lines",
		env = {
			TERN_SIDEBAR_PLUGIN_DIR = tern.plugin.dir,
		},
		stdout = function(line: string, cb_cx: WindowCx?)
			if not cb_cx or line == "" then
				return
			end
			local ok_d, msg = pcall(tern.json.decode, line)
			if ok_d and type(msg) == "table" then
				local ok_h, err_h = pcall(handle_msg, msg, cb_cx)
				if not ok_h then
					tern.log.warn("tern-bot bridge error:", tostring(err_h))
				end
			end
		end,
		stderr = function(err_line: string, _cb_cx: WindowCx?)
			if err_line ~= "" then
				tern.log.warn("tern-bot bridge stderr:", err_line)
			end
		end,
		exit = function(res: SpawnExit, cb_cx: WindowCx?)
			bot_child = nil
			if unloading then
				return
			end
			tern.log.warn("tern-bot bridge exited with status", tostring(res.status))
			local now = tern.now()
			local recent: { number } = {}
			for _, ts in ipairs(bot_restart_timestamps) do
				if now - ts < 30000 then
					table.insert(recent, ts)
				end
			end
			table.insert(recent, now)
			bot_restart_timestamps = recent
			if #recent <= 3 and cb_cx then
				tern.timer(800, function(tcx: WindowCx?)
					if tcx and not unloading then
						M.spawn(tcx, on_bots_snapshot, on_dirty)
					end
				end)
			end
		end,
	})
	if ok_sp and proc then
		bot_child = proc
		last_fleet_fp = ""
		local snap = snapshot.collect(cx)
		M.push_fleet(snap, true)
	else
		tern.log.warn("tern-bot bridge spawn failed:", tostring(proc))
	end
end

function M.stop()
	unloading = true
	last_bots_snapshot = nil
	last_agent_catalog = nil
	home_files_cache = {}
	bot_mail_cache = {}
	bot_launched_panes = {}
	pending_open_agents = {}
	if bot_child then
		pcall(function()
			if bot_child then
				bot_child:kill("terminate")
			end
		end)
		bot_child = nil
	end
end

return M
