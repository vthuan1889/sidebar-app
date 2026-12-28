--!strict
-- [ui.sidebar] Attention strip for passive live Waiting and compact single-line Unread panes.

local shared = require("ui_shared")

local M = {}

local MAX_ROWS = 6

local function display_att_session(item: any): string
	local raw = tostring(item.session_name or "")
	if item.is_bot == true then
		local lower = string.lower(raw)
		if string.sub(lower, 1, 6) == "ttbot:" and #raw > 6 then
			return string.sub(raw, 7)
		elseif string.sub(lower, 1, 4) == "bot:" and #raw > 4 then
			return string.sub(raw, 5)
		end
	end
	return raw
end

function M.render(kit: any, parent: any, model: any, _st: any, _cb: any, opts: { attention: any?, overview_tab: string? }?)
	local att = if opts and opts.attention ~= nil then opts.attention else (model.attention or {})
	local ov_tab = if opts and type(opts.overview_tab) == "string" and opts.overview_tab ~= "" then opts.overview_tab else "needs_you"
	local waiting = att.waiting or {}
	local unread = att.unread or {}
	local total = #waiting + #unread
	if total == 0 then
		return
	end

	local wrap = kit.el(parent, "attention", "section", { class = "sb-att" })
	local head = kit.el(wrap, "h", "div", { class = "sb-att-h" })
	local dot_cls = if #waiting > 0 then "sb-dot st-waiting pulse" else "sb-dot st-unread"
	kit.el(head, "dot", "span", { class = dot_cls })
	kit.el(head, "lbl", "span", {
		class = "sb-att-lbl",
		text = if #waiting > 0 then ("Cần chú ý · " .. tostring(total)) else ("Chưa xem · " .. tostring(#unread)),
	})
	if total > 1 then
		kit.el(head, "ov", "button", {
			class = "sb-att-all",
			text = "Tổng quan",
			on = {
				click = function(u)
					shared.send(u, "open_overview", { tab = ov_tab })
				end,
			},
		})
	end

	local list = kit.el(wrap, "list", "div", { class = "sb-att-list" })
	local shown = 0

	local function draw_row(item: any, is_waiting: boolean)
		if shown >= MAX_ROWS then
			return
		end
		shown += 1
		local rkey = tostring(item.key or ("a" .. tostring(shown)))
		local disp_sess = display_att_session(item)
		local row = kit.el(list, rkey, "div", {
			class = if is_waiting then "sb-att-item wait" else "sb-att-item unread compact",
		})
		local top = kit.el(row, "top", "div", { class = "sb-att-top" })
		local jump = kit.el(top, "j", "button", {
			class = "sb-att-jump",
			title = "Nhảy tới " .. disp_sess .. " › " .. tostring(item.tab_title),
			on = {
				click = function(u)
					if item.pane_id ~= nil or (type(item.session_id) == "number" and item.session_id > 0) then
						shared.send(u, "focus_pane", {
							session_id = item.session_id,
							tab_id = item.tab_id,
							pane_id = item.pane_id,
						})
					elseif type(item.overview_bot_ref) == "string" and item.overview_bot_ref ~= "" then
						shared.send(u, "open_overview", {
							tab = "bots",
							bot_ref = item.overview_bot_ref,
							detail_tab = "items",
						})
					else
						shared.send(u, "open_overview", { tab = ov_tab })
					end
				end,
			},
		})
		if not is_waiting then
			kit.el(jump, "dot", "span", { class = "sb-dot st-unread" })
			kit.el(jump, "ico", "span", { class = "sb-att-ico", icon = shared.safe_icon(item.icon, "app-omp") })
			kit.el(jump, "main", "span", {
				class = "sb-att-main",
				text = disp_sess .. " · " .. tostring(item.tab_title),
			})
			kit.el(jump, "tag", "span", { class = "sb-att-tag", text = "mới" })
		else
			kit.el(jump, "ico", "span", { class = "sb-att-ico", icon = shared.safe_icon(item.icon, "app-omp") })
			local txt = kit.el(jump, "t", "div", { class = "sb-att-txt" })
			local main_row = kit.el(txt, "mr", "div", { class = "sb-att-main-row" })
			kit.el(main_row, "main", "span", {
				class = "sb-att-main",
				text = disp_sess .. " · " .. tostring(item.tab_title),
			})
			kit.el(txt, "sub", "span", {
				class = "sb-att-sub wait",
				text = tostring(item.detail or ""),
			})
		end
	end

	for _, item in ipairs(waiting) do
		draw_row(item, true)
	end
	for _, item in ipairs(unread) do
		draw_row(item, false)
	end

	if total > MAX_ROWS then
		kit.el(wrap, "more", "button", {
			class = "sb-att-more",
			text = "+ " .. tostring(total - MAX_ROWS) .. " mục khác trong Tổng quan",
			on = {
				click = function(u)
					shared.send(u, "open_overview", { tab = ov_tab })
				end,
			},
		})
	end
end

return M
