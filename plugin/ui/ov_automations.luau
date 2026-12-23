--!strict
-- [ui.overview] "Tự động & Nhóm" tab with 3 sub-views:
-- 1. Automations (Global Defaults + filter by bot + unified Create/Edit form + Cron Builder)
-- 2. Nhóm Bot (Groups list, Create Group form, live chat room with @mention chips)
-- 3. Kết nối & Thành viên (Connectors toggle + Members allowlist)

local shared = require("ui_shared")

local _auto_ui: any = nil
local function get_auto_ui(): any
	if not _auto_ui then
		_auto_ui = require("ov_auto_ui")
	end
	return _auto_ui
end

local M = {}

local function render_automations_subview(kit: any, parent: any, bdata: any, st: any, now_sec: number?, redraw: (any) -> ())
	local auto_ui = get_auto_ui()
	local body = kit.el(parent, "autos_body", "div", { class = "ov-detail-scroll" })

	auto_ui.render_global_defaults(kit, body, bdata, st, redraw)

	local bar = kit.el(body, "bar", "div", { class = "ov-panel-h" })
	local chips = kit.el(bar, "flt", "div", { class = "ov-chip-row" })
	local flt = st.ag_bot_filter or ""
	kit.el(chips, "all", "button", {
		class = if flt == "" then "ov-chip on" else "ov-chip",
		text = "Tất cả (" .. tostring(#(bdata.automations or {})) .. ")",
		on = {
			click = function(u)
				st.ag_bot_filter = ""
				redraw(u)
			end,
		},
	})
	for bi, b in ipairs(bdata.bots or {}) do
		local br = tostring(b.bot_ref or "")
		kit.el(chips, "b_" .. tostring(bi), "button", {
			class = if flt == br then "ov-chip on" else "ov-chip",
			text = tostring(b.name or br),
			on = {
				click = function(u)
					st.ag_bot_filter = br
					redraw(u)
				end,
			},
		})
	end

	kit.el(bar, "new", "button", {
		class = "ov-primary-btn",
		text = "+ Tạo Automation",
		on = {
			click = function(u)
				st.ag_auto_form = auto_ui.new_form_state(if flt ~= "" then flt else nil)
				redraw(u)
			end,
		},
	})

	if st.ag_auto_form then
		auto_ui.render_form(kit, body, bdata, st.ag_auto_form, nil, redraw, function(u)
			st.ag_auto_form = nil
			redraw(u)
		end)
	end

	local count = 0
	for _, a in ipairs(bdata.automations or {}) do
		if flt == "" or string.lower(tostring(a.bot_ref or "")) == string.lower(flt) then
			count += 1
			auto_ui.render_card(kit, body, a, true, now_sec, function(u)
				st.ag_auto_form = auto_ui.edit_form_state(a)
				redraw(u)
			end)
		end
	end
	if count == 0 then
		kit.el(body, "empty", "div", { class = "ov-muted-note", text = "Chưa có automation nào." })
	end
end

local function render_groups_subview(kit: any, parent: any, bdata: any, st: any, now_sec: number?, redraw: (any) -> ())
	local groups = bdata.groups or {}
	local bots = bdata.bots or {}

	local has_selected = false
	for _, g in ipairs(groups) do
		if tostring(g.id or "") == st.selected_group_id then
			has_selected = true
			break
		end
	end
	if (not has_selected) and #groups > 0 then
		st.selected_group_id = tostring(groups[1].id or "")
	end

	local sp = kit.el(parent, "grp_sp", "div", {
		class = "ov-split",
		split = { first = "left", grip = "div", second = "right", bp = st.grp_split_bp or 3000, column = false },
		on = {
			resize = function(_u, ev)
				local frac = tonumber(ev.value)
				if frac and frac > 0.18 and frac < 0.55 then
					st.grp_split_bp = math.floor(frac * 10000 + 0.5)
				end
			end,
		},
	})

	local left = kit.el(sp, "left", "div", { class = "ov-split-left ov-bots-left" })
	local lhead = kit.el(left, "lh", "div", { class = "ov-pane-head" })
	kit.el(lhead, "t", "span", { class = "ov-pane-t", text = "Nhóm Bot (" .. tostring(#groups) .. ")" })
	local add_b = kit.el(lhead, "add", "button", {
		class = if st.grp_create_open then "ov-ibtn-sm on" else "ov-ibtn-sm",
		title = "Tạo nhóm mới",
		on = {
			click = function(u)
				st.grp_create_open = not st.grp_create_open
				redraw(u)
			end,
		},
	})
	kit.el(add_b, "i", "span", { class = "ov-ico-sm", icon = "plus" })

	local lscroll = kit.el(left, "ls", "div", { class = "ov-pane-scroll" })
	if st.grp_create_open then
		local form = kit.el(lscroll, "gc", "div", { class = "ov-form-card" })
		kit.el(form, "t", "div", { class = "ov-lbl-xs accent", text = "TẠO NHÓM BOT" })
		kit.el(form, "nm", "input", {
			class = "ov-input",
			placeholder = "Tên nhóm (vd: Core Team)…",
			value = st.grp_create_name or "",
			on = {
				input = function(_u, ev)
					st.grp_create_name = ev.value or ""
				end,
			},
		})
		kit.el(form, "ml", "div", { class = "ov-lbl-sm", text = "Thành viên" })
		local mrow = kit.el(form, "ms", "div", { class = "ov-chip-row" })
		st.grp_create_members = st.grp_create_members or {}
		for _, b in ipairs(bots) do
			local br = tostring(b.bot_ref or "")
			local on = (st.grp_create_members[br] == true)
			kit.el(mrow, "m_" .. br, "button", {
				class = if on then "ov-chip on" else "ov-chip",
				text = tostring(b.name or br),
				on = {
					click = function(u)
						st.grp_create_members[br] = not on
						redraw(u)
					end,
				},
			})
		end
		local foot = kit.el(form, "f", "div", { class = "ov-form-foot" })
		kit.el(foot, "c", "button", {
			class = "ov-pill-btn sm",
			text = "Hủy",
			on = {
				click = function(u)
					st.grp_create_open = false
					redraw(u)
				end,
			},
		})
		kit.el(foot, "ok", "button", {
			class = "ov-primary-btn",
			text = "Tạo nhóm",
			on = {
				click = function(u)
					local nm = shared.trim(st.grp_create_name)
					if nm ~= "" then
						local picked: { string } = {}
						for br, flag in pairs(st.grp_create_members or {}) do
							if flag then
								table.insert(picked, br)
							end
						end
						shared.send(u, "bot_group_create", { name = nm, members = picked })
						st.grp_create_name = ""
						st.grp_create_members = {}
						st.grp_create_open = false
						redraw(u)
					end
				end,
			},
		})
	end

	for i, g in ipairs(groups) do
		local gid = tostring(g.id or "")
		local sel = (st.selected_group_id == gid)
		local row = kit.el(lscroll, "g" .. tostring(i), "button", {
			class = if sel then "ov-bot-item on" else "ov-bot-item",
			on = {
				click = function(u)
					st.selected_group_id = gid
					redraw(u)
				end,
			},
		})
		kit.el(row, "ico", "span", { class = "ov-ico", icon = "users" })
		local gi = kit.el(row, "i", "div", { class = "ov-bot-info" })
		kit.el(gi, "nm", "span", { class = "ov-bot-nm", text = tostring(g.name or gid) })
		kit.el(gi, "sb", "span", {
			class = "ov-bot-sb",
			text = tostring(#(g.members or {})) .. " bot · " .. tostring(#(g.messages or {})) .. " tin",
		})
	end

	kit.el(sp, "div", "div", { class = "ov-split-grip" })

	local right = kit.el(sp, "right", "div", { class = "ov-split-right ov-bots-right" })
	local grp: any = nil
	for _, g in ipairs(groups) do
		if tostring(g.id or "") == st.selected_group_id then
			grp = g
			break
		end
	end
	if not grp then
		kit.el(right, "empty", "div", { class = "ov-att-empty", text = "Chọn hoặc tạo một nhóm bot để bắt đầu trao đổi." })
		return
	end

	local gid = tostring(grp.id or "")
	local gh_key = tostring(right.key or "") .. "/gh"
	local gh = kit.el(right, "gh", "div", {
		class = "ov-bot-dhead",
		on = {
			confirm = function(u, ev)
				if ev.value ~= "confirm" then
					return
				end
				st.selected_group_id = nil
				st.grp_drafts[gid] = nil
				shared.send(u, "bot_group_delete", { group_id = gid })
				redraw(u)
			end,
		},
	})
	local gl = kit.el(gh, "l", "div", { class = "ov-head-l" })
	kit.el(gl, "i", "span", { class = "ov-brand-ico", icon = "users" })
	kit.el(gl, "t", "span", { class = "ov-title", text = tostring(grp.name or gid) })
	local mchips = kit.el(gh, "mc", "div", { class = "ov-chip-row" })
	for mi, m in ipairs(grp.members or {}) do
		local slug = tostring(m.bot_slug or m.bot_name or "")
		kit.el(mchips, "m" .. tostring(mi), "button", {
			class = "ov-chip",
			text = "@" .. slug,
			title = "Chèn @" .. slug .. " vào ô nhập",
			on = {
				click = function(u)
					local cur = st.grp_drafts[gid] or ""
					if cur ~= "" and string.sub(cur, -1) ~= " " then
						cur ..= " "
					end
					st.grp_drafts[gid] = cur .. "@" .. slug .. " "
					redraw(u)
				end,
			},
		})
	end

	local gacts = kit.el(gh, "acts", "div", { class = "ov-pane-acts" })
	local del_b = kit.el(gacts, "del", "button", {
		class = "ov-ibtn-sm bad",
		title = "Xóa nhóm",
		on = {
			click = function(u)
				u.confirm(gh_key, {
					title = "Xóa nhóm \"" .. tostring(grp.name or gid) .. "\"?",
					message = "Toàn bộ thành viên và lịch sử tin nhắn nhóm sẽ bị xóa vĩnh viễn.",
					confirm = "Xóa",
					cancel = "Hủy",
					destructive = true,
					default = "cancel",
				})
			end,
		},
	})
	kit.el(del_b, "i", "span", { class = "ov-ico-sm", icon = "trash" })
	local msgs_box = kit.el(right, "msgs", "div", { class = "ov-detail-scroll", follow = true })
	local msgs = grp.messages or {}
	if #msgs == 0 then
		kit.el(msgs_box, "empty", "div", { class = "ov-muted-note", text = "Chưa có tin nhắn nào. Gõ @slug để giao việc cho bot." })
	else
		for mi, msg in ipairs(msgs) do
			local is_owner = (msg.author_kind == "owner")
			local mc = kit.el(msgs_box, "msg_" .. tostring(msg.id or mi), "div", {
				class = if is_owner then "ov-chat-msg owner" else "ov-chat-msg",
			})
			local mt = kit.el(mc, "t", "div", { class = "ov-auto-meta" })
			kit.el(mt, "a", "span", { class = "ov-auto-nm", text = tostring(msg.author_ref or msg.author_kind or "") })
			kit.el(mt, "tm", "span", { text = shared.format_rel_time(msg.created_at, now_sec) })
			if (msg.handoff_depth or 0) > 0 then
				kit.el(mt, "hd", "span", { class = "ov-code-chip", text = "handoff #" .. tostring(msg.handoff_depth) })
			end
			kit.el(mc, "b", "div", { class = "ov-chat-body", text = tostring(msg.text or "") })
		end
	end

	local comp = kit.el(right, "comp", "div", { class = "ov-chat-comp" })
	local draft = st.grp_drafts[gid] or ""
	kit.el(comp, "ta", "textarea", {
		class = "ov-textarea comp",
		placeholder = "Nhắn nhóm (chọn @slug ở trên để mention bot)…",
		value = draft,
		on = {
			input = function(_u, ev)
				st.grp_drafts[gid] = ev.value or ""
			end,
			submit = function(u, ev)
				local txt = shared.trim(ev.value or st.grp_drafts[gid] or "")
				if txt ~= "" then
					shared.send(u, "bot_group_post", { group_id = gid, from = "owner", text = txt })
					st.grp_drafts[gid] = ""
					redraw(u)
				end
			end,
		},
	})
	local sb = kit.el(comp, "send", "button", {
		class = "ov-primary-btn",
		text = "Gửi",
		on = {
			click = function(u)
				local txt = shared.trim(st.grp_drafts[gid] or "")
				if txt ~= "" then
					shared.send(u, "bot_group_post", { group_id = gid, from = "owner", text = txt })
					st.grp_drafts[gid] = ""
					redraw(u)
				end
			end,
		},
	})
	local _ = sb
end

local function render_connectors_subview(kit: any, parent: any, bdata: any)
	local body = kit.el(parent, "conn_body", "div", { class = "ov-detail-scroll" })
	local connectors = bdata.connectors or {}
	local members = bdata.members or {}

	kit.el(body, "ch", "div", { class = "ov-lbl-xs", text = "KẾT NỐI (CONNECTORS) · " .. tostring(#connectors) })
	if #connectors == 0 then
		kit.el(body, "cempty", "div", { class = "ov-muted-note", text = "Chưa có connector nào được cấu hình." })
	else
		for ci, c in ipairs(connectors) do
			local cc = kit.el(body, "c_" .. tostring(ci), "div", { class = "ov-auto-card" })
			local top = kit.el(cc, "top", "div", { class = "ov-auto-top" })
			kit.el(top, "i", "span", { class = "ov-ico-sm", icon = "plug" })
			kit.el(top, "k", "span", { class = "ov-auto-nm", text = tostring(c.kind or "connector") })
			kit.el(top, "b", "span", { class = "ov-host", text = tostring(c.bot_name or c.bot_ref or "") })
			kit.el(top, "st", "span", {
				class = if c.status == "connected" then "ov-badge ok" elseif c.enabled then "ov-badge warn" else "ov-badge total",
				text = tostring(c.status or "disconnected"),
			})
			kit.el(top, "tg", "button", {
				class = if c.enabled then "ov-switch on" else "ov-switch",
				title = if c.enabled then "Tắt connector" else "Bật connector",
				on = {
					click = function(u)
						shared.send(u, "bot_connector_toggle", {
							bot_ref = c.bot_ref,
							connector_id = c.id,
							enabled = not c.enabled,
						})
					end,
				},
			})
			if type(c.last_error) == "string" and c.last_error ~= "" then
				kit.el(cc, "err", "div", { class = "ov-form-err", text = c.last_error })
			end
		end
	end

	kit.el(body, "mh", "div", { class = "ov-lbl-xs", text = "THÀNH VIÊN & ALLOWLIST · " .. tostring(#members) })
	if #members == 0 then
		kit.el(body, "mempty", "div", { class = "ov-muted-note", text = "Chưa có thành viên ngoài nào." })
	else
		for mi, m in ipairs(members) do
			local mc = kit.el(body, "m_" .. tostring(mi), "div", { class = "ov-auto-card" })
			local top = kit.el(mc, "top", "div", { class = "ov-auto-top" })
			kit.el(top, "i", "span", { class = "ov-ico-sm", icon = "user" })
			kit.el(top, "nm", "span", { class = "ov-auto-nm", text = tostring(m.display_name or m.external_user_id or "") })
			kit.el(top, "src", "span", { class = "ov-code-chip", text = tostring(m.source or "") })
			kit.el(top, "b", "span", { class = "ov-host", text = tostring(m.bot_ref or "") })
			kit.el(top, "st", "span", {
				class = if m.allowed then "ov-badge ok" else "ov-badge wait",
				text = if m.allowed then "Cho phép" else "Chờ duyệt",
			})
			kit.el(top, "btn", "button", {
				class = if m.allowed then "ov-pill-btn sm" else "ov-primary-btn",
				text = if m.allowed then "Chặn" else "Cho phép",
				on = {
					click = function(u)
						shared.send(u, "bot_member_set_allowed", {
							bot_ref = m.bot_ref,
							member_id = m.id,
							allowed = not m.allowed,
						})
					end,
				},
			})
		end
	end
end

function M.render(kit: any, parent: any, model: any, st: any, redraw: (any) -> ())
	local bdata = model.bots or {}
	if not bdata.available then
		kit.el(parent, "off", "div", {
			class = "ov-att-empty",
			text = "tern-bot chưa chạy hoặc chưa build cạnh plugin.",
		})
		return
	end

	local wrap = kit.el(parent, "ag_wrap", "div", { class = "ov-ag-wrap" })
	local sub = st.ag_subtab or "automations"
	local pending_m = 0
	for _, m in ipairs(bdata.members or {}) do
		if m.allowed == false then
			pending_m += 1
		end
	end

	local subnav = kit.el(wrap, "subnav", "div", { class = "ov-subnav pad" })
	for _, t in ipairs({
		{ id = "automations", label = "Automations (" .. tostring(#(bdata.automations or {})) .. ")" },
		{ id = "groups", label = "Nhóm Bot (" .. tostring(#(bdata.groups or {})) .. ")" },
		{ id = "connectors", label = if pending_m > 0 then ("Kết nối & Thành viên (" .. tostring(pending_m) .. " chờ)") else "Kết nối & Thành viên" },
	}) do
		kit.el(subnav, t.id, "button", {
			class = if sub == t.id then "ov-nav-btn on" else "ov-nav-btn",
			text = t.label,
			on = {
				click = function(u)
					st.ag_subtab = t.id
					redraw(u)
				end,
			},
		})
	end

	if sub == "groups" then
		render_groups_subview(kit, wrap, bdata, st, model.now_sec, redraw)
	elseif sub == "connectors" then
		render_connectors_subview(kit, wrap, bdata)
	else
		render_automations_subview(kit, wrap, bdata, st, model.now_sec, redraw)
	end
end

return M
