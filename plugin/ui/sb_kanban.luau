--!strict
-- [ui.sidebar] 6-stage vertical Kanban board with native ui.drag, FLIP motion,
-- session/tab/pane hierarchy, dormant session resurrection, bot sub-pill,
-- and native Tern context menus + confirm dialogs.

local shared = require("ui_shared")

local M = {}

local CARD_MOTION = table.freeze({ flip = 200, bounce = 0.05 })

local function tab_waiting_info(tab: any): (string, string)
	for _, p in ipairs(tab.panes or {}) do
		if p.status == "waiting" then
			if p.plan_pending == true or p.waiting_kind == "plan" then
				return "plan", "Chờ duyệt plan"
			elseif p.waiting_kind == "permission" then
				return "quyền", "Chờ cấp quyền"
			end
		end
	end
	return "chờ", "Agent đang chờ trả lời"
end

local function find_active_tab(sess: any): any?
	for _, t in ipairs(sess.tabs or {}) do
		if t.active == true then
			return t
		end
	end
	return nil
end

local function render_badges(kit: any, parent: any, counts: any, bv: any)
	if not counts then
		return
	end
	local hide_zero = bv.hide_zero == true
	local function add(id: string, val: number, cls: string, title: string)
		if val == 0 and hide_zero then
			return
		end
		kit.el(parent, id, "span", {
			class = "sb-badge " .. cls,
			title = title,
			text = tostring(val),
		})
	end
	if bv.total ~= false and ((counts.total or 0) > 0 or not hide_zero) then
		add("t", counts.total or 0, "total", "Tổng số agent")
	end
	if bv.running ~= false and ((counts.running or 0) > 0 or not hide_zero) then
		add("r", counts.running or 0, "run", "Agent đang làm")
	end
	if bv.done ~= false and ((counts.done or 0) > 0 or not hide_zero) then
		local unseen = (counts.unread or 0) > 0
		add("d", counts.done or 0, "done" .. (if unseen then " pulse" else ""), if unseen then "Đã xong · chưa xem" else "Đã xong · đã xem hết")
	end
	if bv.waiting ~= false and (counts.waiting or 0) > 0 then
		add("w", counts.waiting or 0, "wait", "Agent đang chờ")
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
	kit.el(pnode, "ico", "span", { class = "sb-pane-ico", icon = shared.safe_icon(pane.icon, "terminal") })
	local body = kit.el(pnode, "b", "div", { class = "sb-pane-body" })
	kit.el(body, "t", "span", { class = "sb-pane-t", text = pane.title or "pane" })
	if type(pane.subtitle) == "string" and pane.subtitle ~= "" then
		kit.el(body, "s", "span", { class = "sb-pane-s", text = pane.subtitle })
	end
	if pane.status == "working" or pane.status == "waiting" or pane.status == "unread" then
		local pcls = "sb-dot " .. shared.status_class(pane.status)
		if pane.status == "working" or pane.status == "waiting" then
			pcls ..= " pulse"
		end
		kit.el(pnode, "dot", "span", { class = pcls })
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
					shared.send(u, "rename_tab", { tab_id = tab.id, title = tab.name or tab.title })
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

	if multi_pane then
		local chev = kit.el(trow, "cv", "button", {
			class = "sb-chev",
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
	local tmain = kit.el(trow, "main", "button", {
		class = "sb-tab-main",
		on = {
			click = function(u)
				shared.send(u, "focus_tab", { session_id = sess.id, tab_id = tab.id })
			end,
		},
	})
	kit.el(tmain, "ico", "span", { class = "sb-tab-ico", icon = shared.safe_icon(tab.icon, "terminal") })
	kit.el(tmain, "t", "span", { class = "sb-tab-t", text = tab.title or ("Tab " .. tostring(tab.pos or 1)) })

	if tab.marked then
		kit.el(tmain, "mk", "span", { class = "sb-tab-mark", text = "★", title = "Đánh dấu đọc" })
	end
	if tab.status == "waiting" then
		local w_tag, w_tip = tab_waiting_info(tab)
		local st_pill = kit.el(tmain, "st", "span", {
			class = "sb-tab-st st-waiting",
			title = w_tip,
		})
		kit.el(st_pill, "d", "span", { class = "sb-dot st-waiting pulse" })
		kit.el(st_pill, "l", "span", { class = "sb-tab-st-l", text = w_tag })
	elseif tab.status == "working" then
		kit.el(tmain, "dot", "span", { class = "sb-dot st-working pulse", title = "Agent đang chạy" })
	elseif tab.status == "unread" then
		kit.el(tmain, "dot", "span", { class = "sb-dot st-unread", title = "Làm xong · chưa xem" })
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

local function render_session_card(kit: any, scope: any, list_node: any, sess: any, show_cmd: boolean)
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
						shared.send(u, "new_tab", { host_id = 0, session_id = 0, host_name = sess.host_name, session_name = sess.name, cwd = sess.last_cwd, omp = false })
					else
						shared.send(u, "focus_session", { session_id = sess.id })
					end
				elseif id == "new_tab" then
					shared.send(u, "new_tab", { host_id = sess.host_id, session_id = sess.id, host_name = sess.host_name, session_name = sess.name, cwd = sess.last_cwd, omp = false })
				elseif id == "new_omp" then
					shared.send(u, "new_tab", { host_id = sess.host_id, session_id = sess.id, host_name = sess.host_name, session_name = sess.name, cwd = sess.last_cwd, omp = true })
				elseif id == "new_agy" then
					shared.send(u, "new_tab", { host_id = sess.host_id, session_id = sess.id, host_name = sess.host_name, session_name = sess.name, cwd = sess.last_cwd, agy = true })
				elseif id == "bot_detail" and bot_ref ~= "" then
					shared.send(u, "open_overview", { tab = "bots", bot_ref = bot_ref, detail_tab = "items" })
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
						cwd = sess.last_cwd,
						omp = false,
					})
				else
					shared.send(u, "focus_session", { session_id = sess.id })
				end
			end,
		},
	})
	if not has_tabs then
		kit.el(cmain, "sp", "span", {
			class = "sb-dot "
				.. (if sess.dormant then "st-none"
					elseif sess.current and (sess.status == nil or sess.status == "none" or sess.status == "read") then "cur"
					else shared.status_class(sess.status)),
		})
	end

	local title_wrap = kit.el(cmain, "tw", "div", { class = "sb-card-tw" })
	if sess.current and has_tabs then
		kit.el(title_wrap, "cdot", "span", { class = "sb-cur-dot", title = "Session đang hoạt động" })
	end
	kit.el(title_wrap, "nm", "span", { class = "sb-card-nm", text = sess.name or "" })
	if sess.host_kind == "remote" then
		kit.el(title_wrap, "host", "span", {
			class = if sess.host_state == "connected" then "sb-host" else "sb-host off",
			text = sess.host_name or "remote",
		})
	elseif sess.dormant then
		kit.el(title_wrap, "dm", "span", { class = "sb-dormant-tag", text = "dormant" })
	end

	-- Right summary & hover quick-actions
	local meta = kit.el(cmain, "meta", "div", { class = "sb-card-meta" })
	if sess.current then
		kit.el(meta, "cur", "span", { class = "sb-cur-tag", text = "Đang mở", title = "Session đang hoạt động" })
	end
	if (sess.waiting_count or 0) > 0 then
		kit.el(meta, "w", "span", { class = "sb-dot st-waiting pulse", title = "Có agent đang chờ" })
	elseif (sess.working_count or 0) > 0 then
		kit.el(meta, "r", "span", { class = "sb-dot st-working pulse", title = "Có agent đang chạy" })
	elseif sess.status == "unread" then
		kit.el(meta, "u", "span", { class = "sb-dot st-unread", title = "Có kết quả chưa xem" })
	end
	if (sess.agent_count or 0) > 0 then
		kit.el(meta, "ac", "span", { class = "sb-card-cnt", text = tostring(sess.agent_count) })
	end

	local acts = kit.el(head, "acts", "div", { class = "sb-card-acts" })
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
					cwd = sess.last_cwd,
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
				shared.send(u, "new_tab", {
					host_id = sess.host_id,
					session_id = sess.id,
					host_name = sess.host_name,
					session_name = sess.name,
					cwd = sess.last_cwd,
					omp = true,
				})
			end,
		},
	})
	kit.el(btn_o, "i", "span", { class = "sb-ico-sm", icon = shared.safe_icon(shared.agent_icon("omp"), "app-omp") })

	local btn_a = kit.el(acts, "a", "button", {
		class = "sb-mini-btn",
		title = "Tab Agy agent mới",
		on = {
			click = function(u)
				shared.send(u, "new_tab", {
					host_id = sess.host_id,
					session_id = sess.id,
					host_name = sess.host_name,
					session_name = sess.name,
					cwd = sess.last_cwd,
					agy = true,
				})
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
			kit.el(fbtn, "ico", "span", { class = "sb-tab-ico", icon = shared.safe_icon(cur_tab.icon, "terminal") })
			kit.el(fbtn, "t", "span", { class = "sb-tab-t", text = cur_tab.title or ("Tab " .. tostring(cur_tab.pos or 1)) })
			if cur_tab.status == "waiting" then
				local w_tag, w_tip = tab_waiting_info(cur_tab)
				local st_pill = kit.el(fbtn, "st", "span", {
					class = "sb-tab-st st-waiting",
					title = w_tip,
				})
				kit.el(st_pill, "d", "span", { class = "sb-dot st-waiting pulse" })
				kit.el(st_pill, "l", "span", { class = "sb-tab-st-l", text = w_tag })
			elseif cur_tab.status == "working" then
				kit.el(fbtn, "dot", "span", { class = "sb-dot st-working pulse", title = "Agent đang chạy" })
			elseif cur_tab.status == "unread" then
				kit.el(fbtn, "dot", "span", { class = "sb-dot st-unread", title = "Làm xong · chưa xem" })
			end
		end
	end
end

function M.render(kit: any, scope: any, parent: any, model: any, q_lower: string)
	local board = kit.el(parent, "board", "div", { class = "sb-board" })
	local bv = model.badge_vis or {}
	local show_cmd = model.show_cmd_tabs ~= false
	local hide_empty = model.hide_empty == true
	local shown_stages = 0

	for _, g in ipairs(model.groups or {}) do
		local reg = shared.filter_sessions(g.regular or {}, q_lower)
		local bots = shared.filter_sessions(g.bots or {}, q_lower)
		local total_vis = #reg + #bots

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
				class = "sb-ico-sm",
				icon = if g.folded then "chev-r" else "chev",
			})
			kit.el(toggle, "dot", "span", { class = "sb-stage-dot stage-" .. g.id })
			kit.el(toggle, "lbl", "span", { class = "sb-stage-lbl", text = g.label })
			if g.folded and stage_cur_sess ~= nil then
				kit.el(toggle, "cur", "span", {
					class = "sb-stage-cur",
					text = stage_cur_sess.name or "",
					title = "Session đang mở: " .. tostring(stage_cur_sess.name or ""),
				})
			end

			local bwrap = kit.el(head, "b", "div", { class = "sb-badges" })
			render_badges(kit, bwrap, g.counts, bv)

			local add_btn = kit.el(head, "add", "button", {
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
					for _, sess in ipairs(reg) do
						render_session_card(kit, scope, list, sess, show_cmd)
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
							kit.el(pill, "cur", "span", { class = "sb-cur-tag", text = "Đang mở" })
						end
						if expanded then
							for _, sess in ipairs(bots) do
								render_session_card(kit, scope, list, sess, show_cmd)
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
