--!strict
-- [ui.overview] 6-column horizontal Kanban board with resizable columns,
-- native cross-column drag/drop, FLIP motion, and 1-click jump & close.

local shared = require("ui_shared")

local M = {}

local CARD_MOTION = table.freeze({ flip = 220, bounce = 0.05 })

local function render_card(kit: any, scope: any, list_node: any, sess: any)
	local skey = sess.skey
	local card = kit.place(scope, "ov_sess:" .. skey, list_node, "div", {
		class = "ov-card"
			.. (if sess.current then " cur" else "")
			.. (if sess.dormant then " dormant" else "")
			.. (if sess.is_bot then " bot" else "")
			.. " "
			.. shared.status_class(sess.status),
		drag = { payload = "sess:" .. skey, axis = "both", threshold = 5 },
		motion = CARD_MOTION,
	})

	local head_key = card.key .. "/h"
	local bot_ref = if sess.is_bot == true and type(sess.bot_ref) == "string" then sess.bot_ref else ""
	local effective_cwd = if sess.is_bot == true
			and type(sess.bot_home_dir) == "string"
			and sess.bot_home_dir ~= ""
		then sess.bot_home_dir
		else sess.last_cwd
	local function launch_ov_agent(u: any, agent_name: string)
		if sess.is_bot == true and bot_ref ~= "" then
			shared.send(u, "bot_open_chat", {
				bot_ref = bot_ref,
				new_chat = (sess.dormant ~= true),
				agent = agent_name,
				close_overview = true,
			})
		else
			shared.send(u, "new_tab", {
				host_id = sess.host_id,
				session_id = sess.id,
				host_name = sess.host_name,
				session_name = sess.name,
				cwd = effective_cwd,
				is_bot = sess.is_bot == true,
				bot_ref = bot_ref,
				omp = (agent_name == "omp"),
				agy = (agent_name == "agy"),
				close_overview = true,
			})
		end
	end
	local head = kit.el(card, "h", "div", {
		class = "ov-card-h",
		on = {
			click = function(u)
				if sess.dormant then
					shared.send(u, "new_tab", {
						host_id = 0,
						session_id = 0,
						host_name = sess.host_name,
						session_name = sess.name,
						cwd = effective_cwd,
						is_bot = sess.is_bot == true,
						bot_ref = bot_ref,
						omp = false,
						close_overview = true,
					})
				else
					shared.send(u, "focus_session", { session_id = sess.id, close_overview = true })
				end
			end,
			contextmenu = function(u, ev)
				local mx, my = shared.event_coords(ev)
				local rows: { any } = {
					{ id = "focus", label = if sess.dormant then "Mở lại session" else "Nhảy tới session" },
					{ id = "new_tab", label = "Tab terminal mới" },
					{ id = "new_omp", label = "Tab OMP agent mới" },
					{ id = "new_agy", label = "Tab Agy agent mới" },
					"-",
				}
				for _, m in ipairs(shared.move_menu_items(sess.stage)) do
					table.insert(rows, m)
				end
				table.insert(rows, "-")
				table.insert(rows, { id = "rename", label = "Đổi tên session" })
				table.insert(rows, { id = "close", label = if sess.dormant then "Xóa khỏi danh sách" else "Đóng session", destructive = true })
				u.menu(head_key, rows, { x = mx, y = my })
			end,
			menu = function(u, ev)
				local id = ev.value
				if id == "focus" then
					if sess.dormant then
						shared.send(u, "new_tab", { host_id = 0, session_id = 0, host_name = sess.host_name, session_name = sess.name, cwd = effective_cwd, is_bot = sess.is_bot == true, bot_ref = bot_ref, omp = false, close_overview = true })
					else
						shared.send(u, "focus_session", { session_id = sess.id, close_overview = true })
					end
				elseif id == "new_tab" then
					shared.send(u, "new_tab", { host_id = sess.host_id, session_id = sess.id, host_name = sess.host_name, session_name = sess.name, cwd = effective_cwd, is_bot = sess.is_bot == true, bot_ref = bot_ref, omp = false, close_overview = true })
				elseif id == "new_omp" then
					launch_ov_agent(u, "omp")
				elseif id == "new_agy" then
					launch_ov_agent(u, "agy")
				elseif string.sub(id, 1, 5) == "move:" then
					shared.send(u, "move_session", { skey = skey, stage = string.sub(id, 6) })
				elseif id == "rename" then
					shared.send(u, "rename_session", { session_id = sess.id, old_skey = skey, old_name = sess.name })
				elseif id == "close" then
					if sess.dormant then
						shared.send(u, "close_session", { session_id = 0, skey = skey })
					else
						u.confirm(head_key, {
							title = "Đóng session \"" .. tostring(sess.name) .. "\"?",
							message = "Các tab đang mở trong session này sẽ được đóng.",
							confirm = "Đóng session",
							cancel = "Hủy",
							destructive = true,
							default = "cancel",
						})
					end
				end
			end,
			confirm = function(u, ev)
				if ev.value == "confirm" then
					shared.send(u, "close_session", { session_id = sess.id, skey = skey })
				end
			end,
		},
	})

	kit.el(head, "dot", "span", { class = "ov-dot " .. (if sess.dormant then "st-none" else shared.status_class(sess.status)) .. (if sess.status == "working" or sess.status == "waiting" then " pulse" else "") })
	kit.el(head, "nm", "span", { class = "ov-card-nm", text = sess.name or "" })
	if sess.host_kind == "remote" then
		kit.el(head, "host", "span", { class = "ov-host", text = sess.host_name or "remote" })
	elseif sess.dormant then
		kit.el(head, "dm", "span", { class = "ov-host muted", text = "dormant" })
	end
	if sess.current then
		kit.el(head, "cur", "span", { class = "ov-cur-tag", text = "Đang mở" })
	end

	local tabs = sess.tabs or {}
	if #tabs > 0 then
		local tbox = kit.el(card, "tabs", "div", { class = "ov-card-tabs" })
		local shown_tabs: { any } = {}
		local active_overflow: any = nil
		for idx, tab in ipairs(tabs) do
			if idx <= 4 then
				table.insert(shown_tabs, tab)
			elseif tab.active == true and not active_overflow then
				active_overflow = tab
			end
		end
		if active_overflow then
			shown_tabs[4] = active_overflow
		end
		for idx, tab in ipairs(shown_tabs) do
			local tr = kit.el(tbox, "t" .. tostring(tab.id), "button", {
				class = "ov-tab" .. (if tab.active then " on" else "") .. " " .. shared.status_class(tab.status),
				on = {
					click = function(u)
						shared.send(u, "focus_tab", { session_id = sess.id, tab_id = tab.id, close_overview = true })
					end,
				},
			})
			kit.el(tr, "ico", "span", { class = "ov-ico-sm", icon = shared.safe_icon(tab.icon, "terminal") })
			kit.el(tr, "lbl", "span", { class = "ov-tab-lbl", text = tab.title or ("Tab " .. tostring(tab.pos or idx)) })
			if tab.status == "working" or tab.status == "waiting" or tab.status == "unread" then
				kit.el(tr, "dot", "span", { class = "ov-dot " .. shared.status_class(tab.status) .. (if tab.status ~= "unread" then " pulse" else "") })
			end
		end
		if #tabs > #shown_tabs then
			kit.el(tbox, "more", "div", { class = "ov-more", text = "+" .. tostring(#tabs - #shown_tabs) .. " tab khác" })
		end
	elseif sess.last_cwd and sess.last_cwd ~= "" then
		kit.el(card, "cwd", "div", { class = "ov-card-cwd", text = shared.short_cwd(sess.last_cwd) })
	end
end

function M.render(kit: any, scope: any, parent: any, model: any, q_lower: string, col_resize: any, cb: any)
	local board = kit.el(parent, "board", "div", { class = "ov-board" })
	local bv = model.badge_vis or {}
	local hide_empty = model.hide_empty == true

	for _, g in ipairs(model.groups or {}) do
		local reg = shared.filter_sessions(g.regular or {}, q_lower)
		local bots = shared.filter_sessions(g.bots or {}, q_lower)
		local total_vis = #reg + #bots

		if g.visible ~= false and not (hide_empty and total_vis == 0) then
			local col_w = if col_resize and col_resize.stage == g.id then col_resize.live_w else (g.col_w or 240)
			local col_node = kit.el(board, "col_" .. g.id, "section", {
				class = "ov-col stage-" .. g.id,
				["--ov-col-w"] = tostring(col_w) .. "px",
			})

			local head = kit.el(col_node, "h", "div", { class = "ov-col-h" })
			kit.el(head, "dot", "span", { class = "ov-stage-dot stage-" .. g.id })
			kit.el(head, "lbl", "span", { class = "ov-col-lbl", text = g.label })

			local badges = kit.el(head, "b", "div", { class = "ov-badges" })
			local counts = g.counts or {}
			if bv.waiting ~= false and (counts.waiting or 0) > 0 then
				kit.el(badges, "w", "span", { class = "ov-badge wait", text = tostring(counts.waiting) })
			end
			if bv.running ~= false and (counts.running or 0) > 0 then
				kit.el(badges, "r", "span", { class = "ov-badge run", text = tostring(counts.running) })
			end
			kit.el(badges, "n", "span", { class = "ov-badge total", text = tostring(total_vis) })

			local add_btn = kit.el(head, "add", "button", {
				class = "ov-ibtn-sm",
				title = "Tạo session ở " .. g.label,
				on = {
					click = function(u)
						shared.send(u, "new_session", { stage = g.id, prompt_name = true })
					end,
				},
			})
			kit.el(add_btn, "i", "span", { class = "ov-ico-sm", icon = "plus" })

			local list = kit.el(col_node, "list", "div", {
				class = "ov-col-list",
				["data-drop-accept"] = "sess:",
				on = {
					drop = function(u, ev)
						local skey, slot_s = string.match(ev.value or "", "^sess:([^\t]+)\t(%d+)\t")
						local slot = tonumber(slot_s or "")
						if skey and skey ~= "" and slot then
							shared.send(u, "move_session", { skey = skey, stage = g.id, pos = slot + 1 })
						end
					end,
				},
			})

			if total_vis == 0 then
				kit.el(list, "empty", "div", { class = "ov-drop-hint", text = "Kéo session vào đây" })
			else
				for _, sess in ipairs(reg) do
					render_card(kit, scope, list, sess)
				end
				if #bots > 0 then
					local expanded = (g.bots_expanded == true) or (q_lower ~= "")
					kit.el(list, "botpill", "button", {
						class = "ov-bot-pill",
						text = (if expanded then "▾ " else "▸ ") .. tostring(#bots) .. " bot sessions",
						on = {
							click = function(u)
								shared.send(u, "toggle_group_bots", { stage = g.id })
							end,
						},
					})
					if expanded then
						for _, sess in ipairs(bots) do
							render_card(kit, scope, list, sess)
						end
					end
				end
			end

			-- Column right-edge resize grip
			kit.el(col_node, "grip", "div", {
				class = "ov-col-grip",
				title = "Kéo đổi độ rộng cột (double-click đặt lại 240px)",
				on = {
					pointerdown = function(u, ev)
						local mx = shared.event_coords(ev)
						if mx then
							cb.start_col_resize(u, g.id, mx, col_w)
						end
					end,
					dblclick = function(u)
						shared.send(u, "set_overview_col_width", { stage = g.id, width_px = 240 })
					end,
				},
			})
		end
	end
end

return M
