--!strict
-- [ui.sidebar] Full native Bots tree: hosts (toggle/update/fold), inline Create Bot drawer,
-- collapsible bot cards with Chats & Workers, quick actions, and native Tern menus/confirms.

local shared = require("ui_shared")

local M = {}

local function icon_btn(kit: any, parent: any, key: string, ico: string, title: string, active: boolean, on_click: (any, any) -> ())
	local btn = kit.el(parent, key, "button", {
		class = if active then "sb-ibtn on" else "sb-ibtn",
		title = title,
		["aria-label"] = title,
		on = { click = on_click },
	})
	kit.el(btn, "i", "span", { class = "sb-ico-sm", icon = ico })
	return btn
end

local function host_choices(bots_data: any): { any }
	local out: { any } = {}
	local seen: { [string]: boolean } = {}
	for _, h in ipairs(bots_data.hosts or {}) do
		local name = tostring(h.host_name or "")
		if name ~= "" and not seen[string.lower(name)] then
			seen[string.lower(name)] = true
			table.insert(out, {
				name = name,
				kind = tostring(h.host_kind or "local"),
				enabled = h.enabled ~= false,
			})
		end
	end
	if #out == 0 then
		table.insert(out, { name = "local", kind = "local", enabled = true })
	end
	return out
end

local function render_create_drawer(kit: any, parent: any, bots_data: any, st: any, cb: any)
	local choices = host_choices(bots_data)
	local cur_host = st.bot_create_host
	if not cur_host or cur_host == "" then
		cur_host = choices[1].name
		st.bot_create_host = cur_host
	end

	local box = kit.el(parent, "create_drw", "div", { class = "sb-bcreate" })
	kit.el(box, "ttl", "div", { class = "sb-bcreate-t", text = "TẠO BOT MỚI" })

	kit.el(box, "nm", "input", {
		class = "sb-binput",
		placeholder = "Tên bot (vd: Orch, Reviewer)…",
		value = st.bot_create_name or "",
		keys = { ["escape"] = "close_bot_create" },
		on = {
			input = function(u, ev)
				cb.set_bot_create_field(u, "bot_create_name", ev.value or "")
			end,
			shortcut = function(u, ev)
				if ev.value == "close_bot_create" then
					cb.close_bot_create(u)
				end
			end,
		},
	})
	kit.el(box, "purp", "input", {
		class = "sb-binput",
		placeholder = "Mục tiêu (tùy chọn)…",
		value = st.bot_create_purpose or "",
		keys = { ["escape"] = "close_bot_create" },
		on = {
			input = function(u, ev)
				cb.set_bot_create_field(u, "bot_create_purpose", ev.value or "")
			end,
			submit = function(u)
				cb.submit_bot_create(u)
			end,
			shortcut = function(u, ev)
				if ev.value == "close_bot_create" then
					cb.close_bot_create(u)
				end
			end,
		},
	})

	kit.el(box, "hl", "div", { class = "sb-fdrw-lbl", text = "HOST CHẠY BOT" })
	local hrow = kit.el(box, "hosts", "div", { class = "sb-fchips" })
	for i, h in ipairs(choices) do
		local active = (string.lower(cur_host) == string.lower(h.name))
		local lbl = if h.kind == "remote" and not h.enabled then (h.name .. " (tắt)") else h.name
		kit.el(hrow, "h" .. tostring(i), "button", {
			class = if active then "sb-fchip on" else "sb-fchip",
			text = lbl,
			on = {
				click = function(u)
					cb.set_bot_create_field(u, "bot_create_host", h.name, true)
				end,
			},
		})
	end

	kit.el(box, "al", "div", { class = "sb-fdrw-lbl", text = "AGENT & VAI TRÒ" })
	local arow = kit.el(box, "agents", "div", { class = "sb-fchips" })
	local cur_agent = st.bot_create_agent or "omp"
	for _, ag in ipairs(shared.BOT_AGENTS) do
		local active = (cur_agent == ag)
		local ab = kit.el(arow, ag, "button", {
			class = if active then "sb-fchip on ic" else "sb-fchip ic",
			on = {
				click = function(u)
					cb.set_bot_create_field(u, "bot_create_agent", ag, true)
				end,
			},
		})
		kit.el(ab, "i", "span", { class = "sb-ico-sm", icon = shared.safe_icon(shared.agent_icon(ag), "app-omp") })
		kit.el(ab, "t", "span", { text = ag })
	end

	local rrow = kit.el(box, "roles", "div", { class = "sb-fchips" })
	local cur_role = st.bot_create_role or "worker_bot"
	kit.el(rrow, "w", "button", {
		class = if cur_role == "worker_bot" then "sb-fchip on" else "sb-fchip",
		text = "Worker Bot",
		on = {
			click = function(u)
				cb.set_bot_create_field(u, "bot_create_role", "worker_bot", true)
			end,
		},
	})
	kit.el(rrow, "o", "button", {
		class = if cur_role == "orchestrator" then "sb-fchip on" else "sb-fchip",
		text = "Orchestrator",
		on = {
			click = function(u)
				cb.set_bot_create_field(u, "bot_create_role", "orchestrator", true)
			end,
		},
	})

	if type(st.bot_create_err) == "string" and st.bot_create_err ~= "" then
		kit.el(box, "err", "div", { class = "sb-bcreate-err", text = st.bot_create_err })
	end

	local foot = kit.el(box, "foot", "div", { class = "sb-bcreate-foot" })
	kit.el(foot, "cancel", "button", {
		class = "sb-fchip",
		text = "Hủy",
		on = {
			click = function(u)
				cb.close_bot_create(u)
			end,
		},
	})
	kit.el(foot, "go", "button", {
		class = "sb-bprimary",
		text = "Tạo Bot",
		on = {
			click = function(u)
				cb.submit_bot_create(u)
			end,
		},
	})
end

local function render_bot_row(kit: any, parent: any, bot: any, folded: boolean, now_sec: number?)
	local bref = tostring(bot.bot_ref or (tostring(bot.host_name) .. "/" .. tostring(bot.slug)))
	local st_label, st_cls = shared.bot_status_info(bot.status, bot.paused)
	local chats = bot.chats or {}
	local workers = bot.workers or {}
	local has_kids = (#chats > 0) or (#workers > 0)

	local bpart = "bot_" .. string.gsub(bref, "[^%w_%-]", "_")
	local bkey = parent.key .. "/" .. bpart
	local card = kit.el(parent, bpart, "div", {
		class = "sb-bot-card " .. st_cls,
	})
	local hkey = bkey .. "/h"
	local head = kit.el(card, "h", "div", {
		class = "sb-card-h",
		on = {
			contextmenu = function(u, ev)
				local mx, my = shared.event_coords(ev)
				u.menu(hkey, {
					{ id = "open_home", label = "Mở Home Chat" },
					{ id = "new_chat", label = "Tạo Chat mới" },
					"-",
					{ id = "detail", label = "Chi tiết Bot" },
					{ id = "automations", label = "Automations" },
					{ id = "soul", label = "SOUL & MEMORY" },
					"-",
					{ id = "pause", label = if bot.paused then "Tiếp tục bot" else "Tạm dừng bot" },
					{ id = "delete", label = "Xóa bot", destructive = true },
				}, { x = mx, y = my })
			end,
			menu = function(u, ev)
				local id = ev.value
				if id == "open_home" then
					shared.send(u, "bot_open_chat", { bot_ref = bref, chat_id = bot.home_chat_id, new_chat = false })
				elseif id == "new_chat" then
					shared.send(u, "bot_open_chat", { bot_ref = bref, new_chat = true })
				elseif id == "detail" then
					shared.send(u, "open_overview", { tab = "bots", bot_ref = bref, detail_tab = "items" })
				elseif id == "automations" then
					shared.send(u, "open_overview", { tab = "bots", bot_ref = bref, detail_tab = "automations" })
				elseif id == "soul" then
					shared.send(u, "open_overview", { tab = "bots", bot_ref = bref, detail_tab = "soul" })
				elseif id == "pause" then
					shared.send(u, "bot_toggle_pause", { bot_ref = bref, paused = not bot.paused })
				elseif id == "delete" then
					u.confirm(hkey, {
						title = "Xóa bot \"" .. tostring(bot.name) .. "\"?",
						message = "Bot sẽ bị gỡ khỏi danh sách (thư mục dữ liệu được giữ nguyên).",
						confirm = "Xóa bot",
						cancel = "Hủy",
						destructive = true,
						default = "cancel",
					})
				end
			end,
			confirm = function(u, ev)
				if ev.value == "confirm" then
					shared.send(u, "bot_delete", { bot_ref = bref, delete_folder = false })
				end
			end,
		},
	})

	if has_kids then
		local cv = kit.el(head, "cv", "button", {
			class = "sb-chev",
			on = {
				click = function(u)
					shared.send(u, "toggle_fold_bot", { bot_ref = bref })
				end,
			},
		})
		kit.el(cv, "i", "span", {
			class = "sb-ico-sm",
			icon = if folded then "chev-r" else "chev",
		})
	end

	local main = kit.el(head, "main", "button", {
		class = "sb-card-main",
		title = tostring(bot.name) .. " · " .. st_label,
		on = {
			click = function(u)
				shared.send(u, "bot_open_chat", { bot_ref = bref, chat_id = bot.home_chat_id, new_chat = false })
			end,
		},
	})
	kit.el(main, "ico", "span", {
		class = "sb-tab-ico",
		icon = shared.safe_icon(shared.agent_icon(bot.agent), "app-omp"),
	})
	local tw = kit.el(main, "tw", "div", { class = "sb-card-tw" })
	kit.el(tw, "nm", "span", { class = "sb-card-nm", text = bot.name or bot.slug })
	if bot.role == "orchestrator" then
		kit.el(tw, "role", "span", { class = "sb-role-tag", text = "Orch" })
	end

	local meta = kit.el(main, "meta", "div", { class = "sb-card-meta" })
	if (bot.needs_you_count or 0) > 0 then
		kit.el(meta, "ny", "span", { class = "sb-badge wait", text = tostring(bot.needs_you_count) })
	end
	if #workers > 0 then
		kit.el(meta, "wk", "span", { class = "sb-badge run", text = tostring(#workers) })
	end
	local dot_cls = "sb-dot " .. (if st_cls == "working" then "st-working pulse" elseif st_cls == "waiting" then "st-waiting pulse" elseif st_cls == "error" then "st-err" else "st-none")
	kit.el(meta, "dot", "span", { class = dot_cls, title = st_label })

	local acts = kit.el(head, "acts", "div", { class = "sb-card-acts" })
	local btn_c = kit.el(acts, "nc", "button", {
		class = "sb-mini-btn",
		title = "Chat mới",
		on = {
			click = function(u)
				shared.send(u, "bot_open_chat", { bot_ref = bref, new_chat = true })
			end,
		},
	})
	kit.el(btn_c, "i", "span", { class = "sb-ico-sm", icon = "plus" })

	local btn_p = kit.el(acts, "ps", "button", {
		class = "sb-mini-btn",
		title = if bot.paused then "Tiếp tục bot" else "Tạm dừng bot",
		on = {
			click = function(u)
				shared.send(u, "bot_toggle_pause", { bot_ref = bref, paused = not bot.paused })
			end,
		},
	})
	kit.el(btn_p, "i", "span", { class = "sb-ico-sm", icon = if bot.paused then "play" else "pause" })

	if has_kids and not folded then
		local kids = kit.el(card, "kids", "div", { class = "sb-bot-kids" })
		for ci, c in ipairs(chats) do
			if ci > 8 then
				break
			end
			local ckey_part = "c" .. tostring(ci)
			local crow = kit.el(kids, ckey_part, "button", {
				class = "sb-bot-kid",
				on = {
					click = function(u)
						shared.send(u, "bot_open_chat", { bot_ref = bref, chat_id = c.id, new_chat = false })
					end,
				},
			})
			kit.el(crow, "i", "span", { class = "sb-ico-sm", icon = "message" })
			kit.el(crow, "t", "span", { class = "sb-tab-t", text = c.title or "Chat" })
			if c.updated_at and c.updated_at > 0 then
				kit.el(crow, "tm", "span", { class = "sb-kid-time", text = shared.format_rel_time(c.updated_at, now_sec) })
			end
		end
		for wi, w in ipairs(workers) do
			local wpart = "w" .. tostring(wi)
			local wkey = kids.key .. "/" .. wpart
			local wwrap = kit.el(kids, wpart, "div", {
				class = "sb-bot-worker",
				on = {
					contextmenu = function(u, ev)
						local mx, my = shared.event_coords(ev)
						u.menu(wkey, {
							{ id = "open", label = "Mở pane worker" },
							{ id = "stop", label = "Dừng worker" },
							{ id = "release", label = "Release worker", destructive = true },
						}, { x = mx, y = my })
					end,
					menu = function(u, ev)
						if ev.value == "open" then
							shared.send(u, "bot_open_worker", {
								host = w.host_name or bot.host_name,
								session_name = w.tern_session_name,
								pane_id = w.tern_pane_id,
							})
						elseif ev.value == "stop" then
							shared.send(u, "bot_worker_stop", { host = w.host_name or bot.host_name, dispatch_id = w.dispatch_id })
						elseif ev.value == "release" then
							shared.send(u, "bot_worker_release", { host = w.host_name or bot.host_name, dispatch_id = w.dispatch_id, force = false, delete_branch = false })
						end
					end,
				},
			})
			local wbtn = kit.el(wwrap, "b", "button", {
				class = "sb-bot-kid",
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
			kit.el(wbtn, "i", "span", { class = "sb-ico-sm", icon = "bolt" })
			kit.el(wbtn, "t", "span", { class = "sb-tab-t", text = w.title or "Worker" })
			kit.el(wbtn, "d", "span", { class = "sb-dot st-working pulse" })
		end
	end
end

function M.render(kit: any, parent: any, model: any, st: any, cb: any)
	local bdata = model.bots or {}
	local fold_hosts = model.fold_bot_hosts or {}
	local fold_bots = model.fold_bots or {}
	local now_sec = model.now_sec

	local wrap = kit.el(parent, "bots", "div", { class = "sb-bots-root" })

	-- Action strip
	local bar = kit.el(wrap, "bar", "div", { class = "sb-bots-bar" })
	local stats = kit.el(bar, "st", "div", { class = "sb-bots-st" })
	kit.el(stats, "nb", "span", {
		class = "sb-badge total",
		text = tostring(#(bdata.bots or {})) .. " bots",
	})
	if (bdata.active_workers_total or 0) > 0 then
		kit.el(stats, "nw", "span", {
			class = "sb-badge run",
			text = tostring(bdata.active_workers_total) .. " wk",
		})
	end
	if (bdata.needs_you_total or 0) > 0 then
		kit.el(stats, "ny", "span", {
			class = "sb-badge wait",
			text = tostring(bdata.needs_you_total) .. " chờ",
		})
	end

	local acts = kit.el(bar, "acts", "div", { class = "sb-bar-acts" })
	icon_btn(kit, acts, "new", "plus", "Tạo Bot mới", st.bot_create_open == true, function(u)
		cb.toggle_bot_create(u)
	end)
	icon_btn(kit, acts, "ref", "refresh", "Làm mới Bots", false, function(u)
		shared.send(u, "bot_refresh", {})
	end)
	icon_btn(kit, acts, "ov", "eye", "Mở Command Center Bots", false, function(u)
		shared.send(u, "open_overview", { tab = "bots" })
	end)

	if st.bot_create_open then
		render_create_drawer(kit, wrap, bdata, st, cb)
	end

	local scroll = kit.el(wrap, "list", "div", { class = "sb-board" })
	if not bdata.available then
		kit.el(scroll, "off", "div", {
			class = "sb-empty",
			text = "tern-bot chưa chạy hoặc chưa build cạnh plugin.",
		})
		return
	end

	-- Group bots by host
	local bots_by_host: { [string]: { any } } = {}
	local host_order: { any } = {}
	local seen_host: { [string]: boolean } = {}
	for _, h in ipairs(bdata.hosts or {}) do
		local hn = tostring(h.host_name or "")
		if hn ~= "" then
			local key = string.lower(hn)
			if not seen_host[key] then
				seen_host[key] = true
				table.insert(host_order, h)
				bots_by_host[key] = {}
			end
		end
	end
	for _, b in ipairs(bdata.bots or {}) do
		local hn = tostring(b.host_name or "local")
		local key = string.lower(hn)
		if not seen_host[key] then
			seen_host[key] = true
			table.insert(host_order, {
				host_name = hn,
				host_kind = "local",
				transport = "local",
				online = true,
				enabled = true,
				install_state = "ready",
			})
			bots_by_host[key] = {}
		end
		table.insert(bots_by_host[key], b)
	end

	if #host_order == 0 then
		kit.el(scroll, "empty", "div", {
			class = "sb-empty",
			text = "Chưa có host hoặc bot nào. Nhấn + để tạo Bot đầu tiên.",
		})
		return
	end

	for _, h in ipairs(host_order) do
		local hname = tostring(h.host_name or "local")
		local hkey = string.lower(hname)
		local hbots = bots_by_host[hkey] or {}
		local hfolded = fold_hosts[hname] == true
		local is_remote = (h.host_kind == "remote")
		local inst_lbl, inst_tone = shared.install_state_info(h.install_state)

		local sec = kit.el(scroll, "bh_" .. string.gsub(hname, "[^%w_%-]", "_"), "section", { class = "sb-stage" })
		local hh = kit.el(sec, "h", "div", { class = "sb-bhost-h" })
		local tg = kit.el(hh, "tg", "button", {
			class = "sb-stage-tg",
			on = {
				click = function(u)
					shared.send(u, "toggle_fold_bot_host", { host_name = hname })
				end,
			},
		})
		kit.el(tg, "cv", "span", { class = "sb-ico-sm", icon = if hfolded then "chev-r" else "chev" })
		kit.el(tg, "hi", "span", {
			class = "sb-ico-sm",
			icon = if is_remote then "server" else "laptop",
		})
		kit.el(tg, "nm", "span", { class = "sb-bhost-nm", text = hname })
		kit.el(tg, "tr", "span", { class = "sb-bhost-tr", text = shared.host_transport_label(h.transport) })
		kit.el(tg, "cnt", "span", { class = "sb-badge total", text = tostring(#hbots) })

		if h.update_available then
			local utitle = if h.plugin_update_available
				then ("Cập nhật tern-bot / plugin trên " .. hname)
				else ("Cập nhật tern-bot trên " .. hname)
			local up = kit.el(hh, "upd", "button", {
				class = "sb-mini-btn warn",
				title = utitle,
				on = {
					click = function(u)
						shared.send(u, "bot_host_update", { host_name = hname, force = false })
					end,
				},
			})
			kit.el(up, "i", "span", { class = "sb-ico-sm", icon = "download" })
		end

		if is_remote then
			kit.el(hh, "en", "button", {
				class = if h.enabled then "sb-switch on" else "sb-switch",
				title = if h.enabled then "Tắt bot trên host này" else "Bật & cài bot trên host này",
				on = {
					click = function(u)
						shared.send(u, "bot_host_set_enabled", { host_name = hname, enabled = not h.enabled })
					end,
				},
			})
		end

		if not hfolded then
			if h.last_error then
				kit.el(sec, "err", "div", { class = "sb-bhost-err", text = tostring(h.last_error) })
			elseif is_remote and h.install_state ~= "ready" and h.install_state ~= "disabled" then
				kit.el(sec, "inst", "div", {
					class = "sb-bhost-note " .. inst_tone,
					text = inst_lbl .. (if h.install_step then (" · " .. h.install_step) else ""),
				})
			end
			if #hbots == 0 then
				kit.el(sec, "none", "div", { class = "sb-empty-sm", text = "Chưa có bot trên host này" })
			else
				local bl = kit.el(sec, "bl", "div", { class = "sb-stage-list" })
				for _, b in ipairs(hbots) do
					local bref = tostring(b.bot_ref or (hname .. "/" .. tostring(b.slug)))
					render_bot_row(kit, bl, b, fold_bots[bref] == true, now_sec)
				end
			end
		end
	end
end

return M
