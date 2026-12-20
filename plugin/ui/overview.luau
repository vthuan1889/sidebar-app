--!strict
-- [ui.overview] Command Center modal mounted on demand in `slot = "overlay.modal"`.
-- 4 tabs: Kanban | Cần chú ý | Bots | Tự động & Nhóm.

local shared = require("ui_shared")

local loaded_mods: { [string]: any } = {}
local function load_mod(name: string): any
	local m = loaded_mods[name]
	if not m then
		m = require(name)
		loaded_mods[name] = m
	end
	return m
end

local kit = tern.kit
local view = kit.view()

local model: any = nil
local last_nav_seq = 0

local st: { [string]: any } = {
	tab = "kanban",
	kanban_att_open = false,
	query = "",
	reply_drafts = {} :: { [number]: string },
	item_drafts = {} :: { [number]: string },
	grp_drafts = {} :: { [string]: string },
	col_resize = nil :: any,
	split_bp = 7600,
	bots_split_bp = 3000,
	grp_split_bp = 3000,
	-- Bots detail UI state
	selected_bot_ref = nil :: string?,
	bot_detail_tab = "items",
	ov_bot_create_open = false,
	ov_bot_create_host = "",
	ov_bot_create_name = "",
	ov_bot_create_purpose = "",
	ov_bot_create_agent = "omp",
	ov_bot_create_role = "worker_bot",
	ov_bot_create_err = nil :: string?,
	new_item_open = false,
	new_item_title = "",
	new_item_done = "",
	bot_auto_form = nil :: any,
	bot_settings_draft = nil :: any,
	soul_loaded_bot = nil :: string?,
	soul_draft = nil :: string?,
	memory_draft = nil :: string?,
	soul_base = "",
	memory_base = "",
	-- Automations & Groups UI state
	ag_subtab = "automations",
	ag_bot_filter = "",
	ag_auto_form = nil :: any,
	auto_defs_open = false,
	auto_defs_draft = nil :: any,
	selected_group_id = nil :: string?,
	grp_create_open = false,
	grp_create_name = "",
	grp_create_members = {} :: { [string]: boolean },
}

local draw

local cb = {
	start_col_resize = function(u: any, stage: string, start_x: number, start_w: number)
		st.col_resize = { stage = stage, start_x = start_x, start_w = start_w, live_w = start_w }
		draw(u)
	end,
	clear_reply = function(u: any, pid: number)
		st.reply_drafts[pid] = ""
		draw(u)
	end,
	set_reply_draft = function(_u: any, pid: number, txt: string)
		st.reply_drafts[pid] = txt
	end,
	clear_item_reply = function(u: any, iid: number)
		st.item_drafts[iid] = ""
		draw(u)
	end,
	set_item_draft = function(_u: any, iid: number, txt: string)
		st.item_drafts[iid] = txt
	end,
	open_bot_detail = function(u: any, bref: string, detail_tab: string?)
		st.tab = "bots"
		st.selected_bot_ref = bref
		st.bot_detail_tab = detail_tab or "items"
		shared.send(u, "select_bot", { bot_ref = bref, fetch_home = (st.bot_detail_tab == "soul") })
		draw(u)
	end,
}

local function finish_col_resize(u: any, cancel: boolean)
	local rz = st.col_resize
	if not rz then
		return
	end
	st.col_resize = nil
	if not cancel then
		shared.send(u, "set_overview_col_width", { stage = rz.stage, width_px = rz.live_w })
	end
	draw(u)
end

local function compute_initial_bp(wait_w: number?): number
	local w = tonumber(wait_w) or 360
	local est_total = 1480
	local frac = 1.0 - (w / est_total)
	return math.clamp(math.floor(frac * 10000 + 0.5), 5500, 8600)
end

draw = function(u: any)
	if not model or not u then
		return
	end
	local totals = model.totals or {}
	local att = model.attention or {}
	local bdata = model.bots or {}
	local bots_count = #(bdata.bots or {})
	local bot_asks_n = 0
	for _, it in ipairs(bdata.items or {}) do
		if type(it) == "table" and it.status == "needs_you" then
			bot_asks_n += 1
		end
	end
	local pending_m = 0
	for _, m in ipairs(bdata.members or {}) do
		if m.allowed == false then
			pending_m += 1
		end
	end
	local att_total = #(bdata.live_needs_you or {}) + bot_asks_n + #(att.waiting or {}) + #(att.unread or {}) + #(att.marked or {})

	local is_popout = (model and model.popout == true)
	local root_props = {
		class = if is_popout then "ov-shell popout" else "ov-shell",
		fragment = true,
		keys = {
			["escape"] = "escape",
		},
		on = {
			shortcut = function(uu, ev)
				if ev.value == "escape" then
					if st.col_resize then
						finish_col_resize(uu, true)
					elseif st.ov_bot_create_open then
						st.ov_bot_create_open = false
						draw(uu)
					elseif st.bot_auto_form then
						st.bot_auto_form = nil
						draw(uu)
					elseif st.ag_auto_form then
						st.ag_auto_form = nil
						draw(uu)
					elseif not is_popout then
						shared.send(uu, "close_overview", {})
					end
				end
			end,
		},
	}

	view.render(u, "", nil, function(host)
		local root = kit.el(host, "root", "div", root_props)

		-- Top header bar
		local head = kit.el(root, "head", "header", { class = "ov-head" })
		local left = kit.el(head, "left", "div", { class = "ov-head-l" })
		kit.el(left, "ico", "span", { class = "ov-brand-ico", icon = "kanban" })
		kit.el(left, "t", "span", { class = "ov-title", text = "Command Center" })

		local stats = kit.el(left, "stats", "div", { class = "ov-stats" })
		kit.el(stats, "s", "span", { class = "ov-badge total", text = tostring(totals.total_sessions or 0) .. " sess" })
		if (totals.running or 0) > 0 then
			kit.el(stats, "r", "span", { class = "ov-badge run", text = tostring(totals.running) .. " chạy" })
		end
		if (totals.waiting or 0) > 0 then
			kit.el(stats, "w", "span", { class = "ov-badge wait", text = tostring(totals.waiting) .. " chờ" })
		end

		local nav = kit.el(head, "nav", "div", { class = "ov-nav" })
		local nav_items = {
			{ id = "kanban", label = "Kanban" },
			{ id = "needs_you", label = if att_total > 0 then ("Cần chú ý (" .. tostring(att_total) .. ")") else "Cần chú ý" },
			{ id = "bots", label = if bots_count > 0 then ("Bots (" .. tostring(bots_count) .. ")") else "Bots" },
			{ id = "automations", label = if pending_m > 0 then ("Tự động & Nhóm (" .. tostring(pending_m) .. ")") else "Tự động & Nhóm" },
		}
		for _, item in ipairs(nav_items) do
			kit.el(nav, item.id, "button", {
				class = if st.tab == item.id then "ov-nav-btn on" else "ov-nav-btn",
				text = item.label,
				on = {
					click = function(uu)
						st.tab = item.id
						if is_popout then
							shared.send(uu, "popout_tab_changed", {
								tab = item.id,
								bot_ref = st.selected_bot_ref,
								detail_tab = st.bot_detail_tab,
							})
						end
						draw(uu)
					end,
				},
			})
		end

		local right = kit.el(head, "right", "div", { class = "ov-head-r" })
		if st.tab == "kanban" then
			local sbox = kit.el(right, "sbox", "div", { class = "ov-search" })
			kit.el(sbox, "ico", "span", { class = "ov-ico-sm", icon = "search" })
			kit.el(sbox, "in", "input", {
				class = "ov-search-in",
				placeholder = "Lọc nhanh…",
				value = st.query,
				debounce = 40,
				on = {
					input = function(uu, ev)
						st.query = ev.value or ""
						draw(uu)
					end,
				},
			})
			kit.el(right, "botmode", "button", {
				class = "ov-pill-btn",
				title = "Chế độ hiển thị bot sessions",
				text = shared.bot_mode_label(model.bot_session_mode),
				on = {
					click = function(uu)
						shared.send(uu, "cycle_bot_mode", {})
					end,
				},
			})
			if model.has_custom_widths then
				kit.el(right, "rstw", "button", {
					class = "ov-pill-btn",
					text = "Đặt lại cột",
					on = {
						click = function(uu)
							st.split_bp = compute_initial_bp(360)
							shared.send(uu, "reset_overview_widths", {})
						end,
					},
				})
			end
			kit.el(right, "att_tg", "button", {
				class = if st.kanban_att_open then "ov-pill-btn on" else "ov-pill-btn",
				title = "Hiện/Ẩn ngăn Cần chú ý bên cạnh Kanban",
				text = if att_total > 0 then ("Cần chú ý (" .. tostring(att_total) .. ")") else "Cần chú ý",
				on = {
					click = function(uu)
						st.kanban_att_open = not st.kanban_att_open
						draw(uu)
					end,
				},
			})
		end

		if is_popout then
			local dock_btn = kit.el(right, "dock", "button", {
				class = "ov-ibtn",
				title = "Gắn lại vào cửa sổ Tern chính",
				on = {
					click = function(uu)
						shared.send(uu, "dock_popout", {
							tab = st.tab,
							bot_ref = st.selected_bot_ref,
							detail_tab = st.bot_detail_tab,
						})
					end,
				},
			})
			kit.el(dock_btn, "i", "span", { class = "ov-ico", icon = "dock-left" })
		else
			local pop_btn = kit.el(right, "popout", "button", {
				class = "ov-ibtn",
				title = "Mở ở cửa sổ riêng (Ctrl+Alt+P)",
				on = {
					click = function(uu)
						shared.send(uu, "open_popout", {
							tab = st.tab,
							bot_ref = st.selected_bot_ref,
							detail_tab = st.bot_detail_tab,
						})
					end,
				},
			})
			kit.el(pop_btn, "i", "span", { class = "ov-ico", icon = "arrow-diag" })

			local cls = kit.el(right, "close", "button", {
				class = "ov-ibtn",
				title = "Đóng (Esc)",
				on = {
					click = function(uu)
						shared.send(uu, "close_overview", {})
					end,
				},
			})
			kit.el(cls, "i", "span", { class = "ov-ico", icon = "x" })
		end

		-- Main body
		local q_lower = string.lower(shared.trim(st.query))
		if st.tab == "needs_you" then
			local single = kit.el(root, "body_ny", "div", { class = "ov-body" })
			load_mod("ov_attention").render(kit, single, model, st, cb, true)
		elseif st.tab == "bots" then
			local bbody = kit.el(root, "body_bots", "div", { class = "ov-body" })
			load_mod("ov_bots").render(kit, bbody, model, st, draw)
		elseif st.tab == "automations" then
			local abody = kit.el(root, "body_ag", "div", { class = "ov-body" })
			load_mod("ov_automations").render(kit, abody, model, st, draw)
		elseif not st.kanban_att_open then
			local kb_body = kit.el(root, "body_kb", "div", { class = "ov-body" })
			load_mod("ov_kanban").render(kit, root, kb_body, model, q_lower, st.col_resize, cb)
		else
			local sp = kit.el(root, "body_sp", "div", {
				class = "ov-split",
				split = { first = "left", grip = "div", second = "right", bp = st.split_bp, column = false },
				on = {
					resize = function(uu, ev)
						local frac = tonumber(ev.value)
						if frac and frac > 0.35 and frac < 0.92 then
							st.split_bp = math.floor(frac * 10000 + 0.5)
							local approx_w = math.floor((1.0 - frac) * 1480 + 0.5)
							shared.send(uu, "set_overview_wait_width", { width_px = approx_w })
						end
					end,
				},
			})
			local left_pane = kit.el(sp, "left", "div", { class = "ov-split-left" })
			load_mod("ov_kanban").render(kit, root, left_pane, model, q_lower, st.col_resize, cb)

			kit.el(sp, "div", "div", { class = "ov-split-grip" })

			local right_pane = kit.el(sp, "right", "div", { class = "ov-split-right" })
			load_mod("ov_attention").render(kit, right_pane, model, st, cb, false)
		end

		if st.col_resize then
			kit.el(root, "scrim", "div", {
				class = "ov-resize-scrim",
				layer = { tier = "popover", trap = "modal" },
				keys = { ["escape"] = "cancel_col_resize" },
				on = {
					pointermove = function(uu, ev)
						local rz = st.col_resize
						if not rz then
							return
						end
						local mx = shared.event_coords(ev)
						if not mx then
							return
						end
						rz.live_w = math.clamp(math.floor(rz.start_w + (mx - rz.start_x) + 0.5), 170, 520)
						draw(uu)
					end,
					pointerup = function(uu)
						finish_col_resize(uu, false)
					end,
					pointercancel = function(uu)
						finish_col_resize(uu, true)
					end,
					shortcut = function(uu, ev)
						if ev.value == "cancel_col_resize" then
							finish_col_resize(uu, true)
						end
					end,
				},
			})
		end
	end)
end

return {
	mount = function(u, initial_model)
		model = initial_model
		if type(initial_model) == "table" then
			last_nav_seq = tonumber(initial_model.popout_nav_seq) or 0
			if type(initial_model.initial_tab) == "string" and initial_model.initial_tab ~= "" then
				st.tab = initial_model.initial_tab
			end
			if type(initial_model.initial_bot_ref) == "string" and initial_model.initial_bot_ref ~= "" then
				st.selected_bot_ref = initial_model.initial_bot_ref
			end
			if type(initial_model.initial_detail_tab) == "string" and initial_model.initial_detail_tab ~= "" then
				st.bot_detail_tab = initial_model.initial_detail_tab
			end
		end
		st.split_bp = compute_initial_bp(initial_model and initial_model.wait_w)
		draw(u)
	end,
	update = function(u, next_model)
		model = next_model
		if type(next_model) == "table" then
			local seq = tonumber(next_model.popout_nav_seq) or 0
			if seq > last_nav_seq then
				last_nav_seq = seq
				if type(next_model.initial_tab) == "string" and next_model.initial_tab ~= "" then
					st.tab = next_model.initial_tab
				end
				if type(next_model.initial_bot_ref) == "string" and next_model.initial_bot_ref ~= "" then
					st.selected_bot_ref = next_model.initial_bot_ref
				end
				if type(next_model.initial_detail_tab) == "string" and next_model.initial_detail_tab ~= "" then
					st.bot_detail_tab = next_model.initial_detail_tab
				end
			end
		end
		draw(u)
	end,
	event = function(u, ev)
		view.event(u, ev)
	end,
	unmount = function()
		st.col_resize = nil
		view.reset()
	end,
}
