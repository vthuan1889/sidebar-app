--!strict
-- Thin Luau Bridge for Sidebar Kanban (Rune Companion App).
-- Zero canvas panes, zero fake sessions, zero polling drag helpers.
-- Streams state snapshots and receives commands over `tern.process.spawn` NDJSON stdio.

local APP_NAME = if tern.runtime.os == "windows" then "tern-sidebar.exe" else "tern-sidebar"
local BOT_APP_NAME = if tern.runtime.os == "windows" then "tern-bot.exe" else "tern-bot"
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
	{ "agy", "app-agy" },
	{ "antigravity", "app-agy" },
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
local bot_child: Child? = nil
local bot_restart_timestamps: { number } = {}
local last_fleet_fp = ""
local last_bots_snapshot_msg: { [string]: any }? = nil
local unloading = false
local last_css_src = ""
local last_snapshot_fp = ""
local push_timer: TimerHandle? = nil
local restart_timestamps: { number } = {}
local suppress_snapshot_depth = 0
local ignored_transient_sids: { [number]: number } = {}
local resurrect_inflight: { [string]: number } = {}
local bot_launched_panes: { [number]: boolean } = {}

local function normalize_cwd_for_host(cwd: string?, host_kind: string?): string?
	if type(cwd) ~= "string" or cwd == "" then
		return nil
	end
	if host_kind == "remote" and string.sub(cwd, 1, 1) == "\\" and string.sub(cwd, 1, 2) ~= "\\\\" then
		return string.gsub(cwd, "\\", "/")
	end
	return cwd
end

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

-- ---------------------------------------------------------------------------
-- Antigravity CLI (agy) 2-tier enrichment: Hook state + Async SQLite/Screen fallback
-- ---------------------------------------------------------------------------
type AgyState = "working" | "waiting" | "idle"

type AgyPaneMeta = {
	is_agy: boolean,
	conversation_id: string?,
	title: string?,
	state: AgyState?,
	waiting_kind: string?,
	source: string?,
	updated_at: number,
}

type AgyDbRow = {
	id: string,
	title: string,
	status: string,
	workspaces: { string },
	modified: string,
}

type AgyScreenInfo = {
	is_agy: boolean,
	screen_state: ("working" | "idle")?,
	is_empty_welcome: boolean,
	prompt_snippet: string?,
	scanned_at: number,
}

type AgyFtsEntry = {
	title: string,
	user_body: string,
	agent_body: string,
}

local agy_pane_cache: { [number]: AgyPaneMeta } = {}
local agy_screen_cache: { [number]: AgyScreenInfo } = {}
local agy_db_rows: { AgyDbRow } = {}
local agy_db_by_id: { [string]: AgyDbRow } = {}
local agy_fts_cache: { [string]: AgyFtsEntry } = {}
local agy_db_handle: Database? = nil
local agy_db_inflight = false
local agy_fts_inflight = false
local agy_last_db_query_ms = 0
local agy_scan_cursor = 0
local agy_debounce_timer: TimerHandle? = nil
local AGY_SCAN_MAX = 4
local AGY_DB_MIN_INTERVAL_MS = 1800

local push_snapshot_now: (cx: WindowCx, force: boolean?) -> ()

local function agy_app_data_dir(): string?
	local env_dir = tern.getenv("ANTIGRAVITY_APP_DATA_DIR")
	if env_dir and env_dir ~= "" then
		return env_dir
	end
	local home = tern.getenv("USERPROFILE") or tern.getenv("HOME")
	if not home or home == "" then
		return nil
	end
	return home .. "/.gemini/antigravity-cli"
end

local function agy_hook_state_path(pid: number): string
	return tern.plugin.data .. "/agy-panes/" .. tostring(pid) .. ".json"
end

local function normalize_fs_path(p: string?): string?
	if not p or p == "" then
		return nil
	end
	local s = string.gsub(p, "\\", "/")
	s = string.gsub(s, "%%(%x%x)", function(hex: string): string
		local n = tonumber(hex, 16)
		if n then
			return string.char(n)
		end
		return "%" .. hex
	end)
	local lower_head = string.lower(string.sub(s, 1, 8))
	if lower_head == "file:///" then
		if string.match(s, "^[Ff][Ii][Ll][Ee]:///[A-Za-z]:") then
			s = string.sub(s, 9)
		else
			s = string.sub(s, 8)
		end
	elseif string.lower(string.sub(s, 1, 7)) == "file://" then
		s = string.sub(s, 8)
	end
	-- Keep Windows drive root "d:/" or Unix root "/", strip trailing "/" otherwise.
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

local function path_basename(p: string?): string?
	if not p or p == "" then
		return nil
	end
	local clean = string.gsub(p, "[/\\]+$", "")
	if clean == "" then
		return nil
	end
	local base = string.match(clean, "([^/\\]+)$")
	if base and base ~= "" then
		return base
	end
	return nil
end

local function is_shell_program(prog: string?): boolean
	local base = path_basename(prog)
	if not base then
		return false
	end
	local lower = string.lower(base)
	return lower == "powershell.exe"
		or lower == "powershell"
		or lower == "pwsh.exe"
		or lower == "pwsh"
		or lower == "cmd.exe"
		or lower == "cmd"
		or lower == "zsh"
		or lower == "bash"
		or lower == "fish"
		or lower == "sh"
		or lower == "nu"
		or lower == "nu.exe"
end

local function is_generic_shell_title(title: string?): boolean
	if not title then
		return true
	end
	local trimmed = string.gsub(title, "^%s*(.-)%s*$", "%1")
	if trimmed == "" then
		return true
	end
	local lower = string.lower(trimmed)
	return string.find(lower, "cmd.exe", 1, true) ~= nil
		or string.find(lower, "powershell", 1, true) ~= nil
		or string.find(lower, "pwsh", 1, true) ~= nil
		or string.find(lower, "conhost.exe", 1, true) ~= nil
		or string.find(lower, "windows\\system32", 1, true) ~= nil
end

local function is_agy_text(s: string?): boolean
	if not s or s == "" then
		return false
	end
	local lower = string.lower(s)
	return string.find(lower, "%f[%w]agy%f[%W]") ~= nil
		or string.find(lower, "%f[%w]antigravity%f[%W]") ~= nil
end

local function short_utf8(s: string, max_chars: number): string
	local ok_len, char_len = pcall(utf8.len, s)
	if ok_len and type(char_len) == "number" then
		if char_len <= max_chars then
			return s
		end
		local ok_off, cut = pcall(utf8.offset, s, max_chars)
		if ok_off and type(cut) == "number" and cut > 1 then
			return string.sub(s, 1, cut - 1) .. "…"
		end
	end
	if #s <= max_chars then
		return s
	end
	return string.sub(s, 1, max_chars - 1) .. "…"
end

local function clean_prompt_fallback(text: string?): string?
	if not text or text == "" then
		return nil
	end
	local first_line: string? = nil
	for line in string.gmatch(text, "[^\r\n]+") do
		local t = string.gsub(line, "^%s*(.-)%s*$", "%1")
		if t ~= "" then
			first_line = t
			break
		end
	end
	if not first_line then
		return nil
	end
	local after_slash = string.match(first_line, "^/[%w_%-]+%s+(.+)$")
	if after_slash and after_slash ~= "" then
		first_line = string.gsub(after_slash, "^%s*(.-)%s*$", "%1")
	end
	if first_line == "" then
		return nil
	end
	return short_utf8(first_line, 64)
end

local function parse_pbtxt_title(raw: string): string?
	local n = #raw
	local pos = 1
	while pos <= n do
		local found = string.find(raw, "title", pos, true)
		if not found then
			break
		end
		local prev_ok = found == 1 or string.match(string.sub(raw, found - 1, found - 1), "%s") ~= nil
		if prev_ok then
			local j = found + 5
			while j <= n and string.match(string.sub(raw, j, j), "%s") ~= nil do
				j += 1
			end
			if j <= n and string.sub(raw, j, j) == ":" then
				j += 1
				while j <= n and string.match(string.sub(raw, j, j), "%s") ~= nil do
					j += 1
				end
				if j <= n and string.sub(raw, j, j) == "\"" then
					j += 1
					local out: { string } = {}
					while j <= n do
						local ch = string.sub(raw, j, j)
						if ch == "\"" then
							local joined = string.gsub(table.concat(out), "^%s*(.-)%s*$", "%1")
							return if joined ~= "" then joined else nil
						elseif ch == "\\" and j + 1 <= n then
							j += 1
							local esc = string.sub(raw, j, j)
							if esc == "\"" or esc == "\\" or esc == "'" then
								table.insert(out, esc)
								j += 1
							elseif esc == "n" or esc == "r" or esc == "t" then
								table.insert(out, " ")
								j += 1
							elseif esc == "x" and j + 2 <= n then
								local hex = string.sub(raw, j + 1, j + 2)
								local val = if string.match(hex, "^%x%x$") then tonumber(hex, 16) else nil
								if val then
									table.insert(out, string.char(val))
									j += 3
								else
									table.insert(out, esc)
									j += 1
								end
							elseif string.match(esc, "^[0-7]$") then
								local oct = esc
								if j + 1 <= n and string.match(string.sub(raw, j + 1, j + 1), "^[0-7]$") then
									oct ..= string.sub(raw, j + 1, j + 1)
									if j + 2 <= n and string.match(string.sub(raw, j + 2, j + 2), "^[0-7]$") then
										oct ..= string.sub(raw, j + 2, j + 2)
									end
								end
								local val = tonumber(oct, 8)
								if val then
									table.insert(out, string.char(val))
									j += #oct
								else
									table.insert(out, esc)
									j += 1
								end
							else
								table.insert(out, esc)
								j += 1
							end
						else
							table.insert(out, ch)
							j += 1
						end
					end
				end
			end
		end
		pos = found + 5
	end
	return nil
end

local function read_agy_annotation_title(conv_id: string?): string?
	if not conv_id or conv_id == "" then
		return nil
	end
	if not string.match(conv_id, "^[A-Za-z0-9_%-]+$") then
		return nil
	end
	local app_dir = agy_app_data_dir()
	if not app_dir then
		return nil
	end
	local path = app_dir .. "/annotations/" .. conv_id .. ".pbtxt"
	local ok_ex, exists = pcall(tern.fs.exists, path)
	if not ok_ex or not exists then
		return nil
	end
	local ok_rd, content = pcall(tern.fs.read, path, 4096)
	if not ok_rd or type(content) ~= "string" or content == "" then
		return nil
	end
	return parse_pbtxt_title(content)
end

local function read_agy_hook_file(pid: number): { [string]: any }?
	local path = agy_hook_state_path(pid)
	local ok_ex, exists = pcall(tern.fs.exists, path)
	if not ok_ex or not exists then
		return nil
	end
	local ok_rd, content = pcall(tern.fs.read, path, 8192)
	if not ok_rd or type(content) ~= "string" or content == "" then
		return nil
	end
	local ok_dec, parsed = pcall(tern.json.decode, content)
	if ok_dec and type(parsed) == "table" then
		return parsed :: { [string]: any }
	end
	return nil
end

local function is_agy_chrome_line(trimmed: string): boolean
	if trimmed == "" then
		return true
	end
	-- Pure box-drawing / block-logo lines
	if string.find(trimmed, "^[\226\148-\150\128-\191%s]+$") then
		return true
	end
	if
		string.find(trimmed, "Antigravity CLI", 1, true)
		or string.find(trimmed, "Google AI", 1, true)
		or string.find(trimmed, "Orchestrator", 1, true)
		or string.find(trimmed, "esc to cancel", 1, true)
		or string.find(trimmed, "? for shortcuts", 1, true)
		or string.find(trimmed, "Press ? to see keyboard shortcuts", 1, true)
		or string.find(trimmed, "Tip:", 1, true)
	then
		return true
	end
	return false
end

local function has_agy_footer_markers(line: string): boolean
	if
		string.find(line, "Orchestrator", 1, true) ~= nil
		or string.find(line, "Antigravity", 1, true) ~= nil
		or string.find(line, "Gemini", 1, true) ~= nil
		or string.find(line, "Claude", 1, true) ~= nil
	then
		return true
	end
	local lower = string.lower(line)
	return (string.find(lower, "·", 1, true) ~= nil and (
		string.find(lower, "plan ·", 1, true) ~= nil
		or string.find(lower, "auto ·", 1, true) ~= nil
		or string.find(lower, "accept edits ·", 1, true) ~= nil
		or string.find(lower, "accept-edits ·", 1, true) ~= nil
		or string.match(lower, "·%s*[x]?high%s*$") ~= nil
		or string.match(lower, "·%s*medium%s*$") ~= nil
		or string.match(lower, "·%s*low%s*$") ~= nil
		or string.match(lower, "·%s*max%s*$") ~= nil
	))
end

local function inspect_agy_screen(cx: WindowCx, pid: number): AgyScreenInfo
	local out: AgyScreenInfo = {
		is_agy = false,
		screen_state = nil,
		is_empty_welcome = false,
		prompt_snippet = nil,
		scanned_at = tern.now(),
	}
	local ok_r, res = pcall(function()
		return cx.session:read(pid, { lines = 35, scrollback = false })
	end)
	if not ok_r or type(res) ~= "table" or type((res :: any).lines) ~= "table" then
		return out
	end
	local lines = (res :: any).lines :: { string }
	local non_empty: { { idx: number, text: string } } = {}
	local has_banner = false
	for idx, raw_line in ipairs(lines) do
		local line = tostring(raw_line or "")
		if string.find(line, "Antigravity CLI", 1, true) then
			has_banner = true
			out.is_agy = true
		end
		local trimmed = string.gsub(line, "^%s*(.-)%s*$", "%1")
		if trimmed ~= "" then
			table.insert(non_empty, { idx = idx, text = trimmed })
		end
	end

	-- Inspect bottom 6 non-empty lines for the status/shortcuts footer.
	local bottom_start = math.max(1, #non_empty - 5)
	for k = #non_empty, bottom_start, -1 do
		local txt = non_empty[k].text
		if string.find(txt, "esc to cancel", 1, true) and has_agy_footer_markers(txt) then
			out.is_agy = true
			out.screen_state = "working"
			break
		elseif string.find(txt, "? for shortcuts", 1, true) and has_agy_footer_markers(txt) then
			out.is_agy = true
			out.screen_state = "idle"
			break
		end
	end

	if not out.is_agy then
		return out
	end

	-- Locate top of the bottom composer box (second-to-last horizontal rule or bottom 4 non-empty lines).
	local rule_indices: { number } = {}
	for _, entry in ipairs(non_empty) do
		-- At least 12 consecutive UTF-8 box-drawing '─' (\226\148\128)
		if string.find(entry.text, "\226\148\128\226\148\128\226\148\128\226\148\128\226\148\128\226\148\128", 1, true) then
			table.insert(rule_indices, entry.idx)
		end
	end
	local body_end = #lines
	if #rule_indices >= 2 then
		body_end = rule_indices[#rule_indices - 1] - 1
	elseif #non_empty >= 4 then
		body_end = non_empty[#non_empty - 3].idx - 1
	end

	local prompt_line: string? = nil
	local body_snippet: string? = nil
	for i = 1, math.max(0, body_end) do
		local trimmed = string.gsub(tostring(lines[i] or ""), "^%s*(.-)%s*$", "%1")
		if trimmed ~= "" then
			local p = string.match(trimmed, "^>%s+(.+)$")
			if p and p ~= "" then
				if not prompt_line then
					prompt_line = p
				end
			elseif not body_snippet and not is_agy_chrome_line(trimmed) then
				-- Strip leading glyph/bullet before checking meaningful length
				local plain = string.gsub(trimmed, "^[^%w/]+", "")
				if #plain >= 16 and not string.match(plain, "^[TD]:[/\\]") and not string.match(plain, "^/") then
					body_snippet = trimmed
				end
			end
		end
	end

	out.prompt_snippet = prompt_line or body_snippet
	if has_banner and not prompt_line and not body_snippet then
		out.is_empty_welcome = true
	end
	return out
end

local function db_str(v: any): string
	return if type(v) == "string" then v else ""
end

local function parse_workspace_uris(raw_json: string): { string }
	local out: { string } = {}
	if raw_json == "" then
		return out
	end
	local ok, arr = pcall(tern.json.decode, raw_json)
	if ok and type(arr) == "table" then
		for _, item in ipairs(arr) do
			if type(item) == "string" then
				local norm = normalize_fs_path(item)
				if norm then
					table.insert(out, norm)
				end
			end
		end
	end
	return out
end

local function row_matches_cwd(row: AgyDbRow, norm_cwd: string?): boolean
	if not norm_cwd then
		return false
	end
	for _, ws in ipairs(row.workspaces) do
		if ws == norm_cwd then
			return true
		end
	end
	return false
end

local function score_fts_match(snippet: string?, fts: AgyFtsEntry?): number
	if not snippet or snippet == "" or not fts then
		return 0
	end
	local q = string.lower(snippet)
	local cleaned_q = string.gsub(q, "^/[%w_%-]+%s+", "")
	local hay = string.lower((fts.title or "") .. "\n" .. (fts.user_body or "") .. "\n" .. (fts.agent_body or ""))
	if #cleaned_q >= 6 then
		local probe = string.sub(cleaned_q, 1, math.min(40, #cleaned_q))
		if string.find(hay, probe, 1, true) then
			return 100
		end
	end
	local hits = 0
	for tok in string.gmatch(cleaned_q, "[%w\128-\255]+") do
		if #tok >= 3 and string.find(hay, tok, 1, true) then
			hits += 1
		end
	end
	return hits
end

local function resolve_agy_cache_from_inputs(
	live_panes: { [number]: PaneInfo },
	host_kind_by_pane: { [number]: string },
	hook_by_pane: { [number]: { [string]: any } }
): (boolean, { string })
	local next_cache: { [number]: AgyPaneMeta } = {}
	local claimed_convs: { [string]: boolean } = {}
	local cwd_groups: { [string]: { { pid: number, pinfo: PaneInfo, screen: AgyScreenInfo } } } = {}
	local missing_fts_ids: { string } = {}
	local seen_fts_id: { [string]: boolean } = {}

	-- Pass 1: Remote panes & Local Tier 1 (Hook-mapped panes) claim their conversation_id first.
	for pid, pinfo in pairs(live_panes) do
		if pinfo.at_prompt == true and is_shell_program(pinfo.program) then
			continue
		end
		local hkind = host_kind_by_pane[pid] or "local"
		local scr = agy_screen_cache[pid]
		local hook = hook_by_pane[pid]
		local run_line = if pinfo.running and type(pinfo.running.line) == "string" then pinfo.running.line else nil
		local is_agy = is_agy_text(run_line)
			or is_agy_text(pinfo.program)
			or (scr ~= nil and scr.is_agy)
			or (hook ~= nil)

		if is_agy then
			if hkind ~= "local" then
				local title = (scr and clean_prompt_fallback(scr.prompt_snippet))
					or ("agy · " .. (path_basename(pinfo.cwd) or "Antigravity"))
				local st: AgyState = if scr and scr.screen_state then scr.screen_state else "idle"
				next_cache[pid] = {
					is_agy = true,
					conversation_id = nil,
					title = title,
					state = st,
					waiting_kind = nil,
					source = "remote",
					updated_at = tern.now(),
				}
			elseif hook then
				local cid = if type(hook.conversation_id) == "string" and hook.conversation_id ~= ""
					then hook.conversation_id
					else nil
				if cid then
					claimed_convs[cid] = true
				end
				local db_row = if cid then agy_db_by_id[cid] else nil
				local ann_title = if cid then read_agy_annotation_title(cid) else nil
				local hook_title = if type(hook.title) == "string" and hook.title ~= "" then hook.title else nil
				local prompt_title = if type(hook.last_user_input) == "string"
					then clean_prompt_fallback(hook.last_user_input)
					else nil
				local scr_title = if scr then clean_prompt_fallback(scr.prompt_snippet) else nil
				local base_dir = path_basename(pinfo.cwd) or (if type(hook.cwd) == "string" then path_basename(hook.cwd) else nil)
				local fallback_dir = if base_dir then ("agy · " .. base_dir) else "Antigravity CLI"

				local title = ann_title
					or (if db_row and db_row.title ~= "" then db_row.title else nil)
					or hook_title
					or prompt_title
					or scr_title
					or fallback_dir

				local hook_st = if type(hook.state) == "string" then hook.state else nil
				local st: AgyState = "idle"
				local wkind: string? = nil
				if hook_st == "waiting" then
					st = "waiting"
					wkind = if type(hook.waiting_kind) == "string" then hook.waiting_kind else "question"
				elseif scr and scr.screen_state ~= nil then
					st = scr.screen_state
				elseif db_row and db_row.status == "CASCADE_RUN_STATUS_RUNNING" then
					st = "working"
				elseif hook_st == "working" then
					st = "working"
				end

				next_cache[pid] = {
					is_agy = true,
					conversation_id = cid,
					title = title,
					state = st,
					waiting_kind = wkind,
					source = "hook",
					updated_at = tern.now(),
				}
			elseif scr and scr.is_agy then
				if scr.is_empty_welcome then
					local base_dir = path_basename(pinfo.cwd)
					next_cache[pid] = {
						is_agy = true,
						conversation_id = nil,
						title = if base_dir then ("agy · " .. base_dir) else "Antigravity CLI",
						state = scr.screen_state or "idle",
						waiting_kind = nil,
						source = "welcome",
						updated_at = tern.now(),
					}
				else
					local norm_cwd = normalize_fs_path(pinfo.cwd) or ""
					local bucket = cwd_groups[norm_cwd]
					if not bucket then
						bucket = {}
						cwd_groups[norm_cwd] = bucket
					end
					table.insert(bucket, { pid = pid, pinfo = pinfo, screen = scr })
				end
			else
				local base_dir = path_basename(pinfo.cwd)
				next_cache[pid] = {
					is_agy = true,
					conversation_id = nil,
					title = if base_dir then ("agy · " .. base_dir) else "Antigravity CLI",
					state = if pinfo.busy == true then "working" else "idle",
					waiting_kind = nil,
					source = "cmd",
					updated_at = tern.now(),
				}
			end
		end
	end

	-- Pass 2: Local Tier 2 fallback matching unclaimed DB conversations by cwd (+ FTS disambiguation).
	for norm_cwd, group in pairs(cwd_groups) do
		local cands: { AgyDbRow } = {}
		if norm_cwd ~= "" then
			for _, row in ipairs(agy_db_rows) do
				if not claimed_convs[row.id] and row_matches_cwd(row, norm_cwd) then
					table.insert(cands, row)
				end
			end
		end

		if #group > 1 and #cands > 1 then
			for _, row in ipairs(cands) do
				if agy_fts_cache[row.id] == nil and not seen_fts_id[row.id] then
					seen_fts_id[row.id] = true
					table.insert(missing_fts_ids, row.id)
				end
			end
		end

		-- Assign best matching candidate 1-to-1.
		local used_row: { [string]: boolean } = {}
		for _, item in ipairs(group) do
			local best_row: AgyDbRow? = nil
			local best_score = -1
			for idx, row in ipairs(cands) do
				if not claimed_convs[row.id] and not used_row[row.id] then
					local sc = score_fts_match(item.screen.prompt_snippet, agy_fts_cache[row.id]) * 100
					local row_running = (row.status == "CASCADE_RUN_STATUS_RUNNING")
					if item.screen.screen_state == "working" and row_running then
						sc += 20
					elseif item.screen.screen_state == "idle" and not row_running then
						sc += 10
					end
					-- Prefer more recent row (cands are ordered DESC by last_modified_time).
					sc += math.max(0, 50 - idx)
					if sc > best_score then
						best_score = sc
						best_row = row
					end
				end
			end

			local cid: string? = nil
			local ann_title: string? = nil
			local db_title: string? = nil
			local db_running = false
			if best_row then
				used_row[best_row.id] = true
				claimed_convs[best_row.id] = true
				cid = best_row.id
				ann_title = read_agy_annotation_title(best_row.id)
				if best_row.title ~= "" then
					db_title = best_row.title
				end
				db_running = (best_row.status == "CASCADE_RUN_STATUS_RUNNING")
			end

			local base_dir = path_basename(item.pinfo.cwd)
			local title = ann_title
				or db_title
				or clean_prompt_fallback(item.screen.prompt_snippet)
				or (if base_dir then ("agy · " .. base_dir) else "Antigravity CLI")
			local st: AgyState = item.screen.screen_state or (if db_running then "working" else "idle")
			next_cache[item.pid] = {
				is_agy = true,
				conversation_id = cid,
				title = title,
				state = st,
				waiting_kind = nil,
				source = if cid then "db" else "screen",
				updated_at = tern.now(),
			}
		end
	end

	-- Detect meaningful changes compared to previous agy_pane_cache.
	local changed = false
	for pid, meta in pairs(next_cache) do
		local old = agy_pane_cache[pid]
		if
			not old
			or old.is_agy ~= meta.is_agy
			or old.conversation_id ~= meta.conversation_id
			or old.title ~= meta.title
			or old.state ~= meta.state
			or old.waiting_kind ~= meta.waiting_kind
		then
			changed = true
			break
		end
	end
	if not changed then
		for pid, _ in pairs(agy_pane_cache) do
			if next_cache[pid] == nil then
				changed = true
				break
			end
		end
	end
	agy_pane_cache = next_cache
	return changed, missing_fts_ids
end

local function build_tab_host_kind_map(cx: WindowCx): { [number]: string }
	local host_kind_by_id: { [number]: string } = {}
	local ok_h, hlist = pcall(function()
		return cx.hosts:list()
	end)
	if ok_h and type(hlist) == "table" then
		for _, h in ipairs(hlist) do
			host_kind_by_id[h.id] = h.kind or "local"
		end
	end
	local sess_hk: { [number]: string } = {}
	local ok_s, slist = pcall(function()
		return cx.sessions:list()
	end)
	if ok_s and type(slist) == "table" then
		for _, s in ipairs(slist) do
			sess_hk[s.id] = host_kind_by_id[s.host] or "local"
		end
	end
	local tab_hk: { [number]: string } = {}
	local ok_t, tlist = pcall(function()
		return cx.session:tabs()
	end)
	if ok_t and type(tlist) == "table" then
		for _, t in ipairs(tlist) do
			tab_hk[t.id] = sess_hk[t.session] or "local"
		end
	end
	return tab_hk
end

local function re_resolve_agy_from_cx(cx: WindowCx): (boolean, { string })
	local ok_p, plist = pcall(function()
		return cx.session:panes()
	end)
	if not ok_p or type(plist) ~= "table" then
		return false, {}
	end
	local tab_hk = build_tab_host_kind_map(cx)
	local live: { [number]: PaneInfo } = {}
	local hkind_by_pane: { [number]: string } = {}
	local hook_by_pane: { [number]: { [string]: any } } = {}
	for _, p in ipairs(plist) do
		if not is_ignored_pane_info(p) then
			local pid = p.pane
			live[pid] = p
			local hkind = if type(p.tab) == "number" and tab_hk[p.tab] then tab_hk[p.tab] else "local"
			hkind_by_pane[pid] = hkind
			if hkind == "local" and not (p.at_prompt == true and is_shell_program(p.program)) then
				local hk = read_agy_hook_file(pid)
				if hk then
					hook_by_pane[pid] = hk
				end
			end
		end
	end
	local changed, missing_fts_ids = resolve_agy_cache_from_inputs(live, hkind_by_pane, hook_by_pane)
	if changed then
		push_snapshot_now(cx, false)
	end
	return changed, missing_fts_ids
end

local function refresh_agy_fts_async(cx: WindowCx, ids: { string })
	if agy_fts_inflight or #ids == 0 or not agy_db_handle then
		return
	end
	local safe_quoted: { string } = {}
	for _, cid in ipairs(ids) do
		if string.match(cid, "^[A-Za-z0-9_%-]+$") then
			table.insert(safe_quoted, "'" .. cid .. "'")
			if #safe_quoted >= 16 then
				break
			end
		end
	end
	if #safe_quoted == 0 then
		return
	end
	local db = agy_db_handle
	local sql = "SELECT conversation_id, title, substr(user_body, 1, 400), substr(agent_body, 1, 400) "
		.. "FROM conversations_fts WHERE conversation_id IN ("
		.. table.concat(safe_quoted, ",")
		.. ") LIMIT 40"
	agy_fts_inflight = true
	local ok_q, aw = pcall(function()
		return cx.db:query(db, sql, { limit = 40 })
	end)
	if not ok_q or not aw then
		agy_fts_inflight = false
		return
	end
	aw:next(function(res: DbResult?, err: string?, qcx: WindowCx?)
		agy_fts_inflight = false
		if err or not res or type(res.rows) ~= "table" then
			return
		end
		for _, row in ipairs(res.rows) do
			local cid = db_str(row[1])
			if cid ~= "" then
				agy_fts_cache[cid] = {
					title = db_str(row[2]),
					user_body = db_str(row[3]),
					agent_body = db_str(row[4]),
				}
			end
		end
		if qcx and not unloading then
			re_resolve_agy_from_cx(qcx)
		end
	end)
end

local function run_agy_db_query(cx: WindowCx, db: Database, fts_ids: { string })
	local sql = "SELECT conversation_id, COALESCE(NULLIF(title, ''), preview), status, workspace_uris, last_modified_time "
		.. "FROM conversation_summaries WHERE parent_conversation_id = '' "
		.. "ORDER BY last_modified_time DESC LIMIT 40"
	local ok_q, aw = pcall(function()
		return cx.db:query(db, sql, { limit = 40 })
	end)
	if not ok_q or not aw then
		agy_db_inflight = false
		agy_db_handle = nil
		return
	end
	aw:next(function(res: DbResult?, err: string?, qcx: WindowCx?)
		agy_db_inflight = false
		if err or not res or type(res.rows) ~= "table" then
			agy_db_handle = nil
			return
		end
		local next_rows: { AgyDbRow } = {}
		local next_by_id: { [string]: AgyDbRow } = {}
		for _, row in ipairs(res.rows) do
			local cid = db_str(row[1])
			if cid ~= "" then
				local item: AgyDbRow = {
					id = cid,
					title = db_str(row[2]),
					status = db_str(row[3]),
					workspaces = parse_workspace_uris(db_str(row[4])),
					modified = db_str(row[5]),
				}
				table.insert(next_rows, item)
				next_by_id[cid] = item
			end
		end
		agy_db_rows = next_rows
		agy_db_by_id = next_by_id
		if qcx and not unloading then
			local _, next_fts_ids = re_resolve_agy_from_cx(qcx)
			local want_fts = if #next_fts_ids > 0 then next_fts_ids else fts_ids
			if #want_fts > 0 then
				refresh_agy_fts_async(qcx, want_fts)
			end
		end
	end)
end

local function refresh_agy_db_async(cx: WindowCx, fts_ids: { string })
	if agy_db_inflight then
		return
	end
	local now = tern.now()
	if (now - agy_last_db_query_ms) < AGY_DB_MIN_INTERVAL_MS then
		return
	end
	local app_dir = agy_app_data_dir()
	if not app_dir then
		return
	end
	local db_path = app_dir .. "/conversation_summaries.db"
	local ok_ex, exists = pcall(tern.fs.exists, db_path)
	if not ok_ex or not exists then
		return
	end
	agy_last_db_query_ms = now
	agy_db_inflight = true
	if agy_db_handle then
		run_agy_db_query(cx, agy_db_handle, fts_ids)
		return
	end
	local ok_o, aw = pcall(function()
		return cx.db:open(db_path, { read_only = true })
	end)
	if not ok_o or not aw then
		agy_db_inflight = false
		return
	end
	aw:next(function(db: Database?, err: string?, db_cx: WindowCx?)
		if err or not db or not db_cx or unloading then
			agy_db_inflight = false
			agy_db_handle = nil
			return
		end
		agy_db_handle = db
		run_agy_db_query(db_cx, db, fts_ids)
	end)
end

local function refresh_agy_panes(cx: WindowCx)
	local ok_p, plist = pcall(function()
		return cx.session:panes()
	end)
	if not ok_p or type(plist) ~= "table" then
		return
	end

	local tab_hk = build_tab_host_kind_map(cx)
	local native_agent_pane: { [number]: boolean } = {}
	local ok_a, alist = pcall(function()
		return cx.agents:list()
	end)
	if ok_a and type(alist) == "table" then
		for _, a in ipairs(alist) do
			if type(a.pane) == "number" then
				native_agent_pane[a.pane] = true
			end
		end
	end

	local focused = cx.session:focused()
	local live_panes: { [number]: PaneInfo } = {}
	local host_kind_by_pane: { [number]: string } = {}
	local hook_by_pane: { [number]: { [string]: any } } = {}
	local candidates: { number } = {}
	local seen_cand: { [number]: boolean } = {}
	local has_local_agy = false

	for _, p in ipairs(plist) do
		if not is_ignored_pane_info(p) then
			local pid = p.pane
			live_panes[pid] = p
			local hkind = if type(p.tab) == "number" and tab_hk[p.tab] then tab_hk[p.tab] else "local"
			host_kind_by_pane[pid] = hkind

			local run_line = if p.running and type(p.running.line) == "string" then p.running.line else nil
			local ak_prog = agent_kind_from_text(p.program)
			local ak_run = agent_kind_from_text(run_line)
			local other_agent = native_agent_pane[pid] == true
				or (ak_prog ~= nil and ak_prog ~= "agy" and ak_prog ~= "antigravity")
				or (ak_run ~= nil and ak_run ~= "agy" and ak_run ~= "antigravity")

			if other_agent or (p.at_prompt == true and is_shell_program(p.program)) then
				agy_screen_cache[pid] = nil
				if agy_pane_cache[pid] ~= nil then
					agy_pane_cache[pid] = nil
				end
				if not other_agent then
					pcall(tern.fs.remove, agy_hook_state_path(pid))
				end
			else
				local hk = if hkind == "local" then read_agy_hook_file(pid) else nil
				if hk then
					hook_by_pane[pid] = hk
				end
				local is_terminal_kind = (p.kind == nil or p.kind == "terminal" or p.kind == "agent")
				if
					is_terminal_kind
					and (
						is_agy_text(run_line)
						or is_agy_text(p.program)
						or agy_pane_cache[pid] ~= nil
						or hk ~= nil
						or (p.at_prompt ~= true and is_generic_shell_title(p.title))
					)
				then
					if pid == focused then
						table.insert(candidates, 1, pid)
					else
						table.insert(candidates, pid)
					end
					seen_cand[pid] = true
				end
			end
		end
	end

	-- Prune screen cache entries for closed panes.
	for pid, _ in pairs(agy_screen_cache) do
		if not live_panes[pid] then
			agy_screen_cache[pid] = nil
			pcall(tern.fs.remove, agy_hook_state_path(pid))
		end
	end

	-- Scan up to AGY_SCAN_MAX candidates per sweep (always include focused candidate first).
	local n_cand = #candidates
	if n_cand > 0 then
		local scanned: { [number]: boolean } = {}
		local budget = 0
		if focused and seen_cand[focused] then
			agy_screen_cache[focused] = inspect_agy_screen(cx, focused)
			scanned[focused] = true
			budget += 1
		end
		local tries = 0
		while budget < math.min(n_cand, AGY_SCAN_MAX) and tries < n_cand do
			agy_scan_cursor = (agy_scan_cursor % n_cand) + 1
			local pid = candidates[agy_scan_cursor]
			tries += 1
			if not scanned[pid] then
				scanned[pid] = true
				agy_screen_cache[pid] = inspect_agy_screen(cx, pid)
				budget += 1
			end
		end
	end

	local changed, missing_fts_ids = resolve_agy_cache_from_inputs(live_panes, host_kind_by_pane, hook_by_pane)

	for pid, meta in pairs(agy_pane_cache) do
		if meta.is_agy and (host_kind_by_pane[pid] or "local") == "local" then
			has_local_agy = true
			break
		end
	end
	if has_local_agy then
		refresh_agy_db_async(cx, missing_fts_ids)
		if #missing_fts_ids > 0 and not agy_db_inflight then
			refresh_agy_fts_async(cx, missing_fts_ids)
		end
	end

	if changed then
		push_snapshot_now(cx, false)
	end
end

local function schedule_agy_refresh(_cx: WindowCx?)
	if agy_debounce_timer then
		return
	end
	agy_debounce_timer = tern.timer(250, function(tcx: WindowCx?)
		agy_debounce_timer = nil
		if tcx and not unloading then
			pcall(refresh_agy_panes, tcx)
		end
	end)
end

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

local function resolve_bin_exe(name: string): string?
	local base = tern.plugin.dir
	local candidates = {
		base .. "/../target/release/" .. name,
		base .. "/" .. name,
		base .. "/../target/debug/" .. name,
	}
	for _, p in ipairs(candidates) do
		local ok_ex, exists = pcall(tern.fs.exists, p)
		if ok_ex and exists then
			return p
		end
	end
	return nil
end

local function resolve_app_exe(): string?
	return resolve_bin_exe(APP_NAME)
end

local function resolve_bot_exe(): string?
	return resolve_bin_exe(BOT_APP_NAME)
end

local function apply_dock_css(visible: boolean, side: string, width_px: number, reserve_space: boolean)
	local src = ""
	if visible and reserve_space then
		local w = math.max(220, math.min(760, math.floor(width_px + 0.5)))
		if side == "right" then
			src = string.format(
				"main#panel { margin-right: %dpx !important; }\n"
					.. "footer#widgetbar { margin-right: calc(%dpx / var(--tn-zoom, 1)) !important; }",
				w,
				w
			)
		else
			src = string.format(
				"main#panel { margin-left: %dpx !important; }\n"
					.. "footer#widgetbar { margin-left: calc(%dpx / var(--tn-zoom, 1)) !important; }\n"
					.. "html.tn-widgets:is(.dense-islands, .lay-tiles):not(.lay-dock, .ft-over) footer#widgetbar { margin-left: calc((var(--ft-room, 0px) + %dpx) / var(--tn-zoom, 1)) !important; }",
				w,
				w,
				w
			)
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

local function send_bot_msg(msg: { [string]: any }): boolean
	if not bot_child then
		return false
	end
	local ok_enc, encoded = pcall(tern.json.encode, msg)
	if not ok_enc or type(encoded) ~= "string" then
		return false
	end
	local ok_w = pcall(function()
		if bot_child then
			bot_child:write(encoded .. "\n")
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
				address = h.address,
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
					local agy = agy_pane_cache[pid]
					if pinfo.at_prompt == true and is_shell_program(pinfo.program) then
						agy = nil
					end
					local is_agy = agy ~= nil and agy.is_agy == true
					local tab_prog = if t.pane == pid or #user_ids <= 1 then safe_tab_prog else nil
					local is_agent = is_ai_agent_pane(pinfo, astate, acmd, tab_prog) or is_agy
					local picon, akind = resolve_pane_icon(pinfo, is_agent, acmd, tab_prog)
					if is_agy and astate == nil then
						picon = "app-agy"
						akind = "agy"
					end
					local effective_astate = astate
					local pbusy = if astate ~= nil then (astate == "working") else (pinfo.busy == true)
					if is_agy and astate == nil and agy then
						local agy_st = agy.state or "idle"
						pbusy = (agy_st == "working")
						effective_astate = if agy_st == "waiting" then "waiting_input" else agy_st
					end
					local is_visible_tab = is_cur_sess and (t.id == active_tab_id)
					local rem_pane = last_user_pane_by_tab[t.id]
					if rem_pane and ignored[rem_pane] then
						rem_pane = nil
					end
					local pfocused = (user_focused == pid)
						or (is_visible_tab and (rem_pane == pid or rem_pane == nil))
					local pviewed = pfocused or is_visible_tab
					local pwaiting = not pbusy
						and (
							(is_agy and astate == nil and agy ~= nil and agy.state == "waiting")
							or (astate == "waiting_input" and pinfo.busy == true)
							or plan_pending[pid] == true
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

					local raw_title = if is_agy and agy and type(agy.title) == "string" and agy.title ~= ""
						then agy.title
						elseif pinfo.title and pinfo.title ~= "" and pinfo.title ~= SIDEBAR_TITLE then pinfo.title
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
					if is_agy and pwaiting then
						sub = "chờ trả lời"
					elseif pinfo.running and pinfo.running.line and pinfo.running.line ~= "" then
						sub = short_text(pinfo.running.line, 48)
					elseif effective_astate and effective_astate ~= "idle" then
						sub = effective_astate
					end

					if pbusy then
						tab_busy = true
					end
					tab_status = merge_status(tab_status, pstatus)

					table.insert(panes_out, {
						id = pid,
						title = short_utf8(raw_title, 90),
						subtitle = sub,
						program = pinfo.program or "",
						kind = pinfo.kind or "terminal",
						cwd = normalize_cwd_for_host(pinfo.cwd, host_kind),
						focused = pfocused,
						busy = pbusy,
						floating = pinfo.floating == true,
						is_agent = is_agent,
						agent_kind = akind,
						agent_state = effective_astate,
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
					title = short_utf8(tab_title, 90),
					name = t.name,
					cwd = normalize_cwd_for_host(t.cwd, host_kind),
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

local function push_fleet_to_bot(snap: { [string]: any }, force: boolean?)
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

push_snapshot_now = function(cx: WindowCx, force: boolean?)
	if unloading then
		return
	end
	local snap = collect_snapshot(cx)
	push_fleet_to_bot(snap, force)
	if not child or not app_ready then
		return
	end
	if suppress_snapshot_depth > 0 then
		return
	end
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

type HostSwitchInfo = {
	target_id: number,
	target_kind: string,
	switched_empty: boolean,
	before_sids: { [number]: boolean },
	release_suppress: () -> (),
}

local function run_on_host(
	cx: WindowCx,
	want_host_name: string?,
	fn: (WindowCx, HostSwitchInfo) -> (),
	on_abort: (() -> ())?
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
			for _, h in ipairs(hlist) do
				if h.name == want_host_name then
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
			if s.host == target_id then
				if not before_sids[s.id] then
					before_sids[s.id] = true
					before_count += 1
				end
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
			suppress_snapshot_depth = math.max(0, suppress_snapshot_depth - 1)
		end
	end
	if switched_empty then
		suppress_snapshot_depth += 1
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
			push_snapshot_now(tcx, true)
		end
	end
	tern.timer(30, hop)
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
		pcall(refresh_agy_panes, cx)
		push_snapshot_now(cx, true)
		if last_bots_snapshot_msg ~= nil then
			send_msg(last_bots_snapshot_msg)
		end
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
		local is_live = false
		local host_prefix = "local"
		local old_skey = if type(msg.old_skey) == "string" then msg.old_skey else ""
		local old_name = if type(msg.old_name) == "string" then msg.old_name else ""
		if type(sid) == "number" and sid > 0 then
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
		if old_skey ~= "" then
			cx:prompt({
				value = if old_name ~= "" then old_name else nil,
				placeholder = if old_name ~= "" then ("Rename " .. old_name .. "…") else "Rename session…",
				icon = "kanban",
				action = "rename",
			}):next(function(new_name, _err, prompt_cx)
				if new_name ~= nil and prompt_cx then
					local trimmed = string.gsub(new_name, "^%s*(.-)%s*$", "%1")
					if trimmed ~= "" and trimmed ~= old_name then
						if is_live then
							pcall(function()
								prompt_cx.sessions:rename(sid, trimmed)
							end)
						end
						send_msg({
							type = "session_renamed",
							old_skey = old_skey,
							new_skey = host_prefix .. "::" .. trimmed,
							new_name = trimmed,
						})
						if is_live then
							push_snapshot_now(prompt_cx, true)
						end
					end
				end
			end)
		end
	elseif kind == "close_session" then
		local sid = msg.session_id
		if type(sid) == "number" and sid > 0 then
			pcall(function()
				cx.sessions:close(sid)
			end)
			push_snapshot_now(cx, true)
		end
	elseif kind == "new_tab" then
		local sid = msg.session_id
		local with_omp = msg.omp == true
		local live_exists = false
		local live_host_kind: string? = nil
		if type(sid) == "number" and sid > 0 then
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
			local pre_cwd = normalize_cwd_for_host(
				if type(msg.cwd) == "string" then msg.cwd else nil,
				live_host_kind
			) or new_tab_cwd(cx, sid)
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
		elseif type(msg.session_name) == "string" and msg.session_name ~= "" then
			local target_sess_name: string = msg.session_name
			local want_host_name: string? = if type(msg.host_name) == "string" then msg.host_name else nil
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
					push_snapshot_now(fcx, true)
					tern.timer(120, function(scx: WindowCx?)
						if scx and not unloading then
							pcall(push_snapshot_now, scx, true)
						end
					end)
				end
			end

			run_on_host(cx, want_host_name, function(tcx: WindowCx, info: HostSwitchInfo)
				local norm_cwd = normalize_cwd_for_host(want_cwd, info.target_kind)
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
							ignored_transient_sids[aid] = os.clock() + 4.0
							pcall(function()
								tcx.sessions:close(aid)
							end)
						end
					end
				end

				-- Case A: Target session already exists on destination host
				if existing_sid then
					close_transient(auto_sids, existing_sid)
					pcall(function()
						tcx.sessions:switch(existing_sid)
					end)
					pcall(function()
						tcx.layout:new_tab({
							command = if with_omp then "omp" else nil,
							cwd = norm_cwd,
						}, { focus = true })
					end)
					finish(tcx, info.release_suppress)
					return
				end

				-- Case B: Host switch auto-created a fresh default session+tab and we need neither custom cwd nor omp
				if #auto_sids > 0 and norm_cwd == nil and not with_omp then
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

				-- Case C: Create target session (with norm_cwd or omp) and close any auto-created transient session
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
							if
								s.host == info.target_id
								and s.name == target_sess_name
								and not info.before_sids[s.id]
							then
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
					if with_omp then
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
								return scx.layout:new_tab({
									command = "omp",
									cwd = norm_cwd,
								}, { focus = true })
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
							push_snapshot_now(scx, true)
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
			end, clear_inflight)
		end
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
	elseif kind == "bot_create"
		or kind == "bot_toggle_pause"
		or kind == "bot_open_chat"
		or kind == "bot_open_worker"
		or kind == "bot_answer_item"
		or kind == "bot_delete"
		or kind == "bot_request_home_files"
		or kind == "bot_save_home_file"
		or kind == "bot_add_item"
		or kind == "bot_update_item_status"
		or kind == "bot_worker_stop"
		or kind == "bot_worker_release"
		or kind == "bot_auto_create"
		or kind == "bot_auto_update"
		or kind == "bot_auto_toggle"
		or kind == "bot_auto_run_now"
		or kind == "bot_auto_delete"
		or kind == "bot_group_create"
		or kind == "bot_group_post"
		or kind == "bot_connector_toggle"
		or kind == "bot_member_set_allowed"
		or kind == "bot_host_set_enabled"
		or kind == "bot_host_update"
		or kind == "bot_host_update_all"
		or kind == "bot_refresh"
	then
		send_bot_msg(msg)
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
		local cur_title: string? = nil
		local ok_cs, cur_s = pcall(function()
			return cx.sessions:current()
		end)
		if ok_cs and cur_s and type(cur_s.name) == "string" and cur_s.name ~= "" then
			cur_title = cur_s.name
		end
		send_msg({
			type = "init",
			window_key = wkey,
			data_dir = tern.plugin.data,
			theme_dark = is_theme_dark(cx),
			active_pane = cx.session:focused(),
			window_title = cur_title,
		})
	else
		tern.log.warn("sidebar-app spawn failed:", tostring(proc))
	end
end

-- ---------------------------------------------------------------------------
-- TTbot Bridge (`tern-bot bridge-stdio`) & UI Command Executor
-- ---------------------------------------------------------------------------
local function ack_bot_ui(id: string, ok: boolean, pane_id: number?, session_id: number?, output: string?, err_msg: string?)
	send_bot_msg({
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
	if is_windows then
		return "'" .. string.gsub(s, "'", "''") .. "'"
	end
	return "'" .. string.gsub(s, "'", "'\\''") .. "'"
end

local function build_launch_cmd_line(op: { [string]: any }, host_kind: string, cwd: string?): string
	local prog = tostring(op.program or "omp")
	local is_win = (host_kind == "local" and tern.runtime.os == "windows")
		or (type(cwd) == "string" and string.match(cwd, "^[A-Za-z]:") ~= nil)
	local parts: { string } = { prog }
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
				for _, pid in ipairs(tab_all_panes(scx, t.id)) do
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
	local ignored = collect_ignored_panes(scx, nil)
	local out: { number } = {}
	for _, pid in ipairs(collect_session_panes(scx, sess_id)) do
		if not ignored[pid] and not bot_launched_panes[pid] then
			table.insert(out, pid)
		end
	end
	return out
end

local function is_default_shell_pane_info(pinfo: PaneInfo?): boolean
	if not pinfo then
		return false
	end
	if is_ignored_pane_info(pinfo) then
		return false
	end
	if pinfo.kind ~= nil and pinfo.kind ~= "terminal" then
		return false
	end
	if is_ai_agent_pane(pinfo, nil, nil, nil) then
		return false
	end
	if pinfo.running and type(pinfo.running.line) == "string" and pinfo.running.line ~= "" then
		return false
	end
	if pinfo.program == nil or pinfo.program == "" then
		return true
	end
	return is_shell_program(pinfo.program) or is_generic_shell_title(pinfo.title)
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
				push_snapshot_now(fcx, true)
			else
				step(idx + 1)
			end
		end)
	end
	step(1)
end

local function serve_bot_ui_command(cx: WindowCx, cmd: { [string]: any })
	local cmd_id = tostring(cmd.id or "")
	local op = cmd.op
	if type(op) ~= "table" then
		ack_bot_ui(cmd_id, false, nil, nil, nil, "missing op")
		return
	end
	local kind = op.kind
	if kind == "open_bot_chat" or kind == "spawn_worker_pane" then
		local existing_pid = tonumber(op.existing_pane_id)
		if existing_pid then
			local ok_p, pinfo = pcall(function()
				return cx.session:pane(existing_pid)
			end)
			if ok_p and pinfo then
				if op.focus ~= false then
					focus_session_tab_pane(cx, nil, nil, existing_pid)
				end
				ack_bot_ui(cmd_id, true, existing_pid, nil, nil, nil)
				return
			end
		end
		local target_host = if type(op.host) == "string" and op.host ~= "" then op.host else "local"
		local sess_name = tostring(op.session_name or ("bot:" .. tostring(op.bot_slug or "bot")))
		local want_focus = (op.focus ~= false)
		run_on_host(cx, target_host, function(tcx: WindowCx, info: HostSwitchInfo)
			local norm_cwd = normalize_cwd_for_host(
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
						ignored_transient_sids[aid] = os.clock() + 4.0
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
				pcall(function()
					tcx.sessions:switch(target_sid)
				end)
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
							if
								s.host == info.target_id
								and s.name == sess_name
								and not info.before_sids[s.id]
							then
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

			local local_suppressed = false
			local local_released = false
			local function release_local_suppress()
				if local_suppressed and not local_released then
					local_released = true
					suppress_snapshot_depth = math.max(0, suppress_snapshot_depth - 1)
				end
			end
			if created_new_session then
				local_suppressed = true
				suppress_snapshot_depth += 1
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
				local launched_pane: number? = nil
				local cmd_line = build_launch_cmd_line(op, info.target_kind, norm_cwd)
				if
					op.use_tern_native_agent == true
					and type(op.initial_prompt) == "string"
					and op.initial_prompt ~= ""
				then
					local ok_st, pid = pcall(function()
						return scx.agents:start({
							prompt = op.initial_prompt,
							cwd = norm_cwd or "~",
							command = cmd_line,
							how = "tab",
						})
					end)
					if ok_st and type(pid) == "number" then
						launched_pane = pid
					end
				end
				if not launched_pane then
					local ok_nt, pid = pcall(function()
						return scx.layout:new_tab({
							command = cmd_line,
							cwd = norm_cwd,
						}, { focus = want_focus })
					end)
					if ok_nt and type(pid) == "number" then
						launched_pane = pid
					end
				end
				if launched_pane then
					local kept_pane: number = launched_pane
					bot_launched_panes[kept_pane] = true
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
				release_local_suppress()
				info.release_suppress()
				push_snapshot_now(scx, true)
				if created_new_session then
					tern.timer(120, function(fcx: WindowCx?)
						if fcx and not unloading then
							pcall(push_snapshot_now, fcx, true)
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
			else
				launch_and_cleanup(tcx, {})
			end
		end, function()
			ack_bot_ui(cmd_id, false, nil, nil, nil, "host unreachable")
		end)
	elseif kind == "focus_pane" then
		local pid = tonumber(op.pane_id)
		if pid then
			focus_session_tab_pane(cx, nil, nil, pid)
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
				for _, s in ipairs(slist) do
					if s.name == sname and (not hname or hname == "" or host_id_by_name[s.host] == hname) then
						found_sid = s.id
						break
					end
				end
			end
			if found_sid then
				focus_session_tab_pane(cx, found_sid, nil, nil)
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
		if op.use_agent_ask == true then
			sent = pcall(function()
				cx.agents:ask(pid, text)
			end)
		end
		if not sent then
			sent = pcall(function()
				cx:run(pid, text .. "\r")
			end)
		end
		ack_bot_ui(cmd_id, sent, pid, nil, nil, if sent then nil else "send failed")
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

local function handle_bot_bridge_msg(msg: { [string]: any }, cx: WindowCx)
	local kind = msg.type
	if kind == "bots_snapshot" then
		last_bots_snapshot_msg = msg
		send_msg(msg)
	elseif kind == "bot_home_files" then
		send_msg(msg)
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

local function spawn_bot_bridge(cx: WindowCx)
	if bot_child or unloading then
		return
	end
	local exe = resolve_bot_exe()
	if not exe then
		tern.log.info("tern-bot executable not found next to plugin yet")
		return
	end
	local ok_sp, proc = pcall(tern.process.spawn, { exe, "bridge-stdio" }, {
		split = "lines",
		stdout = function(line: string, cb_cx: WindowCx?)
			if not cb_cx or line == "" then
				return
			end
			local ok_d, msg = pcall(tern.json.decode, line)
			if ok_d and type(msg) == "table" then
				local ok_h, err_h = pcall(handle_bot_bridge_msg, msg, cb_cx)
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
						spawn_bot_bridge(tcx)
					end
				end)
			end
		end,
	})
	if ok_sp and proc then
		bot_child = proc
		last_fleet_fp = ""
		local snap = collect_snapshot(cx)
		push_fleet_to_bot(snap, true)
	else
		tern.log.warn("tern-bot bridge spawn failed:", tostring(proc))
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
		pcall(refresh_agy_panes, cx)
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
	spawn_bot_bridge(cx)
	pcall(refresh_agy_panes, cx)
	schedule_plan_sweep()
end)

tern.on("unload", function(_cx: WindowCx?)
	unloading = true
	plan_sweep_started = false
	last_bots_snapshot_msg = nil
	bot_launched_panes = {}
	if push_timer then
		push_timer:cancel()
		push_timer = nil
	end
	if agy_debounce_timer then
		agy_debounce_timer:cancel()
		agy_debounce_timer = nil
	end
	agy_db_handle = nil
	apply_dock_css(false, "left", 340, false)
	if bot_child then
		pcall(function()
			if bot_child then
				bot_child:kill("terminate")
			end
		end)
		bot_child = nil
	end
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
	schedule_agy_refresh(cx)
	schedule_push(cx)
end)

tern.on("agent_state", function(ev: AgentStateEvent, cx: WindowCx)
	if type(ev) == "table" and type(ev.pane) == "number" then
		send_bot_msg({
			type = "tern_event",
			event = "agent_state",
			pane_id = ev.pane,
			state = ev.new,
		})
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
		send_bot_msg({
			type = "tern_event",
			event = "agent_finished",
			pane_id = ev.pane,
			result = ev.result,
		})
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
	tern.on(ev_name, function(ev: any, cx: WindowCx)
		if ev_name == "pane_closed" and type(ev) == "table" and type(ev.pane) == "number" then
			send_bot_msg({
				type = "tern_event",
				event = "pane_closed",
				pane_id = ev.pane,
			})
			bot_launched_panes[ev.pane] = nil
			agy_pane_cache[ev.pane] = nil
			agy_screen_cache[ev.pane] = nil
			pcall(tern.fs.remove, agy_hook_state_path(ev.pane))
		elseif ev_name == "command_finished" and type(ev) == "table" and type(ev.pane) == "number" then
			send_bot_msg({
				type = "tern_event",
				event = "command_finished",
				pane_id = ev.pane,
				status = ev.status,
			})
			if agy_pane_cache[ev.pane] ~= nil then
				agy_pane_cache[ev.pane] = nil
				agy_screen_cache[ev.pane] = nil
				schedule_agy_refresh(cx)
			end
		elseif
			ev_name == "pane_created"
			or ev_name == "command_started"
			or ev_name == "title"
		then
			schedule_agy_refresh(cx)
		end
		schedule_push(cx)
	end)
end

-- Initial timer for hot-reloads after window already started
tern.timer(30, function(cx: WindowCx?)
	if cx and not unloading then
		if not child then
			spawn_companion(cx)
		end
		if not bot_child then
			spawn_bot_bridge(cx)
		end
		pcall(refresh_agy_panes, cx)
		schedule_plan_sweep()
	end
end)
