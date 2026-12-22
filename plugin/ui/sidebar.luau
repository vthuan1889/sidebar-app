--!strict
-- [ui.sidebar] window-owned UI entry mounted in `slot = "sidebar.panel"`.
-- App-wide (zero panes created), survives tab and session switches, supports
-- Left/Right docking, lossless resize scrim, native drag/drop, FLIP motion.

local shared = require("ui_shared")
local toolbar = require("sb_toolbar")
local attention = require("sb_attention")
local kanban = require("sb_kanban")
local bots = require("sb_bots")

local kit = tern.kit
local view = kit.view()

local model: any = nil
local last_ui: any = nil

local st = {
	search_open = false,
	search_query = "",
	filter_open = false,
	reply_open_pane = nil :: number?,
	reply_drafts = {} :: { [number]: string },
	bot_create_open = false,
	bot_create_host = "",
	bot_create_name = "",
	bot_create_purpose = "",
	bot_create_agent = "omp",
	bot_create_role = "worker_bot",
	bot_create_err = nil :: string?,
	bot_filter = "all",
	pending_bot_confirm = {} :: { [string]: { kind: string, payload: any } },
	resizing = nil :: any, -- { start_x, start_w, side, live_w, collapsing }
	last_preview_w = nil :: number?,
}

local draw

local cb = {
	toggle_search = function(u)
		st.search_open = not st.search_open
		if not st.search_open then
			st.search_query = ""
		end
		draw(u)
	end,
	close_search = function(u)
		st.search_open = false
		st.search_query = ""
		draw(u)
	end,
	set_search = function(u, q: string)
		st.search_query = q
		draw(u)
	end,
	toggle_filter = function(u)
		st.filter_open = not st.filter_open
		draw(u)
	end,
	toggle_reply = function(u, pid: number)
		if st.reply_open_pane == pid then
			st.reply_open_pane = nil
		else
			st.reply_open_pane = pid
		end
		draw(u)
	end,
	close_reply = function(u)
		st.reply_open_pane = nil
		draw(u)
	end,
	clear_reply = function(u, pid: number)
		st.reply_drafts[pid] = ""
		st.reply_open_pane = nil
		draw(u)
	end,
	set_reply_draft = function(_u, pid: number, txt: string)
		st.reply_drafts[pid] = txt
	end,
	toggle_bot_create = function(u)
		st.bot_create_open = not st.bot_create_open
		st.bot_create_err = nil
		draw(u)
	end,
	close_bot_create = function(u)
		st.bot_create_open = false
		st.bot_create_err = nil
		draw(u)
	end,
	set_bot_create_field = function(u, field: string, val: string, rerender: boolean?)
		(st :: any)[field] = val
		st.bot_create_err = nil
		if rerender then
			draw(u)
		end
	end,
	submit_bot_create = function(u)
		local nm = shared.trim(st.bot_create_name)
		if nm == "" then
			st.bot_create_err = "Vui lòng nhập tên bot."
			draw(u)
			return
		end
		shared.send(u, "bot_create", {
			host = if st.bot_create_host ~= "" then st.bot_create_host else "local",
			name = nm,
			purpose = shared.trim(st.bot_create_purpose),
			agent = st.bot_create_agent or "omp",
			role = st.bot_create_role or "worker_bot",
		})
		st.bot_create_open = false
		st.bot_create_name = ""
		st.bot_create_purpose = ""
		st.bot_create_err = nil
		draw(u)
	end,
	set_bot_filter = function(u, f: string)
		if st.bot_filter == f then
			st.bot_filter = "all"
		else
			st.bot_filter = f
		end
		draw(u)
	end,
	clear_bot_filters = function(u)
		st.bot_filter = "all"
		st.search_query = ""
		st.search_open = false
		draw(u)
	end,
}

local function finish_resize(u: any, cancel: boolean)
	local rz = st.resizing
	if not rz then
		return
	end
	st.resizing = nil
	st.last_preview_w = nil
	if cancel then
		shared.send(u, "resize_end", { width_px = rz.start_w, collapse = false, cancel = true })
	elseif rz.collapsing then
		shared.send(u, "resize_end", { width_px = rz.start_w, collapse = true })
	else
		shared.send(u, "resize_end", { width_px = rz.live_w, collapse = false })
	end
	draw(u)
end

draw = function(u: any)
	if not model or not u then
		return
	end
	local side = if model.side == "right" then "right" else "left"
	local root_cls = "sb-root side-"
		.. side
		.. (if model.auto_hide then " auto-hide" else "")
		.. (if st.resizing then " resizing" else "")
		.. (if st.resizing and st.resizing.collapsing then " collapsing" else "")

	local root_props = {
		class = root_cls,
		fragment = true,
		keys = {
			["ctrl+f"] = { action = "toggle_search", label = "Tìm trong Kanban Sidebar", category = "Kanban" },
			["cmd+f"] = "toggle_search",
			["escape"] = "escape",
		},
		on = {
			shortcut = function(uu, ev)
				if ev.value == "toggle_search" then
					cb.toggle_search(uu)
				elseif ev.value == "escape" then
					if st.resizing then
						finish_resize(uu, true)
					elseif st.bot_create_open then
						cb.close_bot_create(uu)
					elseif st.search_open then
						cb.close_search(uu)
					elseif st.reply_open_pane ~= nil then
						cb.close_reply(uu)
					elseif st.filter_open then
						st.filter_open = false
						draw(uu)
					end
				end
			end,
		},
	}

	view.render(u, "", nil, function(host)
		local root = kit.el(host, "root", "div", root_props)
		local col = kit.el(root, "col", "div", { class = "sb-col" })
		toolbar.render(kit, col, model, st, cb)
		local q_lower = string.lower(shared.trim(st.search_query))
		if model.sidebar_tab == "bots" and model.show_bots_in_sidebar == true then
			attention.render(kit, col, model, st, cb, {
				attention = if model.bots then model.bots.attention else nil,
				overview_tab = "bots",
			})
			bots.render(kit, root, col, model, st, cb, q_lower)
		else
			attention.render(kit, col, model, st, cb)
			kanban.render(kit, root, col, model, q_lower)
		end

		-- Inner-edge lossless resize grip
		kit.el(root, "grip", "div", {
			class = "sb-grip",
			title = "Kéo để đổi độ rộng (double-click đặt lại 340px)",
			on = {
				pointerdown = function(uu, ev)
					local mx = shared.event_coords(ev)
					if not mx then
						return
					end
					st.resizing = {
						start_x = mx,
						start_w = model.width_px or 340,
						side = side,
						live_w = model.width_px or 340,
						collapsing = false,
					}
					st.last_preview_w = st.resizing.start_w
					shared.send(uu, "resize_start", {})
					draw(uu)
				end,
				dblclick = function(uu)
					shared.send(uu, "set_width", { width_px = 340 })
				end,
			},
		})

		-- Transparent full-viewport capture scrim active only while resizing
		if st.resizing then
			kit.el(root, "scrim", "div", {
				class = "sb-resize-scrim",
				layer = { tier = "popover", trap = "modal" },
				keys = { ["escape"] = "cancel_resize" },
				on = {
					pointermove = function(uu, ev)
						local rz = st.resizing
						if not rz then
							return
						end
						local mx = shared.event_coords(ev)
						if not mx then
							return
						end
						local dx = if rz.side == "right" then (rz.start_x - mx) else (mx - rz.start_x)
						local raw = rz.start_w + dx
						local collapsing = (raw < 110) and (not model.auto_hide)
						local next_w = math.clamp(math.floor(raw + 0.5), 220, 760)
						rz.live_w = next_w
						rz.collapsing = collapsing
						if st.last_preview_w ~= next_w then
							st.last_preview_w = next_w
							shared.send(uu, "resize_preview", { width_px = next_w })
						end
						draw(uu)
					end,
					pointerup = function(uu)
						finish_resize(uu, false)
					end,
					pointercancel = function(uu)
						finish_resize(uu, true)
					end,
					shortcut = function(uu, ev)
						if ev.value == "cancel_resize" then
							finish_resize(uu, true)
						end
					end,
				},
			})
		end
	end)
end

return {
	mount = function(u, initial_model)
		last_ui = u
		model = initial_model
		draw(u)
	end,
	update = function(u, next_model)
		last_ui = u
		model = next_model
		draw(u)
	end,
	event = function(u, ev)
		last_ui = u
		view.event(u, ev)
	end,
	unmount = function()
		st.resizing = nil
		last_ui = nil
		view.reset()
	end,
}
