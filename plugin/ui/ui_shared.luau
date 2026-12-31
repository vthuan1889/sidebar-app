--!strict
-- Pure helpers shared by [ui.sidebar] and [ui.overview] restricted UI VMs.
-- Remember: NO tern.json / tern.fs / tern.process / os inside UI VMs!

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

M.SESSION_TONES = {
	{ id = "white", label = "Trắng" },
	{ id = "periwinkle", label = "Xanh tím" },
	{ id = "teal", label = "Xanh ngọc" },
	{ id = "sky", label = "Xanh dương" },
	{ id = "amber", label = "Vàng kem" },
	{ id = "rose", label = "Hồng phấn" },
	{ id = "accent", label = "Theo theme" },
}

local JSON_ESC = table.freeze({
	['"'] = '\\"',
	["\\"] = "\\\\",
	["\b"] = "\\b",
	["\f"] = "\\f",
	["\n"] = "\\n",
	["\r"] = "\\r",
	["\t"] = "\\t",
})

local function json_str(s: string): string
	return '"' .. string.gsub(s, '[%z\1-\31\\"]', function(ch)
		return JSON_ESC[ch] or string.format("\\u%04x", string.byte(ch))
	end) .. '"'
end

local function is_array(t: { [any]: any }): boolean
	local n = 0
	for k in pairs(t) do
		if type(k) ~= "number" or k < 1 or k ~= math.floor(k) then
			return false
		end
		n += 1
	end
	return n == #t
end

function M.json_encode(val: any): string
	local ty = type(val)
	if val == nil then
		return "null"
	elseif ty == "boolean" then
		return if val then "true" else "false"
	elseif ty == "number" then
		if val ~= val or val == math.huge or val == -math.huge then
			return "null"
		end
		return tostring(val)
	elseif ty == "string" then
		return json_str(val)
	elseif ty == "table" then
		local out: { string } = {}
		if is_array(val) then
			for i = 1, #val do
				table.insert(out, M.json_encode(val[i]))
			end
			return "[" .. table.concat(out, ",") .. "]"
		end
		for k, v in pairs(val) do
			if v ~= nil then
				table.insert(out, json_str(tostring(k)) .. ":" .. M.json_encode(v))
			end
		end
		return "{" .. table.concat(out, ",") .. "}"
	end
	return "null"
end

function M.send(ui: any, action: string, payload: { [string]: any }?)
	ui.send("act", action, M.json_encode(payload or {}))
end

local VALID_ICONS: { [string]: boolean } = table.freeze({
	["kanban"] = true,
	["search"] = true,
	["eye"] = true,
	["sliders"] = true,
	["more"] = true,
	["x"] = true,
	["plus"] = true,
	["arrow-diag"] = true,
	["dock-left"] = true,
	["sparkle"] = true,
	["send"] = true,
	["terminal"] = true,
	["chev"] = true,
	["chev-r"] = true,
	["file-code"] = true,
	["branch"] = true,
	["globe"] = true,
	["database"] = true,
	["note"] = true,
	["cpu"] = true,
	["monitor"] = true,
	["canvas"] = true,
	["app-omp"] = true,
	["app-claude"] = true,
	["app-codex"] = true,
	["app-hermes"] = true,
	["provider-opencode"] = true,
	["provider-devin"] = true,
	["provider-kilo"] = true,
	["provider-kimi-code"] = true,
	["provider-qwen-portal"] = true,
	["provider-deepseek"] = true,
	["provider-google-antigravity"] = true,
	["mi-gemini-ai"] = true,
	["mi-copilot"] = true,
	["mi-cursor"] = true,
	["mi-cline"] = true,
	-- M2 Bots / Automations / Groups / Connectors icons (verified in lib/icons/svg/)
	["refresh"] = true,
	["play"] = true,
	["pause"] = true,
	["stop"] = true,
	["trash"] = true,
	["gear"] = true,
	["clock"] = true,
	["calendar"] = true,
	["users"] = true,
	["user"] = true,
	["plug"] = true,
	["server"] = true,
	["laptop"] = true,
	["message"] = true,
	["check"] = true,
	["warn"] = true,
	["bolt"] = true,
	["rocket"] = true,
	["download"] = true,
	["layers"] = true,
	["list-checks"] = true,
	["folder"] = true,
	["folder-open"] = true,
	["folder-plus"] = true,
	["folder-go"] = true,
	["files"] = true,
	["pen"] = true,
})

function M.is_recommended_option(rec: any, oi: number): boolean
	if type(rec) ~= "number" then
		return false
	end
	if rec == 0 then
		return oi == 1
	end
	return rec == oi
end

function M.safe_icon(name: any, fallback: string): string
	if type(name) == "string" then
		if name == "app-agy" then
			return "provider-google-antigravity"
		end
		if VALID_ICONS[name] then
			return name
		end
	end
	return fallback
end

function M.status_class(status: string?): string
	if status == "working" then
		return "st-working"
	elseif status == "waiting" then
		return "st-waiting"
	elseif status == "unread" then
		return "st-unread"
	elseif status == "read" then
		return "st-read"
	end
	return "st-none"
end

function M.status_label(status: string?): string
	if status == "working" then
		return "chạy"
	elseif status == "waiting" then
		return "chờ"
	elseif status == "unread" then
		return "mới"
	end
	return ""
end

function M.bot_mode_label(mode: string?): string
	if mode == "hidden" then
		return "Ẩn bot"
	elseif mode == "mixed" then
		return "Hiện chung"
	end
	return "Gom riêng"
end

function M.short_cwd(cwd: string?): string
	if type(cwd) ~= "string" or cwd == "" then
		return ""
	end
	local clean = string.gsub(cwd, "[/\\]+$", "")
	local base = string.match(clean, "([^/\\]+)$")
	return base or clean
end

function M.trim(s: string?): string
	if type(s) ~= "string" then
		return ""
	end
	return (string.gsub(s, "^%s*(.-)%s*$", "%1"))
end

local function sanitize_utf8_prefix(s: string, max_chars: number): (string, boolean)
	local n = #s
	if max_chars <= 0 then
		return "", n > 0
	end
	local out: { string } = {}
	local count = 0
	local i = 1
	while i <= n do
		if count >= max_chars then
			return table.concat(out), true
		end
		local b1 = string.byte(s, i)
		local seq_len = 0
		if b1 < 0x80 then
			seq_len = 1
		elseif b1 >= 0xC2 and b1 <= 0xDF then
			if i + 1 <= n then
				local b2 = string.byte(s, i + 1)
				if b2 >= 0x80 and b2 <= 0xBF then
					seq_len = 2
				end
			end
		elseif b1 >= 0xE0 and b1 <= 0xEF then
			if i + 2 <= n then
				local b2 = string.byte(s, i + 1)
				local b3 = string.byte(s, i + 2)
				local b2_ok = if b1 == 0xE0
					then (b2 >= 0xA0 and b2 <= 0xBF)
					elseif b1 == 0xED then (b2 >= 0x80 and b2 <= 0x9F)
					else (b2 >= 0x80 and b2 <= 0xBF)
				if b2_ok and b3 >= 0x80 and b3 <= 0xBF then
					seq_len = 3
				end
			end
		elseif b1 >= 0xF0 and b1 <= 0xF4 then
			if i + 3 <= n then
				local b2 = string.byte(s, i + 1)
				local b3 = string.byte(s, i + 2)
				local b4 = string.byte(s, i + 3)
				local b2_ok = if b1 == 0xF0
					then (b2 >= 0x90 and b2 <= 0xBF)
					elseif b1 == 0xF4 then (b2 >= 0x80 and b2 <= 0x8F)
					else (b2 >= 0x80 and b2 <= 0xBF)
				if b2_ok and b3 >= 0x80 and b3 <= 0xBF and b4 >= 0x80 and b4 <= 0xBF then
					seq_len = 4
				end
			end
		end
		if seq_len > 0 then
			table.insert(out, string.sub(s, i, i + seq_len - 1))
			i += seq_len
		else
			table.insert(out, "\239\191\189")
			i += 1
		end
		count += 1
	end
	return table.concat(out), false
end

function M.truncate_utf8(s: string?, max_chars: number, ellipsis: string?): string
	if type(s) ~= "string" or s == "" then
		return ""
	end
	local limit = math.floor(tonumber(max_chars) or 0)
	if limit <= 0 then
		return ""
	end
	local ell = if type(ellipsis) == "string" then ellipsis else "…"
	local ok_len, char_len = pcall(utf8.len, s)
	if ok_len and type(char_len) == "number" then
		if char_len <= limit then
			return s
		end
		local ok_off, cut = pcall(utf8.offset, s, limit + 1)
		if ok_off and type(cut) == "number" and cut > 1 then
			return string.sub(s, 1, cut - 1) .. ell
		end
	end
	local clean, truncated = sanitize_utf8_prefix(s, limit)
	if truncated then
		return clean .. ell
	end
	return clean
end

local function contains_ci(hay: any, needle: string): boolean
	if type(hay) ~= "string" or hay == "" then
		return false
	end
	return string.find(string.lower(hay), needle, 1, true) ~= nil
end

function M.session_matches_query(sess: any, q_lower: string): boolean
	if q_lower == "" then
		return true
	end
	if contains_ci(sess.name, q_lower) or contains_ci(sess.host_name, q_lower) or contains_ci(sess.last_cwd, q_lower) then
		return true
	end
	for _, t in ipairs(sess.tabs or {}) do
		if contains_ci(t.title, q_lower) or contains_ci(t.name, q_lower) or contains_ci(t.cwd, q_lower) then
			return true
		end
		for _, p in ipairs(t.panes or {}) do
			if
				contains_ci(p.title, q_lower)
				or contains_ci(p.subtitle, q_lower)
				or contains_ci(p.agent_kind, q_lower)
				or contains_ci(p.cwd, q_lower)
			then
				return true
			end
		end
	end
	return false
end

function M.filter_sessions(list: { any }, q_lower: string): { any }
	if q_lower == "" then
		return list
	end
	local out: { any } = {}
	for _, s in ipairs(list) do
		if M.session_matches_query(s, q_lower) then
			table.insert(out, s)
		end
	end
	return out
end

function M.event_coords(ev: any): (number?, number?)
	local x = ev.clientX or ev.client_x
	local y = ev.clientY or ev.client_y
	if type(x) == "number" and type(y) == "number" then
		return x, y
	end
	return nil, nil
end

function M.move_menu_items(current_stage: string): { any }
	local items: { any } = {}
	for _, g in ipairs(M.STAGES) do
		local meta = M.STAGE_META[g]
		table.insert(items, {
			id = "move:" .. g,
			label = "Chuyển → " .. meta.label,
			disabled = (g == current_stage),
		})
	end
	return items
end

-- ---------------------------------------------------------------------------
-- M2 Bots / Automations / Groups / Connectors shared pure helpers
-- ---------------------------------------------------------------------------
M.BOT_AGENTS = { "omp", "agy", "claude", "codex", "opencode" }

M.BOT_STATUS_COLS = { "working", "active", "standby", "paused" }

M.BOT_STATUS_META = {
	working = { label = "WORKING", cls = "bot-working" },
	active = { label = "ĐANG MỞ", cls = "bot-active" },
	standby = { label = "STANDBY", cls = "bot-standby" },
	paused = { label = "TẠM DỪNG", cls = "bot-paused" },
}

function M.bot_live_status_label(bot: any): string
	local ls = string.lower(tostring(bot.live_state or "standby"))
	if ls == "working" then
		return "Đang chạy"
	elseif ls == "unread" then
		return "Xong · chưa xem"
	elseif ls == "active" then
		if bot.is_current == true then
			return "Đang xem"
		end
		return "Session đang mở"
	elseif ls == "paused" then
		if bot.has_live_session == true then
			return "Tạm dừng · có session"
		end
		return "Tạm dừng"
	elseif ls == "offline" then
		return "Host offline"
	elseif ls == "error" then
		return "Lỗi"
	end
	return "Chưa mở session"
end

function M.bot_matches_query(bot: any, q_lower: string): boolean
	if q_lower == "" then
		return true
	end
	if
		contains_ci(bot.name, q_lower)
		or contains_ci(bot.slug, q_lower)
		or contains_ci(bot.host_name, q_lower)
		or contains_ci(bot.agent, q_lower)
		or contains_ci(bot.purpose, q_lower)
		or contains_ci(bot.role, q_lower)
	then
		return true
	end
	for _, t in ipairs(bot.live_tabs or {}) do
		if contains_ci(t.title, q_lower) then
			return true
		end
	end
	for _, w in ipairs(bot.active_workers or bot.workers or {}) do
		if contains_ci(w.title, q_lower) or contains_ci(w.host_name, q_lower) then
			return true
		end
	end
	return false
end

function M.agent_icon(agent: string?): string
	local a = string.lower(M.trim(agent or ""))
	if a == "omp" or a == "" then
		return "app-omp"
	elseif a == "agy" or a == "antigravity" then
		return "provider-google-antigravity"
	elseif a == "claude" or a == "claude-code" then
		return "app-claude"
	elseif a == "codex" then
		return "app-codex"
	elseif a == "opencode" then
		return "provider-opencode"
	elseif a == "hermes" then
		return "app-hermes"
	end
	return "sparkle"
end

function M.bot_status_info(status: string?, paused: boolean?): (string, string)
	if paused then
		return "Tạm dừng", "paused"
	end
	local s = string.lower(tostring(status or "idle"))
	if s == "working" then
		return "Đang chạy", "working"
	elseif s == "paused" then
		return "Tạm dừng", "paused"
	elseif s == "offline" then
		return "Offline", "offline"
	elseif s == "error" then
		return "Lỗi", "error"
	end
	return "Sẵn sàng", "idle"
end

function M.host_transport_label(transport: string?): string
	local t = string.lower(tostring(transport or ""))
	if t == "local" then
		return "Local"
	elseif t == "ssh" then
		return "SSH"
	elseif t == "tern_relay" then
		return "Relay"
	elseif t == "scoped_gateway" then
		return "Gateway"
	end
	return "Host"
end

function M.install_state_info(st_name: string?): (string, string)
	local s = string.lower(tostring(st_name or "disabled"))
	if s == "ready" then
		return "Sẵn sàng", "ok"
	elseif s == "installing" then
		return "Đang cài…", "warn"
	elseif s == "updating" then
		return "Đang cập nhật…", "warn"
	elseif s == "outdated" then
		return "Có bản mới", "warn"
	elseif s == "error" then
		return "Lỗi cài", "err"
	end
	return "Đã tắt", "muted"
end

function M.item_status_label(st_name: string?): string
	local s = string.lower(tostring(st_name or "planned"))
	if s == "planned" then
		return "Kế hoạch"
	elseif s == "in_progress" then
		return "Đang làm"
	elseif s == "waiting" then
		return "Đang chờ"
	elseif s == "done" then
		return "Hoàn thành"
	elseif s == "canceled" then
		return "Đã hủy"
	end
	return s
end

function M.format_rel_time(ts_raw: number?, now_sec: number?): string
	if type(ts_raw) ~= "number" or ts_raw <= 0 or type(now_sec) ~= "number" or now_sec <= 0 then
		return "—"
	end
	local ts_sec = if ts_raw > 10000000000 then math.floor(ts_raw / 1000) else math.floor(ts_raw)
	local diff = now_sec - ts_sec
	if diff < 0 then
		local ahead = -diff
		if ahead < 60 then
			return "trong " .. tostring(ahead) .. "s"
		elseif ahead < 3600 then
			return "trong " .. tostring(math.floor(ahead / 60)) .. "p"
		elseif ahead < 86400 then
			return "trong " .. tostring(math.floor(ahead / 3600)) .. "g"
		end
		return "trong " .. tostring(math.floor(ahead / 86400)) .. "d"
	end
	if diff < 60 then
		return "vừa xong"
	elseif diff < 3600 then
		return tostring(math.floor(diff / 60)) .. "p trước"
	elseif diff < 86400 then
		return tostring(math.floor(diff / 3600)) .. "g trước"
	end
	return tostring(math.floor(diff / 86400)) .. "d trước"
end

function M.default_exec_config(): { [string]: any }
	return {
		coordinator = { agent = nil, model = nil, effort = nil },
		worker = { agent = nil, model = nil, effort = nil },
		swarm_enabled = nil,
		-- [omp-persistent]
		omp_persistent = nil,
	}
end

function M.clone_exec_config(cfg: any): { [string]: any }
	local out = M.default_exec_config()
	if type(cfg) == "table" then
		if type(cfg.coordinator) == "table" then
			out.coordinator = {
				agent = cfg.coordinator.agent,
				model = cfg.coordinator.model,
				effort = cfg.coordinator.effort,
			}
		end
		if type(cfg.worker) == "table" then
			out.worker = {
				agent = cfg.worker.agent,
				model = cfg.worker.model,
				effort = cfg.worker.effort,
			}
		end
		if type(cfg.swarm_enabled) == "boolean" then
			out.swarm_enabled = cfg.swarm_enabled
		end
		-- [omp-persistent:start]
		if type(cfg.omp_persistent) == "table" then
			local p = cfg.omp_persistent
			out.omp_persistent = {
				enabled = if type(p.enabled) == "boolean" then p.enabled else nil,
				max_rounds = tonumber(p.max_rounds),
				max_minutes = tonumber(p.max_minutes),
				max_agents = tonumber(p.max_agents),
				verify_cmd = if type(p.verify_cmd) == "string" and M.trim(p.verify_cmd) ~= "" then M.trim(p.verify_cmd) else nil,
				verify_timeout_s = tonumber(p.verify_timeout_s),
			}
		end
		-- [omp-persistent:end]
	end
	return out
end

function M.clean_exec_config(cfg: any): { [string]: any }
	local function clean_prof(p: any)
		if type(p) ~= "table" then
			return {}
		end
		local a = M.trim(p.agent)
		local m = M.trim(p.model)
		local e = M.trim(p.effort)
		return {
			agent = if a ~= "" and a ~= "inherit" and a ~= "default" then a else nil,
			model = if m ~= "" and m ~= "inherit" and m ~= "default" then m else nil,
			effort = if e ~= "" and e ~= "auto" and e ~= "inherit" and e ~= "default" then e else nil,
		}
	end
	-- [omp-persistent:start]
	local omp_p: { [string]: any }? = nil
	if cfg and type(cfg.omp_persistent) == "table" then
		local p = cfg.omp_persistent
		local function pos_int(v: any): number?
			local n = tonumber(v)
			if n and n >= 1 then
				return math.floor(n)
			end
			return nil
		end
		local function nonneg_int(v: any): number?
			local n = tonumber(v)
			if n and n >= 0 then
				return math.floor(n)
			end
			return nil
		end
		local vc = M.trim(p.verify_cmd)
		local vc_low = string.lower(vc)
		local cleaned = {
			enabled = if type(p.enabled) == "boolean" then p.enabled else nil,
			max_rounds = pos_int(p.max_rounds),
			max_minutes = pos_int(p.max_minutes),
			max_agents = nonneg_int(p.max_agents),
			verify_cmd = if vc ~= "" and vc_low ~= "off" and vc_low ~= "none" then vc else nil,
			verify_timeout_s = pos_int(p.verify_timeout_s),
		}
		if
			cleaned.enabled ~= nil
			or cleaned.max_rounds ~= nil
			or cleaned.max_minutes ~= nil
			or cleaned.max_agents ~= nil
			or cleaned.verify_cmd ~= nil
			or cleaned.verify_timeout_s ~= nil
		then
			omp_p = cleaned
		end
	end
	-- [omp-persistent:end]
	return {
		coordinator = clean_prof(cfg and cfg.coordinator),
		worker = clean_prof(cfg and cfg.worker),
		swarm_enabled = if cfg and type(cfg.swarm_enabled) == "boolean" then cfg.swarm_enabled else nil,
		-- [omp-persistent]
		omp_persistent = omp_p,
	}
end

function M.estimate_host_pill_width(names: { string }): number
	local max_units = 0
	for _, raw in ipairs(names) do
		local s = M.trim(raw)
		if s ~= "" then
			local units = 0
			for i = 1, #s do
				local b = string.byte(s, i)
				if b == 77 or b == 87 or b == 109 or b == 119 then
					-- M, W, m, w
					units += 1.35
				elseif
					b == 73
					or b == 105
					or b == 108
					or b == 106
					or b == 116
					or b == 45
					or b == 46
					or b == 95
				then
					-- I, i, l, j, t, -, ., _
					units += 0.58
				elseif b >= 65 and b <= 90 then
					-- A-Z
					units += 1.08
				elseif b >= 48 and b <= 57 then
					-- 0-9
					units += 0.95
				else
					units += 0.92
				end
			end
			if units > max_units then
				max_units = units
			end
		end
	end
	if max_units <= 0 then
		return 0
	end
	return math.clamp(math.ceil(max_units * 6.6) + 14, 46, 118)
end

function M.render_bot_dir_buttons(
	kit: any,
	acts: any,
	opts: {
		home_dir: string?,
		working_dirs: { string }?,
		session_id: number?,
		host_name: string?,
		host_kind: string?,
		show_sep: boolean?,
	}
): boolean
	local home_dir = M.trim(opts.home_dir)
	local wdirs: { string } = {}
	if type(opts.working_dirs) == "table" then
		for _, d in ipairs(opts.working_dirs) do
			if type(d) == "string" then
				local t = M.trim(d)
				if t ~= "" then
					table.insert(wdirs, t)
				end
			end
		end
	end
	if home_dir == "" and #wdirs == 0 then
		return false
	end

	local function open_dir(u: any, dir_path: string)
		M.send(u, "open_files_dir", {
			session_id = opts.session_id or 0,
			host_name = opts.host_name,
			host_kind = opts.host_kind,
			path = dir_path,
		})
	end

	if home_dir ~= "" then
		local htip = "Thư mục Bot: " .. home_dir
		local bh = kit.el(acts, "dir_home", "button", {
			class = "sb-mini-btn sb-dir-btn home",
			title = htip,
			["aria-label"] = "Mở " .. htip,
			on = {
				click = function(u)
					open_dir(u, home_dir)
				end,
			},
		})
		kit.el(bh, "i", "span", { class = "sb-ico-sm", icon = "folder" })
	end

	local direct_limit = if #wdirs > 5 then 4 else #wdirs
	for i = 1, direct_limit do
		local dir = wdirs[i]
		local bw = kit.el(acts, "wd_" .. tostring(i), "button", {
			class = "sb-mini-btn sb-dir-btn work",
			title = dir,
			["aria-label"] = "Mở thư mục làm việc: " .. dir,
			on = {
				click = function(u)
					open_dir(u, dir)
				end,
			},
		})
		kit.el(bw, "i", "span", { class = "sb-ico-sm", icon = "folder-open" })
	end

	if #wdirs > 5 then
		local more_key = acts.key .. "/more_dirs"
		local rem = #wdirs - 4
		local bm = kit.el(acts, "more_dirs", "button", {
			class = "sb-mini-btn sb-dir-btn work",
			title = "Thêm " .. tostring(rem) .. " thư mục làm việc...",
			["aria-label"] = "Thêm " .. tostring(rem) .. " thư mục làm việc",
			on = {
				click = function(u, ev)
					local mx, my = M.event_coords(ev)
					local rows: { any } = {}
					for j = 5, #wdirs do
						table.insert(rows, { id = "d:" .. tostring(j), label = wdirs[j] })
					end
					u.menu(more_key, rows, { x = mx, y = my })
				end,
				menu = function(u, ev)
					local idx = tonumber(string.match(tostring(ev.value or ""), "^d:(%d+)$"))
					if idx and wdirs[idx] then
						open_dir(u, wdirs[idx])
					end
				end,
			},
		})
		kit.el(bm, "i", "span", { class = "sb-ico-sm", icon = "files" })
	end

	if opts.show_sep ~= false then
		kit.el(acts, "dir_sep", "span", { class = "sb-acts-sep" })
	end
	return true
end

local function collapse_ws(s: string?): string
	if type(s) ~= "string" or s == "" then
		return ""
	end
	local norm = string.gsub(s, "[\r\n\t]+", " ")
	norm = string.gsub(norm, "%s+", " ")
	return M.trim(norm)
end

local function first_nonempty_line(s: string?): string
	if type(s) ~= "string" or s == "" then
		return ""
	end
	for line in string.gmatch(s, "[^\r\n]+") do
		local t = M.trim(line)
		if t ~= "" then
			t = string.gsub(t, "^#+%s+", "")
			t = string.gsub(t, "^[%-%*]%s+", "")
			t = M.trim(t)
			if t ~= "" then
				return t
			end
		end
	end
	return ""
end

local function utf8_len_safe(s: string): number
	local ok, n = pcall(utf8.len, s)
	if ok and type(n) == "number" then
		return n
	end
	return #s
end

function M.automation_short_desc(a: any, max_chars: number?): string
	local limit = math.floor(tonumber(max_chars) or 115)
	if limit <= 0 or type(a) ~= "table" then
		return ""
	end
	local explicit = collapse_ws(a.description)
	if explicit ~= "" then
		return M.truncate_utf8(explicit, limit)
	end
	local line = collapse_ws(first_nonempty_line(a.prompt))
	if line == "" then
		return ""
	end
	local search_from = 1
	while true do
		local dot_pos, next_pos = string.find(line, "%.%s+", search_from)
		if not dot_pos or not next_pos then
			break
		end
		local cand = string.sub(line, 1, dot_pos)
		local clen = utf8_len_safe(cand)
		if clen >= 24 and clen <= limit then
			return cand
		end
		if clen > limit then
			break
		end
		search_from = next_pos
	end
	return M.truncate_utf8(line, limit)
end

function M.distinct_auto_summary(a: any): string?
	if type(a) ~= "table" then
		return nil
	end
	local raw_sum = M.trim(a.last_summary)
	if raw_sum == "" then
		return nil
	end
	local norm_sum = collapse_ws(raw_sum)
	local norm_prompt = collapse_ws(a.prompt)
	if norm_prompt ~= "" then
		if norm_sum == norm_prompt then
			return nil
		end
		if #norm_sum >= 60 and string.sub(norm_prompt, 1, #norm_sum) == norm_sum then
			return nil
		end
	end
	return raw_sum
end

return M
