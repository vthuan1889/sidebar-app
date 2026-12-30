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

	local all_autos = bdata.automations or {}
	local total = #all_autos
	local enabled_cnt = 0
	local disabled_cnt = 0
	local failed_cnt = 0

	local bot_map: { [string]: { bot_ref: string, host: string, name: string, count: number } } = {}
	local active_bots: { { bot_ref: string, host: string, name: string, count: number } } = {}
	local name_counts: { [string]: number } = {}
	local host_set: { [string]: boolean } = {}
	local host_count = 0

	for _, a in ipairs(all_autos) do
		if a.enabled then
			enabled_cnt += 1
		else
			disabled_cnt += 1
		end
		if a.last_status == "failed" then
			failed_cnt += 1
		end
		local br = tostring(a.bot_ref or "")
		local br_low = string.lower(br)
		local host = string.match(br, "^([^/]+)/") or ""
		if host ~= "" and not host_set[string.lower(host)] then
			host_set[string.lower(host)] = true
			host_count += 1
		end
		local entry = bot_map[br_low]
		if not entry then
			local bnm = tostring(a.bot_name or br)
			entry = { bot_ref = br, host = host, name = bnm, count = 0 }
			bot_map[br_low] = entry
			table.insert(active_bots, entry)
			local nm_low = string.lower(bnm)
			name_counts[nm_low] = (name_counts[nm_low] or 0) + 1
		end
		entry.count += 1
	end

	table.sort(active_bots, function(x, y)
		local nx = string.lower(x.name)
		local ny = string.lower(y.name)
		if nx ~= ny then
			return nx < ny
		end
		return string.lower(x.bot_ref) < string.lower(y.bot_ref)
	end)

	local flt = st.ag_bot_filter or ""
	if flt ~= "" and not bot_map[string.lower(flt)] then
		flt = ""
		st.ag_bot_filter = ""
	end

	local sflt = st.ag_status_filter or "all"
	if sflt == "failed" and failed_cnt == 0 then
		sflt = "all"
		st.ag_status_filter = "all"
	elseif sflt == "disabled" and disabled_cnt == 0 then
		sflt = "all"
		st.ag_status_filter = "all"
	end

	-- Compact single-row toolbar (~36-40px)
	local bar = kit.el(body, "bar", "div", { class = "ov-auto-bar" })
	local bar_l = kit.el(bar, "l", "div", { class = "ov-auto-bar-l" })

	local st_items: { { id: string, label: string, cls: string? } } = {
		{ id = "all", label = "Tất cả (" .. tostring(total) .. ")" },
		{ id = "enabled", label = "Đang bật (" .. tostring(enabled_cnt) .. ")" },
	}
	if failed_cnt > 0 then
		table.insert(st_items, { id = "failed", label = "Lỗi (" .. tostring(failed_cnt) .. ")", cls = "bad" })
	end
	if disabled_cnt > 0 then
		table.insert(st_items, { id = "disabled", label = "Đã tắt (" .. tostring(disabled_cnt) .. ")" })
	end
	for _, it in ipairs(st_items) do
		local c = if sflt == it.id then "ov-chip on" else "ov-chip"
		if it.cls then
			c ..= " " .. it.cls
		end
		kit.el(bar_l, "st_" .. it.id, "button", {
			class = c,
			text = it.label,
			on = {
				click = function(u)
					st.ag_status_filter = it.id
					redraw(u)
				end,
			},
		})
	end

	if #active_bots >= 2 then
		kit.el(bar_l, "sep", "span", { class = "ov-bar-sep" })
		for bi, b in ipairs(active_bots) do
			local dup = (name_counts[string.lower(b.name)] or 0) > 1
			local blbl = if dup and b.host ~= "" then (b.host .. " / " .. b.name) else b.name
			local is_on = (string.lower(flt) == string.lower(b.bot_ref))
			kit.el(bar_l, "b_" .. tostring(bi), "button", {
				class = if is_on then "ov-chip on" else "ov-chip",
				text = blbl .. " (" .. tostring(b.count) .. ")",
				title = if is_on then ("Bỏ lọc " .. b.bot_ref) else ("Lọc theo " .. b.bot_ref),
				on = {
					click = function(u)
						if is_on then
							st.ag_bot_filter = ""
						else
							st.ag_bot_filter = b.bot_ref
						end
						redraw(u)
					end,
				},
			})
		end
	end

	local bar_r = kit.el(bar, "r", "div", { class = "ov-auto-bar-r" })
	local defs_b = kit.el(bar_r, "defs", "button", {
		class = if st.auto_defs_open then "ov-pill-btn sm on" else "ov-pill-btn sm",
		title = "Cấu hình mặc định Automation toàn cục",
		on = {
			click = function(u)
				st.auto_defs_open = not st.auto_defs_open
				if st.auto_defs_open and not st.auto_defs_draft then
					st.auto_defs_draft = shared.clone_exec_config(bdata.automation_defaults)
				end
				redraw(u)
			end,
		},
	})
	kit.el(defs_b, "i", "span", { class = "ov-ico-sm", icon = "gear" })
	kit.el(defs_b, "t", "span", { text = "Mặc định" })

	kit.el(bar_r, "new", "button", {
		class = "ov-primary-btn",
		text = "+ Tạo Automation",
		on = {
			click = function(u)
				st.ag_auto_form = auto_ui.new_form_state(if flt ~= "" then flt else nil)
				redraw(u)
			end,
		},
	})

	auto_ui.render_global_defaults_panel(kit, body, bdata, st, redraw)

	if st.ag_auto_form then
		auto_ui.render_form(kit, body, bdata, st.ag_auto_form, nil, redraw, function(u)
			st.ag_auto_form = nil
			redraw(u)
		end)
	end

	local filtered: { any } = {}
	local flt_low = string.lower(flt)
	for _, a in ipairs(all_autos) do
		local bot_ok = (flt_low == "") or (string.lower(tostring(a.bot_ref or "")) == flt_low)
		local st_ok = true
		if sflt == "enabled" then
			st_ok = (a.enabled == true)
		elseif sflt == "disabled" then
			st_ok = (a.enabled ~= true)
		elseif sflt == "failed" then
			st_ok = (a.last_status == "failed")
		end
		if bot_ok and st_ok then
			table.insert(filtered, a)
		end
	end

	if #filtered == 0 then
		kit.el(body, "empty", "div", { class = "ov-muted-note", text = "Chưa có automation nào phù hợp bộ lọc." })
		return
	end

	local sorted = auto_ui.sort_automations(filtered)
	local show_host = (host_count > 1)
	local function render_row(container: any, a: any)
		local aid = tostring(a.id or "")
		auto_ui.render_card(kit, container, a, {
			show_bot = true,
			show_host = show_host,
			now_sec = now_sec,
			prompt_active = (st.auto_prompt_id == aid),
			on_view_prompt = function(u)
				st.auto_prompt_id = aid
				redraw(u)
			end,
			on_edit = function(u)
				st.ag_auto_form = auto_ui.edit_form_state(a)
				redraw(u)
			end,
		})
	end

	local en_list: { any } = {}
	local dis_list: { any } = {}
	for _, a in ipairs(sorted) do
		if a.enabled then
			table.insert(en_list, a)
		else
			table.insert(dis_list, a)
		end
	end

	if sflt == "all" and #en_list > 0 and #dis_list > 0 then
		kit.el(body, "en_h", "div", { class = "ov-auto-sec-h", text = "ĐANG BẬT · " .. tostring(#en_list) })
		local en_box = kit.el(body, "en_list", "div", { class = "ov-auto-list" })
		for _, a in ipairs(en_list) do
			render_row(en_box, a)
		end
		kit.el(body, "dis_h", "div", { class = "ov-auto-sec-h", text = "ĐÃ TẮT · " .. tostring(#dis_list) })
		local dis_box = kit.el(body, "dis_list", "div", { class = "ov-auto-list" })
		for _, a in ipairs(dis_list) do
			render_row(dis_box, a)
		end
	else
		local list_box = kit.el(body, "list", "div", { class = "ov-auto-list" })
		for _, a in ipairs(sorted) do
			render_row(list_box, a)
		end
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
