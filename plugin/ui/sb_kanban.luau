--!strict
-- [ui.sidebar] 6-stage vertical Kanban board with native ui.drag, FLIP motion,
-- session/tab/pane hierarchy, dormant session resurrection, bot sub-pill,
-- and native Tern context menus + confirm dialogs.

local shared = require("ui_shared")

local M = {}

local CARD_MOTION = table.freeze({ flip = 200, bounce = 0.05 })

local function tab_waiting_info(_tab: any): (string, string)
	return "chờ", "Agent đang chờ"
end

local function find_active_tab(sess: any): any?
	for _, t in ipairs(sess.tabs or {}) do
		if t.active == true then
			return t
		end
	end
	return nil
end

local function display_session_name(sess: any): string
	local raw = tostring(sess.name or "")
	if sess.is_bot == true then
		local lower = string.lower(raw)
		if string.sub(lower, 1, 6) == "ttbot:" and #raw > 6 then
			return string.sub(raw, 7)
		elseif string.sub(lower, 1, 4) == "bot:" and #raw > 4 then
			return string.sub(raw, 5)
		end
	end
	return raw
end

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

local function render_badges(kit: any, parent: any, counts: any, bv: any)
	if not counts then
		return
	end
	local hide_zero = bv.hide_zero == true
	local function add_total(val: number)
		if val == 0 and hide_zero then
			return
		end
		kit.el(parent, "t", "span", {
			class = "sb-badge total",
			title = "Tổng số agent",
			text = tostring(val),
		})
	end
	local function add_dot_badge(id: string, val: number, cls: string, dot_cls: string, title: string)
		if val == 0 and hide_zero then
			return
		end
		local b = kit.el(parent, id, "span", {
			class = "sb-badge " .. cls,
			title = title,
		})
		kit.el(b, "d", "span", { class = "sb-bdot " .. dot_cls })
		kit.el(b, "n", "span", { class = "sb-bnum", text = tostring(val) })
	end
	if bv.total ~= false and ((counts.total or 0) > 0 or not hide_zero) then
		add_total(counts.total or 0)
	end
	if bv.running ~= false and ((counts.running or 0) > 0 or not hide_zero) then
		add_dot_badge("r", counts.running or 0, "run", "st-working", "Agent đang làm")
	end
	if bv.done ~= false and ((counts.done or 0) > 0 or not hide_zero) then
		local unseen = (counts.unread or 0) > 0
		add_dot_badge(
			"d",
			counts.done or 0,
			"done" .. (if unseen then " pulse" else ""),
			"st-done" .. (if unseen then " pulse" else ""),
			if unseen then "Đã xong · chưa xem" else "Đã xong · đã xem hết"
		)
	end
	if bv.waiting ~= false and (counts.waiting or 0) > 0 then
		add_dot_badge("w", counts.waiting or 0, "wait", "st-waiting pulse", "Agent đang chờ")
	end
end

local function render_pane_row(kit: any, parent: any, sess: any, tab: any, pane: any)
	local p_part = "p" .. tostring(pane.id)
	local p_key = parent.key .. "/" .. p_part
	local pnode = kit.el(parent, p_part, "div", {
		class = "sb-pane"
			.. (if pane.focused then " cur" else "")
			.. " "
			.. shared.status_class(pane.status),
		on = {
			click = function(u)
				shared.send(u, "focus_pane", {
					session_id = sess.id,
					tab_id = tab.id,
					pane_id = pane.id,
				})
			end,
			contextmenu = function(u, ev)
				local mx, my = shared.event_coords(ev)
				u.menu(p_key, {
					{ id = "focus", label = "Chuyển tới pane" },
					"-",
					{ id = "split_r", label = "Chia phải" },
					{ id = "split_d", label = "Chia xuống" },
					"-",
					{ id = "close", label = "Đóng pane", destructive = true },
				}, { x = mx, y = my })
			end,
			menu = function(u, ev)
				local id = ev.value
				if id == "focus" then
					shared.send(u, "focus_pane", { session_id = sess.id, tab_id = tab.id, pane_id = pane.id })
				elseif id == "split_r" then
					shared.send(u, "split_pane", { pane_id = pane.id, dir = "right" })
				elseif id == "split_d" then
					shared.send(u, "split_pane", { pane_id = pane.id, dir = "down" })
				elseif id == "close" then
					shared.send(u, "close_pane", { pane_id = pane.id })
				end
			end,
		},
	})
	local pdot_cls, pdot_tip = tab_status_dot_info(pane.status)
	kit.el(pnode, "sdot", "span", { class = pdot_cls, title = pdot_tip })
	kit.el(pnode, "ico", "span", { class = "sb-pane-ico", icon = shared.safe_icon(pane.icon, "terminal") })
	local body = kit.el(pnode, "b", "div", { class = "sb-pane-body" })
	kit.el(body, "t", "span", { class = "sb-pane-t", text = pane.title or "pane" })
	if type(pane.subtitle) == "string" and pane.subtitle ~= "" then
		kit.el(body, "s", "span", { class = "sb-pane-s", text = pane.subtitle })
	end
end

local function render_tab_row(kit: any, scope: any, parent: any, sess: any, tab: any)
	local panes = tab.panes or {}
	local multi_pane = #panes > 1
	local t_wrap = kit.place(scope, "tab:" .. tostring(tab.id), parent, "div", {
		class = "sb-tab-wrap",
		drag = { payload = "tab:" .. tostring(sess.id) .. ":" .. tostring(tab.id), axis = "y", threshold = 5 },
		motion = CARD_MOTION,
	})
	local t_key = t_wrap.key .. "/r"
	local trow = kit.el(t_wrap, "r", "div", {
		class = "sb-tab"
			.. (if tab.active then " on" else "")
			.. (if tab.marked then " marked" else "")
			.. (if tab.cmd_only then " cmd-only" else "")
			.. " "
			.. shared.status_class(tab.status),
		on = {
			contextmenu = function(u, ev)
				local mx, my = shared.event_coords(ev)
				local primary_pane = if panes[1] then panes[1].id else nil
				local rows: { any } = {
					{ id = "focus", label = "Chuyển tới tab" },
					{ id = "rename", label = "Đổi tên tab" },
					{ id = "mark", label = if tab.marked then "Bỏ đánh dấu đọc" else "Đánh dấu đọc" },
				}
				if primary_pane then
					table.insert(rows, "-")
					table.insert(rows, { id = "split_r", label = "Chia phải" })
					table.insert(rows, { id = "split_d", label = "Chia xuống" })
				end
				table.insert(rows, "-")
				table.insert(rows, { id = "close", label = "Đóng tab", destructive = true })
				u.menu(t_key, rows, { x = mx, y = my })
			end,
			menu = function(u, ev)
				local id = ev.value
				local primary_pane = if panes[1] then panes[1].id else nil
				if id == "focus" then
					shared.send(u, "focus_tab", { session_id = sess.id, tab_id = tab.id })
				elseif id == "rename" then
					local cur_title = if type(tab.name) == "string" and tab.name ~= "" then tab.name else tab.title
					shared.send(u, "rename_tab", { tab_id = tab.id, title = cur_title })
				elseif id == "mark" then
					shared.send(u, "toggle_mark_tab", { tab_id = tab.id })
				elseif id == "split_r" and primary_pane then
					shared.send(u, "split_pane", { pane_id = primary_pane, dir = "right" })
				elseif id == "split_d" and primary_pane then
					shared.send(u, "split_pane", { pane_id = primary_pane, dir = "down" })
				elseif id == "close" then
					shared.send(u, "close_tab", { tab_id = tab.id })
				end
			end,
		},
	})

	local tmain = kit.el(trow, "main", "button", {
		class = "sb-tab-main",
		on = {
			click = function(u)
				shared.send(u, "focus_tab", { session_id = sess.id, tab_id = tab.id })
			end,
		},
	})
	local tdot_cls, tdot_tip = tab_status_dot_info(tab.status)
	kit.el(tmain, "sdot", "span", { class = tdot_cls, title = tdot_tip })
	kit.el(tmain, "ico", "span", { class = "sb-tab-ico", icon = shared.safe_icon(tab.icon, "terminal") })
	kit.el(tmain, "t", "span", { class = "sb-tab-t", text = tab.title or ("Tab " .. tostring(tab.pos or 1)) })

	if tab.marked then
		kit.el(tmain, "mk", "span", { class = "sb-tab-mark", text = "★", title = "Đánh dấu đọc" })
	end
	if tab.status == "waiting" then
		local w_tag, w_tip = tab_waiting_info(tab)
		kit.el(tmain, "st", "span", {
			class = "sb-tab-st st-waiting",
			title = w_tip,
			text = w_tag,
		})
	elseif tab.status == "working" then
		kit.el(tmain, "st", "span", {
			class = "sb-tab-st st-working",
			title = "Agent đang chạy",
			text = "chạy",
		})
	elseif tab.status == "unread" then
		kit.el(tmain, "st", "span", {
			class = "sb-tab-st st-unread",
			title = "Làm xong · chưa xem",
			text = "mới",
		})
	end

	if multi_pane then
		local chev = kit.el(trow, "cv", "button", {
			class = "sb-chev",
			title = if tab.folded then "Mở rộng pane" else "Thu gọn pane",
			on = {
				click = function(u)
					shared.send(u, "toggle_fold_tab", { tab_id = tab.id })
				end,
			},
		})
		kit.el(chev, "i", "span", {
			class = "sb-ico-sm",
			icon = if tab.folded then "chev-r" else "chev",
		})
	end

	local xbtn = kit.el(trow, "x", "button", {
		class = "sb-tab-x",
		title = "Đóng tab",
		on = {
			click = function(u)
				shared.send(u, "close_tab", { tab_id = tab.id })
			end,
		},
	})
	kit.el(xbtn, "i", "span", { class = "sb-ico-sm", icon = "x" })

	if multi_pane and not tab.folded then
		local plist = kit.el(t_wrap, "panes", "div", { class = "sb-panes" })
		for _, p in ipairs(panes) do
			render_pane_row(kit, plist, sess, tab, p)
		end
	end
end

local function render_session_card(
	kit: any,
	scope: any,
	list_node: any,
	sess: any,
	show_cmd: boolean,
	show_bot_col: boolean,
	show_host_col: boolean
)
	local skey = sess.skey
	local has_tabs = #(sess.tabs or {}) > 0
	local card = kit.place(scope, "sess:" .. skey, list_node, "div", {
		class = "sb-card"
			.. (if sess.current then " cur" else "")
			.. (if sess.dormant then " dormant" else "")
			.. (if sess.is_bot then " bot" else "")
			.. (if not has_tabs then " empty" else "")
			.. (if sess.folded then " folded" else "")
			.. (if has_tabs and not sess.folded then " has-tabs" else "")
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
	local function launch_session_agent(u: any, agent_name: string)
		if sess.is_bot == true and bot_ref ~= "" then
			shared.send(u, "bot_open_chat", {
				bot_ref = bot_ref,
				new_chat = (sess.dormant ~= true),
				agent = agent_name,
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
			})
		end
	end
	local head = kit.el(card, "h", "div", {
		class = "sb-card-h",
		on = {
			contextmenu = function(u, ev)
				local mx, my = shared.event_coords(ev)
				local rows: { any } = {
					{ id = "focus", label = if sess.dormant then "Mở lại session" else "Chuyển tới session" },
					{ id = "new_tab", label = "Tab terminal mới" },
					{ id = "new_omp", label = "Tab OMP agent mới" },
					{ id = "new_agy", label = "Tab Agy agent mới" },
				}
				if bot_ref ~= "" then
					table.insert(rows, { id = "bot_detail", label = "Chi tiết Bot" })
					table.insert(rows, { id = "bot_add_wdir", label = "Thêm thư mục làm việc…" })
					table.insert(rows, { id = "bot_discover_wdirs", label = "Quét thư mục từ SOUL.md" })
				end
				table.insert(rows, "-")
				for _, m in ipairs(shared.move_menu_items(sess.stage)) do
					table.insert(rows, m)
				end
				table.insert(rows, "-")
				table.insert(rows, { id = "rename", label = "Đổi tên session" })
				table.insert(rows, {
					id = "toggle_bot",
					label = if sess.is_bot then "Đánh dấu là session thường" else "Đánh dấu là Bot session",
				})
				table.insert(rows, { id = "close", label = if sess.dormant then "Xóa khỏi danh sách" else "Đóng session", destructive = true })
				u.menu(head_key, rows, { x = mx, y = my })
			end,
			menu = function(u, ev)
				local id = ev.value
				if id == "focus" then
					if sess.dormant then
						shared.send(u, "new_tab", { host_id = 0, session_id = 0, host_name = sess.host_name, session_name = sess.name, cwd = effective_cwd, is_bot = sess.is_bot == true, bot_ref = bot_ref, omp = false })
					else
						shared.send(u, "focus_session", { session_id = sess.id })
					end
				elseif id == "new_tab" then
					shared.send(u, "new_tab", { host_id = sess.host_id, session_id = sess.id, host_name = sess.host_name, session_name = sess.name, cwd = effective_cwd, is_bot = sess.is_bot == true, bot_ref = bot_ref, omp = false })
				elseif id == "new_omp" then
					launch_session_agent(u, "omp")
				elseif id == "new_agy" then
					launch_session_agent(u, "agy")
				elseif id == "bot_detail" and bot_ref ~= "" then
					shared.send(u, "open_overview", { tab = "bots", bot_ref = bot_ref, detail_tab = "items" })
				elseif id == "bot_add_wdir" and bot_ref ~= "" then
					shared.send(u, "bot_add_working_dir", { bot_ref = bot_ref })
				elseif id == "bot_discover_wdirs" and bot_ref ~= "" then
					shared.send(u, "bot_discover_working_dirs", { bot_ref = bot_ref })
				elseif string.sub(id, 1, 5) == "move:" then
					shared.send(u, "move_session", { skey = skey, stage = string.sub(id, 6) })
				elseif id == "rename" then
					shared.send(u, "rename_session", { session_id = sess.id, old_skey = skey, old_name = sess.name })
				elseif id == "toggle_bot" then
					shared.send(u, "set_session_bot", { skey = skey, is_bot = not sess.is_bot })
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

	if has_tabs then
		local cv = kit.el(head, "cv", "button", {
			class = "sb-chev",
			on = {
				click = function(u)
					shared.send(u, "toggle_fold_session", { skey = skey })
				end,
			},
		})
		kit.el(cv, "i", "span", {
			class = "sb-ico-sm",
			icon = if sess.folded then "chev-r" else "chev",
		})
	else
		local cvsp = kit.el(head, "cvsp", "span", { class = "sb-chev-sp" })
		kit.el(cvsp, "sp", "span", {
			class = "sb-dot "
				.. (if sess.dormant then "st-none"
					elseif sess.current and (sess.status == nil or sess.status == "none" or sess.status == "read") then "cur"
					else shared.status_class(sess.status)),
		})
	end

	local cmain = kit.el(head, "main", "button", {
		class = "sb-card-main",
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
					})
				else
					shared.send(u, "focus_session", { session_id = sess.id })
				end
			end,
		},
	})

	local title_wrap = kit.el(cmain, "tw", "div", { class = "sb-card-tw" })
	if sess.is_bot == true then
		kit.el(title_wrap, "bico", "span", {
			class = "sb-card-bot-ico",
			icon = "rocket",
			title = "Bot session",
		})
	elseif show_bot_col then
		kit.el(title_wrap, "bico_sp", "span", { class = "sb-card-bot-sp" })
	end
	if show_host_col then
		if sess.host_kind == "remote" then
			kit.el(title_wrap, "host", "span", {
				class = if sess.host_state == "connected" then "sb-host" else "sb-host off",
				text = sess.host_name or "remote",
			})
		else
			kit.el(title_wrap, "host", "span", {
				class = "sb-host local",
				text = if type(sess.host_name) == "string" and sess.host_name ~= "" then sess.host_name else "Local",
			})
		end
	end
	kit.el(title_wrap, "nm", "span", { class = "sb-card-nm", text = display_session_name(sess) })
	if sess.dormant then
		kit.el(title_wrap, "dm", "span", { class = "sb-dormant-tag", text = "dormant" })
	end

	-- Right summary & floating 1-click hover quick-actions
	local meta = kit.el(cmain, "meta", "div", { class = "sb-card-meta" })
	if sess.current then
		kit.el(meta, "cur", "span", { class = "sb-cur-tag", text = "Đang xem", title = "Session đang hoạt động" })
	end
	if has_tabs and sess.folded == true then
		if (sess.waiting_count or 0) > 0 then
			kit.el(meta, "w", "span", { class = "sb-dot st-waiting pulse", title = "Có agent đang chờ" })
		elseif (sess.working_count or 0) > 0 then
			kit.el(meta, "r", "span", { class = "sb-dot st-working pulse", title = "Có agent đang chạy" })
		elseif sess.status == "unread" then
			kit.el(meta, "u", "span", { class = "sb-dot st-unread", title = "Có kết quả chưa xem" })
		end
		local cnt = if (sess.agent_count or 0) > 0 then sess.agent_count else #(sess.tabs or {})
		if cnt > 0 then
			kit.el(meta, "ac", "span", { class = "sb-card-cnt", text = tostring(cnt) })
		end
	end

	local acts = kit.el(head, "acts", "div", { class = "sb-card-acts" })
	if sess.is_bot == true then
		shared.render_bot_dir_buttons(kit, acts, {
			home_dir = sess.bot_home_dir,
			working_dirs = sess.working_dirs,
			session_id = sess.id,
			host_name = sess.host_name,
			host_kind = sess.host_kind,
			show_sep = true,
		})
	end
	local btn_t = kit.el(acts, "t", "button", {
		class = "sb-mini-btn",
		title = "Tab terminal mới",
		on = {
			click = function(u)
				shared.send(u, "new_tab", {
					host_id = sess.host_id,
					session_id = sess.id,
					host_name = sess.host_name,
					session_name = sess.name,
					cwd = effective_cwd,
					is_bot = sess.is_bot == true,
					bot_ref = bot_ref,
					omp = false,
				})
			end,
		},
	})
	kit.el(btn_t, "i", "span", { class = "sb-ico-sm", icon = "plus" })

	local btn_o = kit.el(acts, "o", "button", {
		class = "sb-mini-btn",
		title = "Tab OMP agent mới",
		on = {
			click = function(u)
				launch_session_agent(u, "omp")
			end,
		},
	})
	kit.el(btn_o, "i", "span", { class = "sb-ico-sm", icon = shared.safe_icon(shared.agent_icon("omp"), "app-omp") })

	local btn_a = kit.el(acts, "a", "button", {
		class = "sb-mini-btn",
		title = "Tab Agy agent mới",
		on = {
			click = function(u)
				launch_session_agent(u, "agy")
			end,
		},
	})
	kit.el(btn_a, "i", "span", { class = "sb-ico-sm", icon = shared.safe_icon(shared.agent_icon("agy"), "sparkle") })

	-- Tab tree inside expanded session
	if has_tabs and not sess.folded then
		local tabs_box = kit.el(card, "tabs", "div", {
			class = "sb-tabs",
			["data-drop-accept"] = "tab:" .. tostring(sess.id) .. ":",
			on = {
				drop = function(u, ev)
					local tid_s, slot_s = string.match(ev.value or "", "^tab:%d+:(%d+)\t(%d+)\t")
					local tid = tonumber(tid_s or "")
					local slot = tonumber(slot_s or "")
					if tid and slot then
						shared.send(u, "order_tab", { tab_id = tid, position = slot })
					end
				end,
			},
		})
		local visible_tabs = 0
		for _, tab in ipairs(sess.tabs) do
			if show_cmd or not tab.cmd_only or tab.active then
				visible_tabs += 1
				render_tab_row(kit, scope, tabs_box, sess, tab)
			end
		end
		if visible_tabs == 0 then
			kit.el(tabs_box, "hidden", "div", { class = "sb-empty-sm", text = "Đã ẩn tab terminal" })
		end
	elseif has_tabs and sess.folded and sess.current then
		local cur_tab = find_active_tab(sess)
		if cur_tab then
			local fbtn = kit.el(card, "cur_folded", "button", {
				class = "sb-cur-folded",
				title = "Tab đang mở · bấm để mở rộng",
				on = {
					click = function(u)
						shared.send(u, "toggle_fold_session", { skey = skey })
					end,
				},
			})
			local fdot_cls, fdot_tip = tab_status_dot_info(cur_tab.status)
			kit.el(fbtn, "sdot", "span", { class = fdot_cls, title = fdot_tip })
			kit.el(fbtn, "ico", "span", { class = "sb-tab-ico", icon = shared.safe_icon(cur_tab.icon, "terminal") })
			kit.el(fbtn, "t", "span", { class = "sb-tab-t", text = cur_tab.title or ("Tab " .. tostring(cur_tab.pos or 1)) })
			if cur_tab.status == "waiting" then
				local w_tag, w_tip = tab_waiting_info(cur_tab)
				kit.el(fbtn, "st", "span", {
					class = "sb-tab-st st-waiting",
					title = w_tip,
					text = w_tag,
				})
			elseif cur_tab.status == "working" then
				kit.el(fbtn, "st", "span", {
					class = "sb-tab-st st-working",
					title = "Agent đang chạy",
					text = "chạy",
				})
			elseif cur_tab.status == "unread" then
				kit.el(fbtn, "st", "span", {
					class = "sb-tab-st st-unread",
					title = "Làm xong · chưa xem",
					text = "mới",
				})
			end
		end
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
	count: number,
	is_regular: boolean
)
	local div = kit.el(parent, key, "div", {
		class = if is_regular then "sb-dept-div regular" else "sb-dept-div",
	})
	kit.el(div, "d", "span", {
		class = "sb-dept-dot " .. (if is_regular then "dept-regular" else safe_dept_class(dept_id)),
		["--sb-dept-c"] = if (not is_regular) and dept_color ~= "" then dept_color else nil,
	})
	if is_regular then
		kit.el(div, "lbl", "span", { class = "sb-dept-lbl", text = "Session thường" })
	else
		kit.el(div, "host", "span", { class = "sb-dept-host", text = host_lbl })
		kit.el(div, "sep", "span", { class = "sb-dept-sep", text = "·" })
		kit.el(div, "lbl", "span", { class = "sb-dept-lbl", text = dept_name })
	end
	kit.el(div, "ln", "span", { class = "sb-dept-line" })
	kit.el(div, "cnt", "span", { class = "sb-dept-cnt", text = tostring(count) })
end

local function render_paused_items(
	kit: any,
	scope: any,
	list: any,
	items: { any },
	key_prefix: string,
	show_regular_divider: boolean,
	show_cmd: boolean,
	has_any_bot: boolean,
	has_any_remote: boolean
)
	local function item_run_key(sess: any): (string, boolean)
		if sess.is_bot == true then
			local h = string.lower(tostring(sess.host_name or "local"))
			local did = tostring(sess.dept_id or "")
			return "b:" .. h .. ":" .. did, false
		end
		return "r:regular", true
	end

	local run_counts: { number } = {}
	local cur_rk: string? = nil
	local run_idx = 0
	for _, sess in ipairs(items) do
		local rk = item_run_key(sess)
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
	for _, sess in ipairs(items) do
		local rk, is_reg = item_run_key(sess)
		if rk ~= cur_rk then
			cur_rk = rk
			run_idx += 1
			if (not is_reg) or show_regular_divider then
				local h_lbl = if type(sess.host_name) == "string" and sess.host_name ~= "" then sess.host_name else "Local"
				local d_name = if type(sess.dept_name) == "string" and sess.dept_name ~= "" then sess.dept_name else "Chưa phân phòng"
				render_dept_divider(
					kit,
					list,
					key_prefix .. "_dg_" .. tostring(run_idx),
					h_lbl,
					tostring(sess.dept_id or ""),
					d_name,
					tostring(sess.dept_color or ""),
					run_counts[run_idx] or 1,
					is_reg
				)
			end
		end
		render_session_card(kit, scope, list, sess, show_cmd, has_any_bot, has_any_remote)
	end
end

function M.render(kit: any, scope: any, parent: any, model: any, q_lower: string)
	local bv = model.badge_vis or {}
	local show_cmd = model.show_cmd_tabs ~= false
	local hide_empty = model.hide_empty == true
	local shown_stages = 0

	-- Pre-scan visible sessions in expanded stages to size the aligned Host pill & bot-icon columns
	local has_any_remote = false
	local has_any_bot = false
	local host_names: { string } = {}
	local stage_cache: { { g: any, reg: { any }, bots: { any }, total_vis: number } } = {}
	for _, g in ipairs(model.groups or {}) do
		local reg = shared.filter_sessions(g.regular or {}, q_lower)
		local bots = shared.filter_sessions(g.bots or {}, q_lower)
		local total_vis = #reg + #bots
		table.insert(stage_cache, { g = g, reg = reg, bots = bots, total_vis = total_vis })
		if g.visible ~= false and not (hide_empty and total_vis == 0) and not g.folded then
			local bots_exp = (g.bots_expanded == true) or (q_lower ~= "")
			for _, s in ipairs(reg) do
				if s.is_bot == true then
					has_any_bot = true
				end
				if s.host_kind == "remote" then
					has_any_remote = true
				end
				table.insert(host_names, if type(s.host_name) == "string" and s.host_name ~= "" then s.host_name else "Local")
			end
			if bots_exp then
				for _, s in ipairs(bots) do
					if s.is_bot == true then
						has_any_bot = true
					end
					if s.host_kind == "remote" then
						has_any_remote = true
					end
					table.insert(host_names, if type(s.host_name) == "string" and s.host_name ~= "" then s.host_name else "Local")
				end
			end
		end
	end
	local host_w = if has_any_remote then shared.estimate_host_pill_width(host_names) else 0
	local board = kit.el(parent, "board", "div", {
		class = "sb-board sb-kanban-board",
		["--sb-host-w"] = if host_w > 0 then (tostring(host_w) .. "px") else nil,
	})

	for _, entry in ipairs(stage_cache) do
		local g = entry.g
		local reg = entry.reg
		local bots = entry.bots
		local total_vis = entry.total_vis

		if g.visible ~= false and not (hide_empty and total_vis == 0) then
			shown_stages += 1
			local stage_cur_sess: any = nil
			local bot_has_cur = false
			for _, s in ipairs(reg) do
				if s.current then
					stage_cur_sess = s
					break
				end
			end
			for _, s in ipairs(bots) do
				if s.current then
					bot_has_cur = true
					if not stage_cur_sess then
						stage_cur_sess = s
					end
					break
				end
			end
			local sec = kit.el(board, "st_" .. g.id, "section", {
				class = "sb-stage stage-" .. g.id
					.. (if g.folded then " folded" else "")
					.. (if stage_cur_sess ~= nil then " has-cur" else ""),
			})
			local head = kit.el(sec, "h", "div", { class = "sb-stage-h" })
			local toggle = kit.el(head, "tg", "button", {
				class = "sb-stage-tg",
				on = {
					click = function(u)
						shared.send(u, "toggle_fold_group", { stage = g.id })
					end,
				},
			})
			kit.el(toggle, "cv", "span", {
				class = "sb-ico-sm sb-stage-cv",
				icon = if g.folded then "chev-r" else "chev",
			})
			kit.el(toggle, "rl", "span", { class = "sb-stage-rule l" })
			local pill = kit.el(toggle, "pill", "span", { class = "sb-stage-pill" })
			kit.el(pill, "dot", "span", { class = "sb-stage-dot stage-" .. g.id })
			kit.el(pill, "lbl", "span", { class = "sb-stage-lbl", text = g.label })
			kit.el(toggle, "rr", "span", { class = "sb-stage-rule r" })

			local rwrap = kit.el(head, "r", "div", { class = "sb-stage-r" })
			if g.folded and stage_cur_sess ~= nil then
				local cur_disp = display_session_name(stage_cur_sess)
				kit.el(rwrap, "cur", "span", {
					class = "sb-stage-cur",
					text = cur_disp,
					title = "Session đang xem: " .. cur_disp,
				})
			end

			local bwrap = kit.el(rwrap, "b", "div", { class = "sb-badges" })
			render_badges(kit, bwrap, g.counts, bv)

			local add_btn = kit.el(rwrap, "add", "button", {
				class = "sb-stage-add",
				title = "Tạo session mới ở " .. g.label,
				on = {
					click = function(u)
						shared.send(u, "new_session", { stage = g.id, prompt_name = true })
					end,
				},
			})
			kit.el(add_btn, "i", "span", { class = "sb-ico-sm", icon = "plus" })

			if not g.folded then
				local list = kit.el(sec, "list", "div", {
					class = if total_vis == 0 then "sb-stage-list empty" else "sb-stage-list",
					["data-drop-accept"] = "sess:",
					on = {
						drop = function(u, ev)
							local skey, slot_s = string.match(ev.value or "", "^sess:([^\t]+)\t(%d+)\t")
							local slot = tonumber(slot_s or "")
							if skey and skey ~= "" and slot then
								shared.send(u, "move_session", {
									skey = skey,
									stage = g.id,
									pos = slot + 1,
								})
							end
						end,
					},
				})

				if total_vis == 0 then
					kit.el(list, "empty", "div", {
						class = "sb-drop-hint",
						text = "Kéo session vào đây",
					})
				else
					if g.id == "paused" then
						local has_bot_in_reg = false
						for _, sess in ipairs(reg) do
							if sess.is_bot == true then
								has_bot_in_reg = true
								break
							end
						end
						render_paused_items(kit, scope, list, reg, "reg", has_bot_in_reg, show_cmd, has_any_bot, has_any_remote)
					else
						for _, sess in ipairs(reg) do
							render_session_card(kit, scope, list, sess, show_cmd, has_any_bot, has_any_remote)
						end
					end
					if #bots > 0 then
						local expanded = (g.bots_expanded == true) or (q_lower ~= "")
						local pill = kit.el(list, "botpill", "button", {
							class = if bot_has_cur and not expanded then "sb-bot-pill has-cur" else "sb-bot-pill",
							on = {
								click = function(u)
									shared.send(u, "toggle_group_bots", { stage = g.id })
								end,
							},
						})
						kit.el(pill, "cv", "span", {
							class = "sb-ico-sm",
							icon = if expanded then "chev" else "chev-r",
						})
						kit.el(pill, "t", "span", {
							class = "sb-bot-pill-t",
							text = tostring(#bots) .. " bot sessions",
						})
						if bot_has_cur and not expanded then
							kit.el(pill, "cur", "span", { class = "sb-cur-tag", text = "Đang xem" })
						end
						if expanded then
							if g.id == "paused" then
								render_paused_items(kit, scope, list, bots, "bots", false, show_cmd, has_any_bot, has_any_remote)
							else
								for _, sess in ipairs(bots) do
									render_session_card(kit, scope, list, sess, show_cmd, has_any_bot, has_any_remote)
								end
							end
						end
					end
				end
			end
		end
	end

	if shown_stages == 0 then
		kit.el(board, "none", "div", {
			class = "sb-empty",
			text = if q_lower ~= "" then "Không có session khớp bộ lọc." else "Đang ẩn tất cả cột Kanban.",
		})
	end
end

return M
