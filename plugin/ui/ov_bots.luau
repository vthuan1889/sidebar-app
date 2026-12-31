--!strict
-- [ui.overview] Bots tab (Master-Detail over native `ui.split`):
-- Left: Hosts strip + Create Bot drawer + selectable Bots list.
-- Right: Bot detail with 5 sub-tabs (Items, Workers & Runs, Automations, SOUL & MEMORY, Settings).

local shared = require("ui_shared")

local _auto_ui: any = nil
local function get_auto_ui(): any
	if not _auto_ui then
		_auto_ui = require("ov_auto_ui")
	end
	return _auto_ui
end

local M = {}

local function find_bot(bots: { any }, bref: string?): any?
	if not bref or bref == "" then
		return nil
	end
	for _, b in ipairs(bots or {}) do
		if tostring(b.bot_ref or "") == bref then
			return b
		end
	end
	return nil
end

local function host_list_choices(bdata: any): { any }
	local out: { any } = {}
	local seen: { [string]: boolean } = {}
	for _, h in ipairs(bdata.hosts or {}) do
		local hn = tostring(h.host_name or "")
		if hn ~= "" and not seen[string.lower(hn)] then
			seen[string.lower(hn)] = true
			table.insert(out, {
				name = hn,
				kind = tostring(h.host_kind or "local"),
				enabled = h.enabled ~= false,
				online = h.online == true,
			})
		end
	end
	if #out == 0 then
		table.insert(out, { name = "local", kind = "local", enabled = true, online = true })
	end
	return out
end

local function host_dot_cls(h: any): string
	if h.host_kind == "remote" and h.enabled == false then
		return "ov-dot st-none"
	end
	local ist = string.lower(tostring(h.install_state or "disabled"))
	if ist == "error" or (h.online ~= true and h.enabled ~= false) then
		return "ov-dot st-waiting"
	end
	if ist == "installing" or ist == "updating" or ist == "outdated" or h.update_available == true then
		return "ov-dot st-working"
	end
	return "ov-dot st-read"
end

local function render_left_pane(kit: any, parent: any, bdata: any, st: any, redraw: (any) -> ())
	local hosts = bdata.hosts or {}
	local bots = bdata.bots or {}

	local top = kit.el(parent, "ltop", "div", { class = "ov-pane-head" })
	kit.el(top, "t", "span", { class = "ov-pane-t", text = "Hosts & Bots (" .. tostring(#bots) .. ")" })
	local acts = kit.el(top, "a", "div", { class = "ov-pane-acts" })
	local add_b = kit.el(acts, "add", "button", {
		class = if st.ov_bot_create_open then "ov-ibtn-sm on" else "ov-ibtn-sm",
		title = "Tạo Bot mới",
		on = {
			click = function(u)
				st.ov_bot_create_open = not st.ov_bot_create_open
				st.ov_bot_create_err = nil
				redraw(u)
			end,
		},
	})
	kit.el(add_b, "i", "span", { class = "ov-ico-sm", icon = "plus" })

	local ref_b = kit.el(acts, "ref", "button", {
		class = "ov-ibtn-sm",
		title = "Làm mới",
		on = {
			click = function(u)
				shared.send(u, "bot_refresh", {})
			end,
		},
	})
	kit.el(ref_b, "i", "span", { class = "ov-ico-sm", icon = "refresh" })

	local scroll = kit.el(parent, "lscroll", "div", { class = "ov-pane-scroll" })

	-- Hosts strip
	if #hosts > 0 then
		local has_upd = false
		local online_cnt = 0
		for _, h in ipairs(hosts) do
			if h.update_available and h.transport ~= "scoped_gateway" then
				has_upd = true
			end
			if h.online == true then
				online_cnt += 1
			end
		end
		local hsec = kit.el(scroll, "hsec", "div", { class = "ov-sec" })
		local hh = kit.el(hsec, "h", "div", { class = "ov-sec-h" })
		kit.el(hh, "t", "span", {
			class = "ov-lbl-xs",
			text = "HOSTS · " .. tostring(online_cnt) .. "/" .. tostring(#hosts) .. " ONLINE",
		})
		if has_upd then
			kit.el(hh, "upall", "button", {
				class = "ov-link-btn",
				text = "Cập nhật tất cả",
				on = {
					click = function(u)
						shared.send(u, "bot_host_update_all", { force = false })
					end,
				},
			})
		end
		local active_hfilter = if type(st.ov_bot_host_filter) == "string" and st.ov_bot_host_filter ~= ""
			then string.lower(st.ov_bot_host_filter)
			else nil
		for i, h in ipairs(hosts) do
			local hn = tostring(h.host_name or "local")
			local hn_low = string.lower(hn)
			local is_selected_host = (active_hfilter == hn_low)
			local is_remote = (h.host_kind == "remote")
			local inst_lbl, inst_tone = shared.install_state_info(h.install_state)
			local hwrap = kit.el(hsec, "hw" .. tostring(i), "div", { class = "ov-host-wrap" })
			local hr = kit.el(hwrap, "r", "div", {
				class = if is_selected_host then "ov-host-row on" else "ov-host-row",
			})
			local hmain = kit.el(hr, "m", "button", {
				class = "ov-host-main",
				title = if is_selected_host then "Bỏ lọc theo host" else ("Lọc bot trên " .. hn),
				on = {
					click = function(u)
						if is_selected_host then
							st.ov_bot_host_filter = nil
						else
							st.ov_bot_host_filter = hn
						end
						redraw(u)
					end,
				},
			})
			kit.el(hmain, "dot", "span", { class = host_dot_cls(h) })
			kit.el(hmain, "ico", "span", { class = "ov-ico-sm", icon = if is_remote then "server" else "laptop" })
			local hi = kit.el(hmain, "i", "div", { class = "ov-host-info" })
			kit.el(hi, "nm", "span", { class = "ov-host-nm", text = hn })
			local pv_short = if type(h.installed_plugin_version) == "string" and h.installed_plugin_version ~= ""
				then (string.match(h.installed_plugin_version, "^([^+]+)") or h.installed_plugin_version)
				else nil
			local sub = shared.host_transport_label(h.transport)
				.. " · "
				.. (if h.online then "Online" else inst_lbl)
				.. (if pv_short then (" · v" .. pv_short) else "")
				.. (if (h.active_workers or 0) > 0 then (" · " .. tostring(h.active_workers) .. " wk") else "")
			kit.el(hi, "sb", "span", { class = "ov-host-sb " .. inst_tone, text = sub })
			kit.el(hr, "cnt", "span", { class = "ov-badge total", text = tostring(tonumber(h.bots_count) or 0) })

			if h.update_available and h.transport ~= "scoped_gateway" then
				local bot_outdated = (h.installed_build_id ~= bdata.local_build_id)
				local utitle = if h.plugin_update_available and bot_outdated
					then ("Cập nhật tern-bot & plugin trên " .. hn)
					elseif h.plugin_update_available
					then ("Cập nhật plugin sidebar-app trên " .. hn)
					else ("Cập nhật tern-bot trên " .. hn)
				local ub = kit.el(hr, "upd", "button", {
					class = "ov-ibtn-sm warn",
					title = utitle,
					on = {
						click = function(u)
							shared.send(u, "bot_host_update", { host_name = hn, force = false })
						end,
					},
				})
				kit.el(ub, "i", "span", { class = "ov-ico-sm", icon = "download" })
			end
			if is_remote then
				kit.el(hr, "en", "button", {
					class = if h.enabled then "ov-switch on" else "ov-switch",
					title = if h.enabled then "Tắt bot trên host" else "Bật & cài bot",
					on = {
						click = function(u)
							shared.send(u, "bot_host_set_enabled", { host_name = hn, enabled = not h.enabled })
						end,
					},
				})
			end
			if h.last_error then
				kit.el(hwrap, "err", "div", { class = "ov-host-err", text = tostring(h.last_error) })
			elseif is_remote and h.enabled ~= false and h.install_state ~= "ready" and h.install_state ~= "disabled" and h.install_step then
				kit.el(hwrap, "step", "div", { class = "ov-host-sb " .. inst_tone, text = inst_lbl .. " · " .. tostring(h.install_step) })
			end
		end
	end

	-- Inline Create Bot Drawer
	if st.ov_bot_create_open then
		local choices = host_list_choices(bdata)
		if not st.ov_bot_create_host or st.ov_bot_create_host == "" then
			st.ov_bot_create_host = choices[1].name
		end
		local drw = kit.el(scroll, "create", "div", { class = "ov-form-card" })
		kit.el(drw, "t", "div", { class = "ov-lbl-xs accent", text = "TẠO BOT MỚI" })
		kit.el(drw, "nm", "input", {
			class = "ov-input",
			placeholder = "Tên bot…",
			value = st.ov_bot_create_name or "",
			on = {
				input = function(_u, ev)
					st.ov_bot_create_name = ev.value or ""
					st.ov_bot_create_err = nil
				end,
			},
		})
		kit.el(drw, "purp", "input", {
			class = "ov-input",
			placeholder = "Mục tiêu (tùy chọn)…",
			value = st.ov_bot_create_purpose or "",
			on = {
				input = function(_u, ev)
					st.ov_bot_create_purpose = ev.value or ""
				end,
			},
		})
		local hrow = kit.el(drw, "hosts", "div", { class = "ov-chip-row" })
		for i, h in ipairs(choices) do
			local h_active = string.lower(tostring(st.ov_bot_create_host or "")) == string.lower(h.name)
			local h_lbl = if h.kind == "remote" and not h.enabled
				then (h.name .. " (tắt)")
				elseif not h.online then (h.name .. " (offline)")
				else h.name
			kit.el(hrow, "h" .. tostring(i), "button", {
				class = if h_active then "ov-chip on" else "ov-chip",
				text = h_lbl,
				on = {
					click = function(u)
						st.ov_bot_create_host = h.name
						redraw(u)
					end,
				},
			})
		end
		local arow = kit.el(drw, "ags", "div", { class = "ov-chip-row" })
		for _, ag in ipairs(shared.BOT_AGENTS) do
			kit.el(arow, ag, "button", {
				class = if (st.ov_bot_create_agent or "omp") == ag then "ov-chip on" else "ov-chip",
				text = ag,
				on = {
					click = function(u)
						st.ov_bot_create_agent = ag
						redraw(u)
					end,
				},
			})
		end
		local rrow = kit.el(drw, "roles", "div", { class = "ov-chip-row" })
		kit.el(rrow, "w", "button", {
			class = if (st.ov_bot_create_role or "worker_bot") == "worker_bot" then "ov-chip on" else "ov-chip",
			text = "Worker Bot",
			on = {
				click = function(u)
					st.ov_bot_create_role = "worker_bot"
					redraw(u)
				end,
			},
		})
		kit.el(rrow, "o", "button", {
			class = if st.ov_bot_create_role == "orchestrator" then "ov-chip on" else "ov-chip",
			text = "Orchestrator",
			on = {
				click = function(u)
					st.ov_bot_create_role = "orchestrator"
					redraw(u)
				end,
			},
		})
		if st.ov_bot_create_err then
			kit.el(drw, "err", "div", { class = "ov-form-err", text = st.ov_bot_create_err })
		end
		local foot = kit.el(drw, "foot", "div", { class = "ov-form-foot" })
		kit.el(foot, "c", "button", {
			class = "ov-pill-btn sm",
			text = "Hủy",
			on = {
				click = function(u)
					st.ov_bot_create_open = false
					redraw(u)
				end,
			},
		})
		kit.el(foot, "ok", "button", {
			class = "ov-primary-btn",
			text = "Tạo Bot",
			on = {
				click = function(u)
					local nm = shared.trim(st.ov_bot_create_name)
					if nm == "" then
						st.ov_bot_create_err = "Nhập tên bot."
						redraw(u)
						return
					end
					shared.send(u, "bot_create", {
						host = st.ov_bot_create_host or "local",
						name = nm,
						purpose = shared.trim(st.ov_bot_create_purpose),
						agent = st.ov_bot_create_agent or "omp",
						role = st.ov_bot_create_role or "worker_bot",
					})
					st.ov_bot_create_open = false
					st.ov_bot_create_name = ""
					st.ov_bot_create_purpose = ""
					redraw(u)
				end,
			},
		})
	end

	-- Bots list
	local bsec = kit.el(scroll, "bsec", "div", { class = "ov-sec" })
	local filter_host = if type(st.ov_bot_host_filter) == "string" and st.ov_bot_host_filter ~= ""
		then st.ov_bot_host_filter
		else nil
	local filtered_bots: { any } = {}
	if filter_host then
		local fl = string.lower(filter_host)
		for _, b in ipairs(bots) do
			if string.lower(tostring(b.host_name or "local")) == fl then
				table.insert(filtered_bots, b)
			end
		end
	else
		filtered_bots = bots
	end
	local bh = kit.el(bsec, "bh", "div", { class = "ov-sec-h" })
	kit.el(bh, "lbl", "span", {
		class = "ov-lbl-xs",
		text = if filter_host then ("BOTS · " .. filter_host .. " (" .. tostring(#filtered_bots) .. ")") else ("BOTS · " .. tostring(#filtered_bots)),
	})
	if filter_host then
		kit.el(bh, "clr", "button", {
			class = "ov-link-btn",
			text = "Tất cả",
			on = {
				click = function(u)
					st.ov_bot_host_filter = nil
					redraw(u)
				end,
			},
		})
	end
	if #filtered_bots == 0 then
		kit.el(bsec, "empty", "div", {
			class = "ov-muted-note",
			text = if filter_host then ("Chưa có bot trên host " .. filter_host .. ".") else "Chưa có bot nào.",
		})
	else
		for i, b in ipairs(filtered_bots) do
			local bref = tostring(b.bot_ref or "")
			local selected = (st.selected_bot_ref == bref)
			local live_st = string.lower(tostring(b.live_state or "standby"))
			local st_lbl = shared.bot_live_status_label(b)
			local row = kit.el(bsec, "b" .. tostring(i), "button", {
				class = if selected then "ov-bot-item on" else "ov-bot-item",
				on = {
					click = function(u)
						st.selected_bot_ref = bref
						st.bot_settings_draft = nil
						st.bot_auto_form = nil
						shared.send(u, "select_bot", {
							bot_ref = bref,
							fetch_home = (st.bot_detail_tab == "soul"),
							fetch_mail = (st.bot_detail_tab == "mail"),
						})
						redraw(u)
					end,
				},
			})
			kit.el(row, "ico", "span", {
				class = "ov-ico",
				icon = shared.safe_icon(shared.agent_icon(b.agent), "app-omp"),
			})
			local bi = kit.el(row, "i", "div", { class = "ov-bot-info" })
			kit.el(bi, "nm", "span", { class = "ov-bot-nm", text = tostring(b.name or b.slug) })
			kit.el(bi, "sb", "span", { class = "ov-bot-sb", text = tostring(b.host_name) .. " · " .. st_lbl })
			local wb_cnt = tonumber(b.waiting_badge_count) or 0
			local wk_cnt = tonumber(b.active_workers_count) or #(b.workers or {})
			local fm_cnt = tonumber(b.failed_mail_count) or 0
			local um_cnt = tonumber(b.unread_mail_count) or 0
			if fm_cnt > 0 then
				kit.el(row, "fm", "span", { class = "ov-badge bad", text = tostring(fm_cnt) .. " lỗi" })
			elseif wb_cnt > 0 then
				kit.el(row, "ny", "span", { class = "ov-badge wait", text = tostring(wb_cnt) })
			elseif wk_cnt > 0 then
				kit.el(row, "wk", "span", { class = "ov-badge run", text = tostring(wk_cnt) })
			elseif um_cnt > 0 then
				kit.el(row, "um", "span", { class = "ov-badge wait", text = tostring(um_cnt) .. " mail" })
			end
			local dot_cls = if live_st == "working"
				then "st-working pulse"
				elseif b.has_waiting == true then "st-waiting pulse"
				elseif live_st == "unread" then "st-unread"
				elseif live_st == "active" then "st-read"
				else "st-none"
			kit.el(row, "d", "span", { class = "ov-dot " .. dot_cls })
		end
	end
end

local function render_items_tab(kit: any, parent: any, bot: any, bdata: any, st: any, redraw: (any) -> ())
	local bref = tostring(bot.bot_ref or "")
	local head = kit.el(parent, "ih", "div", { class = "ov-panel-h" })
	kit.el(head, "t", "span", { class = "ov-panel-t", text = "Công việc (Work Items)" })
	kit.el(head, "add", "button", {
		class = "ov-pill-btn sm",
		text = if st.new_item_open then "Đóng" else "+ Thêm việc",
		on = {
			click = function(u)
				st.new_item_open = not st.new_item_open
				redraw(u)
			end,
		},
	})

	if st.new_item_open then
		local f = kit.el(parent, "new_item", "div", { class = "ov-form-card" })
		kit.el(f, "ttl", "input", {
			class = "ov-input",
			placeholder = "Tiêu đề công việc…",
			value = st.new_item_title or "",
			on = {
				input = function(_u, ev)
					st.new_item_title = ev.value or ""
				end,
			},
		})
		kit.el(f, "desc", "input", {
			class = "ov-input",
			placeholder = "Mô tả chi tiết (tùy chọn)…",
			value = st.new_item_desc or "",
			on = {
				input = function(_u, ev)
					st.new_item_desc = ev.value or ""
				end,
			},
		})
		kit.el(f, "dm", "input", {
			class = "ov-input",
			placeholder = "Tiêu chí hoàn thành (done means, tùy chọn)…",
			value = st.new_item_done or "",
			on = {
				input = function(_u, ev)
					st.new_item_done = ev.value or ""
				end,
			},
		})
		local drow = kit.el(f, "dopts", "div", { class = "ov-chip-row" })
		local do_dispatch = (st.new_item_dispatch == true)
		kit.el(drow, "disp", "button", {
			class = if do_dispatch then "ov-chip on" else "ov-chip",
			text = if do_dispatch then "☑ Giao & đánh thức bot ngay" else "☐ Giao & đánh thức bot ngay",
			on = {
				click = function(u)
					st.new_item_dispatch = not do_dispatch
					redraw(u)
				end,
			},
		})
		if do_dispatch then
			local cur_wm = tostring(st.new_item_wake_mode or "auto")
			for _, wm in ipairs({
				{ id = "auto", lbl = "Auto" },
				{ id = "gui", lbl = "UI" },
				{ id = "headless", lbl = "Headless" },
			}) do
				kit.el(drow, "wm_" .. wm.id, "button", {
					class = if cur_wm == wm.id then "ov-chip on" else "ov-chip",
					text = wm.lbl,
					on = {
						click = function(u)
							st.new_item_wake_mode = wm.id
							redraw(u)
						end,
					},
				})
			end
		end
		local foot = kit.el(f, "foot", "div", { class = "ov-form-foot" })
		kit.el(foot, "ok", "button", {
			class = "ov-primary-btn",
			text = if do_dispatch then "Tạo & giao việc" else "Tạo công việc",
			on = {
				click = function(u)
					local t = shared.trim(st.new_item_title)
					if t ~= "" then
						shared.send(u, "bot_add_item", {
							bot_ref = bref,
							title = t,
							description = shared.trim(st.new_item_desc),
							done_means = shared.trim(st.new_item_done),
							dispatch = do_dispatch,
							wake_mode = st.new_item_wake_mode or "auto",
						})
						st.new_item_title = ""
						st.new_item_desc = ""
						st.new_item_done = ""
						st.new_item_dispatch = false
						st.new_item_wake_mode = "auto"
						st.new_item_open = false
						redraw(u)
					end
				end,
			},
		})
	end

	local chat_by_thread: { [string]: any } = {}
	for _, c in ipairs(bot.chats or {}) do
		if type(c.thread_key) == "string" and c.thread_key ~= "" then
			chat_by_thread[string.lower(c.thread_key)] = c
		end
	end

	local items: { any } = {}
	for _, it in ipairs(bdata.items or {}) do
		if string.lower(tostring(it.bot_ref or "")) == string.lower(bref) then
			table.insert(items, it)
		end
	end
	if #items == 0 then
		kit.el(parent, "empty", "div", { class = "ov-muted-note", text = "Chưa có work item nào cho bot này." })
		return
	end

	for _, it in ipairs(items) do
		local iid = tonumber(it.id) or 0
		local is_wait = (it.status == "waiting")
		local ikey = parent.key .. "/it_" .. tostring(iid)
		local item_tk = "item:" .. tostring(iid)
		local item_chat = chat_by_thread[item_tk]
		local pending_wakes = tonumber(it.pending_wakes_count) or 0
		local card = kit.el(parent, "it_" .. tostring(iid), "div", {
			class = if is_wait then "ov-item-card wait" else "ov-item-card",
			on = {
				confirm = function(u, ev)
					if ev.value == "confirm" then
						shared.send(u, "bot_update_item_status", {
							bot_ref = bref,
							item_id = iid,
							status = "canceled",
							reason = "Hủy từ sidebar",
						})
					end
				end,
			},
		})
		local top = kit.el(card, "top", "div", { class = "ov-auto-top" })
		kit.el(top, "id", "span", { class = "ov-code-chip", text = "#" .. tostring(iid) })
		kit.el(top, "t", "span", { class = "ov-auto-nm", text = tostring(it.title or "") })
		if pending_wakes > 0 then
			kit.el(top, "pw", "span", { class = "ov-badge wait", text = tostring(pending_wakes) .. " mail chờ" })
		end
		kit.el(top, "st", "span", {
			class = if is_wait then "ov-badge wait" elseif it.status == "done" then "ov-badge ok" elseif it.status == "in_progress" then "ov-badge run" else "ov-badge total",
			text = shared.item_status_label(it.status),
		})
		kit.el(top, "open", "button", {
			class = "ov-jump-btn",
			text = "Mở chat #" .. tostring(iid),
			on = {
				click = function(u)
					shared.send(u, "bot_open_chat", {
						bot_ref = bref,
						chat_id = if item_chat then item_chat.id else nil,
						thread_key = item_tk,
						title = "Item #" .. tostring(iid),
						new_chat = false,
						close_overview = true,
					})
				end,
			},
		})

		if is_wait and type(it.wait_note) == "string" and it.wait_note ~= "" then
			kit.el(card, "wn", "div", { class = "ov-auto-meta", text = "Đang chờ: " .. it.wait_note })
		end
		if type(it.done_means) == "string" and it.done_means ~= "" then
			kit.el(card, "dm", "div", { class = "ov-auto-prompt", text = "Hoàn thành khi: " .. it.done_means })
		elseif type(it.description) == "string" and it.description ~= "" then
			kit.el(card, "desc", "div", { class = "ov-auto-prompt", text = it.description })
		end

		local srow = kit.el(card, "sacts", "div", { class = "ov-chip-row" })
		for _, target in ipairs({ "planned", "in_progress", "done", "canceled" }) do
			if target ~= it.status then
				kit.el(srow, target, "button", {
					class = "ov-chip",
					text = "→ " .. shared.item_status_label(target),
					on = {
						click = function(u)
							if target == "canceled" then
								u.confirm(ikey, {
									title = "Hủy work item #" .. tostring(iid) .. "?",
									message = "Work item \"" .. tostring(it.title or "") .. "\" sẽ được đánh dấu Đã hủy.",
									confirm = "Hủy work item",
									cancel = "Giữ lại",
									destructive = true,
									default = "cancel",
								})
							else
								shared.send(u, "bot_update_item_status", {
									bot_ref = bref,
									item_id = iid,
									status = target,
								})
							end
						end,
					},
				})
			end
		end
	end
end

local function fmt_elapsed(started_ms: number?, now_sec: number?): string
	if type(started_ms) ~= "number" or started_ms <= 0 or type(now_sec) ~= "number" or now_sec <= 0 then
		return ""
	end
	local sec = math.floor(now_sec - started_ms / 1000)
	if sec < 0 then
		sec = 0
	end
	if sec < 60 then
		return tostring(sec) .. "s"
	end
	local mins = math.floor(sec / 60)
	local rem_s = sec % 60
	if mins < 60 then
		return tostring(mins) .. "m " .. tostring(rem_s) .. "s"
	end
	local hrs = math.floor(mins / 60)
	local rem_m = mins % 60
	return tostring(hrs) .. "g " .. tostring(rem_m) .. "m"
end

local function fmt_ago(ts_ms: number?, now_sec: number?): string
	if type(ts_ms) ~= "number" or ts_ms <= 0 or type(now_sec) ~= "number" or now_sec <= 0 then
		return ""
	end
	local sec = math.floor(now_sec - ts_ms / 1000)
	if sec < 60 then
		return "vừa xong"
	end
	local mins = math.floor(sec / 60)
	if mins < 60 then
		return tostring(mins) .. "p trước"
	end
	local hrs = math.floor(mins / 60)
	if hrs < 24 then
		return tostring(hrs) .. "g trước"
	end
	local days = math.floor(hrs / 24)
	return tostring(days) .. "ng trước"
end

local function truncate_txt(s: string?, max_len: number): string
	if type(s) ~= "string" then
		return ""
	end
	local clean = string.gsub(s, "[\r\n\t]+", " ")
	return shared.truncate_utf8(clean, max_len, "...")
end

local function headless_recent_badge(state: string?): (string, string)
	if state == "completed" then
		return "Hoàn tất", "ov-badge ok"
	elseif state == "failed" then
		return "Lỗi", "ov-badge bad"
	elseif state == "stopped" then
		return "Đã dừng", "ov-badge"
	end
	return "Gần đây", "ov-badge"
end

local function mail_status_badge(m: any): (string, string)
	local ws = tostring(m.wake_state or "")
	if ws == "failed" then
		return "Lỗi wake", "ov-badge bad"
	elseif ws == "skipped_paused" then
		return "Tạm dừng", "ov-badge wait"
	elseif ws == "hop_capped" then
		return "Hop capped", "ov-badge wait"
	elseif ws == "pending" or ws == "in_flight" then
		return "Đang chờ wake", "ov-badge run"
	elseif ws == "relayed" then
		return "Đã chuyển tiếp", "ov-badge ok"
	elseif m.acked_at ~= nil or ws == "delivered" then
		return "Đã giao", "ov-badge ok"
	end
	return "FYI (không wake)", "ov-badge total"
end

local function render_mail_tab(kit: any, parent: any, bot: any, bdata: any, st: any, now_sec: number?, redraw: (any) -> ())
	local bref = tostring(bot.bot_ref or "")
	local slug = tostring(bot.slug or "")
	local bot_addr_low = string.lower("bot:" .. bref)
	local alias_addr_low = string.lower("bot:local/" .. slug)

	local head = kit.el(parent, "mh", "div", { class = "ov-panel-h" })
	kit.el(head, "t", "span", { class = "ov-panel-t", text = "Hộp thư (Mail) · " .. bref })
	local ref = kit.el(head, "ref", "button", {
		class = "ov-pill-btn sm",
		on = {
			click = function(u)
				shared.send(u, "bot_request_mail", { bot_ref = bref, limit = 50 })
			end,
		},
	})
	kit.el(ref, "i", "span", { class = "ov-ico-sm", icon = "refresh" })
	kit.el(ref, "t", "span", { text = "Tải lại" })

	local cur_filter = tostring(st.mail_filter or "all")
	local frow = kit.el(parent, "mfilters", "div", { class = "ov-chip-row" })
	for _, flt in ipairs({
		{ id = "all", lbl = "Tất cả" },
		{ id = "unacked", lbl = "Chưa xử lý" },
		{ id = "in", lbl = "Đến" },
		{ id = "out", lbl = "Đã gửi" },
	}) do
		kit.el(frow, flt.id, "button", {
			class = if cur_filter == flt.id then "ov-chip on" else "ov-chip",
			text = flt.lbl,
			on = {
				click = function(u)
					st.mail_filter = flt.id
					redraw(u)
				end,
			},
		})
	end

	local bm = bdata.bot_mail
	if type(bm) ~= "table" or bm.bot_ref ~= bref then
		kit.el(parent, "loading", "div", { class = "ov-muted-note", text = "Đang tải hộp thư…" })
		return
	end

	local expanded = st.expanded_mail_ids
	if type(expanded) ~= "table" then
		expanded = {}
		st.expanded_mail_ids = expanded
	end

	local shown = 0
	for _, m in ipairs(bm.messages or {}) do
		local mid = tostring(m.id or "")
		local to_low = string.lower(tostring(m.to_addr or ""))
		local is_in = (to_low == bot_addr_low or to_low == alias_addr_low)
		local ws = tostring(m.wake_state or "")
		local needs_action = is_in and (m.acked_at == nil or ws == "failed" or ws == "skipped_paused" or ws == "hop_capped")
		local is_passive_fyi = is_in and m.acked_at == nil and ws == ""

		local match = if cur_filter == "unacked"
			then needs_action
			elseif cur_filter == "in" then is_in
			elseif cur_filter == "out" then not is_in
			else true

		if match then
			shown += 1
			local card = kit.el(parent, "m_" .. mid, "div", {
				class = if needs_action and not is_passive_fyi then "ov-item-card wait" else "ov-item-card",
			})
			local top = kit.el(card, "top", "div", { class = "ov-auto-top" })
			kit.el(top, "dir", "span", {
				class = if is_in then "ov-badge run" else "ov-badge total",
				text = if is_in then "ĐẾN" else "ĐI",
			})
			kit.el(top, "id", "span", { class = "ov-code-chip", text = mid })
			local peer = if is_in then ("Từ: " .. tostring(m.from_addr or "")) else ("Tới: " .. tostring(m.to_addr or ""))
			kit.el(top, "peer", "span", { class = "ov-auto-nm", text = peer })
			if type(m.thread_key) == "string" and m.thread_key ~= "" then
				kit.el(top, "tk", "span", { class = "ov-code-chip", text = m.thread_key })
			end
			local blbl, bcls = mail_status_badge(m)
			kit.el(top, "st", "span", { class = bcls, text = blbl })
			local ago = fmt_ago(m.created_at, now_sec)
			if ago ~= "" then
				kit.el(top, "ago", "span", { class = "ov-muted-xs", text = ago })
			end

			if type(m.subject) == "string" and m.subject ~= "" then
				kit.el(card, "subj", "div", { class = "ov-auto-meta", text = m.subject })
			end
			if type(m.wake_error) == "string" and m.wake_error ~= "" then
				kit.el(card, "err", "div", { class = "ov-form-err", text = "Lỗi: " .. m.wake_error })
			end

			local raw_body = tostring(m.body or "")
			local is_exp = (expanded[mid] == true)
			local is_long = (#raw_body > 220)
			local display_body = if is_exp or not is_long then raw_body else truncate_txt(raw_body, 220)
			kit.el(card, "body", "div", { class = "ov-auto-prompt", text = display_body })

			if is_long or needs_action then
				local acts = kit.el(card, "acts", "div", { class = "ov-chip-row" })
				if is_long then
					kit.el(acts, "exp", "button", {
						class = "ov-chip",
						text = if is_exp then "Thu gọn" else "Xem đầy đủ",
						on = {
							click = function(u)
								expanded[mid] = not is_exp
								redraw(u)
							end,
						},
					})
				end
				if needs_action then
					local is_retry = (ws == "failed" or ws == "skipped_paused" or ws == "hop_capped")
					kit.el(acts, "wake", "button", {
						class = "ov-jump-btn",
						text = if is_retry then "Gửi lại" else "Đánh thức",
						on = {
							click = function(u)
								shared.send(u, "bot_wake_mail", {
									bot_ref = bref,
									mail_id = mid,
									wake_mode = "auto",
								})
							end,
						},
					})
					kit.el(acts, "ack", "button", {
						class = "ov-pill-btn sm",
						text = "Đánh dấu đã đọc",
						on = {
							click = function(u)
								shared.send(u, "bot_ack_mail", {
									bot_ref = bref,
									mail_id = mid,
								})
							end,
						},
					})
				end
			end
		end
	end

	if shown == 0 then
		kit.el(parent, "empty", "div", { class = "ov-muted-note", text = "Không có tin nhắn phù hợp bộ lọc." })
	end
end

local function render_workers_tab(kit: any, parent: any, bot: any, bdata: any, now_sec: number?)
	local bref = tostring(bot.bot_ref or "")
	local hl_run = bot.headless_running or {}
	local hl_rec = bot.headless_recent or {}
	local hl_total = #hl_run + #hl_rec
	local hl_title = "HEADLESS SESSIONS · " .. tostring(hl_total)
	if hl_total > 0 then
		hl_title ..= " · Đang chạy: " .. tostring(#hl_run) .. " · Gần đây: " .. tostring(#hl_rec)
	end
	kit.el(parent, "hl_h", "div", { class = "ov-lbl-xs", text = hl_title })
	if hl_total == 0 then
		kit.el(parent, "hl_empty", "div", { class = "ov-muted-note", text = "Không có headless session nào đang chạy hoặc gần đây." })
	else
		if #hl_run > 0 then
			kit.el(parent, "hl_run_lbl", "div", { class = "ov-sub-lbl", text = "ĐANG CHẠY · " .. tostring(#hl_run) })
			for hi, s in ipairs(hl_run) do
				local hc = kit.el(parent, "hlr_" .. tostring(hi), "div", { class = "ov-item-card" })
				local top = kit.el(hc, "top", "div", { class = "ov-auto-top" })
				kit.el(top, "dot", "span", { class = "ov-dot st-working pulse" })
				kit.el(top, "i", "span", { class = "ov-ico-sm", icon = shared.safe_icon(shared.agent_icon(s.agent), "app-omp") })
				kit.el(top, "t", "span", { class = "ov-auto-nm", text = tostring(s.title or s.id) })
				if s.thread_key and s.thread_key ~= "" then
					kit.el(top, "tk", "span", { class = "ov-code-chip", text = tostring(s.thread_key) })
				end
				local is_handoff = (s.headless_state == "handoff")
				local is_live_ui = (type(s.headless_pane_id) == "number")
				local elapsed = fmt_elapsed(s.headless_started_at or s.last_headless_at or s.updated_at, now_sec)
				local badge_txt = if is_handoff
					then "Đang chuyển lên UI"
					elseif is_live_ui and elapsed ~= "" then ("Đang chạy · Live UI · " .. elapsed)
					elseif is_live_ui then "Đang chạy · Live UI"
					elseif elapsed ~= "" then ("Đang chạy · " .. elapsed)
					else "Đang chạy"
				kit.el(top, "st", "span", {
					class = if is_handoff then "ov-badge wait" else "ov-badge run",
					text = badge_txt,
				})
				kit.el(top, "open", "button", {
					class = "ov-jump-btn",
					text = "Mở lên UI",
					on = {
						click = function(u)
							shared.send(u, "bot_promote_headless", {
								bot_ref = bref,
								chat_id = s.id,
								close_overview = true,
							})
						end,
					},
				})
				kit.el(top, "stop", "button", {
					class = "ov-pill-btn sm bad",
					text = "Dừng",
					on = {
						click = function(u)
							shared.send(u, "bot_stop_headless", {
								bot_ref = bref,
								chat_id = s.id,
							})
						end,
					},
				})
				local meta = tostring(bot.host_name or "") .. " · " .. tostring(s.agent or bot.agent or "")
				if type(s.headless_pane_id) == "number" then
					meta ..= " · Pane #" .. tostring(s.headless_pane_id)
				end
				if type(s.headless_pid) == "number" then
					meta ..= " · PID " .. tostring(s.headless_pid)
				end
				if s.last_answer and s.last_answer ~= "" then
					meta ..= " — " .. truncate_txt(s.last_answer, 120)
				end
				kit.el(hc, "sb", "div", { class = "ov-auto-meta", text = meta })
			end
		end
		if #hl_rec > 0 then
			kit.el(parent, "hl_rec_lbl", "div", { class = "ov-sub-lbl", text = "VỪA CHẠY GẦN ĐÂY · " .. tostring(#hl_rec) })
			for hi, s in ipairs(hl_rec) do
				local hc = kit.el(parent, "hlc_" .. tostring(hi), "div", { class = "ov-item-card" })
				local top = kit.el(hc, "top", "div", { class = "ov-auto-top" })
				kit.el(top, "i", "span", { class = "ov-ico-sm", icon = shared.safe_icon(shared.agent_icon(s.agent), "app-omp") })
				kit.el(top, "t", "span", { class = "ov-auto-nm", text = tostring(s.title or s.id) })
				if s.thread_key and s.thread_key ~= "" then
					kit.el(top, "tk", "span", { class = "ov-code-chip", text = tostring(s.thread_key) })
				end
				local blbl, bcls = headless_recent_badge(s.headless_state)
				kit.el(top, "st", "span", { class = bcls, text = blbl })
				kit.el(top, "open", "button", {
					class = "ov-jump-btn",
					text = "Mở lên UI",
					on = {
						click = function(u)
							shared.send(u, "bot_promote_headless", {
								bot_ref = bref,
								chat_id = s.id,
								close_overview = true,
							})
						end,
					},
				})
				local meta = tostring(bot.host_name or "") .. " · " .. tostring(s.agent or bot.agent or "")
				local ago = fmt_ago(s.last_headless_at or s.updated_at, now_sec)
				if ago ~= "" then
					meta ..= " · " .. ago
				end
				if s.headless_state == "failed" and s.last_headless_error and s.last_headless_error ~= "" then
					meta ..= " — " .. truncate_txt(s.last_headless_error, 120)
				elseif s.last_answer and s.last_answer ~= "" then
					meta ..= " — " .. truncate_txt(s.last_answer, 120)
				end
				kit.el(hc, "sb", "div", { class = "ov-auto-meta", text = meta })
			end
		end
	end

	local workers = bot.workers or {}

	kit.el(parent, "wh", "div", { class = "ov-lbl-xs", text = "WORKERS ĐANG HOẠT ĐỘNG · " .. tostring(#workers) })
	if #workers == 0 then
		kit.el(parent, "wempty", "div", { class = "ov-muted-note", text = "Không có worker nào đang chạy." })
	else
		for wi, w in ipairs(workers) do
			local wpart = "wk_" .. tostring(wi)
			local wkey = parent.key .. "/" .. wpart
			local wc = kit.el(parent, wpart, "div", {
				class = "ov-item-card",
				on = {
					confirm = function(u, ev)
						if ev.value == "confirm" then
							shared.send(u, "bot_worker_release", {
								host = w.host_name or bot.host_name,
								dispatch_id = w.dispatch_id,
								force = false,
								delete_branch = false,
							})
						end
					end,
				},
			})
			local top = kit.el(wc, "top", "div", { class = "ov-auto-top" })
			kit.el(top, "i", "span", { class = "ov-ico-sm", icon = "bolt" })
			kit.el(top, "t", "span", { class = "ov-auto-nm", text = tostring(w.title or w.dispatch_id) })
			kit.el(top, "st", "span", { class = "ov-badge run", text = tostring(w.status or "running") })
			kit.el(top, "open", "button", {
				class = "ov-jump-btn",
				text = "Mở",
				on = {
					click = function(u)
						shared.send(u, "bot_open_worker", {
							host = w.host_name or bot.host_name,
							session_name = w.tern_session_name,
							pane_id = w.tern_pane_id,
						})
					end,
				},
			})
			kit.el(top, "stop", "button", {
				class = "ov-pill-btn sm",
				text = "Dừng",
				on = {
					click = function(u)
						shared.send(u, "bot_worker_stop", { host = w.host_name or bot.host_name, dispatch_id = w.dispatch_id })
					end,
				},
			})
			kit.el(top, "rel", "button", {
				class = "ov-pill-btn sm bad",
				text = "Release",
				on = {
					click = function(u)
						u.confirm(wkey, {
							title = "Release worker \"" .. tostring(w.title) .. "\"?",
							message = "Worktree/pane của worker này sẽ được giải phóng.",
							confirm = "Release",
							cancel = "Hủy",
							destructive = true,
							default = "cancel",
						})
					end,
				},
			})
			local sub = tostring(w.host_name or "") .. " · " .. tostring(w.agent or "")
			if w.worktree_branch then
				sub ..= " · " .. w.worktree_branch
			end
			if w.progress_note then
				sub ..= " — " .. w.progress_note
			end
			kit.el(wc, "sb", "div", { class = "ov-auto-meta", text = sub })
		end
	end

	-- Runs DAG for this bot
	local bot_runs: { any } = {}
	for _, r in ipairs(bdata.runs or {}) do
		if string.lower(tostring(r.bot_ref or "")) == string.lower(bref) then
			table.insert(bot_runs, r)
		end
	end
	kit.el(parent, "rh", "div", { class = "ov-lbl-xs", text = "RUNS & TASK DAG · " .. tostring(#bot_runs) })
	if #bot_runs == 0 then
		kit.el(parent, "rempty", "div", { class = "ov-muted-note", text = "Chưa có orchestration run nào." })
	else
		for ri, run in ipairs(bot_runs) do
			local rc = kit.el(parent, "run_" .. tostring(ri), "div", { class = "ov-card-panel" })
			local top = kit.el(rc, "top", "div", { class = "ov-auto-top" })
			kit.el(top, "t", "span", { class = "ov-auto-nm", text = tostring(run.objective or run.id) })
			kit.el(top, "st", "span", { class = "ov-badge total", text = tostring(run.status or "") })
			for ti, task in ipairs(run.tasks or {}) do
				local tr = kit.el(rc, "tk_" .. tostring(ti), "div", { class = "ov-dag-row" })
				kit.el(tr, "st", "span", { class = "ov-code-chip", text = tostring(task.status or "") })
				kit.el(tr, "nm", "span", { class = "ov-dag-t", text = tostring(task.title or task.id) })
				if type(task.deps) == "table" and #task.deps > 0 then
					kit.el(tr, "dp", "span", { class = "ov-muted-xs", text = "← " .. table.concat(task.deps, ", ") })
				end
			end
		end
	end
end

local function render_soul_tab(kit: any, parent: any, bot: any, bdata: any, st: any, redraw: (any) -> ())
	local bref = tostring(bot.bot_ref or "")
	local hf = bdata.home_files
	if st.soul_loaded_bot ~= bref then
		st.soul_loaded_bot = bref
		st.soul_draft = nil
		st.memory_draft = nil
		st.soul_base = ""
		st.memory_base = ""
	end
	if type(hf) == "table" and hf.bot_ref == bref then
		if st.soul_draft == nil or st.soul_draft == st.soul_base then
			st.soul_draft = hf.soul or ""
		end
		if st.memory_draft == nil or st.memory_draft == st.memory_base then
			st.memory_draft = hf.memory or ""
		end
		st.soul_base = hf.soul or ""
		st.memory_base = hf.memory or ""
	end

	local head = kit.el(parent, "sh", "div", { class = "ov-panel-h" })
	kit.el(head, "t", "span", { class = "ov-panel-t", text = "SOUL.md & MEMORY.md · " .. bref })
	local ref = kit.el(head, "ref", "button", {
		class = "ov-pill-btn sm",
		on = {
			click = function(u)
				st.soul_draft = nil
				st.memory_draft = nil
				shared.send(u, "bot_request_home_files", { bot_ref = bref })
				redraw(u)
			end,
		},
	})
	kit.el(ref, "i", "span", { class = "ov-ico-sm", icon = "refresh" })
	kit.el(ref, "t", "span", { text = "Tải lại" })

	local function editor(key: string, fname: string, draft_field: string, base_val: string)
		local cur = st[draft_field] or ""
		local dirty = (cur ~= base_val)
		local card = kit.el(parent, key, "div", { class = "ov-card-panel" })
		local eh = kit.el(card, "h", "div", { class = "ov-panel-h" })
		kit.el(eh, "t", "span", { class = "ov-panel-t", text = fname .. (if dirty then " • chưa lưu" else "") })
		kit.el(eh, "save", "button", {
			class = if dirty then "ov-primary-btn" else "ov-pill-btn sm",
			text = "Lưu " .. fname,
			on = {
				click = function(u)
					shared.send(u, "bot_save_home_file", {
						bot_ref = bref,
						file = fname,
						content = st[draft_field] or "",
					})
					if draft_field == "soul_draft" then
						st.soul_base = st[draft_field] or ""
					else
						st.memory_base = st[draft_field] or ""
					end
					redraw(u)
				end,
			},
		})
		kit.el(card, "ta", "textarea", {
			class = "ov-textarea tall mono",
			placeholder = "Nội dung " .. fname .. "…",
			value = cur,
			on = {
				input = function(_u, ev)
					st[draft_field] = ev.value or ""
				end,
			},
		})
	end

	editor("soul", "SOUL.md", "soul_draft", st.soul_base or "")
	editor("mem", "MEMORY.md", "memory_draft", st.memory_base or "")
end

local function render_settings_tab(kit: any, parent: any, bot: any, bdata: any, st: any, redraw: (any) -> ())
	local bref = tostring(bot.bot_ref or "")
	local catalog = bdata.agent_catalog or {}
	local cur_wdirs: { string } = {}
	if type(bot.working_dirs) == "table" then
		for _, d in ipairs(bot.working_dirs) do
			if type(d) == "string" and d ~= "" then
				table.insert(cur_wdirs, d)
			end
		end
	end
	local cur_wdirs_sig = table.concat(cur_wdirs, "\0")
	if not st.bot_settings_draft or st.bot_settings_draft.bot_ref ~= bref then
		local wcopy: { string } = {}
		for _, d in ipairs(cur_wdirs) do
			table.insert(wcopy, d)
		end
		st.bot_settings_draft = {
			bot_ref = bref,
			base = {
				agent = bot.agent or "omp",
				model = bot.model,
				effort = bot.effort,
			},
			auto_cfg = shared.clone_exec_config(bot.automation_config),
			working_dirs = wcopy,
			new_wdir_input = "",
			synced_wdirs_sig = cur_wdirs_sig,
			delete_folder = false,
		}
	elseif st.bot_settings_draft.synced_wdirs_sig ~= cur_wdirs_sig then
		local wcopy: { string } = {}
		for _, d in ipairs(cur_wdirs) do
			table.insert(wcopy, d)
		end
		st.bot_settings_draft.working_dirs = wcopy
		st.bot_settings_draft.synced_wdirs_sig = cur_wdirs_sig
	end
	local draft = st.bot_settings_draft

	local head = kit.el(parent, "sh", "div", { class = "ov-panel-h" })
	kit.el(head, "t", "span", { class = "ov-panel-t", text = "Cài đặt Bot" })
	local rcat = kit.el(head, "cat", "button", {
		class = "ov-pill-btn sm",
		on = {
			click = function(u)
				shared.send(u, "bot_refresh_catalog", {})
			end,
		},
	})
	kit.el(rcat, "i", "span", { class = "ov-ico-sm", icon = "refresh" })
	kit.el(rcat, "t", "span", { text = "Làm mới Catalog" })

	local auto_ui = get_auto_ui()
	auto_ui.render_profile_picker(kit, parent, "base", "Agent & Model mặc định của Bot", draft.base, catalog, false, redraw)
	auto_ui.render_profile_picker(kit, parent, "ac", "Automation Coordinator (ghi đè)", draft.auto_cfg.coordinator, catalog, true, redraw)
	auto_ui.render_profile_picker(kit, parent, "aw", "Automation Worker (ghi đè)", draft.auto_cfg.worker, catalog, true, redraw)

	local swr = kit.el(parent, "sw", "div", { class = "ov-chip-row" })
	kit.el(swr, "l", "span", { class = "ov-lbl-sm", text = "Swarm:" })
	for _, o in ipairs({ { id = "inh", lbl = "Mặc định", val = nil }, { id = "on", lbl = "Bật", val = true }, { id = "off", lbl = "Tắt", val = false } }) do
		kit.el(swr, o.id, "button", {
			class = if draft.auto_cfg.swarm_enabled == o.val then "ov-chip on" else "ov-chip",
			text = o.lbl,
			on = {
				click = function(u)
					draft.auto_cfg.swarm_enabled = o.val
					redraw(u)
				end,
			},
		})
	end

	-- [omp-persistent]
	auto_ui.render_omp_persistent_fields(kit, parent, "bot_omp_p", draft.auto_cfg, draft.auto_cfg.coordinator.agent or draft.base.agent, true, redraw)

	-- Bot Home & Working Directories
	local dir_sid = if bot.primary_live_target and bot.primary_live_target.session_id
		then bot.primary_live_target.session_id
		elseif type(bot.live_session_ids) == "table" and bot.live_session_ids[1] then bot.live_session_ids[1]
		else 0
	local dir_hkind = if bot.host_is_local then "local" else "remote"
	local dirs_box = kit.el(parent, "dirs", "div", { class = "ov-dir-box" })
	local dirs_h = kit.el(dirs_box, "h", "div", { class = "ov-dir-h" })
	kit.el(dirs_h, "t", "span", { class = "ov-lbl-sm", text = "Thư mục Bot & Thư mục làm việc" })
	local btn_scan = kit.el(dirs_h, "scan", "button", {
		class = "ov-pill-btn sm",
		on = {
			click = function(u)
				shared.send(u, "bot_discover_working_dirs", { bot_ref = bref })
			end,
		},
	})
	kit.el(btn_scan, "i", "span", { class = "ov-ico-sm", icon = "search" })
	kit.el(btn_scan, "t", "span", { text = "Quét từ SOUL.md" })

	local bot_home = tostring(bot.home_dir or "")
	if bot_home ~= "" then
		local hrow = kit.el(dirs_box, "home", "div", { class = "ov-dir-row" })
		kit.el(hrow, "tag", "span", { class = "ov-code-chip", text = "Bot Home" })
		kit.el(hrow, "p", "span", { class = "ov-dir-path", text = bot_home, title = bot_home })
		local bopen = kit.el(hrow, "open", "button", {
			class = "ov-pill-btn sm",
			title = "Mở trong Files: " .. bot_home,
			on = {
				click = function(u)
					shared.send(u, "open_files_dir", {
						session_id = dir_sid,
						host_name = bot.host_name,
						host_kind = dir_hkind,
						path = bot_home,
					})
				end,
			},
		})
		kit.el(bopen, "i", "span", { class = "ov-ico-sm", icon = "folder" })
	end

	local wlist = draft.working_dirs or {}
	for i, wdir in ipairs(wlist) do
		local wrow = kit.el(dirs_box, "wd_" .. tostring(i), "div", { class = "ov-dir-row" })
		kit.el(wrow, "p", "span", { class = "ov-dir-path", text = wdir, title = wdir })
		local wopen = kit.el(wrow, "open", "button", {
			class = "ov-pill-btn sm",
			title = "Mở trong Files: " .. wdir,
			on = {
				click = function(u)
					shared.send(u, "open_files_dir", {
						session_id = dir_sid,
						host_name = bot.host_name,
						host_kind = dir_hkind,
						path = wdir,
					})
				end,
			},
		})
		kit.el(wopen, "i", "span", { class = "ov-ico-sm", icon = "folder-open" })
		local wrm = kit.el(wrow, "rm", "button", {
			class = "ov-pill-btn sm",
			title = "Gỡ thư mục",
			on = {
				click = function(u)
					table.remove(draft.working_dirs, i)
					redraw(u)
				end,
			},
		})
		kit.el(wrm, "i", "span", { class = "ov-ico-sm", icon = "x" })
	end

	local add_row = kit.el(dirs_box, "add", "div", { class = "ov-dir-add" })
	kit.el(add_row, "in", "input", {
		class = "ov-input mono",
		placeholder = "Đường dẫn thư mục làm việc...",
		value = draft.new_wdir_input or "",
		on = {
			input = function(_u, ev)
				draft.new_wdir_input = ev.value or ""
			end,
		},
	})
	kit.el(add_row, "btn", "button", {
		class = "ov-pill-btn sm",
		text = "Thêm",
		on = {
			click = function(u)
				local trimmed = shared.trim(draft.new_wdir_input)
				if trimmed ~= "" then
					table.insert(draft.working_dirs, trimmed)
					draft.new_wdir_input = ""
					redraw(u)
				end
			end,
		},
	})

	local foot = kit.el(parent, "foot", "div", { class = "ov-form-foot" })
	kit.el(foot, "save", "button", {
		class = "ov-primary-btn",
		text = "Lưu cài đặt",
		on = {
			click = function(u)
				shared.send(u, "bot_update_settings", {
					bot_ref = bref,
					agent = draft.base.agent,
					model = draft.base.model or "",
					effort = draft.base.effort or "",
					automation_config = shared.clean_exec_config(draft.auto_cfg),
					working_dirs = draft.working_dirs or {},
				})
			end,
		},
	})

	-- Danger zone
	local dkey = parent.key .. "/danger"
	local dz = kit.el(parent, "danger", "div", {
		class = "ov-danger-box",
		on = {
			confirm = function(u, ev)
				if ev.value == "confirm" then
					shared.send(u, "bot_delete", {
						bot_ref = bref,
						delete_folder = draft.delete_folder == true,
					})
					st.selected_bot_ref = nil
					st.bot_settings_draft = nil
					redraw(u)
				end
			end,
		},
	})
	kit.el(dz, "t", "div", { class = "ov-lbl-xs bad", text = "VÙNG NGUY HIỂM" })
	local dr = kit.el(dz, "r", "div", { class = "ov-auto-top" })
	kit.el(dr, "df", "button", {
		class = if draft.delete_folder then "ov-chip on" else "ov-chip",
		text = if draft.delete_folder then "☑ Xóa cả thư mục dữ liệu" else "☐ Xóa cả thư mục dữ liệu",
		on = {
			click = function(u)
				draft.delete_folder = not draft.delete_folder
				redraw(u)
			end,
		},
	})
	kit.el(dr, "del", "button", {
		class = "ov-pill-btn sm bad",
		text = "Xóa Bot",
		on = {
			click = function(u)
				u.confirm(dkey, {
					title = "Xóa bot \"" .. tostring(bot.name) .. "\"?",
					message = if draft.delete_folder then "Bot và TOÀN BỘ thư mục SOUL/MEMORY sẽ bị xóa!" else "Bot sẽ bị gỡ khỏi danh sách (giữ nguyên thư mục).",
					confirm = "Xóa vĩnh viễn",
					cancel = "Hủy",
					destructive = true,
					default = "cancel",
				})
			end,
		},
	})
end

function M.render(kit: any, parent: any, model: any, st: any, redraw: (any) -> ())
	local bdata = model.bots or {}
	local bots = bdata.bots or {}
	local now_sec = model.now_sec

	if not bdata.available then
		kit.el(parent, "off", "div", {
			class = "ov-att-empty",
			text = "tern-bot chưa chạy hoặc chưa build cạnh plugin. Chạy cargo build --release --workspace rồi reload plugin.",
		})
		return
	end

	if (not st.selected_bot_ref or not find_bot(bots, st.selected_bot_ref)) and #bots > 0 then
		st.selected_bot_ref = tostring(bots[1].bot_ref or "")
	end

	local sp = kit.el(parent, "bots_sp", "div", {
		class = "ov-split",
		split = { first = "left", grip = "div", second = "right", bp = st.bots_split_bp or 3000, column = false },
		on = {
			resize = function(_u, ev)
				local frac = tonumber(ev.value)
				if frac and frac > 0.18 and frac < 0.55 then
					st.bots_split_bp = math.floor(frac * 10000 + 0.5)
				end
			end,
		},
	})

	local left = kit.el(sp, "left", "div", { class = "ov-split-left ov-bots-left" })
	render_left_pane(kit, left, bdata, st, redraw)

	kit.el(sp, "div", "div", { class = "ov-split-grip" })

	local right = kit.el(sp, "right", "div", { class = "ov-split-right ov-bots-right" })
	local bot = find_bot(bots, st.selected_bot_ref)
	if not bot then
		kit.el(right, "none", "div", { class = "ov-att-empty", text = "Chọn một Bot hoặc bấm + để tạo Bot mới." })
		return
	end

	local bref = tostring(bot.bot_ref or "")
	local st_lbl, st_cls = shared.bot_status_info(bot.status, bot.paused)

	-- Detail header
	local dh = kit.el(right, "dh", "div", { class = "ov-bot-dhead" })
	local dleft = kit.el(dh, "l", "div", { class = "ov-head-l" })
	kit.el(dleft, "ico", "span", { class = "ov-brand-ico", icon = shared.safe_icon(shared.agent_icon(bot.agent), "app-omp") })
	local dtitle = kit.el(dleft, "tw", "div", { class = "ov-bot-info" })
	kit.el(dtitle, "nm", "span", { class = "ov-title", text = tostring(bot.name or bot.slug) })
	kit.el(dtitle, "ref", "span", { class = "ov-bot-sb", text = bref .. " · " .. st_lbl .. (if bot.purpose ~= "" then (" — " .. bot.purpose) else "") })

	local dacts = kit.el(dh, "a", "div", { class = "ov-pane-acts" })
	kit.el(dacts, "chat", "button", {
		class = "ov-primary-btn",
		text = "Mở chat",
		on = {
			click = function(u)
				shared.send(u, "bot_open_chat", { bot_ref = bref, chat_id = bot.home_chat_id, new_chat = false, close_overview = true })
			end,
		},
	})
	kit.el(dacts, "nchat", "button", {
		class = "ov-pill-btn sm",
		text = "Chat mới",
		on = {
			click = function(u)
				shared.send(u, "bot_open_chat", { bot_ref = bref, new_chat = true, close_overview = true })
			end,
		},
	})
	kit.el(dacts, "pause", "button", {
		class = "ov-pill-btn sm",
		text = if bot.paused then "Tiếp tục" else "Tạm dừng",
		on = {
			click = function(u)
				shared.send(u, "bot_toggle_pause", { bot_ref = bref, paused = not bot.paused })
			end,
		},
	})

	-- 6 detail sub-tabs
	local dt = st.bot_detail_tab or "items"
	local active_wr = #(bot.active_workers or bot.workers or {}) + #(bot.headless_running or {})
	local workers_lbl = if active_wr > 0 then ("Workers & Runs (" .. tostring(active_wr) .. ")") else "Workers & Runs"
	local fm_cnt = tonumber(bot.failed_mail_count) or 0
	local um_cnt = tonumber(bot.unread_mail_count) or 0
	local mail_lbl = if fm_cnt > 0
		then ("Hộp thư (" .. tostring(fm_cnt) .. " lỗi)")
		elseif um_cnt > 0 then ("Hộp thư (" .. tostring(um_cnt) .. ")")
		else "Hộp thư"
	local subnav = kit.el(right, "dtabs", "div", { class = "ov-subnav" })
	for _, tab in ipairs({
		{ id = "items", label = "Công việc" },
		{ id = "mail", label = mail_lbl },
		{ id = "workers", label = workers_lbl },
		{ id = "automations", label = "Automations" },
		{ id = "soul", label = "SOUL & MEMORY" },
		{ id = "settings", label = "Cài đặt" },
	}) do
		kit.el(subnav, tab.id, "button", {
			class = if dt == tab.id then "ov-nav-btn on" else "ov-nav-btn",
			text = tab.label,
			on = {
				click = function(u)
					st.bot_detail_tab = tab.id
					if tab.id == "soul" then
						shared.send(u, "bot_request_home_files", { bot_ref = bref })
					elseif tab.id == "mail" then
						shared.send(u, "bot_request_mail", { bot_ref = bref, limit = 50 })
					end
					redraw(u)
				end,
			},
		})
	end

	local body = kit.el(right, "dbody", "div", { class = "ov-detail-scroll" })
	if dt == "items" then
		render_items_tab(kit, body, bot, bdata, st, redraw)
	elseif dt == "mail" then
		render_mail_tab(kit, body, bot, bdata, st, now_sec, redraw)
	elseif dt == "workers" then
		render_workers_tab(kit, body, bot, bdata, now_sec)
	elseif dt == "automations" then
		local ah = kit.el(body, "ah", "div", { class = "ov-panel-h" })
		kit.el(ah, "t", "span", { class = "ov-panel-t", text = "Automations của " .. tostring(bot.name) })
		kit.el(ah, "new", "button", {
			class = "ov-primary-btn",
			text = "+ Tạo Automation",
			on = {
				click = function(u)
					st.bot_auto_form = get_auto_ui().new_form_state(bref)
					redraw(u)
				end,
			},
		})
		if st.bot_auto_form then
			get_auto_ui().render_form(kit, body, bdata, st.bot_auto_form, bref, redraw, function(u)
				st.bot_auto_form = nil
				redraw(u)
			end)
		end
		local list: { any } = {}
		for _, a in ipairs(bdata.automations or {}) do
			if string.lower(tostring(a.bot_ref or "")) == string.lower(bref) then
				table.insert(list, a)
			end
		end
		if #list == 0 then
			kit.el(body, "empty", "div", { class = "ov-muted-note", text = "Bot này chưa có automation nào." })
		else
			local auto_ui = get_auto_ui()
			local sorted = auto_ui.sort_automations(list)
			local list_box = kit.el(body, "auto_list", "div", { class = "ov-auto-list" })
			for _, a in ipairs(sorted) do
				local aid = tostring(a.id or "")
				auto_ui.render_card(kit, list_box, a, {
					show_bot = false,
					now_sec = now_sec,
					prompt_active = (st.auto_prompt_id == aid),
					on_view_prompt = function(u)
						st.auto_prompt_id = aid
						redraw(u)
					end,
					on_edit = function(u)
						st.bot_auto_form = auto_ui.edit_form_state(a)
						redraw(u)
					end,
				})
			end
		end
	elseif dt == "soul" then
		render_soul_tab(kit, body, bot, bdata, st, redraw)
	else
		render_settings_tab(kit, body, bot, bdata, st, redraw)
	end
end

return M
