--!strict
-- [ui.overview] Shared Automations UI: profile picker (Agent/Model/Effort/Swarm),
-- Global Defaults card, unified Create/Edit form with ov_cron, and Automation cards.

local shared = require("ui_shared")
local cron = require("ov_cron")

local M = {}

local function find_catalog_entry(catalog: { any }, agent: string?): any?
	local target = string.lower(shared.trim(agent or ""))
	if target == "" then
		return nil
	end
	for _, entry in ipairs(catalog or {}) do
		if type(entry) == "table" and string.lower(tostring(entry.agent or "")) == target then
			return entry
		end
	end
	return nil
end

function M.render_profile_picker(
	kit: any,
	parent: any,
	key: string,
	title: string,
	profile: any,
	catalog: { any },
	allow_inherit: boolean,
	on_change: (any) -> ()
)
	local box = kit.el(parent, key, "div", { class = "ov-prof" })
	kit.el(box, "t", "div", { class = "ov-prof-t", text = title })

	local arow = kit.el(box, "ag", "div", { class = "ov-chip-row" })
	kit.el(arow, "lbl", "span", { class = "ov-lbl-sm", text = "Agent:" })
	if allow_inherit then
		kit.el(arow, "inh", "button", {
			class = if not profile.agent or profile.agent == "" then "ov-chip on" else "ov-chip",
			text = "Mặc định",
			on = {
				click = function(u)
					profile.agent = nil
					profile.model = nil
					profile.effort = nil
					on_change(u)
				end,
			},
		})
	end
	for _, ag in ipairs(shared.BOT_AGENTS) do
		local active = (string.lower(tostring(profile.agent or "")) == ag)
		local b = kit.el(arow, ag, "button", {
			class = if active then "ov-chip on ic" else "ov-chip ic",
			on = {
				click = function(u)
					if not active then
						profile.agent = ag
						profile.model = nil
						profile.effort = nil
					end
					on_change(u)
				end,
			},
		})
		kit.el(b, "i", "span", { class = "ov-ico-sm", icon = shared.safe_icon(shared.agent_icon(ag), "app-omp") })
		kit.el(b, "l", "span", { text = ag })
	end

	local entry = find_catalog_entry(catalog, profile.agent)
	local models = if entry and type(entry.models) == "table" then entry.models else {}
	if #models > 0 then
		local mrow = kit.el(box, "md", "div", { class = "ov-chip-row" })
		kit.el(mrow, "lbl", "span", { class = "ov-lbl-sm", text = "Model:" })
		kit.el(mrow, "def", "button", {
			class = if not profile.model or profile.model == "" then "ov-chip on" else "ov-chip",
			text = "Mặc định",
			on = {
				click = function(u)
					profile.model = nil
					on_change(u)
				end,
			},
		})
		for mi, m in ipairs(models) do
			if mi > 10 then
				break
			end
			local mid = tostring(m.id or "")
			local active = (profile.model == mid)
			kit.el(mrow, "m" .. tostring(mi), "button", {
				class = if active then "ov-chip on" else "ov-chip",
				text = tostring(m.label or mid),
				title = mid,
				on = {
					click = function(u)
						profile.model = mid
						on_change(u)
					end,
				},
			})
		end
	end

	local m_in = kit.el(box, "m_in", "input", {
		class = "ov-input",
		placeholder = "Model tùy chỉnh (để trống = mặc định)…",
		value = tostring(profile.model or ""),
		debounce = 80,
		on = {
			input = function(_u, ev)
				local v = shared.trim(ev.value or "")
				profile.model = if v ~= "" then v else nil
			end,
		},
	})
	local _ = m_in

	local efforts = if entry and type(entry.default_efforts) == "table" and #entry.default_efforts > 0
		then entry.default_efforts
		else { "low", "medium", "high", "xhigh" }
	local erow = kit.el(box, "ef", "div", { class = "ov-chip-row" })
	kit.el(erow, "lbl", "span", { class = "ov-lbl-sm", text = "Effort:" })
	kit.el(erow, "auto", "button", {
		class = if not profile.effort or profile.effort == "" then "ov-chip on" else "ov-chip",
		text = "auto",
		on = {
			click = function(u)
				profile.effort = nil
				on_change(u)
			end,
		},
	})
	local seen_ef: { [string]: boolean } = { ["auto"] = true }
	local ef_idx = 0
	for _, ef in ipairs(efforts) do
		local es = shared.trim(tostring(ef or ""))
		local low = string.lower(es)
		if es ~= "" and not seen_ef[low] then
			seen_ef[low] = true
			ef_idx += 1
			kit.el(erow, "e_" .. tostring(ef_idx), "button", {
				class = if profile.effort == es then "ov-chip on" else "ov-chip",
				text = es,
				on = {
					click = function(u)
						profile.effort = es
						on_change(u)
					end,
				},
			})
		end
	end
end

local function profile_has_any(p: any): boolean
	if type(p) ~= "table" then
		return false
	end
	return (shared.trim(p.agent) ~= "") or (shared.trim(p.model) ~= "") or (shared.trim(p.effort) ~= "")
end

local function format_profile_short(p: any): string
	if type(p) ~= "table" then
		return ""
	end
	local parts: { string } = {}
	local a = shared.trim(p.agent)
	local m = shared.trim(p.model)
	local e = shared.trim(p.effort)
	if a ~= "" then
		table.insert(parts, a)
	end
	if m ~= "" then
		table.insert(parts, m)
	end
	if e ~= "" then
		table.insert(parts, e)
	end
	return table.concat(parts, " / ")
end

local function utf8_char_count(s: string): number
	local ok, n = pcall(utf8.len, s)
	if ok and type(n) == "number" then
		return n
	end
	return #s
end

function M.has_exec_override(a: any): boolean
	local ec = if type(a) == "table" then a.exec_config else nil
	if type(ec) ~= "table" then
		return false
	end
	if profile_has_any(ec.coordinator) or profile_has_any(ec.worker) then
		return true
	end
	if type(ec.swarm_enabled) == "boolean" then
		return true
	end
	local op = ec.omp_persistent
	if type(op) == "table" then
		if
			type(op.enabled) == "boolean"
			or op.max_rounds ~= nil
			or op.max_minutes ~= nil
			or op.max_agents ~= nil
			or shared.trim(op.verify_cmd) ~= ""
		then
			return true
		end
	end
	return false
end

function M.sort_automations(list: { any }): { any }
	local out: { any } = {}
	for _, a in ipairs(list or {}) do
		table.insert(out, a)
	end
	table.sort(out, function(a, b)
		local ea = (a.enabled == true)
		local eb = (b.enabled == true)
		if ea ~= eb then
			return ea
		end
		local sa = tostring(a.last_status or "")
		local sb = tostring(b.last_status or "")
		local ra = if sa == "running" then 0 elseif sa == "failed" then 1 else 2
		local rb = if sb == "running" then 0 elseif sb == "failed" then 1 else 2
		if ra ~= rb then
			return ra < rb
		end
		if ea then
			local na = if type(a.next_run_at) == "number" and a.next_run_at > 0 then a.next_run_at else 1e18
			local nb = if type(b.next_run_at) == "number" and b.next_run_at > 0 then b.next_run_at else 1e18
			if na ~= nb then
				return na < nb
			end
		end
		local nma = string.lower(tostring(a.name or ""))
		local nmb = string.lower(tostring(b.name or ""))
		if nma ~= nmb then
			return nma < nmb
		end
		return tostring(a.id or "") < tostring(b.id or "")
	end)
	return out
end

function M.render_global_defaults_panel(kit: any, parent: any, bdata: any, st: any, redraw: (any) -> ())
	if not st.auto_defs_open then
		return
	end
	local catalog = bdata.agent_catalog or {}
	if not st.auto_defs_draft then
		st.auto_defs_draft = shared.clone_exec_config(bdata.automation_defaults)
	end
	local draft = st.auto_defs_draft

	local card = kit.el(parent, "auto_defs", "div", { class = "ov-card-panel" })
	local head = kit.el(card, "h", "div", { class = "ov-panel-h" })
	local tl = kit.el(head, "tl", "div", { class = "ov-head-l" })
	kit.el(tl, "i", "span", { class = "ov-ico-sm", icon = "gear" })
	kit.el(tl, "t", "span", { class = "ov-panel-t", text = "Mặc định Automation toàn cục" })

	local hr = kit.el(head, "hr", "div", { class = "ov-pane-acts" })
	local ref = kit.el(hr, "cat", "button", {
		class = "ov-pill-btn sm",
		title = "Làm mới danh sách model từ host",
		on = {
			click = function(u)
				shared.send(u, "bot_refresh_catalog", {})
			end,
		},
	})
	kit.el(ref, "i", "span", { class = "ov-ico-sm", icon = "refresh" })
	kit.el(ref, "t", "span", { text = "Catalog" })
	local cls = kit.el(hr, "x", "button", {
		class = "ov-ibtn-sm",
		title = "Đóng",
		on = {
			click = function(u)
				st.auto_defs_open = false
				redraw(u)
			end,
		},
	})
	kit.el(cls, "i", "span", { class = "ov-ico-sm", icon = "x" })

	M.render_profile_picker(kit, card, "coord", "Coordinator mặc định", draft.coordinator, catalog, true, redraw)
	M.render_profile_picker(kit, card, "worker", "Worker mặc định", draft.worker, catalog, true, redraw)

	local srow = kit.el(card, "sw", "div", { class = "ov-chip-row" })
	kit.el(srow, "lbl", "span", { class = "ov-lbl-sm", text = "Swarm:" })
	for _, opt in ipairs({ { id = "on", lbl = "Bật", val = true }, { id = "off", lbl = "Tắt", val = false } }) do
		kit.el(srow, opt.id, "button", {
			class = if draft.swarm_enabled == opt.val then "ov-chip on" else "ov-chip",
			text = opt.lbl,
			on = {
				click = function(u)
					draft.swarm_enabled = opt.val
					redraw(u)
				end,
			},
		})
	end

	-- [omp-persistent]
	M.render_omp_persistent_fields(kit, card, "def_omp_p", draft, draft.coordinator.agent, true, redraw)

	local foot = kit.el(card, "foot", "div", { class = "ov-form-foot" })
	kit.el(foot, "cancel", "button", {
		class = "ov-pill-btn sm",
		text = "Hủy",
		on = {
			click = function(u)
				st.auto_defs_open = false
				redraw(u)
			end,
		},
	})
	kit.el(foot, "save", "button", {
		class = "ov-primary-btn",
		text = "Lưu mặc định",
		on = {
			click = function(u)
				shared.send(u, "bot_auto_defaults_update", { config = shared.clean_exec_config(draft) })
				st.auto_defs_open = false
				redraw(u)
			end,
		},
	})
end

function M.new_form_state(bot_ref: string?)
	local p = cron.default_picker()
	p.mode = "daily"
	return {
		mode = "create",
		automation_id = nil :: string?,
		bot_ref = bot_ref or "",
		name = "",
		description = "",
		kind = "cron",
		spec = cron.build_cron_expr(p) or "0 9 * * *",
		picker = p,
		prompt = "",
		chat_mode = "home",
		exec_open = false,
		exec_config = shared.default_exec_config(),
		err = nil :: string?,
	}
end

function M.edit_form_state(a: any)
	local kind = tostring(a.trigger_kind or "cron")
	local spec = cron.extract_spec_input(kind, a.trigger_spec)
	return {
		mode = "edit",
		automation_id = tostring(a.id or ""),
		bot_ref = tostring(a.bot_ref or ""),
		name = tostring(a.name or ""),
		description = tostring(a.description or ""),
		kind = kind,
		spec = spec,
		picker = if cron.is_cron_kind(kind) then cron.parse_cron_expr(spec) else cron.default_picker(),
		prompt = tostring(a.prompt or ""),
		chat_mode = if a.target_chat_mode == "new" then "new" else "home",
		exec_open = false,
		exec_config = shared.clone_exec_config(a.exec_config),
		err = nil :: string?,
	}
end

function M.render_form(kit: any, parent: any, bdata: any, form: any, fixed_bot_ref: string?, redraw: (any) -> (), on_close: (any) -> ())
	local bots = bdata.bots or {}
	local catalog = bdata.agent_catalog or {}
	if fixed_bot_ref and fixed_bot_ref ~= "" then
		form.bot_ref = fixed_bot_ref
	elseif form.bot_ref == "" and #bots > 0 then
		form.bot_ref = tostring(bots[1].bot_ref or "")
	end

	local box = kit.el(parent, "auto_form", "div", { class = "ov-form-card" })
	local head = kit.el(box, "h", "div", { class = "ov-panel-h" })
	kit.el(head, "t", "span", {
		class = "ov-panel-t accent",
		text = if form.mode == "edit" then "SỬA AUTOMATION" else "TẠO AUTOMATION MỚI",
	})
	local cls = kit.el(head, "x", "button", {
		class = "ov-ibtn-sm",
		title = "Đóng",
		on = { click = on_close },
	})
	kit.el(cls, "i", "span", { class = "ov-ico-sm", icon = "x" })
	kit.el(box, "nm_l", "div", { class = "ov-lbl-sm", text = "Tên & Bot" })

	kit.el(box, "nm", "input", {
		class = "ov-input",
		placeholder = "Tên automation (vd: Kiểm tra PR mỗi sáng)…",
		value = form.name or "",
		on = {
			input = function(_u, ev)
				form.name = ev.value or ""
				form.err = nil
			end,
		},
	})

	kit.el(box, "desc_l", "div", { class = "ov-lbl-sm", text = "Mô tả ngắn (tùy chọn)" })
	kit.el(box, "desc", "input", {
		class = "ov-input",
		placeholder = "Tóm tắt 1 dòng automation này làm gì (để trống sẽ tự lấy từ prompt)…",
		value = form.description or "",
		on = {
			input = function(_u, ev)
				form.description = ev.value or ""
			end,
		},
	})

	if not fixed_bot_ref and #bots > 0 then
		local brow = kit.el(box, "bots", "div", { class = "ov-chip-row" })
		for bi, b in ipairs(bots) do
			local br = tostring(b.bot_ref or "")
			kit.el(brow, "b_" .. tostring(bi), "button", {
				class = if form.bot_ref == br then "ov-chip on" else "ov-chip",
				text = tostring(b.name or br),
				on = {
					click = function(u)
						form.bot_ref = br
						redraw(u)
					end,
				},
			})
		end
	end

	-- Trigger kinds
	kit.el(box, "kl", "div", { class = "ov-lbl-sm", text = "Loại kích hoạt" })
	local krow = kit.el(box, "kinds", "div", { class = "ov-chip-row" })
	for _, tk in ipairs(cron.TRIGGER_KINDS) do
		kit.el(krow, tk.id, "button", {
			class = if form.kind == tk.id then "ov-chip on" else "ov-chip",
			text = tk.label,
			on = {
				click = function(u)
					local was_cron = cron.is_cron_kind(form.kind)
					local now_cron = cron.is_cron_kind(tk.id)
					form.kind = tk.id
					if was_cron ~= now_cron or shared.trim(form.spec) == "" then
						form.spec = cron.default_spec_for_kind(tk.id)
						if now_cron then
							form.picker = cron.parse_cron_expr(form.spec)
						end
					end
					form.err = nil
					redraw(u)
				end,
			},
		})
	end

	if cron.is_cron_kind(form.kind) then
		cron.render_picker(kit, box, form.picker, function(u)
			local expr = cron.build_cron_expr(form.picker)
			if expr then
				form.spec = expr
			end
			form.err = nil
			redraw(u)
		end)
	end

	local spec_lbl, spec_ph = cron.spec_meta(form.kind)
	kit.el(box, "sl", "div", { class = "ov-lbl-sm", text = spec_lbl })
	kit.el(box, "spec", "input", {
		class = "ov-input mono",
		placeholder = spec_ph,
		value = form.spec or "",
		on = {
			input = function(_u, ev)
				form.spec = ev.value or ""
				if cron.is_cron_kind(form.kind) then
					form.picker = cron.parse_cron_expr(form.spec)
				end
				form.err = nil
			end,
		},
	})
	if cron.is_cron_kind(form.kind) then
		local desc = cron.describe_cron_human(form.spec)
		if desc then
			kit.el(box, "cdesc", "div", { class = "ov-cron-preview", text = "Lịch: " .. desc })
		end
	end

	-- Target chat mode
	local crow = kit.el(box, "cm", "div", { class = "ov-chip-row" })
	kit.el(crow, "lbl", "span", { class = "ov-lbl-sm", text = "Phiên chat:" })
	kit.el(crow, "home", "button", {
		class = if form.chat_mode ~= "new" then "ov-chip on" else "ov-chip",
		text = "Home chat",
		on = {
			click = function(u)
				form.chat_mode = "home"
				redraw(u)
			end,
		},
	})
	kit.el(crow, "new", "button", {
		class = if form.chat_mode == "new" then "ov-chip on" else "ov-chip",
		text = "Chat mới mỗi lần",
		on = {
			click = function(u)
				form.chat_mode = "new"
				redraw(u)
			end,
		},
	})

	kit.el(box, "pl", "div", { class = "ov-lbl-sm", text = "Prompt thực thi" })
	kit.el(box, "prompt", "textarea", {
		class = "ov-textarea",
		placeholder = "Nội dung giao cho bot khi kích hoạt…",
		value = form.prompt or "",
		on = {
			input = function(_u, ev)
				form.prompt = ev.value or ""
				form.err = nil
			end,
		},
	})

	-- Optional execution override
	local ex_tg = kit.el(box, "extg", "button", {
		class = "ov-link-btn",
		text = (if form.exec_open then "▾ " else "▸ ") .. "Ghi đè Agent / Model / Swarm cho automation này",
		on = {
			click = function(u)
				form.exec_open = not form.exec_open
				redraw(u)
			end,
		},
	})
	local _ = ex_tg
	if form.exec_open then
		M.render_profile_picker(kit, box, "ex_c", "Coordinator", form.exec_config.coordinator, catalog, true, redraw)
		M.render_profile_picker(kit, box, "ex_w", "Worker", form.exec_config.worker, catalog, true, redraw)
		local swr = kit.el(box, "ex_sw", "div", { class = "ov-chip-row" })
		kit.el(swr, "l", "span", { class = "ov-lbl-sm", text = "Swarm:" })
		for _, o in ipairs({ { id = "inh", lbl = "Mặc định", val = nil }, { id = "on", lbl = "Bật", val = true }, { id = "off", lbl = "Tắt", val = false } }) do
			kit.el(swr, o.id, "button", {
				class = if form.exec_config.swarm_enabled == o.val then "ov-chip on" else "ov-chip",
				text = o.lbl,
				on = {
					click = function(u)
						form.exec_config.swarm_enabled = o.val
						redraw(u)
					end,
				},
			})
		end
		-- [omp-persistent]
		M.render_omp_persistent_fields(kit, box, "ex_omp_p", form.exec_config, form.exec_config.coordinator.agent, true, redraw)
	end

	if type(form.err) == "string" and form.err ~= "" then
		kit.el(box, "err", "div", { class = "ov-form-err", text = form.err })
	end

	local foot = kit.el(box, "foot", "div", { class = "ov-form-foot" })
	kit.el(foot, "cancel", "button", { class = "ov-pill-btn sm", text = "Hủy", on = { click = on_close } })
	kit.el(foot, "save", "button", {
		class = "ov-primary-btn",
		text = if form.mode == "edit" then "Lưu thay đổi" else "Tạo Automation",
		on = {
			click = function(u)
				local nm = shared.trim(form.name)
				local pr = shared.trim(form.prompt)
				if form.bot_ref == "" then
					form.err = "Chưa chọn bot."
					redraw(u)
					return
				end
				if nm == "" then
					form.err = "Vui lòng nhập tên automation."
					redraw(u)
					return
				end
				if pr == "" then
					form.err = "Vui lòng nhập prompt."
					redraw(u)
					return
				end
				local payload = {
					bot_ref = form.bot_ref,
					name = nm,
					description = shared.trim(form.description),
					trigger_kind = form.kind,
					trigger_spec = cron.build_trigger_spec(form.kind, form.spec),
					prompt = pr,
					target_chat_mode = form.chat_mode,
					exec_config = shared.clean_exec_config(form.exec_config),
				}
				if form.mode == "edit" and form.automation_id then
					payload.automation_id = form.automation_id
					shared.send(u, "bot_auto_update", payload)
				else
					shared.send(u, "bot_auto_create", payload)
				end
				on_close(u)
			end,
		},
	})
end

-- [omp-persistent:start]
function M.render_omp_persistent_fields(
	kit: any,
	parent: any,
	key_prefix: string,
	exec_cfg: { [string]: any },
	effective_agent: string?,
	allow_inherit: boolean,
	redraw: (any) -> ()
)
	local ag = string.lower(shared.trim(effective_agent))
	if ag ~= "" and ag ~= "omp" then
		return
	end
	local p = if type(exec_cfg.omp_persistent) == "table" then exec_cfg.omp_persistent else {}
	local function ensure_p(): { [string]: any }
		if type(exec_cfg.omp_persistent) ~= "table" then
			exec_cfg.omp_persistent = {}
		end
		return exec_cfg.omp_persistent
	end

	local row = kit.el(parent, key_prefix .. "_row", "div", { class = "ov-chip-row" })
	kit.el(row, "lbl", "span", { class = "ov-lbl-sm", text = "OMP Persistent:" })
	local opts = if allow_inherit
		then { { id = "inh", lbl = "Mặc định", val = nil }, { id = "on", lbl = "Bật", val = true }, { id = "off", lbl = "Tắt", val = false } }
		else { { id = "on", lbl = "Bật", val = true }, { id = "off", lbl = "Tắt", val = false } }
	for _, o in ipairs(opts) do
		kit.el(row, o.id, "button", {
			class = if p.enabled == o.val then "ov-chip on" else "ov-chip",
			text = o.lbl,
			on = {
				click = function(u)
					ensure_p().enabled = o.val
					redraw(u)
				end,
			},
		})
	end

	if p.enabled == true then
		local grid = kit.el(parent, key_prefix .. "_cfg", "div", { class = "ov-chip-row" })
		kit.el(grid, "rl", "span", { class = "ov-lbl-sm", text = "Rounds:" })
		kit.el(grid, "ri", "input", {
			class = "ov-input mono",
			placeholder = "50",
			value = if p.max_rounds ~= nil then tostring(p.max_rounds) else "",
			on = {
				input = function(_u, ev)
					local n = tonumber(shared.trim(ev.value))
					ensure_p().max_rounds = if n and n >= 1 then math.floor(n) else nil
				end,
			},
		})
		kit.el(grid, "ml", "span", { class = "ov-lbl-sm", text = "Phút:" })
		kit.el(grid, "mi", "input", {
			class = "ov-input mono",
			placeholder = "120",
			value = if p.max_minutes ~= nil then tostring(p.max_minutes) else "",
			on = {
				input = function(_u, ev)
					local n = tonumber(shared.trim(ev.value))
					ensure_p().max_minutes = if n and n >= 1 then math.floor(n) else nil
				end,
			},
		})
		kit.el(grid, "al", "span", { class = "ov-lbl-sm", text = "Agents:" })
		kit.el(grid, "ai", "input", {
			class = "ov-input mono",
			placeholder = "0",
			value = if p.max_agents ~= nil then tostring(p.max_agents) else "",
			on = {
				input = function(_u, ev)
					local n = tonumber(shared.trim(ev.value))
					ensure_p().max_agents = if n and n >= 0 then math.floor(n) else nil
				end,
			},
		})
		kit.el(parent, key_prefix .. "_vl", "div", { class = "ov-lbl-sm", text = "Verify cmd (khóa cho operator, exit 0 mới cho xong)" })
		kit.el(parent, key_prefix .. "_vi", "input", {
			class = "ov-input mono",
			placeholder = "cargo test",
			value = if type(p.verify_cmd) == "string" then p.verify_cmd else "",
			on = {
				input = function(_u, ev)
					local v = shared.trim(ev.value)
					ensure_p().verify_cmd = if v ~= "" then v else nil
				end,
			},
		})
	end
end
-- [omp-persistent:end]

function M.render_card(
	kit: any,
	parent: any,
	a: any,
	opts: {
		show_bot: boolean?,
		show_host: boolean?,
		now_sec: number?,
		prompt_active: boolean?,
		on_view_prompt: (any) -> (),
		on_edit: (any) -> (),
	}
)
	local aid = tostring(a.id or "")
	local bref = tostring(a.bot_ref or "")
	local cpart = "auto_" .. string.gsub(aid, "[^%w_%-]", "_")
	local ckey = parent.key .. "/" .. cpart

	local ls = tostring(a.last_status or "")
	local is_enabled = (a.enabled == true)
	local state_cls = if ls == "running"
		then "run"
		elseif ls == "failed" then "err"
		elseif not is_enabled then "off"
		else "ok"
	local row_cls = "ov-arow " .. state_cls .. (if opts.prompt_active then " active" else "")

	local row = kit.el(parent, cpart, "div", {
		class = row_cls,
		on = {
			confirm = function(u, ev)
				if ev.value == "confirm" then
					shared.send(u, "bot_auto_delete", { bot_ref = bref, automation_id = aid })
				end
			end,
		},
	})

	local dot_cls = if ls == "running"
		then "ov-dot st-working pulse"
		elseif ls == "failed" then "ov-arow-dot err"
		elseif not is_enabled then "ov-dot st-none"
		else "ov-dot st-read"
	local dot_tip = if ls == "running"
		then "Đang chạy"
		elseif ls == "failed" then "Lần chạy gần nhất lỗi"
		elseif not is_enabled then "Đang tắt"
		else "Đang bật"
	kit.el(row, "dot", "span", { class = dot_cls, title = dot_tip })

	local main = kit.el(row, "main", "div", { class = "ov-arow-main" })
	local top = kit.el(main, "top", "div", { class = "ov-arow-top" })
	local nm_str = tostring(a.name or "Automation")
	kit.el(top, "nm", "span", { class = "ov-arow-nm", text = nm_str, title = nm_str })

	if opts.show_bot then
		local bname = tostring(a.bot_name or bref)
		local host = string.match(bref, "^([^/]+)/") or ""
		local blbl = if opts.show_host and host ~= "" then (host .. " · " .. bname) else bname
		kit.el(top, "bot", "span", { class = "ov-arow-bot", text = blbl, title = bref })
	end

	local kind = tostring(a.trigger_kind or "cron")
	local raw_spec = cron.extract_spec_input(kind, a.trigger_spec)
	local chat_lbl = if a.target_chat_mode == "new" then "Chat mới" else "Home chat"
	local sched_tip = kind .. " · " .. raw_spec .. " · " .. chat_lbl
	local sched = kit.el(top, "sp", "span", { class = "ov-arow-sched", title = sched_tip })
	kit.el(sched, "i", "span", { class = "ov-ico-sm", icon = if kind == "tern_event" then "bolt" else "clock" })
	kit.el(sched, "t", "span", { text = cron.format_trigger_display(kind, a.trigger_spec) })

	local now_sec = opts.now_sec
	local distinct_sum = shared.distinct_auto_summary(a)
	if ls == "running" then
		kit.el(top, "st", "span", { class = "ov-badge run", text = "Đang chạy" })
	elseif ls == "failed" then
		local lrel = if a.last_run_at and a.last_run_at > 0 then shared.format_rel_time(a.last_run_at, now_sec) else ""
		kit.el(top, "st", "span", {
			class = "ov-badge bad",
			text = if lrel ~= "" then ("Lỗi · " .. lrel) else "Lỗi",
			title = distinct_sum or "Lần chạy gần nhất thất bại",
		})
	elseif is_enabled and a.next_run_at and a.next_run_at > 0 then
		local nrel = shared.format_rel_time(a.next_run_at, now_sec)
		local ltip = if a.last_run_at and a.last_run_at > 0
			then ("Gần nhất: " .. shared.format_rel_time(a.last_run_at, now_sec) .. (if ls ~= "" then (" (" .. ls .. ")") else ""))
			else "Chưa chạy lần nào"
		kit.el(top, "st", "span", { class = "ov-arow-stat", text = "Kế: " .. nrel, title = ltip })
	elseif not is_enabled then
		local ltip = if a.last_run_at and a.last_run_at > 0
			then ("Gần nhất: " .. shared.format_rel_time(a.last_run_at, now_sec) .. (if ls ~= "" then (" (" .. ls .. ")") else ""))
			else nil
		kit.el(top, "st", "span", { class = "ov-arow-stat off", text = "Đã tắt", title = ltip })
	end

	local desc = shared.automation_short_desc(a, 130)
	local desc_txt = if desc ~= "" then desc else "Không có mô tả"
	kit.el(main, "desc", "div", {
		class = if desc ~= "" then "ov-arow-desc" else "ov-arow-desc muted",
		text = desc_txt,
		title = desc_txt,
	})

	local acts = kit.el(row, "acts", "div", { class = "ov-arow-acts" })
	local pr_b = kit.el(acts, "pr", "button", {
		class = if opts.prompt_active then "ov-ibtn-sm prompt on" else "ov-ibtn-sm prompt",
		title = "Xem prompt thực thi",
		on = { click = opts.on_view_prompt },
	})
	kit.el(pr_b, "i", "span", { class = "ov-ico-sm", icon = "file-code" })

	local run_b = kit.el(acts, "run", "button", {
		class = "ov-ibtn-sm",
		title = "Chạy ngay",
		on = {
			click = function(u)
				shared.send(u, "bot_auto_run_now", { bot_ref = bref, automation_id = aid })
			end,
		},
	})
	kit.el(run_b, "i", "span", { class = "ov-ico-sm", icon = "play" })

	local ed_b = kit.el(acts, "ed", "button", {
		class = "ov-ibtn-sm",
		title = "Sửa",
		on = { click = opts.on_edit },
	})
	kit.el(ed_b, "i", "span", { class = "ov-ico-sm", icon = "pen" })

	kit.el(acts, "tg", "button", {
		class = if is_enabled then "ov-switch on" else "ov-switch",
		title = if is_enabled then "Tắt automation" else "Bật automation",
		on = {
			click = function(u)
				shared.send(u, "bot_auto_toggle", { bot_ref = bref, automation_id = aid, enabled = not is_enabled })
			end,
		},
	})

	local del_b = kit.el(acts, "del", "button", {
		class = "ov-ibtn-sm bad",
		title = "Xóa automation",
		on = {
			click = function(u)
				u.confirm(ckey, {
					title = "Xóa automation \"" .. nm_str .. "\"?",
					message = "Lịch tự động này sẽ bị xóa vĩnh viễn.",
					confirm = "Xóa",
					cancel = "Hủy",
					destructive = true,
					default = "cancel",
				})
			end,
		},
	})
	kit.el(del_b, "i", "span", { class = "ov-ico-sm", icon = "trash" })
end

function M.render_prompt_modal(kit: any, parent: any, bdata: any, st: any, now_sec: number?, redraw: (any) -> ())
	local target_id = st.auto_prompt_id
	if not target_id or target_id == "" then
		return
	end
	local a: any = nil
	for _, item in ipairs(bdata.automations or {}) do
		if tostring(item.id or "") == target_id then
			a = item
			break
		end
	end
	if not a then
		st.auto_prompt_id = nil
		return
	end

	local aid = tostring(a.id or "")
	local bref = tostring(a.bot_ref or "")
	local nm_str = tostring(a.name or "Automation")
	local kind = tostring(a.trigger_kind or "cron")
	local raw_spec = cron.extract_spec_input(kind, a.trigger_spec)
	local ls = tostring(a.last_status or "")
	local prompt = tostring(a.prompt or "")
	local explicit_desc = shared.trim(a.description)
	local distinct_sum = shared.distinct_auto_summary(a)

	local backdrop_key = ""
	local bd = kit.el(parent, "prompt_bd", "div", {
		class = "ov-prompt-backdrop",
		on = {
			click = function(u, ev)
				if ev.target == backdrop_key then
					st.auto_prompt_id = nil
					redraw(u)
				end
			end,
		},
	})
	backdrop_key = bd.key

	local dlg = kit.el(bd, "dlg", "div", { class = "ov-prompt-dialog" })

	-- Header
	local head = kit.el(dlg, "h", "div", { class = "ov-prompt-head" })
	local hl = kit.el(head, "l", "div", { class = "ov-head-l" })
	kit.el(hl, "ico", "span", { class = "ov-brand-ico", icon = "file-code" })
	kit.el(hl, "nm", "span", { class = "ov-prompt-title", text = nm_str, title = nm_str })
	kit.el(hl, "bot", "span", { class = "ov-arow-bot", text = bref })
	kit.el(hl, "en", "span", {
		class = if a.enabled then "ov-badge ok" else "ov-badge total",
		text = if a.enabled then "Đang bật" else "Đã tắt",
	})
	if ls == "failed" then
		kit.el(hl, "err_b", "span", { class = "ov-badge bad", text = "Lỗi" })
	elseif ls == "running" then
		kit.el(hl, "run_b", "span", { class = "ov-badge run", text = "Đang chạy" })
	end
	local cls = kit.el(head, "x", "button", {
		class = "ov-ibtn-sm",
		title = "Đóng (Esc)",
		on = {
			click = function(u)
				st.auto_prompt_id = nil
				redraw(u)
			end,
		},
	})
	kit.el(cls, "i", "span", { class = "ov-ico-sm", icon = "x" })

	-- Explicit description (if set)
	if explicit_desc ~= "" then
		kit.el(dlg, "desc", "div", { class = "ov-prompt-desc", text = explicit_desc })
	end

	-- Technical metadata strip
	local meta = kit.el(dlg, "meta", "div", { class = "ov-prompt-meta" })
	kit.el(meta, "k", "span", { class = "ov-badge run", text = kind })
	kit.el(meta, "sp", "span", { class = "ov-badge total", text = cron.format_trigger_display(kind, a.trigger_spec) })
	kit.el(meta, "raw", "span", { class = "ov-code-chip", text = raw_spec })
	kit.el(meta, "cm", "span", {
		class = "ov-code-chip",
		text = if a.target_chat_mode == "new" then "Chat mới mỗi lần" else "Home chat",
	})
	if a.next_run_at and a.next_run_at > 0 and a.enabled then
		kit.el(meta, "nxt", "span", { class = "ov-muted-xs", text = "Kế: " .. shared.format_rel_time(a.next_run_at, now_sec) })
	end
	if a.last_run_at and a.last_run_at > 0 then
		kit.el(meta, "lst", "span", {
			class = "ov-muted-xs",
			text = "Gần nhất: " .. shared.format_rel_time(a.last_run_at, now_sec) .. (if ls ~= "" then (" (" .. ls .. ")") else ""),
		})
	end
	if M.has_exec_override(a) then
		local ec = a.exec_config
		local ov_parts: { string } = {}
		local cs = format_profile_short(ec.coordinator)
		if cs ~= "" then
			table.insert(ov_parts, "Coord: " .. cs)
		end
		local ws = format_profile_short(ec.worker)
		if ws ~= "" then
			table.insert(ov_parts, "Worker: " .. ws)
		end
		if type(ec.swarm_enabled) == "boolean" then
			table.insert(ov_parts, "Swarm: " .. (if ec.swarm_enabled then "bật" else "tắt"))
		end
		if type(ec.omp_persistent) == "table" and ec.omp_persistent.enabled == true then
			table.insert(ov_parts, "OMP Persistent")
		end
		if #ov_parts > 0 then
			kit.el(meta, "ov", "span", { class = "ov-code-chip", text = table.concat(ov_parts, " · ") })
		end
	end

	-- Distinct summary / error box
	if distinct_sum then
		local is_err = (ls == "failed")
		local sbox = kit.el(dlg, "sbox", "div", { class = if is_err then "ov-prompt-err" else "ov-prompt-note" })
		kit.el(sbox, "i", "span", { class = "ov-ico-sm", icon = if is_err then "warn" else "note" })
		kit.el(sbox, "t", "span", { text = distinct_sum })
	end

	-- Full execution prompt box
	local pbox = kit.el(dlg, "pbox", "div", { class = "ov-prompt-box" })
	local pbh = kit.el(pbox, "ph", "div", { class = "ov-prompt-box-h" })
	local pbl = kit.el(pbh, "l", "div", { class = "ov-head-l" })
	kit.el(pbl, "t", "span", { class = "ov-lbl-xs", text = "PROMPT THỰC THI" })
	kit.el(pbl, "c", "span", { class = "ov-badge total", text = tostring(utf8_char_count(prompt)) .. " ký tự" })
	if prompt ~= "" then
		local cp = kit.el(pbh, "cp", "button", {
			class = "ov-pill-btn sm",
			title = "Sao chép toàn bộ prompt",
			on = {
				click = function(u)
					shared.send(u, "copy_text", { text = prompt, label = nm_str })
				end,
			},
		})
		kit.el(cp, "i", "span", { class = "ov-ico-sm", icon = "files" })
		kit.el(cp, "t", "span", { text = "Sao chép" })
	end
	kit.el(pbox, "pre", "div", {
		class = "ov-prompt-pre",
		text = if prompt ~= "" then prompt else "(Không có nội dung prompt)",
	})

	-- Footer actions
	local foot = kit.el(dlg, "foot", "div", { class = "ov-prompt-foot" })
	local run_b = kit.el(foot, "run", "button", {
		class = "ov-pill-btn sm",
		on = {
			click = function(u)
				shared.send(u, "bot_auto_run_now", { bot_ref = bref, automation_id = aid })
			end,
		},
	})
	kit.el(run_b, "i", "span", { class = "ov-ico-sm", icon = "play" })
	kit.el(run_b, "t", "span", { text = "Chạy ngay" })

	local ed_b = kit.el(foot, "ed", "button", {
		class = "ov-pill-btn sm",
		on = {
			click = function(u)
				st.auto_prompt_id = nil
				if st.tab == "bots" then
					st.bot_auto_form = M.edit_form_state(a)
				else
					st.ag_auto_form = M.edit_form_state(a)
				end
				redraw(u)
			end,
		},
	})
	kit.el(ed_b, "i", "span", { class = "ov-ico-sm", icon = "pen" })
	kit.el(ed_b, "t", "span", { text = "Sửa" })

	kit.el(foot, "close", "button", {
		class = "ov-primary-btn",
		text = "Đóng",
		on = {
			click = function(u)
				st.auto_prompt_id = nil
				redraw(u)
			end,
		},
	})
end

return M
