--!strict
-- [ui.sidebar] header toolbar, live status pills, search bar & filter drawers.

local shared = require("ui_shared")

local M = {}

local function icon_btn(kit: any, parent: any, key: string, ico: string, title: string, active: boolean, on_click: (any, any) -> ())
	local btn = kit.el(parent, key, "button", {
		class = if active then "sb-ibtn on" else "sb-ibtn",
		title = title,
		["aria-label"] = title,
		on = { click = on_click },
	})
	kit.el(btn, "i", "span", { class = "sb-ico", icon = ico })
	return btn
end

function M.render(kit: any, parent: any, model: any, st: any, cb: any)
	local totals = model.totals or {}
	local running = totals.running or 0
	local waiting = totals.waiting or 0
	local unread = totals.unread or 0

	-- Header toolbar
	local bar = kit.el(parent, "toolbar", "header", { class = "sb-bar" })
	local brand = kit.el(bar, "brand", "div", { class = "sb-brand" })
	kit.el(brand, "ico", "span", { class = "sb-brand-ico", icon = "kanban" })
	kit.el(brand, "lbl", "span", { class = "sb-brand-lbl", text = "Kanban" })

	if waiting > 0 then
		local pill = kit.el(brand, "wait", "span", { class = "sb-stat warn" })
		kit.el(pill, "dot", "span", { class = "sb-dot st-waiting pulse" })
		kit.el(pill, "n", "span", { class = "sb-stat-n", text = tostring(waiting) })
	end
	if running > 0 then
		local pill = kit.el(brand, "run", "span", { class = "sb-stat run" })
		kit.el(pill, "dot", "span", { class = "sb-dot st-working pulse" })
		kit.el(pill, "n", "span", { class = "sb-stat-n", text = tostring(running) })
	end
	if waiting == 0 and running == 0 and unread > 0 then
		local pill = kit.el(brand, "unr", "span", { class = "sb-stat info" })
		kit.el(pill, "dot", "span", { class = "sb-dot st-unread" })
		kit.el(pill, "n", "span", { class = "sb-stat-n", text = tostring(unread) })
	end

	local acts = kit.el(bar, "acts", "div", { class = "sb-bar-acts" })
	icon_btn(kit, acts, "search", "search", "Tìm kiếm (Ctrl+F)", st.search_open, function(u)
		cb.toggle_search(u)
	end)
	icon_btn(kit, acts, "overview", "eye", "Mở Tổng quan (Ctrl+Alt+O)", false, function(u)
		shared.send(u, "open_overview", {})
	end)
	icon_btn(kit, acts, "filter", "sliders", "Bộ lọc & hiển thị", st.filter_open, function(u)
		cb.toggle_filter(u)
	end)

	local more_key = acts.key .. "/more"
	local more = kit.el(acts, "more", "button", {
		class = "sb-ibtn",
		title = "Tùy chọn sidebar",
		["aria-label"] = "Tùy chọn sidebar",
		on = {
			click = function(u, ev)
				local mx, my = shared.event_coords(ev)
				local side_label = if model.side == "right" then "Chuyển sang Trái" else "Chuyển sang Phải"
				local ah_label = if model.auto_hide then "Ghim cố định (tắt Auto-hide)" else "Bật Auto-hide (ngăn kính)"
				local cmd_label = if model.show_cmd_tabs ~= false then "Ẩn tab chỉ có terminal" else "Hiện tab chỉ có terminal"
				local bots_label = if model.show_bots_in_sidebar then "Ẩn tab Bots" else "Hiện tab Bots"
				u.menu(more_key, {
					{ id = "new_todo", label = "Session mới (TODO)" },
					{ id = "open_overview", label = "Mở Tổng quan", keys = "Ctrl+Alt+O" },
					{ id = "open_popout", label = "Mở Kanban ở cửa sổ riêng", keys = "Ctrl+Alt+P" },
					"-",
					{ id = "flip_side", label = side_label },
					{ id = "toggle_autohide", label = ah_label },
					{ id = "reset_width", label = "Đặt lại độ rộng (340px)" },
					"-",
					{ id = "toggle_cmd_tabs", label = cmd_label },
					{ id = "cycle_bot_mode", label = "Bot sessions: " .. shared.bot_mode_label(model.bot_session_mode) },
					{ id = "toggle_bots_tab", label = bots_label },
					"-",
					{ id = "refresh", label = "Làm mới" },
					{ id = "hide", label = "Ẩn sidebar", keys = "Ctrl+Alt+B" },
				}, { x = mx, y = my })
			end,
			menu = function(u, ev)
				local id = ev.value
				if id == "new_todo" then
					shared.send(u, "new_session", { stage = "todo", prompt_name = true })
				elseif id == "open_overview" then
					shared.send(u, "open_overview", {})
				elseif id == "open_popout" then
					shared.send(u, "open_popout", {})
				elseif id == "flip_side" then
					shared.send(u, "flip_side", {})
				elseif id == "toggle_autohide" then
					shared.send(u, "toggle_autohide", {})
				elseif id == "reset_width" then
					shared.send(u, "set_width", { width_px = 340 })
				elseif id == "toggle_cmd_tabs" then
					shared.send(u, "toggle_cmd_tabs", {})
				elseif id == "cycle_bot_mode" then
					shared.send(u, "cycle_bot_mode", {})
				elseif id == "toggle_bots_tab" then
					shared.send(u, "toggle_bots_tab", {})
				elseif id == "refresh" then
					shared.send(u, "refresh", {})
				elseif id == "hide" then
					shared.send(u, "toggle_visible", { visible = false })
				end
			end,
		},
	})
	kit.el(more, "i", "span", { class = "sb-ico", icon = "more" })

	local is_bots_tab = (model.sidebar_tab == "bots" and model.show_bots_in_sidebar == true)

	-- Optional Sessions / Bots segmented tab bar
	if model.show_bots_in_sidebar == true then
		local tabs = kit.el(parent, "modetabs", "div", { class = "sb-mtabs" })
		local active_tab = model.sidebar_tab or "sessions"
		local sess_count = totals.total_sessions or 0
		local bs = model.bots_summary or {}
		local ny = bs.waiting or 0
		local bw = bs.working_bots or 0
		local bl = bs.live_sessions or 0
		local bots_count = bs.bots or 0

		local t_sess = kit.el(tabs, "sessions", "button", {
			class = if active_tab == "sessions" then "sb-mtab on" else "sb-mtab",
			on = {
				click = function(u)
					shared.send(u, "set_sidebar_tab", { tab = "sessions" })
				end,
			},
		})
		kit.el(t_sess, "ico", "span", { class = "sb-mtab-ico", icon = "layers" })
		kit.el(t_sess, "lbl", "span", { class = "sb-mtab-lbl", text = "Sessions" })
		if sess_count > 0 then
			kit.el(t_sess, "n", "span", { class = "sb-mtab-badge", text = tostring(sess_count) })
		end

		local t_bots = kit.el(tabs, "bots", "button", {
			class = if active_tab == "bots" then "sb-mtab on" else "sb-mtab",
			on = {
				click = function(u)
					shared.send(u, "set_sidebar_tab", { tab = "bots" })
				end,
			},
		})
		kit.el(t_bots, "ico", "span", { class = "sb-mtab-ico", icon = "rocket" })
		kit.el(t_bots, "lbl", "span", { class = "sb-mtab-lbl", text = "Bots" })
		if ny > 0 then
			kit.el(t_bots, "n", "span", { class = "sb-mtab-badge warn", text = tostring(ny) })
		elseif bw > 0 then
			kit.el(t_bots, "n", "span", { class = "sb-mtab-badge run", text = tostring(bw) })
		elseif bl > 0 then
			kit.el(t_bots, "n", "span", { class = "sb-mtab-badge live", text = tostring(bl) })
		elseif bots_count > 0 then
			kit.el(t_bots, "n", "span", { class = "sb-mtab-badge", text = tostring(bots_count) })
		end
	end

	-- Search bar
	if st.search_open then
		local srow = kit.el(parent, "searchbar", "div", { class = "sb-search" })
		kit.el(srow, "ico", "span", { class = "sb-search-ico", icon = "search" })
		kit.el(srow, "q", "input", {
			class = "sb-search-in",
			placeholder = if is_bots_tab then "Lọc bot, host, agent, chat, worker…" else "Lọc session, tab, agent, cwd…",
			value = st.search_query,
			debounce = 40,
			keys = {
				["escape"] = "close_search",
			},
			on = {
				input = function(u, ev)
					cb.set_search(u, ev.value or "")
				end,
				shortcut = function(u, ev)
					if ev.value == "close_search" then
						cb.close_search(u)
					end
				end,
			},
		})
		local clr = kit.el(srow, "clr", "button", {
			class = "sb-search-clr",
			title = "Đóng tìm kiếm (Esc)",
			on = {
				click = function(u)
					cb.close_search(u)
				end,
			},
		})
		kit.el(clr, "x", "span", { class = "sb-ico", icon = "x" })
	end

	-- Filter drawer (context-aware for Bots vs Sessions)
	if st.filter_open then
		local drw = kit.el(parent, "filterdrw", "div", { class = "sb-fdrw" })
		if is_bots_tab then
			local group_by = if model.bots_group_by == "host" then "host" else "status"
			kit.el(drw, "gl", "div", { class = "sb-fdrw-lbl", text = "CHẾ ĐỘ NHÓM" })
			local g_row = kit.el(drw, "group", "div", { class = "sb-fchips" })
			kit.el(g_row, "status", "button", {
				class = if group_by == "status" then "sb-fchip on" else "sb-fchip",
				text = "Theo trạng thái",
				on = {
					click = function(u)
						shared.send(u, "set_bots_group_by", { mode = "status" })
					end,
				},
			})
			kit.el(g_row, "host", "button", {
				class = if group_by == "host" then "sb-fchip on" else "sb-fchip",
				text = "Theo Host",
				on = {
					click = function(u)
						shared.send(u, "set_bots_group_by", { mode = "host" })
					end,
				},
			})

			kit.el(drw, "bl", "div", { class = "sb-fdrw-lbl", text = "HIỂN THỊ BOTS" })
			local b_row = kit.el(drw, "bopts", "div", { class = "sb-fchips" })
			kit.el(b_row, "hide_empty", "button", {
				class = if model.bots_hide_empty == true then "sb-fchip on" else "sb-fchip",
				text = "Ẩn cột trống",
				on = {
					click = function(u)
						shared.send(u, "toggle_bots_hide_empty", {})
					end,
				},
			})

			local all_brefs: { string } = {}
			if model.bots and type(model.bots.bots) == "table" then
				for _, b in ipairs(model.bots.bots) do
					local bref = tostring(b.bot_ref or "")
					if bref ~= "" then
						table.insert(all_brefs, bref)
					end
				end
			end
			if #all_brefs > 0 then
				kit.el(b_row, "exp_all", "button", {
					class = "sb-fchip",
					text = "Mở rộng tất cả",
					on = {
						click = function(u)
							shared.send(u, "set_all_bots_folded", { bot_refs = all_brefs, folded = false })
						end,
					},
				})
				kit.el(b_row, "col_all", "button", {
					class = "sb-fchip",
					text = "Thu gọn tất cả",
					on = {
						click = function(u)
							shared.send(u, "set_all_bots_folded", { bot_refs = all_brefs, folded = true })
						end,
					},
				})
			end
		else
			local s_lbl = kit.el(drw, "sl", "div", { class = "sb-fdrw-lbl", text = "CỘT KANBAN" })
			local _ = s_lbl
			local stage_row = kit.el(drw, "stages", "div", { class = "sb-fchips" })
			for _, g in ipairs(model.groups or {}) do
				local on = g.visible ~= false
				kit.el(stage_row, g.id, "button", {
					class = if on then "sb-fchip on" else "sb-fchip",
					text = g.label,
					on = {
						click = function(u)
							shared.send(u, "toggle_stage_vis", { stage = g.id })
						end,
					},
				})
			end

			kit.el(drw, "bl", "div", { class = "sb-fdrw-lbl", text = "BADGE & CHẾ ĐỘ" })
			local b_row = kit.el(drw, "badges", "div", { class = "sb-fchips" })
			local bv = model.badge_vis or {}
			local toggles = {
				{ id = "total", label = "Tổng", on = bv.total ~= false, act = "toggle_badge_vis", arg = { field = "total" } },
				{ id = "running", label = "Đang làm", on = bv.running ~= false, act = "toggle_badge_vis", arg = { field = "running" } },
				{ id = "done", label = "Đã xong", on = bv.done ~= false, act = "toggle_badge_vis", arg = { field = "done" } },
				{ id = "waiting", label = "Chờ", on = bv.waiting ~= false, act = "toggle_badge_vis", arg = { field = "waiting" } },
				{ id = "hide_zero", label = "Ẩn 0", on = bv.hide_zero == true, act = "toggle_badge_vis", arg = { field = "hide_zero" } },
				{ id = "hide_empty", label = "Ẩn cột trống", on = model.hide_empty == true, act = "toggle_hide_empty", arg = {} },
				{ id = "cmd", label = "Tab terminal", on = model.show_cmd_tabs ~= false, act = "toggle_cmd_tabs", arg = {} },
			}
			for _, t in ipairs(toggles) do
				kit.el(b_row, t.id, "button", {
					class = if t.on then "sb-fchip on" else "sb-fchip",
					text = t.label,
					on = {
						click = function(u)
							shared.send(u, t.act, t.arg)
						end,
					},
				})
			end

			local bm_row = kit.el(drw, "bm", "div", { class = "sb-frow" })
			kit.el(bm_row, "l", "span", { class = "sb-frow-l", text = "Bot sessions" })
			kit.el(bm_row, "v", "button", {
				class = "sb-fchip on",
				text = shared.bot_mode_label(model.bot_session_mode),
				on = {
					click = function(u)
						shared.send(u, "cycle_bot_mode", {})
					end,
				},
			})
		end

		local cur_tone = if type(model.session_tone) == "string" and model.session_tone ~= "" then model.session_tone else "white"
		kit.el(drw, "tl", "div", { class = "sb-fdrw-lbl", text = "TONE MÀU CHỮ" })
		local t_row = kit.el(drw, "tones", "div", { class = "sb-fchips" })
		for _, t in ipairs(shared.SESSION_TONES) do
			local btn = kit.el(t_row, t.id, "button", {
				class = if cur_tone == t.id then "sb-fchip sb-tchip on" else "sb-fchip sb-tchip",
				on = {
					click = function(u)
						shared.send(u, "set_session_tone", { tone = t.id })
					end,
				},
			})
			kit.el(btn, "d", "span", { class = "sb-tchip-dot tone-" .. t.id })
			kit.el(btn, "l", "span", { text = t.label })
		end
	end
end

return M
