--!strict
-- TTbot host half: adds tern-bot to PATH in spawned panes, exposes host status widget,
-- and formats read-only tern-bot CLI outputs via command lenses.

local BOT_APP_NAME = if tern.runtime.os == "windows" then "tern-bot.exe" else "tern-bot"
local AGY_SHIM_SRC_NAME = if tern.runtime.os == "windows" then "tern-agy-shim.exe" else "tern-agy-shim"
local AGY_SHIM_BIN_NAME = if tern.runtime.os == "windows" then "agy.exe" else "agy"
local DAEMON_BOOT_ID = tostring(os.time()) .. "_" .. tostring(math.floor(tern.now() * 1000))
local cached_agy_shim_dir: string? = nil

local function native_path(p: string): string
	if tern.runtime.os == "windows" then
		return (string.gsub(p, "/", "\\"))
	end
	return p
end

local function trim_str(s: string): string
	return (string.gsub(s, "^%s*(.-)%s*$", "%1"))
end

local function agy_panes_dir(): string
	return tern.plugin.data .. "/agy-panes"
end

local function agy_sessions_dir(): string
	return tern.plugin.data .. "/agy-sessions"
end

local function agy_pending_dir(): string
	return tern.plugin.data .. "/agy-restore-pending"
end

local function agy_shim_base_dir(): string
	return tern.plugin.data .. "/agy-shim"
end

local function agy_session_path(pane_id: number): string
	return agy_sessions_dir() .. "/" .. tostring(pane_id) .. ".json"
end

local function agy_pending_path(pane_id: number): string
	return agy_pending_dir() .. "/" .. tostring(pane_id) .. ".json"
end

local function agy_pane_hook_path(pane_id: number): string
	return agy_panes_dir() .. "/" .. tostring(pane_id) .. ".json"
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

-- Login shells started with -c (command panes) skip interactive .bashrc PATH setup,
-- while remote daemons run with a minimal PATH; surface the usual tool dirs directly.
local function user_tool_bin_dirs(): { string }
	if tern.runtime.os == "windows" then
		return {}
	end
	local home = tern.getenv("HOME")
	if type(home) ~= "string" or home == "" then
		return {}
	end
	local base = string.gsub(home, "[/\\]+$", "")
	local out: { string } = {}
	for _, rel in ipairs({ "/.bun/bin", "/.local/bin" }) do
		local dir = base .. rel
		local ok, exists = pcall(tern.fs.exists, dir)
		if ok and exists then
			table.insert(out, dir)
		end
	end
	return out
end

local function resolve_bot_dir(): string?
	local base = tern.plugin.dir
	local dirs = {
		base .. "/../target/release",
		base,
		base .. "/../target/debug",
	}
	local inst_dir = installed_bot_bin_dir()
	if inst_dir then
		table.insert(dirs, inst_dir)
	end
	for _, d in ipairs(dirs) do
		local ok_ex, exists = pcall(tern.fs.exists, d .. "/" .. BOT_APP_NAME)
		if ok_ex and exists then
			return d
		end
	end
	return nil
end

local function resolve_bot_exe(): string?
	local dir = resolve_bot_dir()
	if not dir then
		return nil
	end
	return dir .. "/" .. BOT_APP_NAME
end

local function resolve_agy_shim_src(): string?
	local dir = resolve_bot_dir()
	if not dir then
		return nil
	end
	local path = dir .. "/" .. AGY_SHIM_SRC_NAME
	local ok_ex, exists = pcall(tern.fs.exists, path)
	if ok_ex and exists then
		return path
	end
	return nil
end

local function load_cached_agy_shim_dir(): string?
	local active_file = agy_shim_base_dir() .. "/active-dir.txt"
	local ok_ex, exists = pcall(tern.fs.exists, active_file)
	if not ok_ex or not exists then
		return nil
	end
	local ok_r, raw = pcall(tern.fs.read, active_file, 4096)
	if not ok_r or type(raw) ~= "string" then
		return nil
	end
	local dir = trim_str(raw)
	if dir == "" then
		return nil
	end
	local bin_path = dir .. "/" .. AGY_SHIM_BIN_NAME
	local ok_b, bin_exists = pcall(tern.fs.exists, bin_path)
	if ok_b and bin_exists then
		cached_agy_shim_dir = native_path(dir)
		return cached_agy_shim_dir
	end
	return nil
end

local function sync_agy_shim_async()
	local exe = resolve_agy_shim_src()
	if not exe then
		return
	end
	pcall(function()
		tern.process.run(
			{ native_path(exe), "--sync-shim", native_path(agy_shim_base_dir()) },
			{ timeout_ms = 5000 },
			function(res: ProcessResult)
				if res.status ~= 0 then
					return
				end
				local dir = trim_str(res.stdout)
				if dir ~= "" then
					local ok_b, exists = pcall(tern.fs.exists, dir .. "/" .. AGY_SHIM_BIN_NAME)
					if ok_b and exists then
						cached_agy_shim_dir = native_path(dir)
						return
					end
				end
				load_cached_agy_shim_dir()
			end
		)
	end)
end

local function read_json_file(path: string, max_bytes: number): { [string]: any }?
	local ok_ex, exists = pcall(tern.fs.exists, path)
	if not ok_ex or not exists then
		return nil
	end
	local ok_r, raw = pcall(tern.fs.read, path, max_bytes)
	if not ok_r or type(raw) ~= "string" or raw == "" then
		return nil
	end
	local ok_d, dec = pcall(tern.json.decode, raw)
	if ok_d and type(dec) == "table" then
		return dec :: { [string]: any }
	end
	return nil
end

local function is_valid_conv_id(cid: any): boolean
	if type(cid) ~= "string" then
		return false
	end
	if #cid < 8 or #cid > 128 or string.sub(cid, 1, 1) == "-" then
		return false
	end
	return string.match(cid, "^[A-Za-z0-9_%-]+$") ~= nil
end

local function basename_lower(prog: string): string
	local clean = string.gsub(prog, "[/\\]+$", "")
	local base = string.match(clean, "([^/\\]+)$") or clean
	return string.lower(base)
end

local function is_direct_agy_program(program: string?): boolean
	if type(program) ~= "string" or program == "" then
		return false
	end
	local base = basename_lower(program)
	return base == "agy" or base == "agy.exe"
end

local VALUE_TAKING_AGY_FLAGS: { [string]: boolean } = {
	["--add-dir"] = true,
	["--agent"] = true,
	["--conversation"] = true,
	["-r"] = true,
	["--resume"] = true,
	["--effort"] = true,
	["--hub-port"] = true,
	["-i"] = true,
	["--prompt-interactive"] = true,
	["--input-format"] = true,
	["--json-schema"] = true,
	["--log-file"] = true,
	["--mode"] = true,
	["--model"] = true,
	["--output-format"] = true,
	["-p"] = true,
	["--print"] = true,
	["--prompt"] = true,
	["--print-timeout"] = true,
	["--project"] = true,
	["--settings"] = true,
}

local NON_INTERACTIVE_AGY_FLAGS: { [string]: boolean } = {
	["-p"] = true,
	["--print"] = true,
	["--prompt"] = true,
	["--hub"] = true,
	["-h"] = true,
	["--help"] = true,
	["-v"] = true,
	["--version"] = true,
	["-V"] = true,
}

local AGY_SUBCOMMANDS: { [string]: boolean } = {
	acp = true,
	agent = true,
	agents = true,
	agentview = true,
	changelog = true,
	conversations = true,
	help = true,
	install = true,
	login = true,
	logout = true,
	mcp = true,
	["mic-serve"] = true,
	models = true,
	plugin = true,
	plugins = true,
	["remote-control"] = true,
	server = true,
	update = true,
	usage = true,
}

local function is_interactive_agy_args(args: { string }): boolean
	local i = 1
	local n = #args
	while i <= n do
		local arg = args[i]
		if arg == "--" then
			break
		end
		local eq_pos = string.find(arg, "=", 1, true)
		if eq_pos then
			local flag = string.sub(arg, 1, eq_pos - 1)
			if NON_INTERACTIVE_AGY_FLAGS[flag] then
				return false
			end
			i += 1
		elseif NON_INTERACTIVE_AGY_FLAGS[arg] then
			return false
		elseif VALUE_TAKING_AGY_FLAGS[arg] then
			if i + 1 <= n then
				i += 2
			else
				i += 1
			end
		elseif string.sub(arg, 1, 1) ~= "-" and AGY_SUBCOMMANDS[arg] then
			return false
		else
			i += 1
		end
	end
	return true
end

local function tokenize_shell_line(line: string): { string }
	local tokens: { string } = {}
	local cur: { string } = {}
	local in_tok = false
	local quote: string? = nil
	local is_win = tern.runtime.os == "windows"
	local i = 1
	local n = #line
	while i <= n do
		local ch = string.sub(line, i, i)
		if quote == "'" then
			if ch == "'" then
				if is_win and i + 1 <= n and string.sub(line, i + 1, i + 1) == "'" then
					table.insert(cur, "'")
					i += 2
				else
					quote = nil
					i += 1
				end
			else
				table.insert(cur, ch)
				i += 1
			end
		elseif quote == "\"" then
			if ch == "\"" then
				quote = nil
				i += 1
			elseif ch == "\\" and i + 1 <= n then
				local nxt = string.sub(line, i + 1, i + 1)
				if nxt == "\"" or nxt == "\\" then
					table.insert(cur, nxt)
					i += 2
				else
					table.insert(cur, ch)
					i += 1
				end
			else
				table.insert(cur, ch)
				i += 1
			end
		else
			if ch == "'" or ch == "\"" then
				quote = ch
				in_tok = true
				i += 1
			elseif ch == ";" then
				if in_tok then
					table.insert(tokens, table.concat(cur))
					cur = {}
					in_tok = false
				end
				table.insert(tokens, ";")
				i += 1
			elseif string.match(ch, "%s") then
				if in_tok then
					table.insert(tokens, table.concat(cur))
					cur = {}
					in_tok = false
				end
				i += 1
			elseif not is_win and ch == "\\" and i + 1 <= n then
				in_tok = true
				table.insert(cur, string.sub(line, i + 1, i + 1))
				i += 2
			else
				in_tok = true
				table.insert(cur, ch)
				i += 1
			end
		end
	end
	if in_tok then
		table.insert(tokens, table.concat(cur))
	end
	return tokens
end

local function is_interactive_agy_command_line(line: string?): boolean
	if type(line) ~= "string" or line == "" then
		return false
	end
	local tokens = tokenize_shell_line(line)
	local idx = 1
	local n = #tokens
	while idx <= n do
		local tok = tokens[idx]
		if tok == ";" or tok == "&" then
			idx += 1
		elseif string.match(string.lower(tok), "^%$env:[a-z0-9_]+=") then
			if string.sub(tok, -1) == ";" then
				idx += 1
			else
				idx += 1
				while idx <= n and tokens[idx] ~= ";" do
					idx += 1
				end
				if idx <= n and tokens[idx] == ";" then
					idx += 1
				end
			end
		elseif string.match(string.lower(tok), "^%$env:[a-z0-9_]+$") and idx + 1 <= n and tokens[idx + 1] == "=" then
			idx += 2
			while idx <= n and tokens[idx] ~= ";" do
				idx += 1
			end
			if idx <= n and tokens[idx] == ";" then
				idx += 1
			end
		elseif tok == "env" or tok == "command" then
			idx += 1
		elseif string.match(tok, "^[A-Za-z_][A-Za-z0-9_]*=") then
			idx += 1
		else
			break
		end
	end

	if idx > n then
		return false
	end

	local cmd_base = basename_lower(tokens[idx])
	if cmd_base == "tern" or cmd_base == "tern.exe" or cmd_base == "tern.com" then
		if idx + 1 <= n and tokens[idx + 1] == "plain" and idx + 2 <= n then
			idx += 2
			cmd_base = basename_lower(tokens[idx])
		elseif idx + 1 <= n and tokens[idx + 1] == "acp" then
			local rem: { string } = {}
			local typed_agy = false
			local j = idx + 2
			while j <= n do
				local a = tokens[j]
				if a == ";" or a == "&&" or a == "||" or a == "|" then
					break
				end
				local typed_val = string.match(a, "^%-%-typed=(.+)$")
				if typed_val then
					local lb = string.lower(typed_val)
					if lb == "agy" or lb == "agy.exe" or lb == "antigravity" then
						typed_agy = true
					end
					j += 1
				elseif a == "--typed" and j + 1 <= n then
					local lb = string.lower(tokens[j + 1])
					if lb == "agy" or lb == "agy.exe" or lb == "antigravity" then
						typed_agy = true
					end
					j += 2
				else
					table.insert(rem, a)
					j += 1
				end
			end
			return typed_agy and is_interactive_agy_args(rem)
		end
	end

	if cmd_base ~= "agy" and cmd_base ~= "agy.exe" and cmd_base ~= "antigravity" and cmd_base ~= "antigravity.exe" then
		return false
	end

	local rem: { string } = {}
	for j = idx + 1, n do
		local a = tokens[j]
		if a == ";" or a == "&&" or a == "||" or a == "|" then
			break
		end
		table.insert(rem, a)
	end
	return is_interactive_agy_args(rem)
end

local function rewrite_direct_agy_args(args: { string }, conv_id: string): { string }
	local out: { string } = {}
	local injected = false
	local i = 1
	local n = #args
	while i <= n do
		local arg = args[i]
		if arg == "--" then
			if not injected then
				table.insert(out, "--conversation")
				table.insert(out, conv_id)
				injected = true
			end
			for j = i, n do
				table.insert(out, args[j])
			end
			break
		end
		local eq_pos = string.find(arg, "=", 1, true)
		local flag = if eq_pos then string.sub(arg, 1, eq_pos - 1) else nil
		if
			flag == "--conversation"
			or flag == "--resume"
			or flag == "-r"
			or flag == "--continue"
			or flag == "-c"
			or flag == "--prompt-interactive"
			or flag == "-i"
		then
			i += 1
		elseif
			arg == "--conversation"
			or arg == "--resume"
			or arg == "-r"
			or arg == "-i"
			or arg == "--prompt-interactive"
		then
			if i + 1 <= n and args[i + 1] ~= "--" then
				i += 2
			else
				i += 1
			end
		elseif arg == "-c" or arg == "--continue" then
			i += 1
		else
			table.insert(out, arg)
			i += 1
		end
	end
	if not injected then
		table.insert(out, "--conversation")
		table.insert(out, conv_id)
	end
	return out
end

local function write_resumed_pane_state(pane_id: number, conv_id: string, title: string?, cwd: string?)
	local state_obj: { [string]: any } = {
		pane = pane_id,
		conversation_id = conv_id,
		event = "SessionResume",
		state = "idle",
		updated_ms = os.time() * 1000,
	}
	if type(title) == "string" and title ~= "" then
		state_obj.title = title
	end
	if type(cwd) == "string" and cwd ~= "" then
		state_obj.cwd = cwd
	end
	local ok_enc, enc = pcall(tern.json.encode, state_obj)
	if ok_enc and type(enc) == "string" then
		pcall(tern.fs.write, agy_pane_hook_path(pane_id), enc)
	end
end

local function prepend_path_dir(cur_path: string, dir: string, sep: string): string
	if dir == "" then
		return cur_path
	end
	if cur_path == "" then
		return dir
	end
	local norm_dir = if tern.runtime.os == "windows" then string.lower(dir) else dir
	local norm_cur = if tern.runtime.os == "windows" then string.lower(cur_path) else cur_path
	if norm_cur == norm_dir or string.sub(norm_cur, 1, #norm_dir + #sep) == (norm_dir .. sep) then
		return cur_path
	end
	return dir .. sep .. cur_path
end

pcall(tern.fs.mkdir, agy_panes_dir())
pcall(tern.fs.mkdir, agy_sessions_dir())
pcall(tern.fs.mkdir, agy_pending_dir())
load_cached_agy_shim_dir()
sync_agy_shim_async()

local function pending_env_path(): string
	return tern.plugin.data .. "/pending-bot-env.json"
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
	if tern.runtime.os == "windows" then
		s = string.lower(s)
	end
	return s
end

local function consume_pending_bot_env(cwd: string?): { [string]: string }?
	local norm_cwd = normalize_cwd(cwd)
	if not norm_cwd then
		return nil
	end
	local path = pending_env_path()
	local ok_ex, exists = pcall(tern.fs.exists, path)
	if not ok_ex or not exists then
		return nil
	end
	local ok_r, raw = pcall(tern.fs.read, path, 65536)
	if not ok_r or type(raw) ~= "string" or raw == "" then
		return nil
	end
	local ok_d, entries = pcall(tern.json.decode, raw)
	if not ok_d or type(entries) ~= "table" then
		pcall(tern.fs.remove, path)
		return nil
	end
	local now_sec = os.time()
	local matched: { [string]: string }? = nil
	local kept: { any } = tern.json.array({})
	local dirty = false
	for _, entry in ipairs(entries :: { any }) do
		if type(entry) == "table" then
			local exp = tonumber(entry.expires_at) or 0
			if now_sec <= exp then
				local ecwd = normalize_cwd(entry.cwd)
				if not matched and ecwd == norm_cwd and type(entry.env) == "table" then
					matched = entry.env
					dirty = true
				else
					table.insert(kept, entry)
				end
			else
				dirty = true
			end
		else
			dirty = true
		end
	end
	if dirty then
		if #kept == 0 then
			pcall(tern.fs.remove, path)
		else
			local ok_e, enc = pcall(tern.json.encode, kept)
			if ok_e and type(enc) == "string" then
				pcall(tern.fs.write, path, enc)
			end
		end
	end
	return matched
end

-- ---------------------------------------------------------------------------
-- Spawn filter: expose tern-bot binary & bot context env inside Tern panes
-- ---------------------------------------------------------------------------
tern.on("spawn", function(spec: SpawnSpec): SpawnSpec?
	local changed = false
	local bin_dir = resolve_bot_dir()
	local shim_dir = cached_agy_shim_dir or load_cached_agy_shim_dir()
	local tool_dirs = user_tool_bin_dirs()
	if bin_dir or shim_dir or #tool_dirs > 0 then
		local sep = if tern.runtime.os == "windows" then ";" else ":"
		local next_path = spec.env.PATH or spec.env.Path or tern.getenv("PATH") or tern.getenv("Path") or ""
		for _, dir in ipairs(tool_dirs) do
			next_path = prepend_path_dir(next_path, native_path(dir), sep)
		end
		if bin_dir then
			next_path = prepend_path_dir(next_path, native_path(bin_dir), sep)
		end
		if shim_dir then
			next_path = prepend_path_dir(next_path, shim_dir, sep)
		end
		spec.env.PATH = next_path
		if spec.env.Path then
			spec.env.Path = next_path
		end
		changed = true
	end

	spec.env.TERN_AGY_DATA_DIR = native_path(tern.plugin.data)
	spec.env.TERN_SIDEBAR_AGY_DIR = native_path(agy_panes_dir())
	spec.env.TERN_AGY_SESSIONS_DIR = native_path(agy_sessions_dir())
	spec.env.TERN_AGY_PENDING_DIR = native_path(agy_pending_dir())
	changed = true

	local pane_id = tonumber(spec.env.TERN_PANE)
	if pane_id and pane_id > 0 then
		local sess_rec = read_json_file(agy_session_path(pane_id), 16384)
		if
			type(sess_rec) == "table"
			and sess_rec.active ~= false
			and is_valid_conv_id(sess_rec.conversation_id)
		then
			local cid = tostring(sess_rec.conversation_id)
			if is_direct_agy_program(spec.program) and is_interactive_agy_args(spec.args) then
				spec.args = rewrite_direct_agy_args(spec.args, cid)
				pcall(tern.fs.remove, agy_pending_path(pane_id))
				write_resumed_pane_state(
					pane_id,
					cid,
					if type(sess_rec.title) == "string" then sess_rec.title else nil,
					spec.cwd
				)
			else
				local token = DAEMON_BOOT_ID .. "-" .. tostring(pane_id)
				local pending_obj = {
					pane = pane_id,
					conversation_id = cid,
					token = token,
					cwd = spec.cwd,
					expires_at = os.time() + 180,
				}
				local ok_enc, enc = pcall(tern.json.encode, pending_obj)
				if ok_enc and type(enc) == "string" then
					local ok_w = pcall(tern.fs.write, agy_pending_path(pane_id), enc)
					if ok_w then
						spec.env.TERN_AGY_RESTORE_TOKEN = token
					end
				end
			end
		end
	end

	local pending_env = consume_pending_bot_env(spec.cwd)
	if pending_env then
		for k, v in pairs(pending_env) do
			if type(k) == "string" and string.sub(k, 1, 9) == "TERN_BOT_" and type(v) == "string" then
				spec.env[k] = v
				changed = true
			end
		end
	end
	if not changed then
		return nil
	end
	return spec
end)

tern.on("command_finished", function(ev: CommandFinishedEvent, _cx: EffectCx)
	if type(ev.pane) == "number" and ev.pane > 0 and is_interactive_agy_command_line(ev.line) then
		pcall(tern.fs.remove, agy_session_path(ev.pane))
		pcall(tern.fs.remove, agy_pending_path(ev.pane))
	end
end)

tern.on("command_started", function(ev: CommandStartedEvent, _cx: EffectCx)
	if
		type(ev.pane) == "number"
		and ev.pane > 0
		and type(ev.line) == "string"
		and trim_str(ev.line) ~= ""
		and not is_interactive_agy_command_line(ev.line)
	then
		pcall(tern.fs.remove, agy_pending_path(ev.pane))
		pcall(tern.fs.remove, agy_session_path(ev.pane))
	end
end)

local function gc_agy_files()
	local now_sec = os.time()
	local pdir = agy_pending_dir()
	local ok_pl, pfiles = pcall(tern.fs.list, pdir)
	if ok_pl and type(pfiles) == "table" then
		for _, fname in ipairs(pfiles) do
			if string.sub(fname, -5) == ".json" then
				local fpath = pdir .. "/" .. fname
				local rec = read_json_file(fpath, 8192)
				local exp = if type(rec) == "table" then tonumber(rec.expires_at) else nil
				if not exp or exp < now_sec then
					pcall(tern.fs.remove, fpath)
				end
			end
		end
	end

	local ok_panes, plist = pcall(tern.pane.list)
	if not ok_panes or type(plist) ~= "table" or #plist == 0 then
		return
	end
	local live: { [number]: boolean } = {}
	for _, p in ipairs(plist) do
		if type(p.pane) == "number" then
			live[p.pane] = true
		end
	end

	local sdir = agy_sessions_dir()
	local ok_sl, sfiles = pcall(tern.fs.list, sdir)
	if ok_sl and type(sfiles) == "table" then
		local now_ms = now_sec * 1000
		for _, fname in ipairs(sfiles) do
			local pid_str = string.match(fname, "^(%d+)%.json$")
			if pid_str then
				local pid = tonumber(pid_str)
				if pid and not live[pid] then
					local fpath = sdir .. "/" .. fname
					local rec = read_json_file(fpath, 16384)
					local updated = if type(rec) == "table" then tonumber(rec.updated_ms) else nil
					if not updated or (now_ms - updated) > 3600000 then
						pcall(tern.fs.remove, fpath)
					end
				end
			end
		end
	end
end

local function schedule_agy_gc(delay_ms: number)
	tern.timer(delay_ms, function()
		pcall(gc_agy_files)
		schedule_agy_gc(1800000)
	end)
end

schedule_agy_gc(60000)

-- ---------------------------------------------------------------------------
-- Host chrome widget: summarizes bots & needs-you running on this host
-- ---------------------------------------------------------------------------
local widget_cache = {
	text = "Bots",
	tone = "muted",
	title = "TTbot status on this host",
}

local function poll_host_status()
	local exe = resolve_bot_exe()
	if not exe then
		return
	end
	pcall(function()
		tern.process.run({ exe, "status", "--json" }, { timeout_ms = 3000 }, function(res: ProcessResult)
			if res.status ~= 0 or res.stdout == "" then
				return
			end
			local ok_d, data = pcall(tern.json.decode, res.stdout)
			if not ok_d or type(data) ~= "table" then
				return
			end
			local bots = tonumber(data.bots) or 0
			local ny = tonumber(data.needs_you) or 0
			local next_text = tostring(bots) .. " bots"
			local next_tone = "muted"
			if ny > 0 then
				next_text ..= " · " .. tostring(ny) .. " chờ"
				next_tone = "warn"
			elseif bots > 0 then
				next_tone = "accent"
			end
			if next_text ~= widget_cache.text or next_tone ~= widget_cache.tone then
				widget_cache.text = next_text
				widget_cache.tone = next_tone
				pcall(tern.chrome.refresh)
			end
		end)
	end)
end

tern.chrome.widget("bots-host", {
	name = "TTbot (Host)",
	description = "Bots and Needs-You count on this machine",
	icon = "sparkle",
	styles = { "text" },
	render = function(_pane: StatusPaneInfo?): WidgetView?
		return {
			text = widget_cache.text,
			tone = widget_cache.tone,
			title = widget_cache.title,
		}
	end,
})

local function schedule_status_poll()
	tern.timer(20000, function()
		poll_host_status()
		schedule_status_poll()
	end)
end

poll_host_status()
schedule_status_poll()

-- ---------------------------------------------------------------------------
-- Native host RPC handler for `cx.hosts:send` relay transport (no pane spawn)
-- ---------------------------------------------------------------------------
tern.on("message", function(ev: HostMessage, _cx: EffectCx): any
	local data = ev.data
	if type(data) ~= "table" then
		return nil
	end
	if data.kind == "tern_bot_ping" then
		return {
			ok = true,
			protocol = 1,
			os = tern.runtime.os,
			arch = tern.runtime.arch,
		}
	end
	if data.kind == "tern_bot_rpc" then
		local method = data.method
		if type(method) ~= "string" or method == "" then
			return { ok = false, error = "invalid_params: missing method" }
		end
		local bin = if type(data.remote_bin) == "string" and data.remote_bin ~= ""
			then data.remote_bin
			else (resolve_bot_exe() or BOT_APP_NAME)
		local argv: { string } = { bin, "rpc", "--framed", "--method", method }
		if type(data.params_b64) == "string" and data.params_b64 ~= "" then
			table.insert(argv, "--params-b64")
			table.insert(argv, data.params_b64)
		end
		local timeout_ms = tonumber(data.timeout_ms) or 15000
		local ok_run, run_err = pcall(function()
			tern.process.run(argv, { timeout_ms = timeout_ms }, function(res: ProcessResult)
				ev:reply({
					ok = res.status == 0,
					status = res.status,
					stdout = res.stdout or "",
					stderr = res.stderr or "",
				})
			end)
		end)
		if not ok_run then
			ev:reply({ ok = false, error = tostring(run_err) })
		end
		return nil
	end
	return nil
end)

-- ---------------------------------------------------------------------------
-- Command lens: pretty JSON summary for tern-bot CLI commands
-- ---------------------------------------------------------------------------
type BotLensState = {
	cmd: string,
	lines: { string },
	status: number?,
}

tern.lens.define("bot-cli", {
	open = function(run: LensRun, _cx: EffectCx): BotLensState
		return {
			cmd = run.typed,
			lines = {},
			status = nil,
		}
	end,
	line = function(state: BotLensState, l: LensLine)
		table.insert(state.lines, l.text)
	end,
	finish = function(state: BotLensState, status: number)
		state.status = status
	end,
	view = function(state: BotLensState): Node?
		if state.status == nil then
			return nil
		end
		local joined = table.concat(state.lines, "\n")
		local ok_j, tree = pcall(tern.parse.json_tree, joined)
		if ok_j and tree then
			return tern.ui.card(
				{ tern.ui.span(state.cmd, "strong") },
				{ tree },
				{ icon = "sparkle" }
			)
		end
		return nil
	end,
})
