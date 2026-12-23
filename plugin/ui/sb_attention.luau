--!strict
-- [ui.sidebar] Attention strip for Waiting (plan / permission / question) and Unread panes
-- with expandable inline Quick-Reply & 1-click option chips.

local shared = require("ui_shared")

local M = {}

local MAX_ROWS = 6

function M.render(kit: any, parent: any, model: any, st: any, cb: any, opts: { attention: any?, overview_tab: string? }?)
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
		local is_bot_item = (item.source_kind == "bot_item")
		local sess_running = (item.session_running ~= false)
		local can_reply = is_waiting and (is_bot_item or item.pane_id ~= nil)
		local row = kit.el(list, rkey, "div", {
			class = if is_waiting then "sb-att-item wait" else "sb-att-item unread",
		})
		local top = kit.el(row, "top", "div", { class = "sb-att-top" })
		local jump_title = if is_bot_item and not sess_running
			then "Session đã tắt · nhấn để trả lời và mở session mới"
			else ("Nhảy tới " .. tostring(item.session_name) .. " › " .. tostring(item.tab_title))
		local jump = kit.el(top, "j", "button", {
			class = "sb-att-jump",
			title = jump_title,
			on = {
				click = function(u)
					if is_bot_item and not sess_running then
						cb.toggle_reply(u, rkey)
					elseif item.pane_id ~= nil or (type(item.session_id) == "number" and item.session_id > 0) then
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
					elseif can_reply then
						cb.toggle_reply(u, rkey)
					end
				end,
			},
		})
		kit.el(jump, "ico", "span", { class = "sb-att-ico", icon = shared.safe_icon(item.icon, if is_bot_item then "list-checks" else "app-omp") })
		local txt = kit.el(jump, "t", "div", { class = "sb-att-txt" })
		local main_row = kit.el(txt, "mr", "div", { class = "sb-att-main-row" })
		kit.el(main_row, "main", "span", {
			class = "sb-att-main",
			text = tostring(item.session_name) .. " · " .. tostring(item.tab_title),
		})
		if item.pushed_to_notif == true then
			kit.el(main_row, "np", "span", { class = "sb-att-pill notif", text = "Thông báo" })
		end
		kit.el(txt, "sub", "span", {
			class = if is_waiting then "sb-att-sub wait" else "sb-att-sub",
			text = tostring(item.detail or ""),
		})

		if
			is_waiting
			and item.in_focused_session == true
			and item.pushed_to_notif == true
			and type(item.dismiss_key) == "string"
			and item.dismiss_key ~= ""
		then
			kit.el(top, "reask", "button", {
				class = "sb-att-reask",
				title = "Hiện lại thẻ hỏi trong session",
				text = "Hỏi lại",
				on = {
					click = function(u)
						shared.send(u, "reopen_session_ask", { dismiss_key = item.dismiss_key })
					end,
				},
			})
		end

		if can_reply then
			local is_open = (st.reply_open_key == rkey)
			local rbtn = kit.el(top, "r", "button", {
				class = if is_open then "sb-ibtn on" else "sb-ibtn",
				title = if is_bot_item and not sess_running then "Trả lời & mở session mới" else "Trả lời nhanh",
				on = {
					click = function(u)
						cb.toggle_reply(u, rkey)
					end,
				},
			})
			kit.el(rbtn, "i", "span", { class = "sb-ico", icon = "send" })

			if is_open then
				local function send_reply(u: any, raw_val: string)
					local val = shared.trim(raw_val)
					if val == "" then
						return
					end
					if is_bot_item then
						shared.send(u, "bot_answer_item", {
							bot_ref = item.bot_ref,
							item_id = item.item_id,
							comment_id = item.comment_id,
							answer_text = val,
							dismiss_key = item.dismiss_key,
							item_key = item.key,
						})
					else
						shared.send(u, "quick_reply", {
							pane_id = item.pane_id,
							session_id = item.session_id,
							text = val,
							use_agent_ask = item.is_bot == true,
							dismiss_key = item.dismiss_key,
							item_key = item.key,
						})
					end
					cb.clear_reply(u, rkey)
				end

				local box = kit.el(row, "rep", "div", { class = "sb-reply" })
				if type(item.ask_context) == "string" and item.ask_context ~= "" then
					kit.el(box, "ctx", "div", { class = "sb-reply-ctx", text = item.ask_context })
				end
				if type(item.waiting_prompt) == "string" and item.waiting_prompt ~= "" then
					kit.el(box, "prompt", "div", { class = "sb-reply-p", text = item.waiting_prompt })
				end
				local opts = item.waiting_options
				if type(opts) == "table" and #opts > 0 then
					local orow = kit.el(box, "opts", "div", { class = "sb-reply-opts" })
					for oi, opt_text in ipairs(opts) do
						if oi > 6 then
							break
						end
						local rec = shared.is_recommended_option(item.recommended, oi)
						kit.el(orow, tostring(oi), "button", {
							class = if rec then "sb-reply-chip rec" else "sb-reply-chip",
							text = tostring(opt_text) .. (if rec then " ★" else ""),
							on = {
								click = function(u)
									send_reply(u, tostring(opt_text))
								end,
							},
						})
					end
				end
				local frow = kit.el(box, "form", "div", { class = "sb-reply-form" })
				local draft = st.reply_drafts[rkey] or ""
				kit.el(frow, "in", "input", {
					class = "sb-reply-in",
					placeholder = if is_bot_item and not sess_running
						then "Trả lời để mở session mới (Enter)…"
						else "Nhập trả lời (Enter gửi)…",
					value = draft,
					keys = { ["escape"] = "close_reply" },
					on = {
						input = function(u, ev)
							cb.set_reply_draft(u, rkey, ev.value or "")
						end,
						submit = function(u, ev)
							send_reply(u, ev.value or st.reply_drafts[rkey] or "")
						end,
						shortcut = function(u, ev)
							if ev.value == "close_reply" then
								cb.close_reply(u)
							end
						end,
					},
				})
				local sbtn = kit.el(frow, "go", "button", {
					class = "sb-reply-go",
					title = "Gửi phản hồi",
					on = {
						click = function(u)
							send_reply(u, st.reply_drafts[rkey] or "")
						end,
					},
				})
				kit.el(sbtn, "i", "span", { class = "sb-ico", icon = "send" })
			end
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
