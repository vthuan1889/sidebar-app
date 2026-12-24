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

function M.status_label(status: string?, waiting_kind: string?, is_plan: boolean?): string
	if status == "working" then
		return "chạy"
	elseif status == "waiting" then
		if is_plan or waiting_kind == "plan" then
			return "duyệt plan"
		elseif waiting_kind == "permission" then
			return "cấp quyền"
		end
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
	if ls == "needs_you" then
		local wk = tostring(bot.waiting_kind or "")
		if wk == "plan" then
			return "Chờ duyệt plan"
		elseif wk == "permission" then
			return "Chờ cấp quyền"
		elseif wk == "question" then
			return "Chờ trả lời"
		end
		return "Cần duyệt"
	elseif ls == "working" then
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
	elseif s == "needs_you" then
		return "Cần bạn", "waiting"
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
	elseif s == "needs_you" then
		return "Cần duyệt"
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

return M
