--!strict
-- [ui.sidebar] Bots tab unified with Refined Minimal Card + Left Scanline Status grammar:
-- Status/Host view toggle, live interactive status filter strip, single-line expanded headers,
-- left-axis tab/worker status dots, compact status chips, and floating 1-click hover capsule.

local shared = require("ui_shared")

local M = {}

local CARD_MOTION = table.freeze({ flip = 200, bounce = 0.05 })

local function tab_status_dot_info(status: string?): (string, string)
	if status == "waiting" then
		return "sb-tab-dot st-waiting pulse", "Agent đang chờ"
	elseif status == "working" then
		return "sb-tab-dot st-working pulse", "Agent đang chạy"
	elseif status == "unread" then
		return "sb-tab-dot st-unread", "Làm xong · chưa xem"
	elseif status == "read" then
		return "sb-tab-dot st-read", "Đã xong · đã xem"
	end
	return "sb-tab-dot st-none", ""
end

local COL_EMPTY_TEXT: { [string]: string } = {
	working = "Không có bot đang chạy",
	active = "Chưa có session bot nào đang mở",
	standby = "Tất cả bot đều đang hoạt động",
	paused = "Không có bot nào tạm dừng",
}

local function icon_btn(kit: any, parent: any, key: string, ico: string, title: string, active: boolean, on_click: (any, any) -> ())
	local btn = kit.el(parent, key, "button", {
		class = if active then "sb-ibtn on" else "sb-ibtn",
		title = title,
		["aria-label"] = title,
		on = { click = on_click },
	})
	kit.el(btn, "i", "span", { class = "sb-ico-sm", icon = ico })
	return btn
end

local function host_choices(bots_data: any): { any }
	local out: { any } = {}
	local seen: { [string]: boolean } = {}
	for _, h in ipairs(bots_data.hosts or {}) do
		local name = tostring(h.host_name or "")
		if name ~= "" and not seen[string.lower(name)] then
			seen[string.lower(name)] = true
			table.insert(out, {
				name = name,
				kind = tostring(h.host_kind or "local"),
				enabled = h.enabled ~= false,
				online = h.online == true,
			})
		end
	end
	if #out == 0 then
		table.insert(out, { name = "local", kind = "local", enabled = true, online = true })
	end
	return out
end

local function pick_default_host(choices: { any }): string
	for _, h in ipairs(choices) do
		if h.kind == "local" and h.enabled and h.online then
			return h.name
		end
	end
	for _, h in ipairs(choices) do
		if h.enabled and h.online then
			return h.name
		end
	end
	return choices[1].name
end

local function host_status_dot_cls(h: any): string
	if h.host_kind == "remote" and h.enabled == false then
		return "sb-host-dot off"
	end
	local ist = string.lower(tostring(h.install_state or "disabled"))
	if ist == "error" or (h.online ~= true and h.enabled ~= false) then
		return "sb-host-dot err"
	end
	if ist == "installing" or ist == "updating" or ist == "outdated" or h.update_available == true then
		return "sb-host-dot warn"
	end
	return "sb-host-dot ok"
end

local function is_bot_folded(bot: any, fold_bots: { [string]: boolean }, q_lower: string): boolean
	if q_lower ~= "" then
		return false
	end
	local bref = tostring(bot.bot_ref or "")
	if type(fold_bots[bref]) == "boolean" then
		return fold_bots[bref]
	end
	-- Smart default: expand bots needing attention, working, focused, with active workers, or multi-tab
	if
		bot.has_waiting == true
		or bot.live_state == "working"
		or bot.is_current == true
		or #(bot.active_workers or {}) > 0
		or (tonumber(bot.live_tab_count) or 0) > 1
	then
		return false
	end
	return true
end

local function bot_matches_filter(bot: any, filter_key: string): boolean
	if filter_key == "needs_you" then
		return bot.has_waiting == true
	elseif filter_key == "working" then
		return bot.status_col == "working"
	elseif filter_key == "active" then
		return bot.has_live_session == true
	end
	return true
end

local function build_close_session_payload(bot: any): { [string]: any }
	return {
		bot_ref = tostring(bot.bot_ref or ""),
		session_ids = bot.live_session_ids or {},
		skeys = bot.live_skeys or {},
		pane_ids = bot.live_pane_ids or {},
	}
end

local function create_bot_agent_tab(u: any, bot: any, agent_override: string?)
	local bref = tostring(bot.bot_ref or (tostring(bot.host_name) .. "/" .. tostring(bot.slug)))
	if bot.has_live_session == true then
		shared.send(u, "bot_open_chat", { bot_ref = bref, new_chat = true, agent = agent_override })
	else
		shared.send(u, "bot_open_chat", { bot_ref = bref, chat_id = bot.home_chat_id, new_chat = false, agent = agent_override })
	end
end

local function trigger_close_session(u: any, st: any, hkey: string, bot: any)
	local payload = build_close_session_payload(bot)
	if bot.has_active_work == true then
		st.pending_bot_confirm[hkey] = {
			kind = "close_session",
			payload = payload,
		}
		u.confirm(hkey, {
			title = "Đóng tất cả tab của bot \"" .. tostring(bot.name) .. "\"?",
			message = "AI Agent trong bot này đang hoạt động. Đóng sẽ tắt toàn bộ tab đang mở (vẫn giữ nguyên cấu hình bot).",
			confirm = "Đóng tất cả",
			cancel = "Hủy",
			destructive = true,
			default = "cancel",
		})
	else
		shared.send(u, "bot_close_session", payload)
	end
end

local function safe_dept_class(dept_id: string?): string
	local s = string.lower(tostring(dept_id or ""))
	if s == "" then
		return "dept-none"
	end
	s = string.gsub(s, "[^%w_%-]", "")
	if s == "" then
		return "dept-none"
	end
	return "dept-" .. s
end

local function render_dept_divider(
	kit: any,
	parent: any,
	key: string,
	host_lbl: string,
	dept_id: string,
	dept_name: string,
	dept_color: string,
	count: number
)
	local div = kit.el(parent, key, "div", { class = "sb-dept-div" })
	kit.el(div, "d", "span", {
		class = "sb-dept-dot " .. safe_dept_class(dept_id),
		["--sb-dept-c"] = if dept_color ~= "" then dept_color else nil,
	})
	kit.el(div, "host", "span", { class = "sb-dept-host", text = host_lbl })
	kit.el(div, "sep", "span", { class = "sb-dept-sep", text = "·" })
	kit.el(div, "lbl", "span", { class = "sb-dept-lbl", text = dept_name })
	kit.el(div, "ln", "span", { class = "sb-dept-line" })
	kit.el(div, "cnt", "span", { class = "sb-dept-cnt", text = tostring(count) })
end

local function bot_subtitle_text(bot: any, now_sec: number?, include_dept: boolean?): string
	local parts: { string } = {}
	local tab_cnt = tonumber(bot.live_tab_count) or 0
	local wk_cnt = tonumber(bot.active_workers_count) or 0
	local live_wait = tonumber(bot.live_waiting_count) or 0

	local wait_cnt = tonumber(bot.waiting_badge_count) or live_wait

	if tab_cnt > 0 then
		table.insert(parts, tostring(tab_cnt) .. " tab")
	else
		table.insert(parts, shared.bot_live_status_label(bot))
	end
	if include_dept == true and not bot.has_live_session then
		local did = tostring(bot.dept_id or "")
		local dnm = tostring(bot.dept_name or "")
		if did ~= "" and dnm ~= "" then
			table.insert(parts, dnm)
		end
	end
	if wk_cnt > 0 then
		table.insert(parts, tostring(wk_cnt) .. " wk")
	end
	if wait_cnt > 0 then
		table.insert(parts, tostring(wait_cnt) .. " chờ")
	end
	if not bot.has_live_session and bot.live_state == "standby" then
		local ts = tonumber(bot.last_activity_at) or 0
		if ts > 0 then
			table.insert(parts, shared.format_rel_time(ts, now_sec))
		end
	end
	return table.concat(parts, " · ")
end

local function render_create_drawer(kit: any, parent: any, bots_data: any, st: any, cb: any)
	local choices = host_choices(bots_data)
	local cur_host = st.bot_create_host
	if not cur_host or cur_host == "" then
		cur_host = pick_default_host(choices)
		st.bot_create_host = cur_host
	end

	local box = kit.el(parent, "create_drw", "div", { class = "sb-bcreate" })
	kit.el(box, "ttl", "div", { class = "sb-bcreate-t", text = "TẠO BOT MỚI" })

	kit.el(box, "nm", "input", {
		class = "sb-binput",
		placeholder = "Tên bot (vd: Orch, Reviewer)…",
		value = st.bot_create_name or "",
		keys = { ["escape"] = "close_bot_create" },
		on = {
			input = function(u, ev)
				cb.set_bot_create_field(u, "bot_create_name", ev.value or "")
			end,
			shortcut = function(u, ev)
				if ev.value == "close_bot_create" then
					cb.close_bot_create(u)
				end
			end,
		},
	})
	kit.el(box, "purp", "input", {
		class = "sb-binput",
		placeholder = "Mục tiêu (tùy chọn)…",
		value = st.bot_create_purpose or "",
		keys = { ["escape"] = "close_bot_create" },
		on = {
			input = function(u, ev)
				cb.set_bot_create_field(u, "bot_create_purpose", ev.value or "")
			end,
			submit = function(u)
				cb.submit_bot_create(u)
			end,
			shortcut = function(u, ev)
				if ev.value == "close_bot_create" then
					cb.close_bot_create(u)
				end
			end,
		},
	})

	kit.el(box, "hl", "div", { class = "sb-fdrw-lbl", text = "HOST CHẠY BOT" })
	local hrow = kit.el(box, "hosts", "div", { class = "sb-fchips" })
	for i, h in ipairs(choices) do
		local active = (string.lower(cur_host) == string.lower(h.name))
		local lbl = if h.kind == "remote" and not h.enabled
			then (h.name .. " (tắt)")
			elseif not h.online then (h.name .. " (offline)")
			else h.name
		kit.el(hrow, "h" .. tostring(i), "button", {
			class = if active then "sb-fchip on" else "sb-fchip",
			text = lbl,
			on = {
				click = function(u)
					cb.set_bot_create_field(u, "bot_create_host", h.name, true)
				end,
			},
		})
	end

	kit.el(box, "al", "div", { class = "sb-fdrw-lbl", text = "AGENT & VAI TRÒ" })
	local arow = kit.el(box, "agents", "div", { class = "sb-fchips" })
	local cur_agent = st.bot_create_agent or "omp"
	for _, ag in ipairs(shared.BOT_AGENTS) do
		local active = (cur_agent == ag)
		local ab = kit.el(arow, ag, "button", {
			class = if active then "sb-fchip on ic" else "sb-fchip ic",
			on = {
				click = function(u)
					cb.set_bot_create_field(u, "bot_create_agent", ag, true)
				end,
			},
		})
		kit.el(ab, "i", "span", { class = "sb-ico-sm", icon = shared.safe_icon(shared.agent_icon(ag), "app-omp") })
		kit.el(ab, "t", "span", { text = ag })
	end

	local rrow = kit.el(box, "roles", "div", { class = "sb-fchips" })
	local cur_role = st.bot_create_role or "worker_bot"
	kit.el(rrow, "w", "button", {
		class = if cur_role == "worker_bot" then "sb-fchip on" else "sb-fchip",
		text = "Worker Bot",
		on = {
			click = function(u)
				cb.set_bot_create_field(u, "bot_create_role", "worker_bot", true)
			end,
		},
	})
	kit.el(rrow, "o", "button", {
		class = if cur_role == "orchestrator" then "sb-fchip on" else "sb-fchip",
		text = "Orchestrator",
		on = {
			click = function(u)
				cb.set_bot_create_field(u, "bot_create_role", "orchestrator", true)
			end,
		},
	})

	if type(st.bot_create_err) == "string" and st.bot_create_err ~= "" then
		kit.el(box, "err", "div", { class = "sb-bcreate-err", text = st.bot_create_err })
	end

	local foot = kit.el(box, "foot", "div", { class = "sb-bcreate-foot" })
	kit.el(foot, "cancel", "button", {
		class = "sb-fchip",
		text = "Hủy",
		on = {
			click = function(u)
				cb.close_bot_create(u)
			end,
		},
	})
	kit.el(foot, "go", "button", {
		class = "sb-bprimary",
		text = "Tạo Bot",
		on = {
			click = function(u)
				cb.submit_bot_create(u)
			end,
		},
	})
end

local function render_bot_card(
	kit: any,
	scope: any,
	parent: any,
	bot: any,
	fold_bots: { [string]: boolean },
	st: any,
	q_lower: string,
	now_sec: number?,
	show_host_chip: boolean,
	host_is_remote: boolean,
	drag_scope: string,
	disable_drag: boolean?,
	show_dept_sub: boolean?
)
	local bref = tostring(bot.bot_ref or (tostring(bot.host_name) .. "/" .. tostring(bot.slug)))
	local live_state = tostring(bot.live_state or "standby")
	local has_live = (bot.has_live_session == true)
	local live_tabs = bot.live_tabs or {}
	local workers = bot.active_workers or {}
	local has_kids = (#live_tabs > 0) or (#workers > 0)
	local folded = is_bot_folded(bot, fold_bots, q_lower)
	local st_label = shared.bot_live_status_label(bot)
	local can_focus = (bot.primary_live_target ~= nil) or (#workers > 0)

	local card_cls = "sb-bot-card st-"
		.. live_state
		.. (if bot.is_current == true then " cur" else "")
		.. (if has_live then " live" else " closed")
		.. (if can_focus then " can-focus" else "")
		.. (if has_kids and not folded then " has-kids" else "")

	local card_props: { [string]: any } = {
		class = card_cls,
		motion = CARD_MOTION,
	}
	if disable_drag ~= true then
		card_props.drag = { payload = "botcard:" .. drag_scope .. ":" .. bref, axis = "y", threshold = 5 }
	end
	local card = kit.place(scope, "bot:" .. bref, parent, "div", card_props)
	local hkey = card.key .. "/h"
	local head = kit.el(card, "h", "div", {
		class = "sb-bot-head",
		on = {
			contextmenu = function(u, ev)
				local mx, my = shared.event_coords(ev)
				local rows: { any } = {}
				local def_ag = tostring(bot.agent or "omp")
				if has_live then
					table.insert(rows, { id = "focus", label = "Chuyển tới session" })
					table.insert(rows, { id = "new_agent", label = "Tạo AI Agent (" .. def_ag .. ")" })
					table.insert(rows, { id = "new_agent_omp", label = "Tạo AI Agent OMP" })
					table.insert(rows, { id = "new_agent_agy", label = "Tạo AI Agent Agy (--dangerously-skip-permissions)" })
					table.insert(rows, { id = "close_session", label = "Đóng tất cả tab", destructive = bot.has_active_work == true })
				elseif not bot.paused and live_state ~= "offline" then
					table.insert(rows, { id = "new_agent", label = "Tạo AI Agent (" .. def_ag .. ")" })
					table.insert(rows, { id = "new_agent_omp", label = "Tạo AI Agent OMP" })
					table.insert(rows, { id = "new_agent_agy", label = "Tạo AI Agent Agy (--dangerously-skip-permissions)" })
				end
				if #rows > 0 then
					table.insert(rows, "-")
				end
				table.insert(rows, { id = "detail", label = "Chi tiết Bot" })
				table.insert(rows, { id = "mail", label = "Hộp thư (Mail)" })
				table.insert(rows, { id = "automations", label = "Automations" })
				table.insert(rows, { id = "soul", label = "SOUL & MEMORY" })
				table.insert(rows, { id = "add_wdir", label = "Thêm thư mục làm việc…" })
				table.insert(rows, { id = "discover_wdirs", label = "Quét thư mục từ SOUL.md" })
				table.insert(rows, "-")
				table.insert(rows, { id = "pause", label = if bot.paused then "Tiếp tục bot" else "Tạm dừng bot" })
				table.insert(rows, { id = "delete", label = "Xóa bot", destructive = true })
				u.menu(hkey, rows, { x = mx, y = my })
			end,
			menu = function(u, ev)
				local id = ev.value
				if id == "focus" then
					if bot.primary_live_target then
						shared.send(u, "focus_pane", bot.primary_live_target)
					elseif #workers > 0 then
						local w0 = workers[1]
						shared.send(u, "bot_open_worker", {
							host = w0.host_name or bot.host_name,
							session_name = w0.tern_session_name,
							pane_id = w0.tern_pane_id,
						})
					end
				elseif id == "new_agent" then
					create_bot_agent_tab(u, bot, nil)
				elseif id == "new_agent_omp" then
					create_bot_agent_tab(u, bot, "omp")
				elseif id == "new_agent_agy" then
					create_bot_agent_tab(u, bot, "agy")
				elseif id == "close_session" then
					trigger_close_session(u, st, hkey, bot)
				elseif id == "detail" then
					shared.send(u, "open_overview", { tab = "bots", bot_ref = bref, detail_tab = "items" })
				elseif id == "mail" then
					shared.send(u, "open_overview", { tab = "bots", bot_ref = bref, detail_tab = "mail" })
				elseif id == "automations" then
					shared.send(u, "open_overview", { tab = "bots", bot_ref = bref, detail_tab = "automations" })
				elseif id == "soul" then
					shared.send(u, "open_overview", { tab = "bots", bot_ref = bref, detail_tab = "soul" })
				elseif id == "add_wdir" then
					shared.send(u, "bot_add_working_dir", { bot_ref = bref })
				elseif id == "discover_wdirs" then
					shared.send(u, "bot_discover_working_dirs", { bot_ref = bref })
				elseif id == "pause" then
					shared.send(u, "bot_toggle_pause", { bot_ref = bref, paused = not bot.paused })
				elseif id == "delete" then
					st.pending_bot_confirm[hkey] = {
						kind = "delete",
						payload = { bot_ref = bref, delete_folder = false },
					}
					u.confirm(hkey, {
						title = "Xóa bot \"" .. tostring(bot.name) .. "\"?",
						message = "Bot sẽ bị gỡ khỏi danh sách (thư mục dữ liệu được giữ nguyên).",
						confirm = "Xóa bot",
						cancel = "Hủy",
						destructive = true,
						default = "cancel",
					})
				end
			end,
			confirm = function(u, ev)
				local pending = st.pending_bot_confirm[hkey]
				st.pending_bot_confirm[hkey] = nil
				if ev.value == "confirm" and pending then
					if pending.kind == "close_session" then
						shared.send(u, "bot_close_session", pending.payload)
					elseif pending.kind == "delete" then
						shared.send(u, "bot_delete", pending.payload)
					end
				end
			end,
		},
	})

	if has_kids then
		local cv = kit.el(head, "cv", "button", {
			class = "sb-chev",
			title = if folded then "Mở rộng" else "Thu gọn",
			on = {
				click = function(u)
					shared.send(u, "toggle_fold_bot", { bot_ref = bref, folded = not folded })
				end,
			},
		})
		kit.el(cv, "i", "span", {
			class = "sb-ico-sm",
			icon = if folded then "chev-r" else "chev",
		})
	else
		kit.el(head, "cvsp", "span", { class = "sb-bot-cvsp" })
	end

	local main_title = if not has_live and live_state == "standby"
		then (tostring(bot.name) .. " · Chưa mở session (nhấn + để tạo AI Agent)")
		else (tostring(bot.name) .. " · " .. st_label)
	local main = kit.el(head, "main", "button", {
		class = "sb-bot-main",
		title = main_title,
		on = {
			click = function(u)
				if bot.primary_live_target then
					shared.send(u, "focus_pane", bot.primary_live_target)
				elseif #workers > 0 then
					local w0 = workers[1]
					shared.send(u, "bot_open_worker", {
						host = w0.host_name or bot.host_name,
						session_name = w0.tern_session_name,
						pane_id = w0.tern_pane_id,
					})
				end
			end,
		},
	})

	-- Agent avatar tile with corner session state dot (solid live vs hollow ring)
	local av = kit.el(main, "av", "span", { class = "sb-bot-av" })
	kit.el(av, "ico", "span", {
		class = "sb-bot-av-ico",
		icon = shared.safe_icon(shared.agent_icon(bot.agent), "app-omp"),
	})
	local sdot_cls = if live_state == "working"
		then "sb-bot-sdot working pulse"
		elseif has_live then "sb-bot-sdot live"
		elseif live_state == "error" then "sb-bot-sdot err"
		else "sb-bot-sdot hollow"
	kit.el(av, "sd", "span", { class = sdot_cls })

	-- Body: single-line header when live kids are expanded; 2-line subtitle when folded or closed
	local body = kit.el(main, "body", "div", { class = "sb-bot-body" })
	local top = kit.el(body, "top", "div", { class = "sb-bot-top" })
	if show_host_chip and tostring(bot.host_name or "") ~= "" then
		local hchip_cls = if live_state == "offline"
			then "sb-bot-host-chip off"
			elseif host_is_remote then "sb-bot-host-chip remote"
			else "sb-bot-host-chip"
		kit.el(top, "host", "span", { class = hchip_cls, text = tostring(bot.host_name) })
	end
	kit.el(top, "nm", "span", { class = "sb-bot-nm", text = tostring(bot.name or bot.slug) })
	if bot.role == "orchestrator" then
		kit.el(top, "role", "span", { class = "sb-role-tag", text = "Orch" })
	end
	if folded or (not has_kids) then
		kit.el(body, "sub", "span", {
			class = "sb-bot-sub",
			text = bot_subtitle_text(bot, now_sec, show_dept_sub),
		})
	end

	-- Right status badges (always visible, zero hover-swap jitter)
	local ctrl = kit.el(head, "ctrl", "div", { class = "sb-bot-ctrl" })
	local badges = kit.el(ctrl, "badges", "div", { class = "sb-bot-stat-badges" })
	local wb_cnt = tonumber(bot.waiting_badge_count) or 0
	if bot.is_current == true then
		kit.el(badges, "cur", "span", { class = "sb-cur-tag", text = "Đang xem" })
	elseif wb_cnt > 0 then
		local nyb = kit.el(badges, "ny", "span", { class = "sb-badge wait", title = "Cần trả lời" })
		kit.el(nyb, "d", "span", { class = "sb-bdot st-waiting pulse" })
		kit.el(nyb, "n", "span", { class = "sb-bnum", text = tostring(wb_cnt) })
	elseif (tonumber(bot.active_workers_count) or 0) > 0 then
		local wkb = kit.el(badges, "wk", "span", { class = "sb-badge run", title = "Worker đang chạy" })
		kit.el(wkb, "d", "span", { class = "sb-bdot st-working" })
		kit.el(wkb, "n", "span", { class = "sb-bnum", text = tostring(bot.active_workers_count) .. " wk" })
	elseif has_live and folded and (tonumber(bot.live_tab_count) or 0) > 0 then
		kit.el(badges, "tc", "span", { class = "sb-card-cnt", text = tostring(bot.live_tab_count) })
	end

	-- Floating 1-click hover action capsule (zero permanent standby buttons, zero layout shift)
	local acts = kit.el(head, "acts", "div", { class = "sb-bot-acts" })
	if live_state ~= "offline" then
		local target_sid = if bot.primary_live_target and bot.primary_live_target.session_id
			then bot.primary_live_target.session_id
			elseif type(bot.live_session_ids) == "table" and bot.live_session_ids[1] then bot.live_session_ids[1]
			else 0
		shared.render_bot_dir_buttons(kit, acts, {
			home_dir = bot.home_dir,
			working_dirs = bot.working_dirs,
			session_id = target_sid,
			host_name = bot.host_name,
			host_kind = if bot.host_is_local then "local" else "remote",
			show_sep = true,
		})
	end
	if live_state ~= "offline" and not bot.paused then
		local def_ag = tostring(bot.agent or "omp")
		local btn_new = kit.el(acts, "new_ag", "button", {
			class = "sb-mini-btn open",
			title = "Tạo AI Agent mặc định (" .. def_ag .. ")",
			["aria-label"] = "Tạo AI Agent mặc định (" .. def_ag .. ")",
			on = {
				click = function(u)
					create_bot_agent_tab(u, bot, nil)
				end,
			},
		})
		kit.el(btn_new, "i", "span", { class = "sb-ico-sm", icon = "plus" })

		local btn_omp = kit.el(acts, "new_omp", "button", {
			class = "sb-mini-btn",
			title = "Tạo AI Agent OMP mới (omp)",
			["aria-label"] = "Tạo AI Agent OMP mới",
			on = {
				click = function(u)
					create_bot_agent_tab(u, bot, "omp")
				end,
			},
		})
		kit.el(btn_omp, "i", "span", { class = "sb-ico-sm", icon = shared.safe_icon(shared.agent_icon("omp"), "app-omp") })

		local btn_agy = kit.el(acts, "new_agy", "button", {
			class = "sb-mini-btn",
			title = "Tạo AI Agent Agy mới (agy '--dangerously-skip-permissions')",
			["aria-label"] = "Tạo AI Agent Agy mới",
			on = {
				click = function(u)
					create_bot_agent_tab(u, bot, "agy")
				end,
			},
		})
		kit.el(btn_agy, "i", "span", { class = "sb-ico-sm", icon = shared.safe_icon(shared.agent_icon("agy"), "sparkle") })
	end
	local btn_ps = kit.el(acts, "ps", "button", {
		class = if bot.paused then "sb-mini-btn open" else "sb-mini-btn",
		title = if bot.paused then "Tiếp tục bot" else "Tạm dừng bot",
		["aria-label"] = if bot.paused then "Tiếp tục bot" else "Tạm dừng bot",
		on = {
			click = function(u)
				shared.send(u, "bot_toggle_pause", { bot_ref = bref, paused = not bot.paused })
			end,
		},
	})
	kit.el(btn_ps, "i", "span", { class = "sb-ico-sm", icon = if bot.paused then "play" else "pause" })
	if has_live then
		local close_title = if bot.has_active_work then "Đóng tất cả tab (hỏi xác nhận)" else "Đóng tất cả tab của Bot"
		local btn_cl = kit.el(acts, "close", "button", {
			class = "sb-mini-btn close",
			title = close_title,
			["aria-label"] = close_title,
			on = {
				click = function(u)
					trigger_close_session(u, st, hkey, bot)
				end,
			},
		})
		kit.el(btn_cl, "i", "span", { class = "sb-ico-sm", icon = "x" })
	end

	-- Collapsible children: ONLY live open chat tabs & active workers (closed tabs disappear cleanly)
	if has_kids and not folded then
		local kids = kit.el(card, "kids", "div", { class = "sb-bot-kids" })

		-- 1. Live open chat tabs (grouped by session_id, fixed Tern order, drag-and-drop reorderable)
		local tab_groups: { { sid: number, tabs: { any } } } = {}
		local tab_group_by_sid: { [number]: { sid: number, tabs: { any } } } = {}
		for _, t in ipairs(live_tabs) do
			local sid = tonumber(t.session_id) or 0
			local grp = tab_group_by_sid[sid]
			if not grp then
				grp = { sid = sid, tabs = {} }
				tab_group_by_sid[sid] = grp
				table.insert(tab_groups, grp)
			end
			table.insert(grp.tabs, t)
		end

		for _, grp in ipairs(tab_groups) do
			local sid = grp.sid
			local tabs_box = kit.el(kids, "ltg_" .. tostring(sid), "div", {
				class = "sb-bot-tabs",
				["data-drop-accept"] = "bottab:" .. tostring(sid) .. ":",
				on = {
					drop = function(u, ev)
						local tid_s, slot_s = string.match(ev.value or "", "^bottab:%d+:(%d+)\t(%d+)\t")
						local tid = tonumber(tid_s or "")
						local slot = tonumber(slot_s or "")
						if not tid or not slot then
							return
						end
						local old_idx: number? = nil
						for i, gt in ipairs(grp.tabs) do
							if gt.tab_id == tid then
								old_idx = i - 1
								break
							end
						end
						if old_idx == nil or slot == old_idx or slot == old_idx + 1 then
							return
						end
						local target_pos = math.clamp(if slot > old_idx then slot else (slot + 1), 1, #grp.tabs)
						shared.send(u, "order_tab", { tab_id = tid, position = target_pos })
					end,
				},
			})

			for _, t in ipairs(grp.tabs) do
				local t_status = tostring(t.status or "none")
				local t_cls = "sb-bot-tab"
					.. (if t.active == true then " on" else "")
					.. " "
					.. shared.status_class(t_status)
				local t_wrap = kit.place(scope, "bottab:" .. bref .. ":" .. tostring(t.tab_id), tabs_box, "div", {
					class = "sb-bot-tab-wrap",
					drag = { payload = "bottab:" .. tostring(sid) .. ":" .. tostring(t.tab_id), axis = "y", threshold = 5 },
					motion = CARD_MOTION,
				})
				local tkey = t_wrap.key .. "/r"
				local tab_label = tostring(t.title or ("Tab " .. tostring(t.pos or 1)))
				local trow = kit.el(t_wrap, "r", "div", {
					class = t_cls,
					on = {
						contextmenu = function(u, ev)
							local mx, my = shared.event_coords(ev)
							u.menu(tkey, {
								{ id = "focus", label = "Chuyển tới tab" },
								{ id = "rename", label = "Đổi tên tab" },
								"-",
								{ id = "close", label = "Đóng tab", destructive = true },
							}, { x = mx, y = my })
						end,
						menu = function(u, ev)
							if ev.value == "focus" then
								shared.send(u, "focus_pane", {
									session_id = t.session_id,
									tab_id = t.tab_id,
									pane_id = t.pane_id,
								})
							elseif ev.value == "rename" then
								shared.send(u, "rename_tab", {
									tab_id = t.tab_id,
									title = t.name or t.title,
								})
							elseif ev.value == "close" then
								shared.send(u, "bot_close_chat_tab", {
									tab_id = t.tab_id,
									pane_id = t.pane_id,
									session_id = t.session_id,
									skey = t.skey,
									session_name = t.session_name,
								})
							end
						end,
					},
				})
				local tmain = kit.el(trow, "m", "button", {
					class = "sb-bot-kid-main",
					title = tab_label,
					on = {
						click = function(u)
							shared.send(u, "focus_pane", {
								session_id = t.session_id,
								tab_id = t.tab_id,
								pane_id = t.pane_id,
							})
						end,
					},
				})
				local tdot_cls, tdot_tip = tab_status_dot_info(t_status)
				kit.el(tmain, "sdot", "span", { class = tdot_cls, title = tdot_tip })
				kit.el(tmain, "ico", "span", {
					class = "sb-tab-ico",
					icon = shared.safe_icon(t.icon, "terminal"),
				})
				kit.el(tmain, "t", "span", { class = "sb-tab-t", text = tab_label })
				if t_status == "waiting" then
					kit.el(tmain, "st", "span", {
						class = "sb-tab-st st-waiting",
						title = "Agent đang chờ",
						text = "chờ",
					})
				elseif t_status == "working" then
					kit.el(tmain, "st", "span", {
						class = "sb-tab-st st-working",
						title = "Agent đang chạy",
						text = "chạy",
					})
				elseif t_status == "unread" then
					kit.el(tmain, "st", "span", {
						class = "sb-tab-st st-unread",
						title = "Làm xong · chưa xem",
						text = "mới",
					})
				end
				local tx = kit.el(trow, "x", "button", {
					class = "sb-bot-kid-x",
					title = "Đóng tab chat",
					on = {
						click = function(u)
							shared.send(u, "bot_close_chat_tab", {
								tab_id = t.tab_id,
								pane_id = t.pane_id,
								session_id = t.session_id,
								skey = t.skey,
								session_name = t.session_name,
							})
						end,
					},
				})
				kit.el(tx, "i", "span", { class = "sb-ico-sm", icon = "x" })
			end
		end

		-- 2. Active workers
		for wi, w in ipairs(workers) do
			local wpart = "w_" .. tostring(wi)
			local wkey = kids.key .. "/" .. wpart
			local w_live_st = tostring(w.live_status or "working")
			local w_cls = "sb-bot-worker" .. (if w.is_focused == true then " on" else "")
			local wwrap = kit.el(kids, wpart, "div", {
				class = w_cls,
				on = {
					contextmenu = function(u, ev)
						local mx, my = shared.event_coords(ev)
						u.menu(wkey, {
							{ id = "open", label = "Mở pane worker" },
							{ id = "stop", label = "Dừng worker" },
							{ id = "release", label = "Release worker", destructive = true },
						}, { x = mx, y = my })
					end,
					menu = function(u, ev)
						if ev.value == "open" then
							shared.send(u, "bot_open_worker", {
								host = w.host_name or bot.host_name,
								session_name = w.tern_session_name,
								pane_id = w.tern_pane_id,
							})
						elseif ev.value == "stop" then
							shared.send(u, "bot_worker_stop", { host = w.host_name or bot.host_name, dispatch_id = w.dispatch_id })
						elseif ev.value == "release" then
							st.pending_bot_confirm[wkey] = {
								kind = "release_worker",
								payload = { host = w.host_name or bot.host_name, dispatch_id = w.dispatch_id, force = false, delete_branch = false },
							}
							u.confirm(wkey, {
								title = "Release worker \"" .. tostring(w.title or "Worker") .. "\"?",
								message = "Worktree/pane của worker này sẽ được giải phóng.",
								confirm = "Release",
								cancel = "Hủy",
								destructive = true,
								default = "cancel",
							})
						end
					end,
					confirm = function(u, ev)
						local pending = st.pending_bot_confirm[wkey]
						st.pending_bot_confirm[wkey] = nil
						if ev.value == "confirm" and pending and pending.kind == "release_worker" then
							shared.send(u, "bot_worker_release", pending.payload)
						end
					end,
				},
			})
			local wmain = kit.el(wwrap, "b", "button", {
				class = "sb-bot-kid-main",
				on = {
					click = function(u)
						shared.send(u, "bot_open_worker", {
							host = w.host_name or bot.host_name,
							session_name = w.tern_session_name,
							pane_id = w.tern_pane_id,
						})
					end,
				},
			})
			kit.el(wmain, "sdot", "span", {
				class = if w_live_st == "waiting" then "sb-tab-dot st-waiting pulse" else "sb-tab-dot st-working pulse",
				title = if w_live_st == "waiting" then "Worker đang chờ" else "Worker đang chạy",
			})
			kit.el(wmain, "i", "span", { class = "sb-bot-wk-ico", icon = "bolt" })
			kit.el(wmain, "t", "span", { class = "sb-tab-t", text = tostring(w.title or "Worker") })
			local whost = tostring(w.host_name or "")
			if whost ~= "" and string.lower(whost) ~= string.lower(tostring(bot.host_name or "")) then
				kit.el(wmain, "hc", "span", { class = "sb-bot-host-chip remote", text = whost })
			end
			kit.el(wmain, "st", "span", {
				class = if w_live_st == "waiting" then "sb-tab-st st-waiting" else "sb-tab-st st-working",
				text = if w_live_st == "waiting" then "chờ" else "worker",
			})

			local wacts = kit.el(wwrap, "wa", "div", { class = "sb-bot-wk-acts" })
			local wstop = kit.el(wacts, "st", "button", {
				class = "sb-bot-kid-x",
				title = "Dừng worker",
				on = {
					click = function(u)
						shared.send(u, "bot_worker_stop", { host = w.host_name or bot.host_name, dispatch_id = w.dispatch_id })
					end,
				},
			})
			kit.el(wstop, "i", "span", { class = "sb-ico-sm", icon = "stop" })

			local wrel = kit.el(wacts, "rl", "button", {
				class = "sb-bot-kid-x",
				title = "Release worker",
				on = {
					click = function(u)
						st.pending_bot_confirm[wkey] = {
							kind = "release_worker",
							payload = { host = w.host_name or bot.host_name, dispatch_id = w.dispatch_id, force = false, delete_branch = false },
						}
						u.confirm(wkey, {
							title = "Release worker \"" .. tostring(w.title or "Worker") .. "\"?",
							message = "Worktree/pane của worker này sẽ được giải phóng.",
							confirm = "Release",
							cancel = "Hủy",
							destructive = true,
							default = "cancel",
						})
					end,
				},
			})
			kit.el(wrel, "i", "span", { class = "sb-ico-sm", icon = "x" })
		end
	end
end

local function render_bot_list(
	kit: any,
	scope: any,
	parent: any,
	drag_scope: string,
	bot_list: { any },
	fold_bots: { [string]: boolean },
	st: any,
	q_lower: string,
	now_sec: number?,
	host_is_remote_map: { [string]: boolean },
	multi_host: boolean,
	force_hide_host_chip: boolean,
	group_by_dept: boolean?,
	show_dept_sub: boolean?
)
	local is_grouped = (group_by_dept == true)
	local scope_brefs: { string } = {}
	for _, b in ipairs(bot_list) do
		local br = tostring(b.bot_ref or (tostring(b.host_name or "local") .. "/" .. tostring(b.slug or "")))
		table.insert(scope_brefs, br)
	end

	local bl_props: { [string]: any } = {
		class = "sb-stage-list",
	}
	if not is_grouped then
		bl_props["data-drop-accept"] = "botcard:" .. drag_scope .. ":"
		bl_props.on = {
			drop = function(u, ev)
				local bref, slot_s = string.match(ev.value or "", "^botcard:[%w_%-]+:([^\t]+)\t(%d+)\t")
				local slot = tonumber(slot_s or "")
				if not bref or bref == "" or not slot then
					return
				end
				local old_idx: number? = nil
				for i, ref in ipairs(scope_brefs) do
					if ref == bref then
						old_idx = i - 1
						break
					end
				end
				if old_idx == nil or slot == old_idx or slot == old_idx + 1 then
					return
				end
				local target_pos = math.clamp(if slot > old_idx then slot else (slot + 1), 1, #scope_brefs)
				shared.send(u, "reorder_bot", {
					bot_ref = bref,
					pos = target_pos,
					scope_brefs = scope_brefs,
				})
			end,
		}
	end
	local bl = kit.el(parent, "bl", "div", bl_props)

	if is_grouped then
		local run_counts: { number } = {}
		local cur_rk: string? = nil
		local run_idx = 0
		for _, b in ipairs(bot_list) do
			local rk = string.lower(tostring(b.host_name or "local")) .. ":" .. tostring(b.dept_id or "")
			if rk ~= cur_rk then
				cur_rk = rk
				run_idx += 1
				run_counts[run_idx] = 1
			else
				run_counts[run_idx] += 1
			end
		end

		cur_rk = nil
		run_idx = 0
		for _, b in ipairs(bot_list) do
			local h_lbl = tostring(b.host_name or "local")
			local did = tostring(b.dept_id or "")
			local rk = string.lower(h_lbl) .. ":" .. did
			if rk ~= cur_rk then
				cur_rk = rk
				run_idx += 1
				local d_name = if type(b.dept_name) == "string" and b.dept_name ~= "" then b.dept_name else "Chưa phân phòng"
				render_dept_divider(
					kit,
					bl,
					"bdg_" .. tostring(run_idx),
					h_lbl,
					did,
					d_name,
					tostring(b.dept_color or ""),
					run_counts[run_idx] or 1
				)
			end
			local bhl = string.lower(h_lbl)
			local is_rem = host_is_remote_map[bhl] == true
			local show_hc = (not force_hide_host_chip) and (is_rem or multi_host)
			render_bot_card(kit, scope, bl, b, fold_bots, st, q_lower, now_sec, show_hc, is_rem, drag_scope, true, false)
		end
	else
		for _, b in ipairs(bot_list) do
			local bhl = string.lower(tostring(b.host_name or "local"))
			local is_rem = host_is_remote_map[bhl] == true
			local show_hc = (not force_hide_host_chip) and (is_rem or multi_host)
			render_bot_card(kit, scope, bl, b, fold_bots, st, q_lower, now_sec, show_hc, is_rem, drag_scope, false, show_dept_sub)
		end
	end
end

local function filter_pill(
	kit: any,
	parent: any,
	key: string,
	label: string,
	count: number,
	active: boolean,
	dot_cls: string?,
	tone_cls: string?,
	on_click: (any) -> ()
)
	local cls = "sb-bfpill"
		.. (if active then " on" else "")
		.. (if tone_cls and tone_cls ~= "" then (" " .. tone_cls) else "")
	local btn = kit.el(parent, key, "button", {
		class = cls,
		on = { click = on_click },
	})
	if dot_cls and dot_cls ~= "" then
		kit.el(btn, "d", "span", { class = dot_cls })
	end
	kit.el(btn, "l", "span", { text = label })
	kit.el(btn, "n", "span", { class = "sb-bfpill-n", text = tostring(count) })
end

function M.render(kit: any, scope: any, parent: any, model: any, st: any, cb: any, q_lower: string)
	local bdata = model.bots or {}
	local hosts = bdata.hosts or {}
	local all_bots = bdata.bots or {}
	local fold_hosts = model.fold_bot_hosts or {}
	local fold_bots = model.fold_bots or {}
	local group_by = if model.bots_group_by == "host" then "host" else "status"
	local hide_empty = model.bots_hide_empty == true
	local active_filter = tostring(st.bot_filter or "all")
	local now_sec = model.now_sec

	local host_is_remote_map: { [string]: boolean } = {}
	for _, h in ipairs(hosts) do
		local hn = string.lower(tostring(h.host_name or ""))
		if hn ~= "" then
			host_is_remote_map[hn] = (h.host_kind == "remote")
		end
	end
	local multi_host = #hosts > 1

	local wrap = kit.el(parent, "bots", "div", { class = "sb-bots-root" })

	-- Top view-toggle & action bar
	local bar = kit.el(wrap, "bar", "div", { class = "sb-bots-bar" })
	local seg = kit.el(bar, "seg", "div", { class = "sb-bots-seg" })
	kit.el(seg, "status", "button", {
		class = if group_by == "status" then "sb-bots-seg-btn on" else "sb-bots-seg-btn",
		text = "Trạng thái",
		on = {
			click = function(u)
				shared.send(u, "set_bots_group_by", { mode = "status" })
			end,
		},
	})
	kit.el(seg, "host", "button", {
		class = if group_by == "host" then "sb-bots-seg-btn on" else "sb-bots-seg-btn",
		text = "Host",
		on = {
			click = function(u)
				shared.send(u, "set_bots_group_by", { mode = "host" })
			end,
		},
	})

	local acts = kit.el(bar, "acts", "div", { class = "sb-bar-acts" })
	icon_btn(kit, acts, "new", "plus", "Tạo Bot mới", st.bot_create_open == true, function(u)
		cb.toggle_bot_create(u)
	end)
	icon_btn(kit, acts, "ref", "refresh", "Làm mới Bots", false, function(u)
		shared.send(u, "bot_refresh", {})
	end)
	icon_btn(kit, acts, "ov", "eye", "Mở Command Center Bots", false, function(u)
		shared.send(u, "open_overview", { tab = "bots" })
	end)

	-- Interactive live status filter strip
	if bdata.available and #all_bots > 0 then
		local fstrip = kit.el(wrap, "fstrip", "div", { class = "sb-bots-fstrip" })
		filter_pill(kit, fstrip, "all", "Tất cả", #all_bots, active_filter == "all", nil, nil, function(u)
			cb.set_bot_filter(u, "all")
		end)
		filter_pill(kit, fstrip, "working", "Chạy", tonumber(bdata.working_bots) or 0, active_filter == "working", "sb-dot st-working", "run", function(u)
			cb.set_bot_filter(u, "working")
		end)
		filter_pill(kit, fstrip, "active", "Đang mở", tonumber(bdata.live_sessions_total) or 0, active_filter == "active", "sb-dot st-unread", "live", function(u)
			cb.set_bot_filter(u, "active")
		end)
		local ny_bots = tonumber(bdata.waiting_bots) or 0
		if ny_bots > 0 then
			filter_pill(kit, fstrip, "ny", "Chờ", ny_bots, active_filter == "needs_you", "sb-dot st-waiting pulse", "wait", function(u)
				cb.set_bot_filter(u, "needs_you")
			end)
		end
	end

	if st.bot_create_open then
		render_create_drawer(kit, wrap, bdata, st, cb)
	end

	local has_active_filter = (active_filter ~= "all") or (q_lower ~= "")
	local function passes_filters(bot: any): boolean
		return bot_matches_filter(bot, active_filter) and shared.bot_matches_query(bot, q_lower)
	end

	local bot_host_w = 0
	if bdata.available and #all_bots > 0 and group_by == "status" and multi_host then
		local visible_hosts: { string } = {}
		for _, sg in ipairs(bdata.status_groups or {}) do
			local folded = (sg.folded == true) and (q_lower == "")
			if not folded then
				local cnt = 0
				local sg_hosts: { string } = {}
				for _, b in ipairs(sg.bots or {}) do
					if passes_filters(b) then
						cnt += 1
						local hn = tostring(b.host_name or "")
						if hn ~= "" then
							table.insert(sg_hosts, hn)
						end
					end
				end
				if cnt > 0 then
					for _, hn in ipairs(sg_hosts) do
						table.insert(visible_hosts, hn)
					end
				end
			end
		end
		if #visible_hosts > 0 then
			bot_host_w = shared.estimate_host_pill_width(visible_hosts)
		end
	end

	local scroll = kit.el(wrap, "list", "div", {
		class = "sb-board sb-bots-board",
		["--sb-host-w"] = if bot_host_w > 0 then (tostring(bot_host_w) .. "px") else nil,
	})
	if not bdata.available then
		local box = kit.el(scroll, "off", "div", { class = "sb-empty-box" })
		kit.el(box, "t", "div", { class = "sb-empty", text = "tern-bot chưa chạy hoặc chưa build cạnh plugin." })
		kit.el(box, "btn", "button", {
			class = "sb-empty-cta",
			text = "Thử kết nối lại",
			on = {
				click = function(u)
					shared.send(u, "bot_refresh", {})
				end,
			},
		})
		return
	end

	if #all_bots == 0 and #hosts == 0 then
		local box = kit.el(scroll, "empty", "div", { class = "sb-empty-box" })
		kit.el(box, "t", "div", { class = "sb-empty", text = "Chưa có host hoặc bot nào." })
		kit.el(box, "btn", "button", {
			class = "sb-empty-cta",
			text = "+ Tạo Bot đầu tiên",
			on = {
				click = function(u)
					cb.toggle_bot_create(u)
				end,
			},
		})
		return
	end

	local total_matched = 0
	for _, b in ipairs(all_bots) do
		if passes_filters(b) then
			total_matched += 1
		end
	end

	if group_by == "status" then
		if #all_bots == 0 then
			local box = kit.el(scroll, "nobots", "div", { class = "sb-empty-box" })
			kit.el(box, "t", "div", { class = "sb-empty", text = "Chưa có bot nào." })
			kit.el(box, "btn", "button", {
				class = "sb-empty-cta",
				text = "+ Tạo Bot đầu tiên",
				on = {
					click = function(u)
						cb.toggle_bot_create(u)
					end,
				},
			})
			return
		end

		if total_matched == 0 and has_active_filter then
			local box = kit.el(scroll, "nomatch", "div", { class = "sb-empty-box" })
			kit.el(box, "t", "div", { class = "sb-empty", text = "Không có bot khớp bộ lọc." })
			kit.el(box, "btn", "button", {
				class = "sb-empty-cta",
				text = "Xóa bộ lọc",
				on = {
					click = function(u)
						cb.clear_bot_filters(u)
					end,
				},
			})
			return
		end

		for _, sg in ipairs(bdata.status_groups or {}) do
			local sg_id = tostring(sg.id or "standby")
			local filtered: { any } = {}
			local has_cur = false
			local cur_name: string? = nil
			for _, b in ipairs(sg.bots or {}) do
				if passes_filters(b) then
					table.insert(filtered, b)
					if b.is_current == true and not has_cur then
						has_cur = true
						cur_name = tostring(b.name or b.slug)
					end
				end
			end

			local skip = false
			if sg.auto_hide_empty == true and #filtered == 0 then
				skip = true
			elseif #filtered == 0 and (hide_empty or has_active_filter) then
				skip = true
			end

			if not skip then
				local folded = (sg.folded == true) and (q_lower == "")
				local meta = shared.BOT_STATUS_META[sg_id] or { label = tostring(sg.label or sg_id), cls = "bot-standby" }
				local sec = kit.el(scroll, "bs_" .. sg_id, "section", {
					class = "sb-stage stage-bot-" .. sg_id
						.. (if folded then " folded" else "")
						.. (if folded and has_cur then " has-cur" else ""),
				})
				local head = kit.el(sec, "h", "div", { class = "sb-stage-h" })
				local tg = kit.el(head, "tg", "button", {
					class = "sb-stage-tg",
					on = {
						click = function(u)
							shared.send(u, "toggle_fold_bot_stage", { stage = sg_id })
						end,
					},
				})
				kit.el(tg, "cv", "span", { class = "sb-ico-sm sb-stage-cv", icon = if folded then "chev-r" else "chev" })
				kit.el(tg, "rl", "span", { class = "sb-stage-rule l" })
				local pill = kit.el(tg, "pill", "span", { class = "sb-stage-pill" })
				kit.el(pill, "dot", "span", { class = "sb-stage-dot " .. meta.cls })
				kit.el(pill, "lbl", "span", { class = "sb-stage-lbl", text = meta.label })
				kit.el(tg, "rr", "span", { class = "sb-stage-rule r" })

				local rwrap = kit.el(head, "r", "div", { class = "sb-stage-r" })
				if folded and has_cur and cur_name then
					kit.el(rwrap, "cur", "span", {
						class = "sb-stage-cur",
						text = cur_name,
						title = "Bot đang xem: " .. cur_name,
					})
				end
				local cnt_cls = if sg_id == "working" and #filtered > 0
					then "sb-badge run"
					elseif sg_id == "active" and #filtered > 0 then "sb-badge live"
					else "sb-badge total"
				local cnt_el = kit.el(rwrap, "cnt", "span", { class = cnt_cls })
				if sg_id == "working" and #filtered > 0 then
					kit.el(cnt_el, "d", "span", { class = "sb-bdot st-working" })
				elseif sg_id == "active" and #filtered > 0 then
					kit.el(cnt_el, "d", "span", { class = "sb-bdot st-done" })
				end
				kit.el(cnt_el, "n", "span", { class = "sb-bnum", text = tostring(#filtered) })

				if not folded then
					if #filtered == 0 then
						kit.el(sec, "empty", "div", {
							class = "sb-bots-col-empty",
							text = COL_EMPTY_TEXT[sg_id] or "Trống",
						})
					else
						local ds = "st_" .. string.gsub(sg_id, "[^%w_%-]", "_")
						local auto_dept = (sg_id == "standby" or sg_id == "paused")
						render_bot_list(kit, scope, sec, ds, filtered, fold_bots, st, q_lower, now_sec, host_is_remote_map, multi_host, false, auto_dept, false)
					end
				end
			end
		end
	else
		-- Host view mode
		local bots_by_host: { [string]: { any } } = {}
		local host_order: { any } = {}
		local seen_host: { [string]: boolean } = {}
		for _, h in ipairs(hosts) do
			local hn = tostring(h.host_name or "")
			if hn ~= "" then
				local key = string.lower(hn)
				if not seen_host[key] then
					seen_host[key] = true
					table.insert(host_order, h)
					bots_by_host[key] = {}
				end
			end
		end
		for _, b in ipairs(all_bots) do
			if passes_filters(b) then
				local hn = tostring(b.host_name or "local")
				local key = string.lower(hn)
				if not seen_host[key] then
					seen_host[key] = true
					table.insert(host_order, {
						host_name = hn,
						host_kind = "local",
						transport = "local",
						online = true,
						enabled = true,
						install_state = "ready",
					})
					bots_by_host[key] = {}
				end
				table.insert(bots_by_host[key], b)
			end
		end

		if total_matched == 0 and has_active_filter then
			local box = kit.el(scroll, "nomatch", "div", { class = "sb-empty-box" })
			kit.el(box, "t", "div", { class = "sb-empty", text = "Không có bot khớp bộ lọc." })
			kit.el(box, "btn", "button", {
				class = "sb-empty-cta",
				text = "Xóa bộ lọc",
				on = {
					click = function(u)
						cb.clear_bot_filters(u)
					end,
				},
			})
			return
		end

		for _, h in ipairs(host_order) do
			local hname = tostring(h.host_name or "local")
			local hkey = string.lower(hname)
			local hbots = bots_by_host[hkey] or {}
			local skip_host = (#hbots == 0) and (has_active_filter or hide_empty)
			if not skip_host then
				local hfolded = (fold_hosts[hname] == true or fold_hosts[hkey] == true) and (q_lower == "")
				local is_remote = (h.host_kind == "remote")
				local inst_lbl, inst_tone = shared.install_state_info(h.install_state)

				local sec = kit.el(scroll, "bh_" .. string.gsub(hname, "[^%w_%-]", "_"), "section", { class = "sb-stage sb-host-stage" })
				local hh = kit.el(sec, "h", "div", { class = "sb-bhost-h" })
				local tg = kit.el(hh, "tg", "button", {
					class = "sb-stage-tg",
					on = {
						click = function(u)
							shared.send(u, "toggle_fold_bot_host", { host_name = hname })
						end,
					},
				})
				kit.el(tg, "cv", "span", { class = "sb-ico-sm", icon = if hfolded then "chev-r" else "chev" })
				kit.el(tg, "dot", "span", { class = host_status_dot_cls(h) })
				kit.el(tg, "hi", "span", {
					class = "sb-ico-sm",
					icon = if is_remote then "server" else "laptop",
				})
				kit.el(tg, "nm", "span", { class = "sb-bhost-nm", text = hname })
				kit.el(tg, "tr", "span", { class = "sb-bhost-tr", text = shared.host_transport_label(h.transport) })
				kit.el(tg, "cnt", "span", { class = "sb-badge total", text = tostring(#hbots) })

				if h.update_available then
					local utitle = if h.plugin_update_available
						then ("Cập nhật tern-bot / plugin trên " .. hname)
						else ("Cập nhật tern-bot trên " .. hname)
					local up = kit.el(hh, "upd", "button", {
						class = "sb-mini-btn warn",
						title = utitle,
						on = {
							click = function(u)
								shared.send(u, "bot_host_update", { host_name = hname, force = false })
							end,
						},
					})
					kit.el(up, "i", "span", { class = "sb-ico-sm", icon = "download" })
				end

				if is_remote then
					kit.el(hh, "en", "button", {
						class = if h.enabled then "sb-switch on" else "sb-switch",
						title = if h.enabled then "Tắt bot trên host này" else "Bật & cài bot trên host này",
						on = {
							click = function(u)
								shared.send(u, "bot_host_set_enabled", { host_name = hname, enabled = not h.enabled })
							end,
						},
					})
				end

				if not hfolded then
					if h.last_error then
						kit.el(sec, "err", "div", { class = "sb-bhost-err", text = tostring(h.last_error) })
					elseif is_remote and h.install_state ~= "ready" and h.install_state ~= "disabled" then
						kit.el(sec, "inst", "div", {
							class = "sb-bhost-note " .. inst_tone,
							text = inst_lbl .. (if h.install_step then (" · " .. h.install_step) else ""),
						})
					end
					if #hbots == 0 then
						kit.el(sec, "none", "div", { class = "sb-bots-col-empty", text = "Chưa có bot trên host này" })
					else
						local ds = "h_" .. string.gsub(hkey, "[^%w_%-]", "_")
						render_bot_list(kit, scope, sec, ds, hbots, fold_bots, st, q_lower, now_sec, host_is_remote_map, multi_host, true, false, true)
					end
				end
			end
		end
	end
end

return M
