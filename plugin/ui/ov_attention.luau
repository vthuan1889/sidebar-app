--!strict
-- [ui.overview] Unified passive Attention triage drawer:
-- 1. Live Bot waiting panes (`attention.live_bot_waiting`)
-- 2. Sessions Kanban waiting panes (`attention.session_waiting`)
-- 3. Unread & Marked session tabs (`attention.unread`, `attention.marked`)

local shared = require("ui_shared")

local M = {}

local function render_live_bot_item(kit: any, parent: any, live: any)
	local pid = tonumber(live.pane_id) or 0
	local row = kit.el(parent, "bl_" .. tostring(live.key or live.id or pid), "div", { class = "ov-att-card waiting" })
	local top = kit.el(row, "top", "div", { class = "ov-att-top" })
	kit.el(top, "ico", "span", { class = "ov-ico", icon = shared.safe_icon(live.icon or shared.agent_icon(live.agent), "app-omp") })
	local info = kit.el(top, "info", "div", { class = "ov-att-info" })
	local live_title = tostring(live.bot_name or live.bot_ref or live.session_name or "") .. " · " .. tostring(live.tab_title or live.title or "")
	kit.el(info, "t", "span", {
		class = "ov-att-title",
		text = live_title,
	})
	kit.el(info, "s", "span", {
		class = "ov-att-sub",
		text = tostring(live.host_name or "local") .. " · " .. tostring(live.detail or "đang chờ"),
	})
	kit.el(top, "jump", "button", {
		class = "ov-jump-btn",
		text = "Mở",
		on = {
			click = function(u)
				if type(live.session_id) == "number" and live.session_id > 0 then
					shared.send(u, "focus_pane", {
						session_id = live.session_id,
						tab_id = live.tab_id,
						pane_id = pid,
						close_overview = true,
					})
				else
					shared.send(u, "bot_open_worker", {
						host = live.host_name or "local",
						session_name = live.session_name,
						pane_id = pid,
						close_overview = true,
					})
				end
			end,
		},
	})
end

local function render_item(kit: any, parent: any, item: any, kind: string)
	local row = kit.el(parent, item.key or kind, "div", {
		class = "ov-att-card " .. kind,
	})
	local top = kit.el(row, "top", "div", { class = "ov-att-top" })
	kit.el(top, "ico", "span", { class = "ov-ico", icon = shared.safe_icon(item.icon, "app-omp") })
	local info = kit.el(top, "info", "div", { class = "ov-att-info" })
	kit.el(info, "t", "span", {
		class = "ov-att-title",
		text = tostring(item.session_name) .. " · " .. tostring(item.tab_title),
	})
	kit.el(info, "s", "span", {
		class = "ov-att-sub",
		text = tostring(item.host_name or "local") .. " · " .. tostring(item.detail or ""),
	})
	kit.el(top, "jump", "button", {
		class = "ov-jump-btn",
		text = "Mở",
		on = {
			click = function(u)
				if item.pane_id then
					shared.send(u, "focus_pane", {
						session_id = item.session_id,
						tab_id = item.tab_id,
						pane_id = item.pane_id,
						close_overview = true,
					})
				else
					shared.send(u, "focus_tab", {
						session_id = item.session_id,
						tab_id = item.tab_id,
						close_overview = true,
					})
				end
			end,
		},
	})
end

local function render_failed_mail_item(kit: any, parent: any, item: any, cb: any)
	local bref = tostring(item.bot_ref or "")
	local row = kit.el(parent, "fm_" .. bref, "div", { class = "ov-att-card waiting" })
	local top = kit.el(row, "top", "div", { class = "ov-att-top" })
	kit.el(top, "ico", "span", { class = "ov-ico", icon = shared.safe_icon(shared.agent_icon(item.agent), "app-omp") })
	local info = kit.el(top, "info", "div", { class = "ov-att-info" })
	kit.el(info, "t", "span", {
		class = "ov-att-title",
		text = tostring(item.bot_name or bref) .. " · " .. tostring(item.failed_mail_count or 0) .. " mail lỗi / tạm dừng",
	})
	kit.el(info, "s", "span", {
		class = "ov-att-sub",
		text = tostring(item.host_name or "local") .. " · " .. tostring(item.unread_mail_count or 0) .. " chưa xử lý",
	})
	kit.el(top, "jump", "button", {
		class = "ov-jump-btn",
		text = "Mở hộp thư",
		on = {
			click = function(u)
				if cb and cb.open_bot_detail then
					cb.open_bot_detail(u, bref, "mail")
				end
			end,
		},
	})
end

function M.render(kit: any, parent: any, model: any, _st: any, cb: any, full_width: boolean)
	local att = model.attention or {}
	local live_ny = att.live_bot_waiting or {}
	local waiting = att.session_waiting or {}
	local failed_mail = att.failed_bot_mail or {}
	local unread = att.unread or {}
	local marked = att.marked or {}
	local total = #live_ny + #waiting + #failed_mail + #unread + #marked

	local wrap = kit.el(parent, "att", "aside", {
		class = if full_width then "ov-att full" else "ov-att",
	})

	local head = kit.el(wrap, "h", "div", { class = "ov-att-h" })
	kit.el(head, "t", "span", { class = "ov-att-h-lbl", text = "Cần chú ý" })
	kit.el(head, "n", "span", {
		class = if (#live_ny + #waiting) > 0 then "ov-badge wait" else "ov-badge total",
		text = tostring(total),
	})

	local body = kit.el(wrap, "body", "div", { class = "ov-att-body" })
	if total == 0 then
		kit.el(body, "empty", "div", { class = "ov-att-empty", text = "Không có bot hoặc agent nào đang chờ hoặc chưa xem." })
		return
	end

	if #live_ny > 0 then
		local sec = kit.el(body, "sbl", "section", { class = "ov-att-sec" })
		kit.el(sec, "h", "div", { class = "ov-att-sec-h wait", text = "BOT ĐANG CHỜ · " .. tostring(#live_ny) })
		for _, live in ipairs(live_ny) do
			render_live_bot_item(kit, sec, live)
		end
	end
	if #waiting > 0 then
		local sec = kit.el(body, "sw", "section", { class = "ov-att-sec" })
		kit.el(sec, "h", "div", { class = "ov-att-sec-h wait", text = "SESSIONS ĐANG CHỜ · " .. tostring(#waiting) })
		for _, item in ipairs(waiting) do
			render_item(kit, sec, item, "waiting")
		end
	end
	if #failed_mail > 0 then
		local sec = kit.el(body, "sfm", "section", { class = "ov-att-sec" })
		kit.el(sec, "h", "div", { class = "ov-att-sec-h wait", text = "MAIL LỖI / TẠM DỪNG · " .. tostring(#failed_mail) })
		for _, item in ipairs(failed_mail) do
			render_failed_mail_item(kit, sec, item, cb)
		end
	end
	if #unread > 0 then
		local sec = kit.el(body, "su", "section", { class = "ov-att-sec" })
		kit.el(sec, "h", "div", { class = "ov-att-sec-h unread", text = "CHƯA XEM · " .. tostring(#unread) })
		for _, item in ipairs(unread) do
			render_item(kit, sec, item, "unread")
		end
	end
	if #marked > 0 then
		local sec = kit.el(body, "sm", "section", { class = "ov-att-sec" })
		kit.el(sec, "h", "div", { class = "ov-att-sec-h marked", text = "ĐÁNH DẤU · " .. tostring(#marked) })
		for _, item in ipairs(marked) do
			render_item(kit, sec, item, "marked")
		end
	end
end

return M
