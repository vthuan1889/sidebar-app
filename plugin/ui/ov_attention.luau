--!strict
-- [ui.overview] Unified Needs-You / Attention triage drawer:
-- 1. Live Bot Harness waiting panes (`bots.live_needs_you`)
-- 2. Bot Work Items needing owner approval (`bots.items` status == "needs_you")
-- 3. Sessions Kanban waiting panes (`attention.waiting`)
-- 4. Unread & Marked session tabs (`attention.unread`, `attention.marked`)

local shared = require("ui_shared")

local M = {}

local function render_live_bot_item(kit: any, parent: any, live: any, st: any, cb: any)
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
		text = tostring(live.host_name or "local") .. " · " .. tostring(live.detail or live.waiting_kind or "chờ phản hồi"),
	})
	if live.pushed_to_notif == true then
		kit.el(top, "nt", "span", { class = "ov-att-tag notif", text = "Thông báo" })
	end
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
	local prompt_text = if type(live.waiting_prompt) == "string" and live.waiting_prompt ~= ""
		then live.waiting_prompt
		elseif type(live.prompt) == "string" and live.prompt ~= "" then live.prompt
		else ""
	if prompt_text ~= "" then
		kit.el(row, "prompt", "div", { class = "ov-att-prompt", text = prompt_text })
	end
	local opts = live.waiting_options or live.options
	if type(opts) == "table" and #opts > 0 then
		local orow = kit.el(row, "opts", "div", { class = "ov-att-opts" })
		for oi, opt_text in ipairs(opts) do
			if oi > 8 then
				break
			end
			kit.el(orow, tostring(oi), "button", {
				class = "ov-opt-chip",
				text = tostring(opt_text),
				on = {
					click = function(u)
						shared.send(u, "bot_reply_pane", {
							host = live.host_name or "local",
							pane_id = pid,
							text = tostring(opt_text),
							use_agent_ask = true,
							dismiss_key = live.dismiss_key,
							item_key = live.key,
						})
						cb.clear_reply(u, pid)
					end,
				},
			})
		end
	end
	local form = kit.el(row, "form", "div", { class = "ov-reply-form" })
	local draft = st.reply_drafts[pid] or ""
	kit.el(form, "in", "input", {
		class = "ov-reply-in",
		placeholder = "Trả lời nhanh cho bot (Enter gửi)…",
		value = draft,
		on = {
			input = function(u, ev)
				cb.set_reply_draft(u, pid, ev.value or "")
			end,
			submit = function(u, ev)
				local val = shared.trim(ev.value or st.reply_drafts[pid] or "")
				if val ~= "" then
					shared.send(u, "bot_reply_pane", {
						host = live.host_name or "local",
						pane_id = pid,
						text = val,
						use_agent_ask = true,
						dismiss_key = live.dismiss_key,
						item_key = live.key,
					})
					cb.clear_reply(u, pid)
				end
			end,
		},
	})
	local sbtn = kit.el(form, "go", "button", {
		class = "ov-reply-go",
		title = "Gửi phản hồi",
		on = {
			click = function(u)
				local val = shared.trim(st.reply_drafts[pid] or "")
				if val ~= "" then
					shared.send(u, "bot_reply_pane", {
						host = live.host_name or "local",
						pane_id = pid,
						text = val,
						use_agent_ask = true,
						dismiss_key = live.dismiss_key,
						item_key = live.key,
					})
					cb.clear_reply(u, pid)
				end
			end,
		},
	})
	kit.el(sbtn, "i", "span", { class = "ov-ico-sm", icon = "send" })
end

local function render_bot_ask_item(kit: any, parent: any, it: any, st: any, cb: any)
	local iid = tonumber(it.item_id or it.id) or 0
	local bref = tostring(it.bot_ref or "")
	local ask = if type(it.pending_ask) == "table" then it.pending_ask else nil
	local sess_running = (it.session_running == true)
	local ask_ctx = if type(it.ask_context) == "string" and it.ask_context ~= ""
		then it.ask_context
		elseif ask and type(ask.context) == "string" then ask.context
		else ""
	local ask_q = if type(it.waiting_prompt) == "string" and it.waiting_prompt ~= ""
		then it.waiting_prompt
		elseif ask and type(ask.question) == "string" then ask.question
		else ""
	local ask_opts = if type(it.waiting_options) == "table" and #it.waiting_options > 0
		then it.waiting_options
		elseif ask and type(ask.options) == "table" then ask.options
		else {}
	local ask_rec = if type(it.recommended) == "number"
		then it.recommended
		elseif ask and type(ask.recommended) == "number" then ask.recommended
		else nil
	local comment_id = it.comment_id or (if ask then ask.comment_id else nil)
	local item_title = tostring(it.item_title or it.title or "")

	local row = kit.el(parent, "bi_" .. tostring(iid), "div", { class = "ov-att-card waiting" })
	local top = kit.el(row, "top", "div", { class = "ov-att-top" })
	kit.el(top, "ico", "span", { class = "ov-ico", icon = "list-checks" })
	local info = kit.el(top, "info", "div", { class = "ov-att-info" })
	kit.el(info, "t", "span", {
		class = "ov-att-title",
		text = tostring(it.bot_name or bref) .. " · #" .. tostring(iid) .. " " .. item_title,
	})
	kit.el(info, "s", "span", {
		class = "ov-att-sub",
		text = tostring(it.host_name or "local") .. " · " .. (if sess_running then "Session đang chạy" else "Session đã tắt · trả lời sẽ mở mới"),
	})
	if it.pushed_to_notif == true then
		kit.el(top, "nt", "span", { class = "ov-att-tag notif", text = "Thông báo" })
	end
	kit.el(top, "sbadge", "span", {
		class = if sess_running then "ov-att-tag live" else "ov-att-tag off",
		text = if sess_running then "Đang chạy" else "Đã tắt",
	})
	if sess_running and (type(it.pane_id) == "number" or (type(it.session_id) == "number" and it.session_id > 0)) then
		kit.el(top, "open", "button", {
			class = "ov-jump-btn",
			text = "Mở",
			on = {
				click = function(u)
					shared.send(u, "focus_pane", {
						session_id = it.session_id,
						tab_id = it.tab_id,
						pane_id = it.pane_id,
						close_overview = true,
					})
				end,
			},
		})
	end
	kit.el(top, "jump", "button", {
		class = "ov-jump-btn",
		text = "Chi tiết",
		on = {
			click = function(u)
				cb.open_bot_detail(u, bref, "items")
			end,
		},
	})
	if ask_ctx ~= "" or ask_q ~= "" then
		local ab = kit.el(row, "prompt", "div", { class = "ov-att-prompt" })
		if ask_ctx ~= "" then
			kit.el(ab, "ctx", "div", { class = "ov-muted-xs", text = ask_ctx })
		end
		if ask_q ~= "" then
			kit.el(ab, "q", "div", { text = ask_q })
		end
		if #ask_opts > 0 then
			local orow = kit.el(row, "opts", "div", { class = "ov-att-opts" })
			for oi, opt in ipairs(ask_opts) do
				local olbl = if type(opt) == "table" then tostring(opt.label or "") else tostring(opt)
				local rec = shared.is_recommended_option(ask_rec, oi)
				kit.el(orow, tostring(oi), "button", {
					class = if rec then "ov-opt-chip rec" else "ov-opt-chip",
					text = olbl .. (if rec then " ★" else ""),
					on = {
						click = function(u)
							shared.send(u, "bot_answer_item", {
								bot_ref = bref,
								item_id = iid,
								comment_id = comment_id,
								answer_text = olbl,
								dismiss_key = it.dismiss_key,
								item_key = it.key,
							})
							cb.clear_item_reply(u, iid)
						end,
					},
				})
			end
		end
	end
	local form = kit.el(row, "form", "div", { class = "ov-reply-form" })
	local draft = st.item_drafts[iid] or ""
	kit.el(form, "in", "input", {
		class = "ov-reply-in",
		placeholder = if sess_running then "Trả lời yêu cầu (Enter gửi)…" else "Trả lời để mở session mới (Enter)…",
		value = draft,
		on = {
			input = function(u, ev)
				cb.set_item_draft(u, iid, ev.value or "")
			end,
			submit = function(u, ev)
				local val = shared.trim(ev.value or st.item_drafts[iid] or "")
				if val ~= "" then
					shared.send(u, "bot_answer_item", {
						bot_ref = bref,
						item_id = iid,
						comment_id = comment_id,
						answer_text = val,
						dismiss_key = it.dismiss_key,
						item_key = it.key,
					})
					cb.clear_item_reply(u, iid)
				end
			end,
		},
	})
	local sbtn = kit.el(form, "go", "button", {
		class = "ov-reply-go",
		title = "Gửi phản hồi",
		on = {
			click = function(u)
				local val = shared.trim(st.item_drafts[iid] or "")
				if val ~= "" then
					shared.send(u, "bot_answer_item", {
						bot_ref = bref,
						item_id = iid,
						comment_id = comment_id,
						answer_text = val,
						dismiss_key = it.dismiss_key,
						item_key = it.key,
					})
					cb.clear_item_reply(u, iid)
				end
			end,
		},
	})
	kit.el(sbtn, "i", "span", { class = "ov-ico-sm", icon = "send" })
end

local function render_item(kit: any, parent: any, item: any, kind: string, st: any, cb: any)
	local is_waiting = (kind == "waiting")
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

	if is_waiting and item.pushed_to_notif == true then
		kit.el(top, "nt", "span", { class = "ov-att-tag notif", text = "Thông báo" })
	end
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

	if is_waiting and item.pane_id then
		local pid = item.pane_id
		if type(item.waiting_prompt) == "string" and item.waiting_prompt ~= "" then
			kit.el(row, "prompt", "div", { class = "ov-att-prompt", text = item.waiting_prompt })
		end
		local opts = item.waiting_options
		if type(opts) == "table" and #opts > 0 then
			local orow = kit.el(row, "opts", "div", { class = "ov-att-opts" })
			for oi, opt_text in ipairs(opts) do
				if oi > 8 then
					break
				end
				kit.el(orow, tostring(oi), "button", {
					class = "ov-opt-chip",
					text = tostring(opt_text),
					on = {
						click = function(u)
							shared.send(u, "quick_reply", {
								pane_id = pid,
								session_id = item.session_id,
								text = tostring(opt_text),
								dismiss_key = item.dismiss_key,
								item_key = item.key,
							})
							cb.clear_reply(u, pid)
						end,
					},
				})
			end
		end
		local form = kit.el(row, "form", "div", { class = "ov-reply-form" })
		local draft = st.reply_drafts[pid] or ""
		kit.el(form, "in", "input", {
			class = "ov-reply-in",
			placeholder = "Trả lời nhanh (Enter gửi)…",
			value = draft,
			on = {
				input = function(u, ev)
					cb.set_reply_draft(u, pid, ev.value or "")
				end,
				submit = function(u, ev)
					local val = shared.trim(ev.value or st.reply_drafts[pid] or "")
					if val ~= "" then
						shared.send(u, "quick_reply", {
							pane_id = pid,
							session_id = item.session_id,
							text = val,
							dismiss_key = item.dismiss_key,
							item_key = item.key,
						})
						cb.clear_reply(u, pid)
					end
				end,
			},
		})
		local sbtn = kit.el(form, "go", "button", {
			class = "ov-reply-go",
			title = "Gửi phản hồi",
			on = {
				click = function(u)
					local val = shared.trim(st.reply_drafts[pid] or "")
					if val ~= "" then
						shared.send(u, "quick_reply", {
							pane_id = pid,
							session_id = item.session_id,
							text = val,
							dismiss_key = item.dismiss_key,
							item_key = item.key,
						})
						cb.clear_reply(u, pid)
					end
				end,
			},
		})
		kit.el(sbtn, "i", "span", { class = "ov-ico-sm", icon = "send" })
	end
end

function M.render(kit: any, parent: any, model: any, st: any, cb: any, full_width: boolean)
	local att = model.attention or {}
	local live_ny = att.live_bot_waiting or {}
	local bot_asks = att.bot_item_waiting or {}
	local waiting = att.session_waiting or {}
	local unread = att.unread or {}
	local marked = att.marked or {}
	local total = #live_ny + #bot_asks + #waiting + #unread + #marked

	local wrap = kit.el(parent, "att", "aside", {
		class = if full_width then "ov-att full" else "ov-att",
	})

	local head = kit.el(wrap, "h", "div", { class = "ov-att-h" })
	kit.el(head, "t", "span", { class = "ov-att-h-lbl", text = "Cần chú ý" })
	kit.el(head, "n", "span", {
		class = if (#live_ny + #bot_asks + #waiting) > 0 then "ov-badge wait" else "ov-badge total",
		text = tostring(total),
	})

	local body = kit.el(wrap, "body", "div", { class = "ov-att-body" })
	if total == 0 then
		kit.el(body, "empty", "div", { class = "ov-att-empty", text = "Không có bot hoặc agent nào đang chờ hoặc chưa xem." })
		return
	end

	if #live_ny > 0 then
		local sec = kit.el(body, "sbl", "section", { class = "ov-att-sec" })
		kit.el(sec, "h", "div", { class = "ov-att-sec-h wait", text = "BOT HARNESS ĐANG CHỜ · " .. tostring(#live_ny) })
		for _, live in ipairs(live_ny) do
			render_live_bot_item(kit, sec, live, st, cb)
		end
	end
	if #bot_asks > 0 then
		local sec = kit.el(body, "sba", "section", { class = "ov-att-sec" })
		kit.el(sec, "h", "div", { class = "ov-att-sec-h wait", text = "BOT CẦN BẠN DUYỆT · " .. tostring(#bot_asks) })
		for _, it in ipairs(bot_asks) do
			render_bot_ask_item(kit, sec, it, st, cb)
		end
	end
	if #waiting > 0 then
		local sec = kit.el(body, "sw", "section", { class = "ov-att-sec" })
		kit.el(sec, "h", "div", { class = "ov-att-sec-h wait", text = "SESSIONS ĐANG CHỜ · " .. tostring(#waiting) })
		for _, item in ipairs(waiting) do
			render_item(kit, sec, item, "waiting", st, cb)
		end
	end
	if #unread > 0 then
		local sec = kit.el(body, "su", "section", { class = "ov-att-sec" })
		kit.el(sec, "h", "div", { class = "ov-att-sec-h unread", text = "CHƯA XEM · " .. tostring(#unread) })
		for _, item in ipairs(unread) do
			render_item(kit, sec, item, "unread", st, cb)
		end
	end
	if #marked > 0 then
		local sec = kit.el(body, "sm", "section", { class = "ov-att-sec" })
		kit.el(sec, "h", "div", { class = "ov-att-sec-h marked", text = "ĐÁNH DẤU · " .. tostring(#marked) })
		for _, item in ipairs(marked) do
			render_item(kit, sec, item, "marked", st, cb)
		end
	end
end

return M
