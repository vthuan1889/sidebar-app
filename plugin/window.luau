--!strict
-- Native App-Wide Kanban Sidebar & Command Center for Tern (`tern.ui.mount`).
-- Zero external Rune process, zero Win32 HWND docking, zero fake session panes.
-- Owns state, persistence, enrichment, Tern actions & chrome; [ui.sidebar] and
-- [ui.overview] run natively inside Tern's GPU UI engine (`stencil_ui`).

local actions = require("./lib/actions")
local agy = require("./lib/agy")
local bot_bridge = require("./lib/bot_bridge")
local popout = require("./lib/popout")
local shell_css = require("./lib/shell_css")
local snapshot = require("./lib/snapshot")
local state = require("./lib/state")

local booted = false
local unloading = false
local sidebar_mounted = false
local overview_open = false
local inspected_bot_ref: string? = nil
local resizing_active = false
local push_timer: TimerHandle? = nil
local plan_sweep_started = false
local tabless_sweep_started = false

-- Detached Pop-out Window state
local my_window_key = ""
local popout_mode = false
local popout_mounted = false
local docking_out = false
local popout_last_raw: string? = nil
local popout_tab: string? = nil
local popout_bot_ref: string? = nil
local popout_detail_tab: string? = nil
local popout_nav_seq = 0
local popout_poll_timer: TimerHandle? = nil
local popout_hb_timer: TimerHandle? = nil
local main_cmd_timer: TimerHandle? = nil
local popout_poll = popout.new_poll_state()

local last_sb_fp = ""
local last_ov_fp = ""
local last_chrome_fp = ""
local last_snap: any = nil

local chrome_state = {
	visible = true,
	stage_label = "TODO",
	stage_tone = "info",
	working = 0,
	waiting = 0,
	unread = 0,
	total_agents = 0,
}
local widget_card_rows: { WidgetCardRow } = {}
local widget_card_targets: { [string]: {
	host_id: number,
	session_id: number,
	tab_id: number?,
	pane_id: number?,
	bot_ref: string?,
} } = {}

local sync_views: (cx: WindowCx, force: boolean?) -> ()
local open_overview: (cx: WindowCx, opts: any?) -> ()
local close_overview: () -> ()
local open_popout: (cx: WindowCx, opts: any?) -> ()
local schedule_main_popout_tick: (delay_ms: number) -> ()
local ensure_main_popout_poll: (cx: WindowCx?) -> ()
local on_ui_event: (ev: { key: string, ev: string, value: string, [string]: any }, cx: WindowCx) -> ()

local function safe_window_key(cx: WindowCx): string
	local ok, k = pcall(function()
		return cx:window_key()
	end)
	if ok and type(k) == "string" then
		return k
	end
	return ""
end

local function apply_layout_css(override_width: number?)
	if override_width ~= nil then
		local p = table.clone(state.persisted)
		p.width_px = override_width
		shell_css.apply(p, resizing_active)
	else
		shell_css.apply(state.persisted, resizing_active)
	end
end

local function update_sidebar_mount(snap: any, bots_snap: any, force: boolean?)
	if not state.persisted.visible then
		if sidebar_mounted then
			pcall(tern.ui.unmount, "sidebar")
			sidebar_mounted = false
		end
		last_sb_fp = ""
		return
	end
	local model = state.build_sidebar_model(snap, bots_snap)
	local fp = state.sidebar_fingerprint(model)
	if not force and type(fp) == "string" and fp == last_sb_fp then
		return
	end
	last_sb_fp = fp or ""

	if not sidebar_mounted then
		local ok_m = pcall(tern.ui.mount, "sidebar", {
			ui = "sidebar",
			slot = "sidebar.panel",
			model = model,
			event = on_ui_event,
			closed = function(reason: string, err: string?)
				sidebar_mounted = false
				last_sb_fp = ""
				if reason == "failed" then
					tern.log.warn("sidebar-app sidebar mount failed:", tostring(err))
				end
			end,
		})
		sidebar_mounted = ok_m
	else
		pcall(tern.ui.update, "sidebar", model)
	end
end

local function update_overview_mount(snap: any, bots_snap: any, force: boolean?)
	if not overview_open then
		return
	end
	local model = state.build_overview_model(
		snap,
		bots_snap,
		inspected_bot_ref,
		bot_bridge.get_home_files(inspected_bot_ref),
		bot_bridge.get_bot_mail(inspected_bot_ref)
	)
	local ok_e, fp = pcall(tern.json.encode, model)
	if not force and ok_e and type(fp) == "string" and fp == last_ov_fp then
		return
	end
	last_ov_fp = if ok_e and type(fp) == "string" then fp else ""
	pcall(tern.ui.update, "overview", model)
end

local function update_chrome(snap: any, bots_snap: any)
	local summary, rows, targets = state.build_chrome_summary(snap, bots_snap)
	local ok_e, fp = pcall(tern.json.encode, { s = summary, r = rows })
	if ok_e and type(fp) == "string" and fp == last_chrome_fp then
		return
	end
	last_chrome_fp = if ok_e and type(fp) == "string" then fp else ""
	chrome_state = summary
	widget_card_rows = rows
	widget_card_targets = targets
	pcall(tern.chrome.refresh)
end

sync_views = function(cx: WindowCx, force: boolean?)
	if unloading then
		return
	end
	local snap = snapshot.collect(cx)
	last_snap = snap
	if actions.is_snapshot_suppressed() then
		return
	end
	state.refresh_office_depts(os.time(), force == true)
	state.apply_snapshot(snap, os.time())
	local bots_snap = bot_bridge.get_last_snapshot()
	bot_bridge.push_fleet(snap, force)
	update_chrome(snap, bots_snap)
	apply_layout_css(nil)
	update_sidebar_mount(snap, bots_snap, force)
	update_overview_mount(snap, bots_snap, force)
	if popout_poll.known_alive then
		local pmodel = state.build_overview_model(
			snap,
			bots_snap,
			inspected_bot_ref,
			bot_bridge.get_home_files(inspected_bot_ref),
			bot_bridge.get_bot_mail(inspected_bot_ref)
		)
		pmodel.popout = true
		pmodel.popout_nav_seq = popout_nav_seq
		popout.write_model(pmodel, force)
	end
end

local function schedule_push(_cx: WindowCx?)
	if push_timer then
		return
	end
	push_timer = tern.timer(30, function(tcx: WindowCx?)
		push_timer = nil
		if tcx and not unloading then
			pcall(sync_views, tcx, false)
		end
	end)
end

close_overview = function()
	if not overview_open then
		return
	end
	overview_open = false
	last_ov_fp = ""
	pcall(tern.ui.unmount, "overview")
end

open_overview = function(cx: WindowCx, opts: any?)
	local tab: string? = nil
	local bot_ref: string? = nil
	local detail_tab: string? = nil
	if type(opts) == "string" then
		tab = opts
	elseif type(opts) == "table" then
		if type(opts.tab) == "string" and opts.tab ~= "" then
			tab = opts.tab
		end
		if type(opts.bot_ref) == "string" and opts.bot_ref ~= "" then
			bot_ref = opts.bot_ref
			inspected_bot_ref = bot_ref
		end
		if type(opts.detail_tab) == "string" and opts.detail_tab ~= "" then
			detail_tab = opts.detail_tab
		end
	end
	if bot_ref and detail_tab == "soul" then
		bot_bridge.send({ type = "bot_request_home_files", bot_ref = bot_ref })
	elseif bot_ref and detail_tab == "mail" then
		bot_bridge.send({ type = "bot_request_mail", bot_ref = bot_ref, limit = 50 })
	end
	local snap = last_snap or snapshot.collect(cx)
	last_snap = snap
	local bots_snap = bot_bridge.get_last_snapshot()
	local model = state.build_overview_model(
		snap,
		bots_snap,
		inspected_bot_ref,
		bot_bridge.get_home_files(inspected_bot_ref),
		bot_bridge.get_bot_mail(inspected_bot_ref)
	)
	if tab then
		model.initial_tab = tab
	end
	if bot_ref then
		model.initial_bot_ref = bot_ref
	end
	if detail_tab then
		model.initial_detail_tab = detail_tab
	end
	local ok_m = pcall(tern.ui.mount, "overview", {
		ui = "overview",
		slot = "overlay.modal",
		model = model,
		event = on_ui_event,
		closed = function(reason: string, err: string?)
			overview_open = false
			last_ov_fp = ""
			if reason == "failed" then
				tern.log.warn("sidebar-app overview mount failed:", tostring(err))
			end
		end,
	})
	overview_open = ok_m
	last_ov_fp = ""
end

open_popout = function(cx: WindowCx, opts: any?)
	local tab: string? = nil
	local bot_ref: string? = nil
	local detail_tab: string? = nil
	if type(opts) == "string" then
		tab = opts
	elseif type(opts) == "table" then
		if type(opts.tab) == "string" and opts.tab ~= "" then
			tab = opts.tab
		end
		if type(opts.bot_ref) == "string" and opts.bot_ref ~= "" then
			bot_ref = opts.bot_ref
			inspected_bot_ref = bot_ref
		end
		if type(opts.detail_tab) == "string" and opts.detail_tab ~= "" then
			detail_tab = opts.detail_tab
		end
	end
	if bot_ref and detail_tab == "soul" then
		bot_bridge.send({ type = "bot_request_home_files", bot_ref = bot_ref })
	elseif bot_ref and detail_tab == "mail" then
		bot_bridge.send({ type = "bot_request_mail", bot_ref = bot_ref, limit = 50 })
	end
	popout.ensure_dirs()
	popout_nav_seq += 1
	local snap = last_snap or snapshot.collect(cx)
	last_snap = snap
	local bots_snap = bot_bridge.get_last_snapshot()
	local model = state.build_overview_model(
		snap,
		bots_snap,
		inspected_bot_ref,
		bot_bridge.get_home_files(inspected_bot_ref),
		bot_bridge.get_bot_mail(inspected_bot_ref)
	)
	model.popout = true
	model.popout_nav_seq = popout_nav_seq
	if tab then
		model.initial_tab = tab
	end
	if bot_ref then
		model.initial_bot_ref = bot_ref
	end
	if detail_tab then
		model.initial_detail_tab = detail_tab
	end
	popout.clear_model_cache()
	popout.write_model(model, true)
	close_overview()

	if popout.is_popout_alive(my_window_key) then
		pcall(function()
			cx:toast("info", "Cửa sổ Kanban riêng đang mở", "Đã cập nhật tab hiện tại trên cửa sổ riêng.")
		end)
		return
	end

	popout.write_intent({
		tab = tab,
		bot_ref = bot_ref,
		detail_tab = detail_tab,
		source_window = my_window_key,
	})
	local ok_nw, err_nw = pcall(function()
		cx:action("new_window")
	end)
	if not ok_nw then
		tern.log.warn("sidebar-app open_popout new_window failed:", tostring(err_nw))
		pcall(function()
			cx:toast("error", "Không thể mở cửa sổ riêng", tostring(err_nw))
		end)
	end
	popout.poll_mark_pending(popout_poll, tern.now())
	if not main_cmd_timer then
		schedule_main_popout_tick(100)
	end
end

local function decode_payload(raw: any): { [string]: any }
	if type(raw) ~= "string" or raw == "" then
		return {}
	end
	local ok_d, dec = pcall(tern.json.decode, raw)
	if ok_d and type(dec) == "table" then
		return dec :: { [string]: any }
	end
	return {}
end

local function notify_bot_pane_closed(pid: number)
	bot_bridge.send({ type = "tern_event", event = "pane_closed", pane_id = pid })
	bot_bridge.on_pane_closed(pid)
	agy.on_pane_closed(pid)
end

local function after_action(cx: WindowCx)
	sync_views(cx, true)
end

on_ui_event = function(ev: { key: string, ev: string, value: string, [string]: any }, cx: WindowCx)
	if ev.key ~= "act" then
		return
	end
	local act = ev.ev
	local p = decode_payload(ev.value)
	local snap = last_snap or snapshot.collect(cx)
	local bots_snap = bot_bridge.get_last_snapshot()

	if p.close_overview == true then
		close_overview()
	end

	if act == "open_overview" then
		open_overview(cx, p)
	elseif act == "open_popout" then
		open_popout(cx, p)
	elseif act == "close_overview" then
		close_overview()
		sync_views(cx, true)
	elseif act == "focus_session" then
		actions.focus_session_tab_pane(cx, tonumber(p.session_id), nil, nil, after_action)
	elseif act == "focus_tab" then
		actions.focus_session_tab_pane(cx, tonumber(p.session_id), tonumber(p.tab_id), tonumber(p.pane_id), after_action)
	elseif act == "focus_pane" then
		actions.focus_session_tab_pane(cx, tonumber(p.session_id), tonumber(p.tab_id), tonumber(p.pane_id), after_action)
	elseif act == "new_session" then
		actions.new_session(
			cx,
			if type(p.stage) == "string" then p.stage else "todo",
			if type(p.name) == "string" then p.name else nil,
			p.prompt_name == true,
			after_action
		)
	elseif act == "rename_session" then
		actions.rename_session(
			cx,
			tonumber(p.session_id) or 0,
			if type(p.old_skey) == "string" then p.old_skey else nil,
			if type(p.old_name) == "string" then p.old_name else nil,
			after_action
		)
	elseif act == "close_session" then
		actions.close_session(
			cx,
			tonumber(p.session_id) or 0,
			if type(p.skey) == "string" then p.skey else nil,
			after_action
		)
	elseif act == "new_tab" then
		local function resolve_bot_home_for_new_tab(): string?
			local bots_list = if type(bots_snap) == "table" and type(bots_snap.bots) == "table" then bots_snap.bots else nil
			if not bots_list then
				return nil
			end
			local sname = if type(p.session_name) == "string" then p.session_name else ""
			local hname = if type(p.host_name) == "string" and p.host_name ~= "" then p.host_name else ""
			local sid = tonumber(p.session_id) or 0
			if (sname == "" or hname == "") and sid > 0 then
				local ok_s, slist = pcall(function()
					return cx.sessions:list()
				end)
				if ok_s and type(slist) == "table" then
					for _, s in ipairs(slist) do
						if s.id == sid then
							if sname == "" and type(s.name) == "string" then
								sname = s.name
							end
							if hname == "" then
								local ok_h, hlist = pcall(function()
									return cx.hosts:list()
								end)
								if ok_h and type(hlist) == "table" then
									for _, h in ipairs(hlist) do
										if h.id == s.host then
											hname = tostring(h.name or "")
											break
										end
									end
								end
							end
							break
						end
					end
				end
			end
			local sname_low = string.lower(sname)
			local slug_from_name = string.match(sname_low, "^bot:(.+)$") or string.match(sname_low, "^ttbot:(.+)$")
			local bref = if type(p.bot_ref) == "string" and p.bot_ref ~= "" then string.lower(p.bot_ref) else ""
			if p.is_bot ~= true and bref == "" and slug_from_name == nil then
				return nil
			end
			local hlow = string.lower(hname)
			local slug_only_hit: string? = nil
			local slug_only_count = 0
			for _, b in ipairs(bots_list) do
				if type(b) == "table" and type(b.home_dir) == "string" and b.home_dir ~= "" then
					local bh = string.lower(tostring(b.host_name or "local"))
					local bs = string.lower(tostring(b.slug or ""))
					local full = bh .. "/" .. bs
					if bref ~= "" and (full == bref or (string.find(bref, "/", 1, true) == nil and bs == bref)) then
						return b.home_dir
					end
					if slug_from_name ~= nil and bs == slug_from_name then
						if hlow ~= "" and (bh == hlow or (hlow == "local" and bh ~= "")) then
							return b.home_dir
						end
						slug_only_hit = b.home_dir
						slug_only_count += 1
					end
				end
			end
			if slug_only_count == 1 then
				return slug_only_hit
			end
			return nil
		end
		local bot_home = resolve_bot_home_for_new_tab()
		if bot_home ~= nil then
			p.cwd = bot_home
			p.is_bot = true
		end
		actions.new_tab(cx, p, after_action)
	elseif act == "rename_tab" then
		local tid = tonumber(p.tab_id)
		if tid then
			actions.rename_tab(cx, tid, if type(p.title) == "string" then p.title else nil, after_action)
		end
	elseif act == "close_tab" then
		local tid = tonumber(p.tab_id)
		if tid then
			actions.close_tab_panes(cx, tid, after_action)
		end
	elseif act == "order_tab" then
		local tid = tonumber(p.tab_id)
		local pos = tonumber(p.position)
		if tid and pos then
			actions.order_tab(cx, tid, pos, after_action)
		end
	elseif act == "split_pane" then
		local pid = tonumber(p.pane_id)
		if pid then
			actions.split_pane(cx, pid, if type(p.dir) == "string" then p.dir else "right", after_action)
		end
	elseif act == "close_pane" then
		local pid = tonumber(p.pane_id)
		if pid then
			actions.close_pane(cx, pid, after_action)
		end
	elseif act == "move_session" then
		if type(p.skey) == "string" and type(p.stage) == "string" then
			state.move_session_to(p.skey, p.stage, tonumber(p.pos), snap, bots_snap)
			sync_views(cx, true)
		end
	elseif act == "toggle_visible" then
		state.toggle_visible(if type(p.visible) == "boolean" then p.visible else nil)
		apply_layout_css(nil)
		sync_views(cx, true)
	elseif act == "flip_side" then
		state.flip_side()
		apply_layout_css(nil)
		sync_views(cx, true)
	elseif act == "toggle_autohide" then
		state.toggle_auto_hide(if type(p.auto_hide) == "boolean" then p.auto_hide else nil)
		apply_layout_css(nil)
		sync_views(cx, true)
	elseif act == "set_width" then
		local w = tonumber(p.width_px)
		if w then
			state.set_width(w)
			apply_layout_css(nil)
			sync_views(cx, true)
		end
	elseif act == "resize_start" then
		resizing_active = true
		apply_layout_css(nil)
	elseif act == "resize_preview" then
		local w = tonumber(p.width_px)
		if w then
			resizing_active = true
			apply_layout_css(w)
		end
	elseif act == "resize_end" then
		resizing_active = false
		if p.cancel == true then
			apply_layout_css(nil)
		elseif p.collapse == true then
			local w = tonumber(p.width_px)
			if w then
				state.set_width(w)
			end
			state.toggle_auto_hide(true)
			apply_layout_css(nil)
			sync_views(cx, true)
		else
			local w = tonumber(p.width_px)
			if w then
				state.set_width(w)
			end
			apply_layout_css(nil)
			sync_views(cx, true)
		end
	elseif act == "toggle_fold_group" then
		if type(p.stage) == "string" then
			state.toggle_fold_group(p.stage)
			sync_views(cx, true)
		end
	elseif act == "toggle_fold_session" then
		if type(p.skey) == "string" then
			state.toggle_fold_session(p.skey)
			sync_views(cx, true)
		end
	elseif act == "toggle_fold_tab" then
		if p.tab_id ~= nil then
			state.toggle_fold_tab(p.tab_id)
			sync_views(cx, true)
		end
	elseif act == "toggle_mark_tab" then
		if p.tab_id ~= nil then
			state.toggle_mark_tab(p.tab_id)
			sync_views(cx, true)
		end
	elseif act == "toggle_stage_vis" then
		if type(p.stage) == "string" then
			state.toggle_stage_vis(p.stage)
			sync_views(cx, true)
		end
	elseif act == "toggle_badge_vis" then
		if type(p.field) == "string" then
			state.toggle_badge_vis(p.field)
			sync_views(cx, true)
		end
	elseif act == "toggle_hide_empty" then
		state.toggle_hide_empty()
		sync_views(cx, true)
	elseif act == "toggle_cmd_tabs" then
		state.toggle_show_cmd_tabs()
		sync_views(cx, true)
	elseif act == "cycle_bot_mode" then
		state.cycle_bot_session_mode()
		sync_views(cx, true)
	elseif act == "set_session_tone" then
		if type(p.tone) == "string" then
			state.set_session_tone(p.tone)
			sync_views(cx, true)
		end
	elseif act == "toggle_group_bots" then
		if type(p.stage) == "string" then
			state.toggle_group_bots_expanded(p.stage)
			sync_views(cx, true)
		end
	elseif act == "set_session_bot" then
		if type(p.skey) == "string" and type(p.is_bot) == "boolean" then
			state.set_session_bot_override(p.skey, p.is_bot, snap, bots_snap)
			sync_views(cx, true)
		end
	elseif act == "toggle_bots_tab" then
		state.toggle_show_bots_in_sidebar()
		sync_views(cx, true)
	elseif act == "set_sidebar_tab" then
		if type(p.tab) == "string" then
			state.set_sidebar_tab(p.tab)
			sync_views(cx, true)
		end
	elseif act == "set_overview_col_width" then
		local w = tonumber(p.width_px)
		if type(p.stage) == "string" and w then
			state.set_overview_col_width(p.stage, w)
			sync_views(cx, true)
		end
	elseif act == "set_overview_wait_width" then
		local w = tonumber(p.width_px)
		if w then
			state.set_overview_wait_width(w)
			sync_views(cx, true)
		end
	elseif act == "reset_overview_widths" then
		state.reset_overview_widths()
		sync_views(cx, true)
	elseif act == "toggle_fold_bot" then
		if type(p.bot_ref) == "string" then
			state.toggle_fold_bot(p.bot_ref, if type(p.folded) == "boolean" then p.folded else nil)
			sync_views(cx, true)
		end
	elseif act == "toggle_fold_bot_host" then
		if type(p.host_name) == "string" then
			state.toggle_fold_bot_host(p.host_name)
			sync_views(cx, true)
		end
	elseif act == "toggle_fold_bot_stage" then
		if type(p.stage) == "string" then
			state.toggle_fold_bot_stage(p.stage)
			sync_views(cx, true)
		end
	elseif act == "set_bots_group_by" then
		if type(p.mode) == "string" then
			state.set_bots_group_by(p.mode)
			sync_views(cx, true)
		end
	elseif act == "toggle_bots_hide_empty" then
		state.toggle_bots_hide_empty()
		sync_views(cx, true)
	elseif act == "set_all_bots_folded" then
		if type(p.bot_refs) == "table" then
			state.set_all_bots_folded(p.bot_refs, p.folded == true)
			sync_views(cx, true)
		end
	elseif act == "reorder_bot" then
		if type(p.bot_ref) == "string" and p.bot_ref ~= "" and tonumber(p.pos) ~= nil then
			local all_brefs: { string } = {}
			local cur_model = state.build_sidebar_model(snap, bots_snap)
			if cur_model.bots and type(cur_model.bots.bots) == "table" then
				for _, b in ipairs(cur_model.bots.bots) do
					local br = tostring(b.bot_ref or "")
					if br ~= "" then
						table.insert(all_brefs, br)
					end
				end
			end
			local scope_brefs = if type(p.scope_brefs) == "table" then p.scope_brefs else {}
			state.reorder_bot(p.bot_ref, tonumber(p.pos) or 1, scope_brefs, all_brefs)
			sync_views(cx, true)
		end
	elseif act == "bot_close_session" then
		actions.close_bot_session(cx, p, notify_bot_pane_closed, after_action)
		bot_bridge.send({ type = "bot_refresh" })
	elseif act == "bot_close_chat_tab" then
		actions.close_bot_chat_tab(cx, p, notify_bot_pane_closed, after_action)
		bot_bridge.send({ type = "bot_refresh" })
	elseif act == "select_bot" then
		if type(p.bot_ref) == "string" and p.bot_ref ~= "" then
			inspected_bot_ref = p.bot_ref
			if p.fetch_home == true then
				bot_bridge.send({ type = "bot_request_home_files", bot_ref = p.bot_ref })
			end
			if p.fetch_mail == true then
				bot_bridge.send({ type = "bot_request_mail", bot_ref = p.bot_ref, limit = 50 })
			end
			sync_views(cx, true)
		end
	elseif act == "bot_refresh" then
		bot_bridge.send({ type = "bot_refresh" })
	elseif act == "bot_refresh_catalog" then
		bot_bridge.send({ type = "bot_refresh_catalog" })
	elseif act == "bot_create" then
		bot_bridge.send({
			type = "bot_create",
			host = tostring(p.host or "local"),
			name = tostring(p.name or ""),
			slug = if type(p.slug) == "string" and p.slug ~= "" then p.slug else nil,
			purpose = tostring(p.purpose or ""),
			template = if type(p.template) == "string" and p.template ~= "" then p.template else nil,
			agent = if type(p.agent) == "string" and p.agent ~= "" then p.agent else nil,
			model = if type(p.model) == "string" and p.model ~= "" then p.model else nil,
			effort = if type(p.effort) == "string" and p.effort ~= "" then p.effort else nil,
			role = if type(p.role) == "string" and p.role ~= "" then p.role else "worker_bot",
			default_cwd = if type(p.default_cwd) == "string" and p.default_cwd ~= "" then p.default_cwd else nil,
		})
	elseif act == "open_files_dir" then
		actions.open_files_dir(cx, p, after_action)
	elseif act == "bot_update_settings" then
		if type(p.bot_ref) == "string" then
			local wdirs_arr: any = nil
			if type(p.working_dirs) == "table" then
				local cleaned = state.sanitize_working_dirs(p.working_dirs)
				wdirs_arr = tern.json.array({})
				for _, d in ipairs(cleaned) do
					table.insert(wdirs_arr, d)
				end
			end
			bot_bridge.send({
				type = "bot_update_settings",
				bot_ref = p.bot_ref,
				agent = if type(p.agent) == "string" and p.agent ~= "" then p.agent else nil,
				model = if type(p.model) == "string" then p.model else nil,
				effort = if type(p.effort) == "string" then p.effort else nil,
				automation_config = if type(p.automation_config) == "table" then p.automation_config else nil,
				working_dirs = wdirs_arr,
			})
		end
	elseif act == "bot_discover_working_dirs" then
		if type(p.bot_ref) == "string" and p.bot_ref ~= "" then
			bot_bridge.send({
				type = "bot_discover_working_dirs",
				bot_ref = p.bot_ref,
			})
		end
	elseif act == "bot_add_working_dir" then
		local bref = if type(p.bot_ref) == "string" then p.bot_ref else ""
		if bref ~= "" then
			cx:prompt({
				placeholder = "Đường dẫn thư mục (VD: D:\\Projects\\app hoặc /home/user/repo)…",
				icon = "folder",
				action = "Thêm",
			}):next(function(val, _err, pcx)
				if not pcx or type(val) ~= "string" then
					return
				end
				local trimmed = string.gsub(val, "^%s*(.-)%s*$", "%1")
				if trimmed == "" then
					return
				end
				local raw_wdirs: { string } = {}
				local bot_home_dir: string? = nil
				local snap = bot_bridge.get_last_snapshot()
				if type(snap) == "table" and type(snap.bots) == "table" then
					local want_low = string.lower(bref)
					for _, b in ipairs(snap.bots) do
						if type(b) == "table" then
							local ref = string.lower(tostring(b.host_name or "local") .. "/" .. tostring(b.slug or ""))
							if ref == want_low then
								if type(b.home_dir) == "string" and b.home_dir ~= "" then
									bot_home_dir = b.home_dir
								end
								if type(b.working_dirs) == "table" then
									for _, d in ipairs(b.working_dirs) do
										if type(d) == "string" and d ~= "" then
											table.insert(raw_wdirs, d)
										end
									end
								end
								break
							end
						end
					end
				end
				table.insert(raw_wdirs, trimmed)
				local wdirs_arr = tern.json.array({})
				for _, d in ipairs(state.sanitize_working_dirs(raw_wdirs, bot_home_dir)) do
					table.insert(wdirs_arr, d)
				end
				bot_bridge.send({
					type = "bot_update_settings",
					bot_ref = bref,
					working_dirs = wdirs_arr,
				})
				after_action(pcx)
			end)
		end
	elseif act == "bot_auto_defaults_update" then
		if type(p.config) == "table" then
			bot_bridge.send({
				type = "bot_auto_defaults_update",
				config = p.config,
			})
		end
	elseif act == "bot_toggle_pause" then
		if type(p.bot_ref) == "string" then
			bot_bridge.send({
				type = "bot_toggle_pause",
				bot_ref = p.bot_ref,
				paused = p.paused == true,
			})
		end
	elseif act == "bot_open_chat" then
		if type(p.bot_ref) == "string" then
			bot_bridge.send({
				type = "bot_open_chat",
				bot_ref = p.bot_ref,
				chat_id = if type(p.chat_id) == "string" and p.chat_id ~= "" then p.chat_id else nil,
				thread_key = if type(p.thread_key) == "string" and p.thread_key ~= "" then p.thread_key else nil,
				title = if type(p.title) == "string" and p.title ~= "" then p.title else nil,
				new_chat = p.new_chat == true,
				agent = if type(p.agent) == "string" and p.agent ~= "" then p.agent else nil,
			})
		end
	elseif act == "bot_promote_headless" then
		if type(p.bot_ref) == "string" and type(p.chat_id) == "string" and p.chat_id ~= "" then
			bot_bridge.send({
				type = "bot_promote_headless",
				bot_ref = p.bot_ref,
				chat_id = p.chat_id,
			})
		end
	elseif act == "bot_stop_headless" then
		if type(p.bot_ref) == "string" and type(p.chat_id) == "string" and p.chat_id ~= "" then
			bot_bridge.send({
				type = "bot_stop_headless",
				bot_ref = p.bot_ref,
				chat_id = p.chat_id,
			})
		end
	elseif act == "bot_open_worker" then
		bot_bridge.send({
			type = "bot_open_worker",
			host = tostring(p.host or "local"),
			session_name = if type(p.session_name) == "string" and p.session_name ~= "" then p.session_name else nil,
			pane_id = tonumber(p.pane_id),
		})
	elseif act == "bot_delete" then
		if type(p.bot_ref) == "string" then
			if inspected_bot_ref == p.bot_ref then
				inspected_bot_ref = nil
			end
			bot_bridge.send({
				type = "bot_delete",
				bot_ref = p.bot_ref,
				delete_folder = p.delete_folder == true,
			})
		end
	elseif act == "bot_request_home_files" then
		if type(p.bot_ref) == "string" and p.bot_ref ~= "" then
			inspected_bot_ref = p.bot_ref
			bot_bridge.send({
				type = "bot_request_home_files",
				bot_ref = p.bot_ref,
			})
		end
	elseif act == "bot_save_home_file" then
		if type(p.bot_ref) == "string" and type(p.file) == "string" then
			bot_bridge.send({
				type = "bot_save_home_file",
				bot_ref = p.bot_ref,
				file = p.file,
				content = tostring(p.content or ""),
			})
		end
	elseif act == "bot_request_mail" then
		if type(p.bot_ref) == "string" and p.bot_ref ~= "" then
			inspected_bot_ref = p.bot_ref
			bot_bridge.send({
				type = "bot_request_mail",
				bot_ref = p.bot_ref,
				limit = tonumber(p.limit) or 50,
			})
		end
	elseif act == "bot_wake_mail" then
		if type(p.bot_ref) == "string" and type(p.mail_id) == "string" then
			bot_bridge.send({
				type = "bot_wake_mail",
				bot_ref = p.bot_ref,
				mail_id = p.mail_id,
				wake_mode = if type(p.wake_mode) == "string" and p.wake_mode ~= "" then p.wake_mode else "auto",
			})
		end
	elseif act == "bot_ack_mail" then
		if type(p.bot_ref) == "string" and type(p.mail_id) == "string" then
			bot_bridge.send({
				type = "bot_ack_mail",
				bot_ref = p.bot_ref,
				mail_id = p.mail_id,
			})
		end
	elseif act == "bot_add_item" then
		if type(p.bot_ref) == "string" and type(p.title) == "string" then
			bot_bridge.send({
				type = "bot_add_item",
				bot_ref = p.bot_ref,
				title = p.title,
				description = if type(p.description) == "string" and p.description ~= "" then p.description else nil,
				done_means = if type(p.done_means) == "string" and p.done_means ~= "" then p.done_means else nil,
				dispatch = p.dispatch == true,
				wake_mode = if type(p.wake_mode) == "string" and p.wake_mode ~= "" then p.wake_mode else nil,
			})
		end
	elseif act == "bot_update_item_status" then
		if type(p.bot_ref) == "string" and tonumber(p.item_id) ~= nil and type(p.status) == "string" then
			bot_bridge.send({
				type = "bot_update_item_status",
				bot_ref = p.bot_ref,
				item_id = tonumber(p.item_id),
				status = p.status,
				reason = if type(p.reason) == "string" and p.reason ~= "" then p.reason else nil,
				force = p.force == true,
			})
		end
	elseif act == "bot_worker_stop" then
		if type(p.dispatch_id) == "string" then
			bot_bridge.send({
				type = "bot_worker_stop",
				host = tostring(p.host or "local"),
				dispatch_id = p.dispatch_id,
			})
		end
	elseif act == "bot_worker_release" then
		if type(p.dispatch_id) == "string" then
			bot_bridge.send({
				type = "bot_worker_release",
				host = tostring(p.host or "local"),
				dispatch_id = p.dispatch_id,
				force = p.force == true,
				delete_branch = p.delete_branch == true,
			})
		end
	elseif act == "copy_text" then
		if type(p.text) == "string" and p.text ~= "" then
			pcall(function()
				cx:copy(p.text)
			end)
			local lbl = if type(p.label) == "string" and p.label ~= "" then p.label else "Đã sao chép prompt"
			pcall(function()
				cx:toast("success", "Đã sao chép", lbl)
			end)
		end
	elseif act == "bot_auto_create" then
		if type(p.bot_ref) == "string" and type(p.name) == "string" then
			bot_bridge.send({
				type = "bot_auto_create",
				bot_ref = p.bot_ref,
				name = p.name,
				description = if type(p.description) == "string" then p.description else nil,
				trigger_kind = tostring(p.trigger_kind or "cron"),
				trigger_spec = if type(p.trigger_spec) == "table" then p.trigger_spec else {},
				prompt = tostring(p.prompt or ""),
				target_chat_mode = if type(p.target_chat_mode) == "string" then p.target_chat_mode else "home",
				exec_config = if type(p.exec_config) == "table" then p.exec_config else nil,
			})
		end
	elseif act == "bot_auto_update" then
		if type(p.bot_ref) == "string" and type(p.automation_id) == "string" then
			bot_bridge.send({
				type = "bot_auto_update",
				bot_ref = p.bot_ref,
				automation_id = p.automation_id,
				name = tostring(p.name or ""),
				description = if type(p.description) == "string" then p.description else nil,
				trigger_kind = tostring(p.trigger_kind or "cron"),
				trigger_spec = if type(p.trigger_spec) == "table" then p.trigger_spec else {},
				prompt = tostring(p.prompt or ""),
				target_chat_mode = if type(p.target_chat_mode) == "string" then p.target_chat_mode else "home",
				enabled = if type(p.enabled) == "boolean" then p.enabled else nil,
				exec_config = if type(p.exec_config) == "table" then p.exec_config else nil,
			})
		end
	elseif act == "bot_auto_toggle" then
		if type(p.bot_ref) == "string" and type(p.automation_id) == "string" then
			bot_bridge.send({
				type = "bot_auto_toggle",
				bot_ref = p.bot_ref,
				automation_id = p.automation_id,
				enabled = p.enabled == true,
			})
		end
	elseif act == "bot_auto_run_now" then
		if type(p.bot_ref) == "string" and type(p.automation_id) == "string" then
			bot_bridge.send({
				type = "bot_auto_run_now",
				bot_ref = p.bot_ref,
				automation_id = p.automation_id,
			})
		end
	elseif act == "bot_auto_delete" then
		if type(p.bot_ref) == "string" and type(p.automation_id) == "string" then
			bot_bridge.send({
				type = "bot_auto_delete",
				bot_ref = p.bot_ref,
				automation_id = p.automation_id,
			})
		end
	elseif act == "bot_group_create" then
		if type(p.name) == "string" and p.name ~= "" then
			local members_arr = tern.json.array({})
			if type(p.members) == "table" then
				for _, m in ipairs(p.members) do
					if type(m) == "string" and m ~= "" then
						table.insert(members_arr, m)
					end
				end
			end
			bot_bridge.send({
				type = "bot_group_create",
				name = p.name,
				members = members_arr,
			})
		end
	elseif act == "bot_group_post" then
		if type(p.group_id) == "string" and type(p.text) == "string" and p.text ~= "" then
			bot_bridge.send({
				type = "bot_group_post",
				group_id = p.group_id,
				from = tostring(p.from or "owner"),
				text = p.text,
			})
		end
	elseif act == "bot_group_delete" then
		if type(p.group_id) == "string" and p.group_id ~= "" then
			bot_bridge.send({
				type = "bot_group_delete",
				group_id = p.group_id,
			})
		end
	elseif act == "bot_connector_toggle" then
		if type(p.bot_ref) == "string" and type(p.connector_id) == "string" then
			bot_bridge.send({
				type = "bot_connector_toggle",
				bot_ref = p.bot_ref,
				connector_id = p.connector_id,
				enabled = p.enabled == true,
			})
		end
	elseif act == "bot_member_set_allowed" then
		if type(p.bot_ref) == "string" and type(p.member_id) == "string" then
			bot_bridge.send({
				type = "bot_member_set_allowed",
				bot_ref = p.bot_ref,
				member_id = p.member_id,
				allowed = p.allowed == true,
			})
		end
	elseif act == "bot_host_set_enabled" then
		if type(p.host_name) == "string" then
			bot_bridge.send({
				type = "bot_host_set_enabled",
				host_name = p.host_name,
				enabled = p.enabled == true,
			})
		end
	elseif act == "bot_host_update" then
		if type(p.host_name) == "string" then
			bot_bridge.send({
				type = "bot_host_update",
				host_name = p.host_name,
				force = p.force == true,
			})
		end
	elseif act == "bot_host_update_all" then
		bot_bridge.send({
			type = "bot_host_update_all",
			force = p.force == true,
		})
	elseif act == "refresh" then
		pcall(agy.refresh, cx)
		sync_views(cx, true)
	end
end

-- ---------------------------------------------------------------------------
-- Periodic sweeps (agy 2s/12s, tabless_working 30s)
-- ---------------------------------------------------------------------------
local last_agy_refresh_ms = 0

local function schedule_plan_tick()
	tern.timer(2000, function(cx: WindowCx?)
		if not cx or unloading then
			plan_sweep_started = false
			return
		end
		local now_ms = tern.now()
		if agy.should_refresh(last_agy_refresh_ms, now_ms) then
			pcall(agy.refresh, cx)
			last_agy_refresh_ms = tern.now()
		end
		if state.refresh_office_depts(os.time(), false) then
			schedule_push(cx)
		end
		if last_snap then
			local ok_cs, cur_s = pcall(function()
				return cx.sessions:current()
			end)
			local cur_sid = if ok_cs and cur_s and type(cur_s.id) == "number" then cur_s.id else nil
			local ok_f, cur_pid = pcall(function()
				return cx.session:focused()
			end)
			local focus_pid = if ok_f then cur_pid else nil
			if cur_sid ~= last_snap.focused_session or focus_pid ~= last_snap.focused_pane then
				schedule_push(cx)
			end
		end
		schedule_plan_tick()
	end)
end

local function schedule_tabless_tick()
	tern.timer(30000, function(cx: WindowCx?)
		if not cx or unloading then
			tabless_sweep_started = false
			return
		end
		if last_snap and state.sweep_tabless_working(last_snap, os.time()) then
			sync_views(cx, true)
		end
		ensure_main_popout_poll(cx)
		schedule_tabless_tick()
	end)
end

local function on_popout_ui_event(ev: { key: string, ev: string, value: string, [string]: any }, cx: WindowCx)
	if ev.key ~= "act" then
		return
	end
	local act = ev.ev
	local p = decode_payload(ev.value)
	if act == "popout_tab_changed" then
		if type(p.tab) == "string" and p.tab ~= "" then
			popout_tab = p.tab
		end
		if type(p.bot_ref) == "string" and p.bot_ref ~= "" then
			popout_bot_ref = p.bot_ref
		end
		if type(p.detail_tab) == "string" and p.detail_tab ~= "" then
			popout_detail_tab = p.detail_tab
		end
		popout.write_state(my_window_key, true, popout_tab, popout_bot_ref, popout_detail_tab, 0)
		return
	elseif act == "dock_popout" then
		docking_out = true
		popout.push_cmd("open_overview", {
			tab = if type(p.tab) == "string" then p.tab else popout_tab,
			bot_ref = if type(p.bot_ref) == "string" then p.bot_ref else popout_bot_ref,
			detail_tab = if type(p.detail_tab) == "string" then p.detail_tab else popout_detail_tab,
		})
		popout.write_state(my_window_key, false, popout_tab, popout_bot_ref, popout_detail_tab, 0)
		if popout_mounted then
			pcall(tern.ui.unmount, "popout")
			popout_mounted = false
		end
		-- 1) Close any hidden tabs in this detached window noninteractively (no-op once 0 tabs remain).
		for _ = 1, 8 do
			pcall(function()
				cx:action("close_tab")
			end)
		end
		-- 2) With 0 tabs open, cx:command("close_tab") hits guard::close_or_window(app, None)
		--    -> Target::Window -> closes this detached OS window cleanly.
		pcall(function()
			cx:command("close_tab")
		end)
		return
	elseif act == "close_overview" then
		-- Keep detached Kanban window open; use dock button or OS X to close.
		return
	elseif act == "copy_text" then
		if type(p.text) == "string" and p.text ~= "" then
			pcall(function()
				cx:copy(p.text)
			end)
			local lbl = if type(p.label) == "string" and p.label ~= "" then p.label else "Đã sao chép prompt"
			pcall(function()
				cx:toast("success", "Đã sao chép", lbl)
			end)
		end
		return
	end
	p.close_overview = nil
	popout.push_cmd(act, p)
end

local function schedule_popout_model_poll()
	if popout_poll_timer then
		popout_poll_timer:cancel()
	end
	popout_poll_timer = tern.timer(200, function(_tcx: WindowCx?)
		popout_poll_timer = nil
		if unloading or not popout_mode or not popout_mounted then
			return
		end
		local next_model, next_raw = popout.read_model_if_changed(popout_last_raw)
		if next_model then
			popout_last_raw = next_raw
			next_model.popout = true
			pcall(tern.ui.update, "popout", next_model)
		end
		schedule_popout_model_poll()
	end)
end

local function schedule_popout_heartbeat()
	if popout_hb_timer then
		popout_hb_timer:cancel()
	end
	popout_hb_timer = tern.timer(4000, function(_tcx: WindowCx?)
		popout_hb_timer = nil
		if unloading or not popout_mode then
			return
		end
		popout.write_state(my_window_key, true, popout_tab, popout_bot_ref, popout_detail_tab, 0)
		schedule_popout_heartbeat()
	end)
end

local function drain_popout_cmds(tcx: WindowCx)
	local cmds = popout.drain_cmds()
	if #cmds > 0 then
		for _, cmd in ipairs(cmds) do
			local payload = if type(cmd.payload) == "table" then cmd.payload else {}
			payload.close_overview = nil
			local ok_enc, enc = pcall(tern.json.encode, payload)
			if ok_enc and type(enc) == "string" then
				pcall(on_ui_event, { key = "act", ev = cmd.act, value = enc }, tcx)
			end
		end
		pcall(sync_views, tcx, true)
	end
end

schedule_main_popout_tick = function(delay_ms: number)
	if main_cmd_timer then
		main_cmd_timer:cancel()
	end
	main_cmd_timer = tern.timer(delay_ms, function(tcx: WindowCx?)
		main_cmd_timer = nil
		if unloading or popout_mode then
			return
		end
		local was_alive = popout_poll.known_alive
		local alive, st = popout.is_popout_alive(my_window_key)
		local decision = popout.poll_tick(popout_poll, alive, st, tern.now(), os.time())
		if tcx and decision.drain then
			drain_popout_cmds(tcx)
		end
		if decision.clear_cache then
			popout.clear_model_cache()
		end
		if tcx and popout_poll.known_alive and not was_alive then
			schedule_push(tcx)
		end
		if decision.poll_ms then
			schedule_main_popout_tick(decision.poll_ms)
		end
	end)
end

ensure_main_popout_poll = function(cx: WindowCx?)
	if main_cmd_timer then
		return
	end
	local alive, st = popout.is_popout_alive(my_window_key)
	local delay = popout.poll_boot(popout_poll, alive, st, os.time())
	if delay then
		schedule_main_popout_tick(delay)
		if cx and popout_poll.known_alive then
			schedule_push(cx)
		end
	end
end

local function boot(cx: WindowCx)
	if booted or unloading then
		return
	end
	booted = true
	my_window_key = safe_window_key(cx)
	local intent = popout.consume_intent(my_window_key)
	if intent then
		popout_mode = true
		docking_out = false
		popout_tab = if type(intent.tab) == "string" and intent.tab ~= "" then intent.tab else "kanban"
		popout_bot_ref = if type(intent.bot_ref) == "string" and intent.bot_ref ~= "" then intent.bot_ref else nil
		popout_detail_tab = if type(intent.detail_tab) == "string" and intent.detail_tab ~= "" then intent.detail_tab else nil
		popout.ensure_dirs()
		popout.write_state(my_window_key, true, popout_tab, popout_bot_ref, popout_detail_tab, 0)

		local initial_model, raw = popout.read_model_if_changed(nil)
		if initial_model then
			popout_last_raw = raw
		else
			initial_model = {
				groups = {},
				attention = {},
				bots = { available = false, hosts = {}, bots = {} },
				totals = {},
			}
		end
		initial_model.popout = true
		initial_model.initial_tab = popout_tab
		if popout_bot_ref then
			initial_model.initial_bot_ref = popout_bot_ref
		end
		if popout_detail_tab then
			initial_model.initial_detail_tab = popout_detail_tab
		end

		local ok_m = pcall(tern.ui.mount, "popout", {
			ui = "popout",
			slot = "sidebar.panel",
			model = initial_model,
			event = on_popout_ui_event,
			closed = function(reason: string, err: string?)
				popout_mounted = false
				if reason == "failed" then
					tern.log.warn("sidebar-app popout mount failed:", tostring(err))
				end
			end,
		})
		popout_mounted = ok_m
		pcall(tern.chrome.refresh)
		schedule_popout_model_poll()
		schedule_popout_heartbeat()
		return
	end

	actions.set_unloading(false)
	state.load(tern.plugin.data)
	agy.init(function(acx: WindowCx)
		schedule_push(acx)
	end)
	apply_layout_css(nil)
	bot_bridge.spawn(cx, function(bcx: WindowCx)
		schedule_push(bcx)
	end, function(dcx: WindowCx)
		schedule_push(dcx)
	end)
	pcall(agy.refresh, cx)
	last_agy_refresh_ms = tern.now()
	ensure_main_popout_poll(cx)
	sync_views(cx, true)
	if not plan_sweep_started then
		plan_sweep_started = true
		schedule_plan_tick()
	end
	if not tabless_sweep_started then
		tabless_sweep_started = true
		schedule_tabless_tick()
	end
end

-- ---------------------------------------------------------------------------
-- Tern Native Entry Points (Status, Widget, Tab Titles, Commands, Keys)
-- ---------------------------------------------------------------------------
tern.chrome.status(function(_pane: StatusPaneInfo): { StatusSegment }?
	if chrome_state.visible then
		return {
			{
				text = "Kanban: ON · " .. chrome_state.stage_label,
				icon = "kanban",
				tone = chrome_state.stage_tone,
				command = "plugin.sidebar-app.toggle",
			},
		}
	end
	return {
		{
			text = "Kanban: OFF",
			icon = "kanban",
			tone = "muted",
			command = "plugin.sidebar-app.toggle",
		},
	}
end)

tern.chrome.widget("kanban", {
	name = "Kanban (Native)",
	description = "Native app-wide sidebar stage & agent counts; click to toggle",
	icon = "kanban",
	styles = { "text" },
	render = function(_pane: StatusPaneInfo?): WidgetView?
		if not chrome_state.visible then
			return {
				text = "OFF",
				tone = "muted",
				command = "plugin.sidebar-app.toggle",
				title = "Kanban sidebar: bấm để hiện",
			}
		end
		return {
			text = chrome_state.stage_label
				.. " · "
				.. tostring(chrome_state.total_agents)
				.. " agent · "
				.. tostring(chrome_state.working)
				.. " chạy",
			tone = chrome_state.stage_tone,
			command = "plugin.sidebar-app.toggle",
			title = "Kanban sidebar: bấm để ẩn",
			card = if #widget_card_rows > 0 then widget_card_rows else nil,
		}
	end,
})

tern.on("widget_action", function(ev: WidgetActionEvent, cx: WindowCx): boolean?
	if popout_mode then
		return nil
	end
	if ev.widget ~= "kanban" or ev.act ~= "open" then
		return nil
	end
	local target = widget_card_targets[ev.row]
	if not target then
		return nil
	end
	actions.focus_session_tab_pane(cx, target.session_id, target.tab_id, target.pane_id, after_action)
	return true
end)

tern.chrome.tab_title(function(tab: TabInfo): string?
	local has_real_name = type(tab.name) == "string"
		and tab.name ~= ""
		and not state.is_placeholder_tab_name(tab.name)
	if has_real_name then
		return nil
	end
	local cached = snapshot.get_chrome_tab_title(tab.id)
	if cached ~= nil then
		return cached
	end
	if type(tab.name) == "string" and state.is_placeholder_tab_name(tab.name) then
		local fallback = agy.strip_leading_title_icon(tab.title or "")
		if fallback ~= "" and fallback ~= agy.SIDEBAR_TITLE and not state.is_placeholder_tab_name(fallback) then
			return fallback
		end
	end
	return nil
end)

tern.files.button({
	id = "toggle",
	title = "Toggle Kanban Sidebar (Ctrl+Alt+B)",
	icon = "kanban",
	run = function(_files: FilesInfo, cx: WindowCx)
		if popout_mode then
			return
		end
		state.toggle_visible()
		apply_layout_css(nil)
		sync_views(cx, true)
	end,
})

tern.command({
	id = "toggle",
	title = "Kanban Sidebar: Show / Hide Toggle",
	icon = "kanban",
	keys = { "ctrl+alt+b", "cmd+alt+b", "ctrl+alt+k", "cmd+alt+k" },
	run = function(cx: WindowCx)
		boot(cx)
		if popout_mode then
			return
		end
		state.toggle_visible()
		apply_layout_css(nil)
		sync_views(cx, true)
	end,
})

tern.command({
	id = "show",
	title = "Kanban Sidebar: Show",
	icon = "kanban",
	run = function(cx: WindowCx)
		boot(cx)
		if popout_mode then
			return
		end
		state.toggle_visible(true)
		apply_layout_css(nil)
		sync_views(cx, true)
	end,
})

tern.command({
	id = "hide",
	title = "Kanban Sidebar: Hide",
	icon = "kanban",
	run = function(cx: WindowCx)
		boot(cx)
		if popout_mode then
			return
		end
		state.toggle_visible(false)
		apply_layout_css(nil)
		sync_views(cx, true)
	end,
})

tern.command({
	id = "flip_side",
	title = "Kanban Sidebar: Switch Left / Right Side",
	icon = "kanban",
	run = function(cx: WindowCx)
		boot(cx)
		if popout_mode then
			return
		end
		state.flip_side()
		apply_layout_css(nil)
		sync_views(cx, true)
	end,
})

tern.command({
	id = "toggle_autohide",
	title = "Kanban Sidebar: Toggle Auto-Hide Drawer",
	icon = "kanban",
	run = function(cx: WindowCx)
		boot(cx)
		if popout_mode then
			return
		end
		state.toggle_auto_hide()
		apply_layout_css(nil)
		sync_views(cx, true)
	end,
})

tern.chrome.window_title(function(_win: WindowInfo): string?
	if popout_mode then
		return "Command Center · Kanban"
	end
	return nil
end)

tern.command({
	id = "overview",
	title = "Kanban Sidebar: Mở Tổng quan",
	icon = "eye",
	keys = { "ctrl+alt+o", "cmd+alt+o" },
	run = function(cx: WindowCx)
		boot(cx)
		if popout_mode then
			return
		end
		if overview_open then
			close_overview()
			sync_views(cx, true)
		else
			open_overview(cx, nil)
		end
	end,
})

tern.command({
	id = "popout",
	title = "Kanban Sidebar: Mở ở cửa sổ riêng",
	icon = "arrow-diag",
	keys = { "ctrl+alt+p", "cmd+alt+p" },
	run = function(cx: WindowCx)
		boot(cx)
		if popout_mode then
			return
		end
		open_popout(cx, nil)
	end,
})

pcall(function()
	tern.bind("ctrl+alt+b", "plugin.sidebar-app.toggle")
	tern.bind("cmd+alt+b", "plugin.sidebar-app.toggle")
	tern.bind("ctrl+alt+k", "plugin.sidebar-app.toggle")
	tern.bind("cmd+alt+k", "plugin.sidebar-app.toggle")
	tern.bind("ctrl+alt+o", "plugin.sidebar-app.overview")
	tern.bind("cmd+alt+o", "plugin.sidebar-app.overview")
	tern.bind("ctrl+alt+p", "plugin.sidebar-app.popout")
	tern.bind("cmd+alt+p", "plugin.sidebar-app.popout")
end)

-- ---------------------------------------------------------------------------
-- Events
-- ---------------------------------------------------------------------------
tern.on("window_start", function(cx: WindowCx)
	unloading = false
	boot(cx)
end)

tern.on("unload", function(_cx: WindowCx?)
	unloading = true
	booted = false
	if popout_poll_timer then
		popout_poll_timer:cancel()
		popout_poll_timer = nil
	end
	if popout_hb_timer then
		popout_hb_timer:cancel()
		popout_hb_timer = nil
	end
	if main_cmd_timer then
		main_cmd_timer:cancel()
		main_cmd_timer = nil
	end
	popout_poll = popout.new_poll_state()
	last_agy_refresh_ms = 0
	popout.clear_model_cache()
	if popout_mode then
		local grace = if docking_out then 0 else 5
		popout.write_state(my_window_key, false, popout_tab, popout_bot_ref, popout_detail_tab, grace)
		if popout_mounted then
			pcall(tern.ui.unmount, "popout")
			popout_mounted = false
		end
		popout_mode = false
		return
	end
	plan_sweep_started = false
	tabless_sweep_started = false
	resizing_active = false
	if push_timer then
		push_timer:cancel()
		push_timer = nil
	end
	actions.set_unloading(true)
	agy.cleanup()
	bot_bridge.stop()
	close_overview()
	if sidebar_mounted then
		pcall(tern.ui.unmount, "sidebar")
		sidebar_mounted = false
	end
	shell_css.clear()
end)

tern.on("focus", function(ev: FocusEvent, cx: WindowCx)
	if popout_mode then
		return
	end
	if not snapshot.on_focus(ev, cx) then
		return
	end
	agy.schedule_refresh(cx)
	schedule_push(cx)
end)

tern.on("agent_state", function(ev: AgentStateEvent, cx: WindowCx)
	if popout_mode then
		return
	end
	if type(ev) == "table" and type(ev.pane) == "number" then
		bot_bridge.send({ type = "tern_event", event = "agent_state", pane_id = ev.pane, state = ev.new })
		snapshot.on_agent_state(ev, cx)
		agy.schedule_refresh(cx)
	end
	schedule_push(cx)
end)

tern.on("agent_finished", function(ev: AgentFinishedEvent, cx: WindowCx)
	if popout_mode then
		return
	end
	if type(ev) == "table" and type(ev.pane) == "number" then
		bot_bridge.send({ type = "tern_event", event = "agent_finished", pane_id = ev.pane, result = ev.result })
		snapshot.on_agent_finished(ev, cx)
		agy.schedule_refresh(cx)
	end
	schedule_push(cx)
end)

for _, ev_name in ipairs({
	"pane_created",
	"pane_closed",
	"tab_created",
	"tab_closed",
	"command_started",
	"command_finished",
	"title",
	"cwd",
	"session_ended",
	"float_moved",
}) do
	tern.on(ev_name, function(ev: any, cx: WindowCx)
		if popout_mode then
			return
		end
		if ev_name == "pane_closed" and type(ev) == "table" and type(ev.pane) == "number" then
			bot_bridge.send({ type = "tern_event", event = "pane_closed", pane_id = ev.pane })
			bot_bridge.on_pane_closed(ev.pane)
			agy.on_pane_closed(ev.pane)
		elseif ev_name == "command_finished" and type(ev) == "table" and type(ev.pane) == "number" then
			bot_bridge.send({ type = "tern_event", event = "command_finished", pane_id = ev.pane, status = ev.status })
			if agy.on_command_finished(ev.pane) then
				agy.schedule_refresh(cx)
			end
		elseif ev_name == "pane_created" or ev_name == "command_started" or ev_name == "title" then
			agy.schedule_refresh(cx)
		end
		schedule_push(cx)
	end)
end

-- Initial timer for hot-reloads after window already started
tern.timer(30, function(cx: WindowCx?)
	if cx and not unloading then
		boot(cx)
	end
end)
