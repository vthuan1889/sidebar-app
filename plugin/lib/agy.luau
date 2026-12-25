--!strict
-- 2-tier Antigravity CLI (agy) enrichment + plan_pending / waiting_preview sweeper
-- + shared pane/agent classification helpers (no circular module deps).

local M = {}

local SIDEBAR_TITLE = "Kanban"
local OVERVIEW_TITLE = "Tổng quan"
local WAITING_TITLE = "Agent chờ"
local EMPTY_TITLE = "Không có pane"
local PLAN_SWEEP_MAX = 2
local AGY_SCAN_MAX = 4
local AGY_DB_MIN_INTERVAL_MS = 1800
local ACP_UNKNOWN_RESCAN_MS = 10000
local AGY_SCREEN_RESCAN_MS = 1000

M.SIDEBAR_TITLE = SIDEBAR_TITLE
M.OVERVIEW_SESSION = "Kanban Tổng quan"

function M.is_overview_title(title: string?): boolean
	return title == OVERVIEW_TITLE or title == WAITING_TITLE
end

function M.is_empty_title(title: string?): boolean
	return title == EMPTY_TITLE
end

function M.is_ignored_pane_info(p: PaneInfo): boolean
	if p.parked == true or M.is_overview_title(p.title) or M.is_empty_title(p.title) then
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

function M.collect_ignored_panes(cx: WindowCx, plist: { PaneInfo }?): { [number]: boolean }
	local ignored: { [number]: boolean } = {}
	local ok_c, clist = pcall(function()
		return cx.canvas:list()
	end)
	if ok_c and type(clist) == "table" then
		for _, c in ipairs(clist) do
			if
				c.owner == "sidebar2"
				or c.title == SIDEBAR_TITLE
				or M.is_overview_title(c.title)
				or M.is_empty_title(c.title)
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
			if M.is_ignored_pane_info(p) then
				ignored[p.pane] = true
			end
		end
	end
	return ignored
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

function M.tab_all_panes(cx: WindowCx, tab_id: number): { number }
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

function M.normalize_cwd_for_host(cwd: string?, host_kind: string?): string?
	if type(cwd) ~= "string" or cwd == "" then
		return nil
	end
	if host_kind == "remote" and string.sub(cwd, 1, 1) == "\\" and string.sub(cwd, 1, 2) ~= "\\\\" then
		return string.gsub(cwd, "\\", "/")
	end
	return cwd
end

local AGENT_ICONS: { { string } } = {
	{ "opencode", "provider-opencode" },
	{ "omp", "app-omp" },
	{ "agy", "provider-google-antigravity" },
	{ "antigravity", "provider-google-antigravity" },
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

function M.agent_kind_from_text(s: string?): (string?, string?)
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

function M.is_ai_agent_pane(pinfo: PaneInfo, astate: string?, acmd: string?, tab_prog: string?): boolean
	if astate ~= nil or pinfo.kind == "agent" or pinfo.kind == "carly" then
		return true
	end
	local k1 = M.agent_kind_from_text(pinfo.program)
	local k2 = M.agent_kind_from_text(acmd)
	local k3 = M.agent_kind_from_text(tab_prog)
	if k1 or k2 or k3 then
		return true
	end
	if pinfo.running then
		local k4 = M.agent_kind_from_text(pinfo.running.line)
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

function M.strip_leading_title_icon(s: string): string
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

function M.trim_text(s: string): string
	return (string.gsub(s, "^%s*(.-)%s*$", "%1"))
end

function M.starts_with(s: string, prefix: string): boolean
	return string.sub(s, 1, #prefix) == prefix
end

function M.is_agy_kind(k: string?): boolean
	return k == "agy" or k == "antigravity"
end

function M.is_other_agent_kind(k: string?): boolean
	return k ~= nil and not M.is_agy_kind(k)
end

function M.is_exact_agy_agent_title(s: string?): boolean
	if not s or s == "" then
		return false
	end
	local cleaned = M.trim_text(M.strip_leading_title_icon(s))
	if cleaned == "" then
		return false
	end
	local lower = string.lower(cleaned)
	if
		lower == "agy"
		or lower == "agy.exe"
		or lower == "antigravity"
		or lower == "antigravity cli"
		or lower == "antigravity-acp"
	then
		return true
	end
	return M.starts_with(lower, "agy ·")
		or M.starts_with(lower, "agy - ")
		or M.starts_with(lower, "agy: ")
		or M.starts_with(lower, "agy:")
		or M.starts_with(lower, "antigravity ·")
		or M.starts_with(lower, "antigravity - ")
		or M.starts_with(lower, "antigravity: ")
end

function M.short_text(s: string?, max_len: number): string
	if not s or s == "" then
		return ""
	end
	local clean = string.gsub(s, "[\r\n\t]+", " ")
	if #clean <= max_len then
		return clean
	end
	return string.sub(clean, 1, max_len - 1) .. "…"
end

function M.short_utf8(s: string, max_chars: number): string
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

function M.resolve_pane_icon(
	pinfo: PaneInfo,
	is_agent: boolean,
	acmd: string?,
	tab_prog: string?,
	surf_title: string?
): (string, string?)
	if is_agent then
		local k, ic = M.agent_kind_from_text(acmd)
		if not ic then
			k, ic = M.agent_kind_from_text(pinfo.running and pinfo.running.line)
		end
		if not ic then
			k, ic = M.agent_kind_from_text(pinfo.program)
		end
		if not ic then
			k, ic = M.agent_kind_from_text(tab_prog)
		end
		if not ic then
			k, ic = M.agent_kind_from_text(pinfo.last and pinfo.last.line)
		end
		if not ic and surf_title and surf_title ~= "" then
			if M.is_exact_agy_agent_title(surf_title) then
				k, ic = "agy", "provider-google-antigravity"
			else
				k, ic = M.agent_kind_from_text(surf_title)
			end
		end
		if not ic then
			k, ic = M.agent_kind_from_text(pinfo.title)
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

function M.is_shell_program(prog: string?): boolean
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

function M.is_generic_shell_title(title: string?): boolean
	if not title then
		return true
	end
	local trimmed = M.trim_text(title)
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

local function is_generic_agy_acp_title(title: string?, cwd: string?): boolean
	if not title then
		return true
	end
	local cleaned = M.trim_text(M.strip_leading_title_icon(title))
	if
		cleaned == ""
		or cleaned == SIDEBAR_TITLE
		or M.is_overview_title(cleaned)
		or M.is_empty_title(cleaned)
		or M.is_generic_shell_title(cleaned)
		or M.is_exact_agy_agent_title(cleaned)
	then
		return true
	end
	local lower = string.lower(cleaned)
	if
		lower == "tern"
		or lower == "tern.exe"
		or lower == "tern acp"
		or lower == "acp"
		or lower == "bash"
		or lower == "zsh"
		or lower == "fish"
		or lower == "sh"
		or lower == "nu"
		or lower == "nu.exe"
		or lower == "agent"
		or lower == "terminal"
		or M.starts_with(lower, "tern acp")
		or M.starts_with(lower, "tern.exe")
	then
		return true
	end
	if
		string.match(cleaned, "^[A-Za-z]:[/\\]") ~= nil
		or string.match(cleaned, "^~[/\\]") ~= nil
		or (#lower >= 32 and string.match(lower, "^[0-9a-f%-]+$") ~= nil)
	then
		return true
	end
	if cwd and cwd ~= "" then
		local norm_t = normalize_fs_path(cleaned)
		local norm_c = normalize_fs_path(cwd)
		if norm_t and norm_c and norm_t == norm_c then
			return true
		end
		local base_dir = path_basename(cwd)
		if base_dir and lower == string.lower(base_dir) then
			return true
		end
	end
	return false
end

function M.pick_live_non_generic_title(p_title: string?, t_title: string?, cwd: string?): string?
	if p_title and not is_generic_agy_acp_title(p_title, cwd) then
		local cleaned = M.trim_text(M.strip_leading_title_icon(p_title))
		if cleaned ~= "" then
			return cleaned
		end
	end
	if t_title and not is_generic_agy_acp_title(t_title, cwd) then
		local cleaned = M.trim_text(M.strip_leading_title_icon(t_title))
		if cleaned ~= "" then
			return cleaned
		end
	end
	return nil
end

-- ---------------------------------------------------------------------------
-- Runtime caches
-- ---------------------------------------------------------------------------
type AgyState = "working" | "waiting" | "idle"

type WaitingPreview = {
	kind: string?,
	prompt: string?,
	options: { string }?,
}

type AgyPaneMeta = {
	is_agy: boolean,
	is_acp: boolean?,
	conversation_id: string?,
	title: string?,
	state: AgyState?,
	waiting_kind: string?,
	waiting_prompt: string?,
	waiting_options: { string }?,
	source: string?,
	updated_at: number,
}

type AcpSurfaceInfo = {
	surface_title: string?,
	agent_kind: string?,
	is_agy: boolean,
	is_empty_welcome: boolean,
	prompt_snippet: string?,
	has_messages: boolean,
	scanned_at: number,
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
	screen_state: AgyState?,
	waiting_kind: string?,
	waiting_prompt: string?,
	waiting_options: { string }?,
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
local acp_surface_cache: { [number]: AcpSurfaceInfo } = {}
local acp_last_good_title: { [number]: string } = {}
local agy_db_rows: { AgyDbRow } = {}
local agy_db_by_id: { [string]: AgyDbRow } = {}
local agy_fts_cache: { [string]: AgyFtsEntry } = {}
local agy_db_handle: Database? = nil
local agy_db_inflight = false
local agy_fts_inflight = false
local agy_last_db_query_ms = 0
local agy_scan_cursor = 0
local acp_scan_cursor = 0
local agy_debounce_timer: TimerHandle? = nil
local agy_sessions_dir_ready = false
local last_synced_agy_session: { [number]: string } = {}

local plan_pending: { [number]: boolean } = {}
local waiting_preview: { [number]: WaitingPreview } = {}
local plan_cursor = 0
local unloading = false
local on_dirty_cb: ((WindowCx) -> ())? = nil

function M.init(on_dirty: (WindowCx) -> ())
	unloading = false
	on_dirty_cb = on_dirty
end

local function notify_dirty(cx: WindowCx)
	if not unloading and on_dirty_cb then
		on_dirty_cb(cx)
	end
end

function M.get_pane_meta(pid: number): AgyPaneMeta?
	return agy_pane_cache[pid]
end

function M.get_acp_surface(pid: number): AcpSurfaceInfo?
	return acp_surface_cache[pid]
end

function M.get_acp_title(pid: number): string?
	return acp_last_good_title[pid]
end

function M.set_acp_title(pid: number, title: string)
	acp_last_good_title[pid] = title
end

function M.is_plan_pending(pid: number): boolean
	return plan_pending[pid] == true
end

function M.get_waiting_preview(pid: number): WaitingPreview?
	return waiting_preview[pid]
end

function M.clear_waiting_preview(pid: number)
	waiting_preview[pid] = nil
end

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

local function agy_sessions_dir(): string
	return tern.plugin.data .. "/agy-sessions"
end

local function agy_session_state_path(pid: number): string
	return agy_sessions_dir() .. "/" .. tostring(pid) .. ".json"
end

local function agy_pending_restore_path(pid: number): string
	return tern.plugin.data .. "/agy-restore-pending/" .. tostring(pid) .. ".json"
end

local function has_active_agy_pending_restore(pid: number): boolean
	local path = agy_pending_restore_path(pid)
	local ok_ex, exists = pcall(tern.fs.exists, path)
	if not ok_ex or not exists then
		return false
	end
	local ok_r, raw = pcall(tern.fs.read, path, 8192)
	if not ok_r or type(raw) ~= "string" or raw == "" then
		return false
	end
	local ok_d, parsed = pcall(tern.json.decode, raw)
	if not ok_d or type(parsed) ~= "table" then
		return false
	end
	local exp = tonumber((parsed :: { [string]: any }).expires_at)
	return exp ~= nil and exp >= os.time()
end

local function read_json_table_file(path: string, max_bytes: number): { [string]: any }?
	local ok_ex, exists = pcall(tern.fs.exists, path)
	if not ok_ex or not exists then
		return nil
	end
	local ok_r, content = pcall(tern.fs.read, path, max_bytes)
	if not ok_r or type(content) ~= "string" or content == "" then
		return nil
	end
	local ok_dec, parsed = pcall(tern.json.decode, content)
	if ok_dec and type(parsed) == "table" then
		return parsed :: { [string]: any }
	end
	return nil
end

local function sync_agy_sessions_from_cache(
	live_panes: { [number]: PaneInfo },
	host_kind_by_pane: { [number]: string }
)
	for pid, meta in pairs(agy_pane_cache) do
		if
			(host_kind_by_pane[pid] or "local") == "local"
			and meta.is_agy == true
			and type(meta.conversation_id) == "string"
			and #meta.conversation_id >= 8
			and last_synced_agy_session[pid] ~= meta.conversation_id
		then
			local cid: string = meta.conversation_id :: string
			if not agy_sessions_dir_ready then
				pcall(tern.fs.mkdir, agy_sessions_dir())
				agy_sessions_dir_ready = true
			end
			local spath = agy_session_state_path(pid)
			local existing = read_json_table_file(spath, 16384)
			local can_write = true
			if
				existing
				and existing.active ~= false
				and (existing.source == "hook" or existing.source == "shim" or existing.source == "shim_restore")
				and type(existing.conversation_id) == "string"
				and existing.conversation_id ~= cid
			then
				can_write = (meta.source == "hook" or meta.source == "acp_cid" or meta.source == "acp_osc")
			end
			if can_write then
				local pinfo = live_panes[pid]
				local out_source = meta.source or "window"
				local out_title: string? = if type(meta.title) == "string" and meta.title ~= ""
					then meta.title
					else nil
				if existing and existing.conversation_id == cid and existing.active ~= false then
					if existing.source == "hook" or existing.source == "shim" or existing.source == "shim_restore" then
						if out_source ~= "hook" and out_source ~= "acp_cid" and out_source ~= "acp_osc" then
							out_source = existing.source
						end
					end
					if not out_title and type(existing.title) == "string" and existing.title ~= "" then
						out_title = existing.title
					end
				end
				local rec: { [string]: any } = {
					pane = pid,
					conversation_id = cid,
					source = out_source,
					active = true,
					updated_ms = os.time() * 1000,
				}
				if out_title then
					rec.title = out_title
				end
				if pinfo and type(pinfo.cwd) == "string" and pinfo.cwd ~= "" then
					rec.cwd = pinfo.cwd
				end
				local ok_enc, enc = pcall(tern.json.encode, rec)
				if ok_enc and type(enc) == "string" then
					local ok_w = pcall(tern.fs.write, spath, enc)
					if ok_w then
						last_synced_agy_session[pid] = cid
					end
				end
			end
		end
	end
end

local function extract_agy_session_id_from_str(s: string?): string?
	if not s or s == "" then
		return nil
	end
	local id = string.match(s, "[Aa][Gg][Yy]:([A-Za-z0-9_%-]+)")
		or string.match(s, "%-%-resume[=%s]+[\"']?([A-Za-z0-9_%-]+)[\"']?")
		or string.match(s, "%-%-conversation[=%s]+[\"']?([A-Za-z0-9_%-]+)[\"']?")
		or string.match(s, "%-%-session[=%s]+[\"']?([A-Za-z0-9_%-]+)[\"']?")
	if id and #id >= 8 and not M.starts_with(id, "-") then
		return id
	end
	return nil
end

local function extract_agy_session_id(s1: string?, s2: string?, s3: string?, s4: string?, s5: string?): string?
	return extract_agy_session_id_from_str(s1)
		or extract_agy_session_id_from_str(s2)
		or extract_agy_session_id_from_str(s3)
		or extract_agy_session_id_from_str(s4)
		or extract_agy_session_id_from_str(s5)
end

local function clean_prompt_fallback(text: string?): string?
	if not text or text == "" then
		return nil
	end
	local first_line: string? = nil
	for line in string.gmatch(text, "[^\r\n]+") do
		local t = M.trim_text(line)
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
		first_line = M.trim_text(after_slash)
	end
	if first_line == "" then
		return nil
	end
	return M.short_utf8(first_line, 64)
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
							local joined = M.trim_text(table.concat(out))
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
	if not conv_id or conv_id == "" or not string.match(conv_id, "^[A-Za-z0-9_%-]+$") then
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
	return read_json_table_file(agy_hook_state_path(pid), 8192)
end

local function is_agy_chrome_line(trimmed: string): boolean
	if trimmed == "" then
		return true
	end
	if string.find(trimmed, "^[\226\148-\150\128-\191%s]+$") then
		return true
	end
	if M.starts_with(trimmed, "\226\148\131") then
		return true
	end
	return string.find(trimmed, "Antigravity CLI", 1, true) ~= nil
		or string.find(trimmed, "Google AI", 1, true) ~= nil
		or string.find(trimmed, "Orchestrator", 1, true) ~= nil
		or string.find(trimmed, "esc to cancel", 1, true) ~= nil
		or string.find(trimmed, "esc to dismiss", 1, true) ~= nil
		or string.find(trimmed, "? for shortcuts", 1, true) ~= nil
		or string.find(trimmed, "Press ? to see keyboard shortcuts", 1, true) ~= nil
		or string.find(trimmed, "Tip:", 1, true) ~= nil
		or M.starts_with(trimmed, "Introducing ")
		or M.starts_with(trimmed, "Accept-edits mode:")
		or M.starts_with(trimmed, "Auto mode:")
		or M.starts_with(trimmed, "Plan mode:")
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
	return string.find(lower, "·", 1, true) ~= nil and (
		string.find(lower, "plan ·", 1, true) ~= nil
		or string.find(lower, "auto ·", 1, true) ~= nil
		or string.find(lower, "accept edits ·", 1, true) ~= nil
		or string.find(lower, "accept-edits ·", 1, true) ~= nil
		or string.find(lower, "needs you", 1, true) ~= nil
		or string.find(lower, "alt+[ agents", 1, true) ~= nil
		or string.find(lower, "· /tasks", 1, true) ~= nil
		or string.match(lower, "·%s*[x]?high%s*$") ~= nil
		or string.match(lower, "·%s*medium%s*$") ~= nil
		or string.match(lower, "·%s*low%s*$") ~= nil
		or string.match(lower, "·%s*max%s*$") ~= nil
	)
end

local function has_agy_needs_you_footer(line: string): boolean
	local lower = string.lower(line)
	return string.match(lower, "%d+%s+needs%s+you") ~= nil
		or (string.find(line, "\226\154\145", 1, true) ~= nil and string.find(lower, "needs you", 1, true) ~= nil)
end

local function is_agy_bg_task_line(line: string): boolean
	local lower = string.lower(line)
	if string.find(lower, "waiting for subagents", 1, true) ~= nil then
		return true
	end
	local n = tonumber(string.match(lower, "waiting for (%d+) background task") or "")
	return n ~= nil and n > 0
end

local function inspect_agy_screen(cx: WindowCx, pid: number): AgyScreenInfo
	local out: AgyScreenInfo = {
		is_agy = false,
		screen_state = nil,
		waiting_kind = nil,
		waiting_prompt = nil,
		waiting_options = nil,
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
		local trimmed = M.trim_text(line)
		if trimmed ~= "" then
			table.insert(non_empty, { idx = idx, text = trimmed })
		end
	end

	local footer_non_empty_idx: number? = nil
	local bottom_start = math.max(1, #non_empty - 7)
	for k = #non_empty, bottom_start, -1 do
		local txt = non_empty[k].text
		local has_markers = has_agy_footer_markers(txt)
		if has_agy_needs_you_footer(txt) and (has_markers or out.is_agy) then
			out.is_agy = true
			out.screen_state = "waiting"
			footer_non_empty_idx = k
			break
		elseif string.find(txt, "esc to cancel", 1, true) and has_markers then
			out.is_agy = true
			out.screen_state = "working"
			footer_non_empty_idx = k
			break
		elseif string.find(txt, "? for shortcuts", 1, true) and has_markers then
			out.is_agy = true
			local bg_running = false
			for j = k - 1, math.max(1, k - 3), -1 do
				if is_agy_bg_task_line(non_empty[j].text) then
					bg_running = true
					break
				end
			end
			out.screen_state = if bg_running then "working" else "idle"
			footer_non_empty_idx = k
			break
		end
	end
	if not out.is_agy then
		return out
	end

	local modal_end = if footer_non_empty_idx then (footer_non_empty_idx - 1) else #non_empty
	local modal_start = math.max(1, modal_end - 26)
	local q_hint_pos: number? = nil
	local q_header_pos: number? = nil
	local q_prompt: string? = nil

	for k = modal_end, modal_start, -1 do
		local txt = non_empty[k].text
		local lower = string.lower(txt)
		if not q_hint_pos and string.find(lower, "navigate", 1, true) and string.find(lower, "enter select", 1, true) then
			q_hint_pos = k
		end
		local q_num, q_rest = string.match(txt, "^Question%s+(%d+/%d+):%s*(.+)$")
		if q_num and q_rest and q_rest ~= "" then
			q_header_pos = k
			q_prompt = M.short_utf8("(" .. q_num .. ") " .. M.trim_text(q_rest), 260)
			break
		end
		local q_single = string.match(txt, "^Question:%s*(.+)$")
		if q_single and q_single ~= "" then
			q_header_pos = k
			q_prompt = M.short_utf8(M.trim_text(q_single), 260)
			break
		end
	end

	if q_header_pos ~= nil or q_hint_pos ~= nil then
		out.screen_state = "waiting"
		out.waiting_kind = "question"
		out.waiting_prompt = q_prompt
		local opt_start = if q_header_pos then (q_header_pos + 1) else math.max(modal_start, (q_hint_pos :: number) - 10)
		local opt_end = if q_hint_pos then (q_hint_pos - 1) else modal_end
		local opts: { string } = {}
		for k = opt_start, opt_end do
			local opt_body = string.match(non_empty[k].text, "^>?%s*%d+%.%s+(.+)$")
			if opt_body then
				local clean_opt = M.trim_text(opt_body)
				local lower_opt = string.lower(clean_opt)
				if clean_opt ~= "" and lower_opt ~= "write-in..." and lower_opt ~= "write-in…" then
					table.insert(opts, M.short_utf8(clean_opt, 120))
					if #opts >= 8 then
						break
					end
				end
			end
		end
		if #opts > 0 then
			out.waiting_options = opts
		end
	else
		local perm_start = math.max(1, modal_end - 17)
		local has_allow = false
		local has_deny = false
		local has_perm_cue = false
		local perm_opts: { string } = {}
		local perm_prompt: string? = nil

		for k = perm_start, modal_end do
			local txt = non_empty[k].text
			local lower = string.lower(txt)
			if
				string.find(lower, "allow once", 1, true)
				or string.find(lower, "always allow", 1, true)
				or string.find(lower, "allow for this session", 1, true)
				or string.match(lower, "^>?%s*%d+%.%s*allow") ~= nil
			then
				has_allow = true
			end
			if
				string.find(lower, "deny", 1, true)
				or string.find(lower, "reject", 1, true)
				or string.match(lower, "^>?%s*%d+%.%s*deny") ~= nil
			then
				has_deny = true
			end
			if
				string.find(lower, "esc to deny", 1, true)
				or string.find(lower, "esc deny", 1, true)
				or string.find(lower, "allow / deny", 1, true)
				or string.find(lower, "permission", 1, true)
			then
				has_perm_cue = true
			end
			local opt_body = string.match(txt, "^>?%s*%d+%.%s+(.+)$")
			if opt_body then
				local clean_opt = M.trim_text(opt_body)
				if clean_opt ~= "" and #perm_opts < 8 then
					table.insert(perm_opts, M.short_utf8(clean_opt, 120))
				end
			elseif
				not perm_prompt
				and not is_agy_chrome_line(txt)
				and not string.find(lower, "enter select", 1, true)
				and not string.find(lower, "navigate", 1, true)
				and string.find(txt, "\226\148\128\226\148\128\226\148\128\226\148\128", 1, true) == nil
			then
				perm_prompt = M.short_utf8(txt, 260)
			end
		end

		if (has_allow and has_deny) or (out.screen_state == "waiting" and (has_allow or has_perm_cue)) then
			out.screen_state = "waiting"
			out.waiting_kind = "permission"
			out.waiting_prompt = perm_prompt
			if #perm_opts > 0 then
				out.waiting_options = perm_opts
			end
		elseif out.screen_state == "waiting" then
			out.waiting_kind = "question"
		end
	end

	local rule_indices: { number } = {}
	for _, entry in ipairs(non_empty) do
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
		local trimmed = M.trim_text(tostring(lines[i] or ""))
		if trimmed ~= "" then
			local p = string.match(trimmed, "^>%s+(.+)$")
			if p and p ~= "" and not is_agy_chrome_line(p) then
				if not prompt_line then
					prompt_line = p
				end
			elseif not body_snippet and not is_agy_chrome_line(trimmed) then
				local plain = string.gsub(trimmed, "^[^%w/]+", "")
				if #plain >= 16 and not string.match(plain, "^[TD]:[/\\]") and not string.match(plain, "^/") then
					body_snippet = trimmed
				end
			end
		end
	end

	out.prompt_snippet = prompt_line or body_snippet
	if has_banner and not prompt_line and not body_snippet and out.screen_state ~= "waiting" then
		out.is_empty_welcome = true
	end
	return out
end

local function is_acp_chrome_line(trimmed: string): boolean
	if is_agy_chrome_line(trimmed) then
		return true
	end
	local lower = string.lower(trimmed)
	return lower == "antigravity"
		or lower == "new session"
		or lower == "sessions"
		or lower == "ask anything"
		or lower == "type a message"
		or lower == "send a message"
		or M.starts_with(lower, "ask anything")
		or M.starts_with(lower, "type a message")
		or M.starts_with(lower, "enter to send")
		or M.starts_with(lower, "shift+enter")
end

local function push_non_empty_text(out: { string }, seen: { [string]: boolean }, raw: any, limit: number)
	if #out >= limit or type(raw) ~= "string" then
		return
	end
	local t = M.trim_text(raw)
	if t ~= "" and not seen[t] then
		seen[t] = true
		table.insert(out, t)
	end
end

local function collect_tsp_node_texts(node: any, out: { string }, seen: { [string]: boolean }, depth: number, limit: number)
	if type(node) ~= "table" or depth > 8 or #out >= limit then
		return
	end
	local p = node.p
	if type(p) == "table" then
		local props = p :: { [string]: any }
		push_non_empty_text(out, seen, props.head, limit)
		push_non_empty_text(out, seen, props.title, limit)
		push_non_empty_text(out, seen, props.label, limit)
		push_non_empty_text(out, seen, props.text, limit)
		push_non_empty_text(out, seen, props.t, limit)
		push_non_empty_text(out, seen, props.value, limit)
		push_non_empty_text(out, seen, props.placeholder, limit)
		push_non_empty_text(out, seen, props.meta, limit)
		if type(props.spans) == "table" then
			local parts: { string } = {}
			for _, sp in ipairs(props.spans :: { any }) do
				if type(sp) == "string" then
					table.insert(parts, sp)
				elseif type(sp) == "table" then
					local sp_tbl = sp :: { [string]: any }
					if type(sp_tbl.t) == "string" then
						table.insert(parts, sp_tbl.t)
					elseif type(sp_tbl.text) == "string" then
						table.insert(parts, sp_tbl.text)
					end
				end
			end
			if #parts > 0 then
				push_non_empty_text(out, seen, table.concat(parts), limit)
			end
		end
	end
	local children = node.c
	if type(children) == "table" then
		for _, child_node in ipairs(children :: { any }) do
			if #out >= limit then
				break
			end
			collect_tsp_node_texts(child_node, out, seen, depth + 1, limit)
		end
	end
end

local function has_antigravity_marker(t: string): boolean
	return M.is_exact_agy_agent_title(t) or string.find(string.lower(t), "antigravity", 1, true) ~= nil
end

type AcpWalkState = {
	visited: number,
	has_messages: boolean,
	user_prompt: string?,
	body_snippet: string?,
	saw_agy_chrome: boolean,
}

local function walk_acp_main_node(node: any, depth: number, state: AcpWalkState)
	if state.visited >= 80 or depth > 8 or type(node) ~= "table" then
		return
	end
	state.visited += 1
	local k = if type(node.k) == "string" then node.k else ""
	local p = if type(node.p) == "table" then (node.p :: { [string]: any }) else nil
	local chat_part = if p and type(p.chatPart) == "string"
		then p.chatPart
		elseif p and type(p.role) == "string" then p.role
		else nil
	local is_user = (k == "omp.user") or (chat_part == "user")
	local is_assistant = (k == "omp.assistant") or (chat_part == "assistant")

	if is_user or is_assistant then
		local texts: { string } = {}
		local seen: { [string]: boolean } = {}
		collect_tsp_node_texts(node, texts, seen, 0, 12)
		for _, txt in ipairs(texts) do
			if txt ~= "" then
				state.has_messages = true
				if
					not is_acp_chrome_line(txt)
					and string.match(txt, "^[A-Za-z]:[/\\]") == nil
					and string.match(txt, "^~[/\\]") == nil
				then
					if is_user and not state.user_prompt then
						state.user_prompt = txt
					elseif not state.body_snippet and #txt >= 6 then
						state.body_snippet = txt
					end
				end
			end
		end
		return
	end

	if not state.saw_agy_chrome and p then
		for _, key in ipairs({ "head", "title", "label", "text", "t", "meta", "value" }) do
			local raw = p[key]
			if type(raw) == "string" and has_antigravity_marker(raw) then
				state.saw_agy_chrome = true
				break
			end
		end
	end

	if type(node.c) == "table" then
		for _, child_node in ipairs(node.c :: { any }) do
			if state.visited >= 80 then
				break
			end
			walk_acp_main_node(child_node, depth + 1, state)
		end
	end
end

local function inspect_acp_surface(cx: WindowCx, pid: number, na: AgentBlock?): AcpSurfaceInfo
	local out: AcpSurfaceInfo = {
		surface_title = nil,
		agent_kind = nil,
		is_agy = false,
		is_empty_welcome = false,
		prompt_snippet = nil,
		has_messages = false,
		scanned_at = tern.now(),
	}
	local ok_s, surf = pcall(function()
		return cx.session:surface(pid, { depth = 4, nodes = 80 })
	end)
	if ok_s and type(surf) == "table" then
		local surf_tbl = surf :: { [string]: any }
		local surf_meta = surf_tbl.surface
		if type(surf_meta) == "table" then
			local meta_tbl = surf_meta :: { [string]: any }
			if type(meta_tbl.title) == "string" and meta_tbl.title ~= "" then
				out.surface_title = meta_tbl.title
				if has_antigravity_marker(meta_tbl.title) then
					out.agent_kind = "agy"
					out.is_agy = true
				end
			end
			if out.agent_kind == nil and type(meta_tbl.id) == "string" then
				local id_k = M.agent_kind_from_text(meta_tbl.id)
				if M.is_agy_kind(id_k) then
					out.agent_kind = "agy"
					out.is_agy = true
				elseif id_k and id_k ~= "omp" then
					out.agent_kind = id_k
				end
			end
		end
		if type(surf_tbl.dock) == "table" then
			local dock_texts: { string } = {}
			local dock_seen: { [string]: boolean } = {}
			collect_tsp_node_texts(surf_tbl.dock, dock_texts, dock_seen, 0, 24)
			for _, txt in ipairs(dock_texts) do
				if is_agy_text(txt) or string.find(string.lower(txt), "antigravity", 1, true) ~= nil then
					out.agent_kind = "agy"
					out.is_agy = true
					break
				end
			end
		end
		if type(surf_tbl.main) == "table" then
			local walk_state: AcpWalkState = {
				visited = 0,
				has_messages = false,
				user_prompt = nil,
				body_snippet = nil,
				saw_agy_chrome = false,
			}
			walk_acp_main_node(surf_tbl.main, 0, walk_state)
			if walk_state.has_messages then
				out.has_messages = true
			end
			if walk_state.saw_agy_chrome and out.agent_kind == nil then
				out.agent_kind = "agy"
				out.is_agy = true
			end
			if walk_state.user_prompt or walk_state.body_snippet then
				out.prompt_snippet = clean_prompt_fallback(walk_state.user_prompt or walk_state.body_snippet)
			end
		end
	end

	if na and type(na.last_message) == "string" and na.last_message ~= "" then
		out.has_messages = true
		if not out.prompt_snippet then
			out.prompt_snippet = clean_prompt_fallback(na.last_message)
		end
	end

	if not out.prompt_snippet and (not out.has_messages or out.agent_kind == nil) then
		local ok_r, res = pcall(function()
			return cx.session:read(pid, { lines = 30, scrollback = true })
		end)
		if ok_r and type(res) == "table" and type((res :: any).lines) == "table" then
			local prompt_line: string? = nil
			local body_snippet: string? = nil
			for _, raw_line in ipairs((res :: any).lines :: { string }) do
				local trimmed = M.trim_text(tostring(raw_line or ""))
				if trimmed ~= "" then
					if out.agent_kind == nil and has_antigravity_marker(trimmed) then
						out.agent_kind = "agy"
						out.is_agy = true
					end
					local p = string.match(trimmed, "^>%s+(.+)$")
					if p and M.trim_text(p) ~= "" then
						out.has_messages = true
						if not prompt_line then
							prompt_line = M.trim_text(p)
						end
					elseif not body_snippet and not is_acp_chrome_line(trimmed) then
						local plain = string.gsub(trimmed, "^[^%w/]+", "")
						if #plain >= 16 and not string.match(plain, "^[A-Za-z]:[/\\]") and not string.match(plain, "^/") then
							body_snippet = trimmed
							out.has_messages = true
						end
					end
				end
			end
			if not out.prompt_snippet and (prompt_line or body_snippet) then
				out.prompt_snippet = clean_prompt_fallback(prompt_line or body_snippet)
			end
		end
	end

	out.is_empty_welcome = (not out.has_messages) and (out.prompt_snippet == nil)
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

local function extract_hook_options(raw: any): { string }?
	if type(raw) ~= "table" then
		return nil
	end
	local out: { string } = {}
	for _, item in ipairs(raw :: { any }) do
		if type(item) == "string" then
			local trimmed = M.trim_text(item)
			if trimmed ~= "" then
				table.insert(out, M.short_utf8(trimmed, 120))
				if #out >= 8 then
					break
				end
			end
		end
	end
	return if #out == 0 then nil else out
end

local function options_equal(a: { string }?, b: { string }?): boolean
	if a == nil and b == nil then
		return true
	end
	if a == nil or b == nil or #a ~= #b then
		return false
	end
	for i = 1, #a do
		if a[i] ~= b[i] then
			return false
		end
	end
	return true
end

local function resolve_agy_cache_from_inputs(
	live_panes: { [number]: PaneInfo },
	host_kind_by_pane: { [number]: string },
	hook_by_pane: { [number]: { [string]: any } },
	native_agent_by_pane: { [number]: AgentBlock },
	tab_by_id: { [number]: TabInfo }
): (boolean, { string })
	local next_cache: { [number]: AgyPaneMeta } = {}
	local claimed_convs: { [string]: boolean } = {}
	local cwd_groups: { [string]: { any } } = {}
	local missing_fts_ids: { string } = {}
	local seen_fts_id: { [string]: boolean } = {}

	for pid, pinfo in pairs(live_panes) do
		local na = native_agent_by_pane[pid]
		local na_active = (na ~= nil and na.state ~= "exited")
		if pinfo.at_prompt == true and M.is_shell_program(pinfo.program) and not na_active then
			continue
		end
		local hkind = host_kind_by_pane[pid] or "local"
		local tab_info = if type(pinfo.tab) == "number" then tab_by_id[pinfo.tab] else nil
		local t_title = if tab_info and (tab_info.pane == pid or tab_info.panes <= 1) then tab_info.title else nil
		local tab_prog = if tab_info and (tab_info.pane == pid or tab_info.panes <= 1) and tab_info.program ~= "tern.canvas"
			then tab_info.program
			else nil
		local acmd = if na_active and na and type(na.command) == "string" and na.command ~= "" then na.command else nil
		local run_line = if pinfo.running and type(pinfo.running.line) == "string" then pinfo.running.line else nil
		local surf = acp_surface_cache[pid]
		local scr = agy_screen_cache[pid]
		local hook = hook_by_pane[pid]

		local ak_cmd = M.agent_kind_from_text(acmd)
		local ak_run = M.agent_kind_from_text(run_line)
		local ak_prog = M.agent_kind_from_text(pinfo.program)
		local ak_tprog = M.agent_kind_from_text(tab_prog)
		local ak_surf = if surf then surf.agent_kind else nil
		local other_agent = pinfo.kind == "carly"
			or M.is_other_agent_kind(ak_cmd)
			or M.is_other_agent_kind(ak_run)
			or M.is_other_agent_kind(ak_prog)
			or M.is_other_agent_kind(ak_tprog)
			or M.is_other_agent_kind(ak_surf)
		if other_agent then
			continue
		end

		local is_acp_pane = na_active or (pinfo.kind == "agent")
		local is_agy = M.is_agy_kind(ak_cmd)
			or M.is_agy_kind(ak_run)
			or M.is_agy_kind(ak_prog)
			or M.is_agy_kind(ak_tprog)
			or M.is_agy_kind(ak_surf)
			or (surf ~= nil and surf.is_agy)
			or (scr ~= nil and scr.is_agy)
			or (hook ~= nil)
			or (is_acp_pane and (M.is_exact_agy_agent_title(pinfo.title) or M.is_exact_agy_agent_title(t_title)))

		if is_agy and is_acp_pane then
			local acp_st: AgyState = "idle"
			local hook_st = if hook and type(hook.state) == "string" then hook.state else nil
			if hook_st == "waiting" then
				acp_st = "waiting"
			elseif hook_st == "working" then
				acp_st = "working"
			elseif na_active and na and na.state == "working" then
				acp_st = "working"
			elseif hook_st == "idle" then
				-- Hook Stop is authoritative; Tern's native agent state can stay waiting_input after agy finishes.
				acp_st = "idle"
			elseif hook == nil and scr and scr.screen_state ~= nil then
				-- Without a hook file (remote hosts), the TUI footer/prompt shows real state while native state can stay waiting_input.
				acp_st = scr.screen_state
			elseif na_active and na and na.state == "waiting_input" then
				acp_st = "waiting"
			end
			local acp_wkind: string? = nil
			local acp_wprompt: string? = nil
			local acp_woptions: { string }? = nil
			if acp_st == "waiting" then
				if hook and hook.state == "waiting" then
					acp_wkind = if type(hook.waiting_kind) == "string" and hook.waiting_kind ~= "" then hook.waiting_kind else "question"
					acp_wprompt = if type(hook.waiting_prompt) == "string" and hook.waiting_prompt ~= "" then hook.waiting_prompt else nil
					acp_woptions = extract_hook_options(hook.waiting_options)
				elseif scr and scr.screen_state == "waiting" then
					acp_wkind = if type(scr.waiting_kind) == "string" and scr.waiting_kind ~= "" then scr.waiting_kind else "question"
					acp_wprompt = if type(scr.waiting_prompt) == "string" and scr.waiting_prompt ~= "" then scr.waiting_prompt else nil
					acp_woptions = scr.waiting_options
				else
					acp_wkind = "waiting_input"
				end
			end
			local base_dir = path_basename(pinfo.cwd)
			local fallback_dir = if base_dir then ("agy · " .. base_dir) else "Antigravity"
			local live_title = M.pick_live_non_generic_title(pinfo.title, t_title, pinfo.cwd)
			local hook_cid = if hook and type(hook.conversation_id) == "string" and hook.conversation_id ~= "" then hook.conversation_id else nil
			local explicit_cid = hook_cid
				or extract_agy_session_id(run_line, acmd, pinfo.title, t_title, if surf then surf.surface_title else nil)

			if live_title then
				acp_last_good_title[pid] = live_title
				local matched_cid = explicit_cid
				if not matched_cid and hkind == "local" then
					local norm_cwd = normalize_fs_path(pinfo.cwd)
					local lower_live = string.lower(live_title)
					for _, row in ipairs(agy_db_rows) do
						if not claimed_convs[row.id] and row_matches_cwd(row, norm_cwd) and row.title ~= "" and string.lower(row.title) == lower_live then
							matched_cid = row.id
							break
						end
					end
				end
				if matched_cid then
					claimed_convs[matched_cid] = true
				end
				next_cache[pid] = {
					is_agy = true,
					is_acp = true,
					conversation_id = matched_cid,
					title = live_title,
					state = acp_st,
					waiting_kind = acp_wkind,
					waiting_prompt = acp_wprompt,
					waiting_options = acp_woptions,
					source = "acp_osc",
					updated_at = tern.now(),
				}
			elseif hkind ~= "local" then
				local title = acp_last_good_title[pid] or (if surf then clean_prompt_fallback(surf.prompt_snippet) else nil) or fallback_dir
				next_cache[pid] = {
					is_agy = true,
					is_acp = true,
					conversation_id = nil,
					title = title,
					state = acp_st,
					waiting_kind = acp_wkind,
					waiting_prompt = acp_wprompt,
					waiting_options = acp_woptions,
					source = "acp_remote",
					updated_at = tern.now(),
				}
			elseif explicit_cid then
				claimed_convs[explicit_cid] = true
				local db_row = agy_db_by_id[explicit_cid]
				local ann_title = read_agy_annotation_title(explicit_cid)
				local title = ann_title
					or (if db_row and db_row.title ~= "" then db_row.title else nil)
					or acp_last_good_title[pid]
					or (if surf then clean_prompt_fallback(surf.prompt_snippet) else nil)
					or fallback_dir
				next_cache[pid] = {
					is_agy = true,
					is_acp = true,
					conversation_id = explicit_cid,
					title = title,
					state = acp_st,
					waiting_kind = acp_wkind,
					waiting_prompt = acp_wprompt,
					waiting_options = acp_woptions,
					source = "acp_cid",
					updated_at = tern.now(),
				}
			elseif acp_last_good_title[pid] then
				local prev_meta = agy_pane_cache[pid]
				local prev_cid = if prev_meta then prev_meta.conversation_id else nil
				if prev_cid then
					claimed_convs[prev_cid] = true
				end
				next_cache[pid] = {
					is_agy = true,
					is_acp = true,
					conversation_id = prev_cid,
					title = acp_last_good_title[pid],
					state = acp_st,
					waiting_kind = acp_wkind,
					waiting_prompt = acp_wprompt,
					waiting_options = acp_woptions,
					source = "acp_sticky",
					updated_at = tern.now(),
				}
			else
				local last_msg = if na_active and na and type(na.last_message) == "string" and na.last_message ~= "" then na.last_message else nil
				local has_convo_signal = (surf ~= nil and (surf.has_messages or surf.prompt_snippet ~= nil))
					or (last_msg ~= nil)
					or (acp_st == "working")
					or (acp_st == "waiting")
				if not has_convo_signal then
					next_cache[pid] = {
						is_agy = true,
						is_acp = true,
						conversation_id = nil,
						title = fallback_dir,
						state = acp_st,
						waiting_kind = nil,
						source = "acp_welcome",
						updated_at = tern.now(),
					}
				else
					local norm_cwd = normalize_fs_path(pinfo.cwd) or ""
					local bucket = cwd_groups[norm_cwd]
					if not bucket then
						bucket = {}
						cwd_groups[norm_cwd] = bucket
					end
					table.insert(bucket, {
						pid = pid,
						pinfo = pinfo,
						screen = {
							is_agy = true,
							screen_state = acp_st,
							waiting_kind = acp_wkind,
							waiting_prompt = acp_wprompt,
							waiting_options = acp_woptions,
							is_empty_welcome = false,
							prompt_snippet = (if surf then surf.prompt_snippet else nil) or clean_prompt_fallback(last_msg),
							scanned_at = tern.now(),
						},
						is_acp = true,
						acp_state = acp_st,
						waiting_kind = acp_wkind,
						waiting_prompt = acp_wprompt,
						waiting_options = acp_woptions,
					})
				end
			end
		elseif is_agy then
			if hkind ~= "local" then
				local title = (scr and clean_prompt_fallback(scr.prompt_snippet))
					or ("agy · " .. (path_basename(pinfo.cwd) or "Antigravity"))
				local st: AgyState = if scr and scr.screen_state then scr.screen_state else "idle"
				next_cache[pid] = {
					is_agy = true,
					is_acp = false,
					conversation_id = nil,
					title = title,
					state = st,
					waiting_kind = if st == "waiting" and scr then scr.waiting_kind else nil,
					waiting_prompt = if st == "waiting" and scr then scr.waiting_prompt else nil,
					waiting_options = if st == "waiting" and scr then scr.waiting_options else nil,
					source = "remote",
					updated_at = tern.now(),
				}
			elseif hook then
				local cid = if type(hook.conversation_id) == "string" and hook.conversation_id ~= "" then hook.conversation_id else nil
				if cid then
					claimed_convs[cid] = true
				end
				local db_row = if cid then agy_db_by_id[cid] else nil
				local ann_title = if cid then read_agy_annotation_title(cid) else nil
				local hook_title = if type(hook.title) == "string" and hook.title ~= "" then hook.title else nil
				local prompt_title = if type(hook.last_user_input) == "string" then clean_prompt_fallback(hook.last_user_input) else nil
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
				local wprompt: string? = nil
				local woptions: { string }? = nil
				if scr and scr.screen_state == "waiting" then
					st = "waiting"
					if hook_st == "waiting" then
						wkind = if type(hook.waiting_kind) == "string" and hook.waiting_kind ~= "" then hook.waiting_kind else (scr.waiting_kind or "question")
						wprompt = if type(hook.waiting_prompt) == "string" and hook.waiting_prompt ~= "" then hook.waiting_prompt else scr.waiting_prompt
						woptions = extract_hook_options(hook.waiting_options) or scr.waiting_options
					else
						wkind = scr.waiting_kind or "question"
						wprompt = scr.waiting_prompt
						woptions = scr.waiting_options
					end
				elseif hook_st == "waiting" then
					local hwk = if type(hook.waiting_kind) == "string" and hook.waiting_kind ~= "" then hook.waiting_kind else "question"
					local hook_updated = tonumber(hook.updated_ms) or 0
					local age_ms = (os.time() * 1000) - hook_updated
					local stale_interactive = (hwk == "question" or hwk == "permission")
						and scr ~= nil
						and scr.is_agy
						and scr.screen_state == "idle"
						and hook_updated > 0
						and age_ms > 2000
					if not stale_interactive then
						st = "waiting"
						wkind = hwk
						if type(hook.waiting_prompt) == "string" and hook.waiting_prompt ~= "" then
							wprompt = hook.waiting_prompt
						end
						woptions = extract_hook_options(hook.waiting_options)
					end
				elseif scr and scr.screen_state == "working" then
					st = "working"
				elseif hook_st == "working" then
					-- Hook state aggregates the root conversation and its background subagents;
					-- the TUI footer says "? for shortcuts" even while subagents run.
					st = "working"
				elseif scr and scr.screen_state ~= nil then
					st = scr.screen_state
				elseif db_row and db_row.status == "CASCADE_RUN_STATUS_RUNNING" then
					st = "working"
				end
				next_cache[pid] = {
					is_agy = true,
					is_acp = false,
					conversation_id = cid,
					title = title,
					state = st,
					waiting_kind = wkind,
					waiting_prompt = wprompt,
					waiting_options = woptions,
					source = "hook",
					updated_at = tern.now(),
				}
			elseif scr and scr.is_agy then
				if scr.is_empty_welcome then
					local base_dir = path_basename(pinfo.cwd)
					next_cache[pid] = {
						is_agy = true,
						is_acp = false,
						conversation_id = nil,
						title = if base_dir then ("agy · " .. base_dir) else "Antigravity CLI",
						state = scr.screen_state or "idle",
						waiting_kind = if scr.screen_state == "waiting" then scr.waiting_kind else nil,
						waiting_prompt = if scr.screen_state == "waiting" then scr.waiting_prompt else nil,
						waiting_options = if scr.screen_state == "waiting" then scr.waiting_options else nil,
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
					is_acp = false,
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
			local acp_flag = item.is_acp == true
			local base_dir = path_basename(item.pinfo.cwd)
			local title = ann_title
				or db_title
				or clean_prompt_fallback(item.screen.prompt_snippet)
				or (if base_dir then ("agy · " .. base_dir) elseif acp_flag then "Antigravity" else "Antigravity CLI")
			local st: AgyState = if acp_flag and item.acp_state
				then item.acp_state
				else (item.screen.screen_state or (if db_running then "working" else "idle"))
			next_cache[item.pid] = {
				is_agy = true,
				is_acp = acp_flag,
				conversation_id = cid,
				title = title,
				state = st,
				waiting_kind = if st == "waiting" then (item.waiting_kind or item.screen.waiting_kind) else nil,
				waiting_prompt = if st == "waiting" then (item.waiting_prompt or item.screen.waiting_prompt) else nil,
				waiting_options = if st == "waiting" then (item.waiting_options or item.screen.waiting_options) else nil,
				source = if acp_flag then (if cid then "acp_db" else "acp_surface") else (if cid then "db" else "screen"),
				updated_at = tern.now(),
			}
		end
	end

	local changed = false
	for pid, meta in pairs(next_cache) do
		local old = agy_pane_cache[pid]
		if
			not old
			or old.is_agy ~= meta.is_agy
			or old.is_acp ~= meta.is_acp
			or old.conversation_id ~= meta.conversation_id
			or old.title ~= meta.title
			or old.state ~= meta.state
			or old.waiting_kind ~= meta.waiting_kind
			or old.waiting_prompt ~= meta.waiting_prompt
			or not options_equal(old.waiting_options, meta.waiting_options)
		then
			changed = true
			break
		end
	end
	if not changed then
		for pid in pairs(agy_pane_cache) do
			if next_cache[pid] == nil then
				changed = true
				break
			end
		end
	end
	agy_pane_cache = next_cache
	return changed, missing_fts_ids
end

local function build_tab_maps(cx: WindowCx): ({ [number]: string }, { [number]: TabInfo })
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
	local tab_by_id: { [number]: TabInfo } = {}
	local ok_t, tlist = pcall(function()
		return cx.session:tabs()
	end)
	if ok_t and type(tlist) == "table" then
		for _, t in ipairs(tlist) do
			tab_hk[t.id] = sess_hk[t.session] or "local"
			tab_by_id[t.id] = t
		end
	end
	return tab_hk, tab_by_id
end

local function collect_native_agents(cx: WindowCx): { [number]: AgentBlock }
	local out: { [number]: AgentBlock } = {}
	local ok_a, alist = pcall(function()
		return cx.agents:list()
	end)
	if ok_a and type(alist) == "table" then
		for _, a in ipairs(alist) do
			if type(a.pane) == "number" then
				out[a.pane] = a
			end
		end
	end
	return out
end

local function re_resolve_agy_from_cx(cx: WindowCx): (boolean, { string })
	local ok_p, plist = pcall(function()
		return cx.session:panes()
	end)
	if not ok_p or type(plist) ~= "table" then
		return false, {}
	end
	local tab_hk, tab_by_id = build_tab_maps(cx)
	local native_agent_by_pane = collect_native_agents(cx)
	local live: { [number]: PaneInfo } = {}
	local hkind_by_pane: { [number]: string } = {}
	local hook_by_pane: { [number]: { [string]: any } } = {}
	for _, p in ipairs(plist) do
		if not M.is_ignored_pane_info(p) then
			local pid = p.pane
			live[pid] = p
			local hkind = if type(p.tab) == "number" and tab_hk[p.tab] then tab_hk[p.tab] else "local"
			hkind_by_pane[pid] = hkind
			local na = native_agent_by_pane[pid]
			local na_active = (na ~= nil and na.state ~= "exited")
			if hkind == "local" and (na_active or not (p.at_prompt == true and M.is_shell_program(p.program))) then
				local hk = read_agy_hook_file(pid)
				if hk then
					hook_by_pane[pid] = hk
				end
			end
		end
	end
	local changed, missing_fts_ids =
		resolve_agy_cache_from_inputs(live, hkind_by_pane, hook_by_pane, native_agent_by_pane, tab_by_id)
	sync_agy_sessions_from_cache(live, hkind_by_pane)
	if changed then
		notify_dirty(cx)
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

function M.refresh(cx: WindowCx)
	local ok_p, plist = pcall(function()
		return cx.session:panes()
	end)
	if not ok_p or type(plist) ~= "table" then
		return
	end
	local tab_hk, tab_by_id = build_tab_maps(cx)
	local native_agent_by_pane = collect_native_agents(cx)
	local now = tern.now()
	local focused = cx.session:focused()
	local live_panes: { [number]: PaneInfo } = {}
	local host_kind_by_pane: { [number]: string } = {}
	local hook_by_pane: { [number]: { [string]: any } } = {}
	local candidates: { number } = {}
	local seen_cand: { [number]: boolean } = {}
	local acp_candidates: { number } = {}
	local seen_acp_cand: { [number]: boolean } = {}
	local has_local_agy = false

	for _, p in ipairs(plist) do
		if not M.is_ignored_pane_info(p) then
			local pid = p.pane
			live_panes[pid] = p
			local hkind = if type(p.tab) == "number" and tab_hk[p.tab] then tab_hk[p.tab] else "local"
			host_kind_by_pane[pid] = hkind
			local na = native_agent_by_pane[pid]
			local na_active = (na ~= nil and na.state ~= "exited")
			local tab_info = if type(p.tab) == "number" then tab_by_id[p.tab] else nil
			local tab_prog = if tab_info and (tab_info.pane == pid or tab_info.panes <= 1) and tab_info.program ~= "tern.canvas"
				then tab_info.program
				else nil
			local acmd = if na_active and na and type(na.command) == "string" and na.command ~= "" then na.command else nil
			local run_line = if p.running and type(p.running.line) == "string" then p.running.line else nil
			local cached_surf = acp_surface_cache[pid]

			local ak_cmd = M.agent_kind_from_text(acmd)
			local ak_run = M.agent_kind_from_text(run_line)
			local ak_prog = M.agent_kind_from_text(p.program)
			local ak_tprog = M.agent_kind_from_text(tab_prog)
			local ak_surf = if cached_surf then cached_surf.agent_kind else nil
			local other_agent = p.kind == "carly"
				or M.is_other_agent_kind(ak_cmd)
				or M.is_other_agent_kind(ak_run)
				or M.is_other_agent_kind(ak_prog)
				or M.is_other_agent_kind(ak_tprog)
				or M.is_other_agent_kind(ak_surf)

			if other_agent or (p.at_prompt == true and M.is_shell_program(p.program) and not na_active) then
				agy_screen_cache[pid] = nil
				acp_surface_cache[pid] = nil
				acp_last_good_title[pid] = nil
				agy_pane_cache[pid] = nil
			elseif na_active or p.kind == "agent" then
				local hk = if hkind == "local" then read_agy_hook_file(pid) else nil
				if hk then
					hook_by_pane[pid] = hk
				end
				local t_title = if tab_info and (tab_info.pane == pid or tab_info.panes <= 1) then tab_info.title else nil
				local live_title = M.pick_live_non_generic_title(p.title, t_title, p.cwd)
				local explicit_agy = M.is_agy_kind(ak_cmd)
					or M.is_agy_kind(ak_run)
					or M.is_agy_kind(ak_prog)
					or M.is_agy_kind(ak_tprog)
					or M.is_agy_kind(ak_surf)
					or (cached_surf ~= nil and cached_surf.is_agy)
					or M.is_exact_agy_agent_title(p.title)
					or M.is_exact_agy_agent_title(t_title)
					or (agy_pane_cache[pid] ~= nil and agy_pane_cache[pid].is_agy)
				local need_acp_scan = if explicit_agy
					then (cached_surf == nil) or (live_title == nil)
					else (cached_surf == nil) or ((now - cached_surf.scanned_at) >= ACP_UNKNOWN_RESCAN_MS)
				if need_acp_scan then
					if pid == focused then
						table.insert(acp_candidates, 1, pid)
					else
						table.insert(acp_candidates, pid)
					end
					seen_acp_cand[pid] = true
				end
				if explicit_agy and hk == nil then
					local prev_scr = agy_screen_cache[pid]
					if prev_scr == nil or (now - prev_scr.scanned_at) >= AGY_SCREEN_RESCAN_MS then
						if pid == focused then
							table.insert(candidates, 1, pid)
						else
							table.insert(candidates, pid)
						end
						seen_cand[pid] = true
					end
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
						or (p.at_prompt ~= true and M.is_generic_shell_title(p.title))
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

	for pid in pairs(agy_screen_cache) do
		if not live_panes[pid] then
			agy_screen_cache[pid] = nil
		end
	end
	for pid in pairs(acp_surface_cache) do
		if not live_panes[pid] then
			acp_surface_cache[pid] = nil
		end
	end
	for pid in pairs(acp_last_good_title) do
		if not live_panes[pid] then
			acp_last_good_title[pid] = nil
		end
	end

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

	local n_acp = #acp_candidates
	if n_acp > 0 then
		local scanned_acp: { [number]: boolean } = {}
		local acp_budget = 0
		if focused and seen_acp_cand[focused] then
			acp_surface_cache[focused] = inspect_acp_surface(cx, focused, native_agent_by_pane[focused])
			scanned_acp[focused] = true
			acp_budget += 1
		end
		local tries = 0
		while acp_budget < math.min(n_acp, AGY_SCAN_MAX) and tries < n_acp do
			acp_scan_cursor = (acp_scan_cursor % n_acp) + 1
			local pid = acp_candidates[acp_scan_cursor]
			tries += 1
			if not scanned_acp[pid] then
				scanned_acp[pid] = true
				acp_surface_cache[pid] = inspect_acp_surface(cx, pid, native_agent_by_pane[pid])
				acp_budget += 1
			end
		end
	end

	local changed, missing_fts_ids =
		resolve_agy_cache_from_inputs(live_panes, host_kind_by_pane, hook_by_pane, native_agent_by_pane, tab_by_id)
	sync_agy_sessions_from_cache(live_panes, host_kind_by_pane)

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
		notify_dirty(cx)
	end
end

function M.schedule_refresh(_cx: WindowCx?)
	if agy_debounce_timer then
		return
	end
	agy_debounce_timer = tern.timer(250, function(tcx: WindowCx?)
		agy_debounce_timer = nil
		if tcx and not unloading then
			pcall(M.refresh, tcx)
		end
	end)
end

local function waiting_preview_equal(a: WaitingPreview?, b: WaitingPreview?): boolean
	if a == nil and b == nil then
		return true
	end
	if a == nil or b == nil then
		return false
	end
	return a.kind == b.kind and a.prompt == b.prompt and options_equal(a.options, b.options)
end

local function extract_tool_prompt_and_options(tool: { [string]: any }): (string?, { string }?)
	local prompt: string? = nil
	local opts: { string }? = nil
	if type(tool.text) == "string" and M.trim_text(tool.text) ~= "" then
		prompt = M.trim_text(tool.text)
	end
	if type(tool.metadata) == "table" then
		local meta = tool.metadata :: { [string]: any }
		if not prompt then
			for _, k in ipairs({ "question", "prompt", "message", "title", "summary" }) do
				if type(meta[k]) == "string" and M.trim_text(meta[k]) ~= "" then
					prompt = M.trim_text(meta[k])
					break
				end
			end
		end
		if type(meta.options) == "table" then
			local raw_opts: { string } = {}
			for _, item in ipairs(meta.options :: { any }) do
				local label: string? = nil
				if type(item) == "string" then
					label = M.trim_text(item)
				elseif type(item) == "table" then
					local itbl = item :: { [string]: any }
					local raw_l = itbl.label or itbl.text or itbl.title or itbl.name
					if type(raw_l) == "string" then
						label = M.trim_text(raw_l)
					end
				end
				if label and label ~= "" then
					table.insert(raw_opts, M.short_utf8(label, 120))
					if #raw_opts >= 8 then
						break
					end
				end
			end
			if #raw_opts > 0 then
				opts = raw_opts
			end
		end
	end
	if not prompt and type(tool.target) == "string" and M.trim_text(tool.target) ~= "" then
		prompt = M.trim_text(tool.target)
	end
	if prompt then
		prompt = M.short_utf8(M.trim_text(string.gsub(prompt, "%s+", " ")), 260)
	end
	return prompt, opts
end

function M.refresh_plan_pending(cx: WindowCx)
	local ok_a, alist = pcall(function()
		return cx.agents:list()
	end)
	if not ok_a or type(alist) ~= "table" then
		return
	end
	local cands: { number } = {}
	local is_cand: { [number]: boolean } = {}
	local agent_by_pane: { [number]: AgentBlock } = {}
	for _, a in ipairs(alist) do
		if (a.state == "idle" or a.state == "waiting_input") and type(a.pane) == "number" then
			table.insert(cands, a.pane)
			is_cand[a.pane] = true
			agent_by_pane[a.pane] = a
		end
	end
	local next_pending: { [number]: boolean } = {}
	for pane, v in pairs(plan_pending) do
		if is_cand[pane] then
			next_pending[pane] = v
		end
	end
	local next_preview: { [number]: WaitingPreview } = {}
	for pane, v in pairs(waiting_preview) do
		if is_cand[pane] then
			next_preview[pane] = v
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
			next_preview[pane] = nil
			local pending = false
			local last_assistant_text: string? = nil
			local tool_prompt: string? = nil
			local tool_options: { string }? = nil
			local checked_tools = false
			for i = #msgs, 1, -1 do
				local m = msgs[i]
				if m.role == "user" then
					break
				end
				if not last_assistant_text and type(m.text) == "string" and M.trim_text(m.text) ~= "" then
					last_assistant_text = M.trim_text(m.text)
				end
				local proposals, others = 0, 0
				for _, t in ipairs(m.tools or {}) do
					local ttitle = if type(t.title) == "string" then string.lower(t.title) else ""
					local tname = if type(t.name) == "string" then string.lower(t.name) else ""
					local is_ask_tool = ttitle == "propose"
						or string.find(ttitle, "ask", 1, true) ~= nil
						or string.find(ttitle, "question", 1, true) ~= nil
						or string.find(ttitle, "confirm", 1, true) ~= nil
						or string.find(ttitle, "approve", 1, true) ~= nil
						or string.find(tname, "ask", 1, true) ~= nil
						or string.find(tname, "question", 1, true) ~= nil
						or t.status == "pending"
						or t.status == "waiting"
					if is_ask_tool and not tool_prompt then
						local tp, to = extract_tool_prompt_and_options(t)
						if tp and tp ~= "" then
							tool_prompt = tp
						end
						if to and #to > 0 then
							tool_options = to
						end
					end
					if t.title == "propose" and t.status == "done" then
						proposals += 1
					elseif t.title ~= nil then
						others += 1
					end
				end
				if not checked_tools and (proposals > 0 or others > 0) then
					pending = (proposals > 0 and others == 0)
					checked_tools = true
				end
			end
			if pending then
				next_pending[pane] = true
			end
			local ablk = agent_by_pane[pane]
			if pending or (ablk ~= nil and ablk.state == "waiting_input") then
				local ptext = tool_prompt
				if not ptext and last_assistant_text then
					ptext = M.short_utf8(M.trim_text(string.gsub(last_assistant_text, "%s+", " ")), 260)
				elseif not ptext and ablk and type(ablk.last_message) == "string" and M.trim_text(ablk.last_message) ~= "" then
					ptext = M.short_utf8(M.trim_text(string.gsub(ablk.last_message, "%s+", " ")), 260)
				end
				next_preview[pane] = {
					kind = if pending then "plan" else "waiting_input",
					prompt = ptext,
					options = tool_options,
				}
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
	if not changed then
		for k, v in pairs(next_preview) do
			if not waiting_preview_equal(waiting_preview[k], v) then
				changed = true
				break
			end
		end
	end
	if not changed then
		for k, v in pairs(waiting_preview) do
			if not waiting_preview_equal(next_preview[k], v) then
				changed = true
				break
			end
		end
	end
	plan_pending = next_pending
	waiting_preview = next_preview
	if changed then
		notify_dirty(cx)
	end
end

function M.on_agent_exited(pid: number)
	agy_pane_cache[pid] = nil
	acp_surface_cache[pid] = nil
	acp_last_good_title[pid] = nil
	waiting_preview[pid] = nil
end

function M.on_pane_closed(pid: number)
	agy_pane_cache[pid] = nil
	agy_screen_cache[pid] = nil
	acp_surface_cache[pid] = nil
	acp_last_good_title[pid] = nil
	waiting_preview[pid] = nil
	last_synced_agy_session[pid] = nil
	pcall(tern.fs.remove, agy_hook_state_path(pid))
end

function M.on_command_finished(pid: number): boolean
	local prev_agy = agy_pane_cache[pid]
	if prev_agy ~= nil or acp_surface_cache[pid] ~= nil or acp_last_good_title[pid] ~= nil then
		if prev_agy ~= nil and prev_agy.is_acp ~= true and not has_active_agy_pending_restore(pid) then
			pcall(tern.fs.remove, agy_hook_state_path(pid))
		end
		agy_pane_cache[pid] = nil
		agy_screen_cache[pid] = nil
		acp_surface_cache[pid] = nil
		acp_last_good_title[pid] = nil
		waiting_preview[pid] = nil
		return true
	end
	return false
end

function M.cleanup()
	unloading = true
	waiting_preview = {}
	last_synced_agy_session = {}
	if agy_debounce_timer then
		agy_debounce_timer:cancel()
		agy_debounce_timer = nil
	end
	agy_db_handle = nil
end

return M
