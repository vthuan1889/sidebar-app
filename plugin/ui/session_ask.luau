--!strict
-- [ui.session_ask] Compact non-blocking in-session waiting-reply card.
-- Shown inside the active session when that session has a Bot `needs_you` Work Item
-- or an unfocused waiting tab/pane. Dismissing/pushing hides this card while keeping
-- the item active inside Notifications (`Cần chú ý`).

local shared = require("ui_shared")

local kit = tern.kit
local view = kit.view()

local model: any = nil
local st = {
	selected_key = nil :: string?,
	drafts = {} :: { [string]: string },
}

local draw

local function waiting_badge_text(item: any): string
	if item.source_kind == "bot_item" then
		return "Cần duyệt"
	elseif item.is_plan == true or item.waiting_kind == "plan" then
		return "Duyệt plan"
	elseif item.waiting_kind == "permission" then
		return "Cấp quyền"
	end
	return "Chờ trả lời"
end

local function submit_reply(u: any, item: any, raw_text: string)
	local val = shared.trim(raw_text)
	if val == "" then
		return
	end
	if item.source_kind == "bot_item" then
		shared.send(u, "bot_answer_item", {
			bot_ref = item.bot_ref,
			item_id = item.item_id,
			comment_id = item.comment_id,
			answer_text = val,
			dismiss_key = item.dismiss_key,
			item_key = item.key,
		})
	elseif item.pane_id then
		shared.send(u, "quick_reply", {
			pane_id = item.pane_id,
			session_id = item.session_id,
			text = val,
			use_agent_ask = item.is_bot == true,
			dismiss_key = item.dismiss_key,
			item_key = item.key,
		})
	end
	st.drafts[tostring(item.key or "")] = ""
	draw(u)
end

local function dismiss_item(u: any, item: any, push_notif: boolean)
	shared.send(u, "dismiss_session_ask", {
		dismiss_key = item.dismiss_key,
		item_key = item.key,
		title = tostring(item.item_title or item.tab_title or item.session_name or ""),
		push_notif = push_notif,
	})
end

local function resolve_current_index(items: { any }): number
	if st.selected_key then
		for i, it in ipairs(items) do
			if tostring(it.key or "") == st.selected_key then
				return i
			end
		end
	end
	st.selected_key = if items[1] then tostring(items[1].key or "") else nil
	return 1
end

draw = function(u: any)
	if not u then
		return
	end
	local items: { any } = if model and type(model.items) == "table" then model.items else {}
	if not model or model.active ~= true or #items == 0 then
		view.render(u, "", nil, function(host)
			kit.el(host, "empty", "div", { class = "sa-layer hidden" })
		end)
		return
	end

	local idx = resolve_current_index(items)
	local item = items[idx]
	local ikey = tostring(item.key or "cur")
	local total = #items
	local dock_right = (model.side == "right") and (model.visible ~= false) and (model.auto_hide ~= true)
	local sb_w = tonumber(model.width_px) or 340
	local layer_cls = "sa-layer" .. (if dock_right then " sb-right" else "")
	local layer_props: { [string]: any } = {
		class = layer_cls,
		layer = { tier = "popover", trap = "none" },
	}
	if dock_right then
		layer_props["--sa-sb-w"] = tostring(sb_w) .. "px"
	end

	view.render(u, "", nil, function(host)
		local layer = kit.el(host, "layer", "div", layer_props)
		local card = kit.el(layer, "card", "section", { class = "sa-card" })

		-- Header
		local head = kit.el(card, "h", "div", { class = "sa-head" })
		kit.el(head, "dot", "span", { class = "sa-dot pulse" })
		kit.el(head, "ico", "span", {
			class = "sa-ico",
			icon = shared.safe_icon(item.icon, if item.source_kind == "bot_item" then "list-checks" else "app-omp"),
		})
		local hinfo = kit.el(head, "info", "div", { class = "sa-hinfo" })
		local title_text = if item.source_kind == "bot_item"
			then (tostring(item.bot_name or item.bot_ref or "Bot") .. " · #" .. tostring(item.item_id or 0))
			else (tostring(item.bot_name or item.session_name or "") .. " · " .. tostring(item.tab_title or ""))
		kit.el(hinfo, "t", "span", { class = "sa-title", text = title_text })
		kit.el(hinfo, "s", "span", {
			class = "sa-sub",
			text = tostring(item.host_name or "local") .. " · " .. tostring(item.detail or waiting_badge_text(item)),
		})
		kit.el(head, "tag", "span", { class = "sa-tag", text = waiting_badge_text(item) })

		if total > 1 then
			local pager = kit.el(head, "pager", "div", { class = "sa-pager" })
			kit.el(pager, "prev", "button", {
				class = "sa-pbtn",
				title = "Câu trước",
				text = "‹",
				on = {
					click = function(uu)
						local next_idx = if idx <= 1 then total else (idx - 1)
						st.selected_key = tostring(items[next_idx].key or "")
						draw(uu)
					end,
				},
			})
			kit.el(pager, "cnt", "span", {
				class = "sa-pcnt",
				text = tostring(idx) .. "/" .. tostring(total),
			})
			kit.el(pager, "next", "button", {
				class = "sa-pbtn",
				title = "Câu tiếp theo",
				text = "›",
				on = {
					click = function(uu)
						local next_idx = if idx >= total then 1 else (idx + 1)
						st.selected_key = tostring(items[next_idx].key or "")
						draw(uu)
					end,
				},
			})
		end

		local close_btn = kit.el(head, "x", "button", {
			class = "sa-ibtn",
			title = "Tắt thẻ (giữ trong Thông báo)",
			["aria-label"] = "Tắt thẻ, giữ trong Thông báo",
			on = {
				click = function(uu)
					dismiss_item(uu, item, true)
				end,
			},
		})
		kit.el(close_btn, "i", "span", { class = "sa-ico-sm", icon = "x" })

		-- Body: item title / context / prompt
		if item.source_kind == "bot_item" and type(item.item_title) == "string" and item.item_title ~= "" then
			kit.el(card, "ititle", "div", { class = "sa-item-title", text = item.item_title })
		end
		if type(item.ask_context) == "string" and item.ask_context ~= "" then
			kit.el(card, "ctx", "div", { class = "sa-ctx", text = item.ask_context })
		end
		if type(item.waiting_prompt) == "string" and item.waiting_prompt ~= "" then
			kit.el(card, "prompt", "div", { class = "sa-prompt", text = item.waiting_prompt })
		end

		-- Option chips
		local opts = item.waiting_options
		if type(opts) == "table" and #opts > 0 then
			local orow = kit.el(card, "opts", "div", { class = "sa-opts" })
			for oi, opt in ipairs(opts) do
				if oi > 8 then
					break
				end
				local olbl = if type(opt) == "table" then tostring(opt.label or "") else tostring(opt)
				if olbl ~= "" then
					local rec = shared.is_recommended_option(item.recommended, oi)
					kit.el(orow, tostring(oi), "button", {
						class = if rec then "sa-chip rec" else "sa-chip",
						text = olbl .. (if rec then " ★" else ""),
						on = {
							click = function(uu)
								submit_reply(uu, item, olbl)
							end,
						},
					})
				end
			end
		end

		-- Quick-reply input
		local form = kit.el(card, "form", "div", { class = "sa-form" })
		local draft = st.drafts[ikey] or ""
		kit.el(form, "in", "input", {
			class = "sa-in",
			placeholder = if item.source_kind == "bot_item"
				then "Trả lời yêu cầu bot (Enter gửi)…"
				else "Trả lời nhanh vào tab chờ (Enter gửi)…",
			value = draft,
			keys = { ["escape"] = "dismiss_sa" },
			on = {
				input = function(_uu, ev)
					st.drafts[ikey] = ev.value or ""
				end,
				submit = function(uu, ev)
					submit_reply(uu, item, ev.value or st.drafts[ikey] or "")
				end,
				shortcut = function(uu, ev)
					if ev.value == "dismiss_sa" then
						dismiss_item(uu, item, true)
					end
				end,
			},
		})
		local sbtn = kit.el(form, "go", "button", {
			class = "sa-send",
			title = "Gửi phản hồi",
			on = {
				click = function(uu)
					submit_reply(uu, item, st.drafts[ikey] or "")
				end,
			},
		})
		kit.el(sbtn, "i", "span", { class = "sa-ico-sm", icon = "send" })

		-- Footer actions
		local foot = kit.el(card, "foot", "div", { class = "sa-foot" })
		local left_f = kit.el(foot, "l", "div", { class = "sa-foot-l" })
		if item.session_running == true and type(item.tab_id) == "number" and item.tab_id > 0 and item.pane_focused ~= true then
			kit.el(left_f, "open", "button", {
				class = "sa-fbtn primary",
				text = "Mở tab",
				on = {
					click = function(uu)
						shared.send(uu, "focus_pane", {
							session_id = item.session_id,
							tab_id = item.tab_id,
							pane_id = item.pane_id,
						})
					end,
				},
			})
		end
		kit.el(left_f, "push", "button", {
			class = "sa-fbtn",
			text = "Đẩy ra thông báo",
			title = "Ẩn thẻ hỏi trong session, giữ lại trong Cần chú ý",
			on = {
				click = function(uu)
					dismiss_item(uu, item, true)
				end,
			},
		})
		if total > 1 then
			kit.el(foot, "all", "button", {
				class = "sa-fbtn ghost",
				text = "Đẩy tất cả (" .. tostring(total) .. ")",
				on = {
					click = function(uu)
						local keys: { string } = {}
						for _, it in ipairs(items) do
							if type(it.dismiss_key) == "string" and it.dismiss_key ~= "" then
								table.insert(keys, it.dismiss_key)
							end
						end
						shared.send(uu, "dismiss_all_session_asks", { dismiss_keys = keys })
					end,
				},
			})
		end
	end)
end

return {
	mount = function(u, initial_model)
		model = initial_model
		draw(u)
	end,
	update = function(u, next_model)
		model = next_model
		draw(u)
	end,
	event = function(u, ev)
		view.event(u, ev)
	end,
	unmount = function()
		st.selected_key = nil
		view.reset()
	end,
}
