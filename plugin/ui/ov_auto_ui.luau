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

function M.render_global_defaults(kit: any, parent: any, bdata: any, st: any, redraw: (any) -> ())
	local catalog = bdata.agent_catalog or {}
	local card = kit.el(parent, "auto_defs", "div", { class = "ov-card-panel" })
	local head = kit.el(card, "h", "div", { class = "ov-panel-h" })
	local tg = kit.el(head, "tg", "button", {
		class = "ov-panel-tg",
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
	kit.el(tg, "cv", "span", { class = "ov-ico-sm", icon = if st.auto_defs_open then "chev" else "chev-r" })
	kit.el(tg, "i", "span", { class = "ov-ico-sm", icon = "gear" })
	kit.el(tg, "t", "span", { class = "ov-panel-t", text = "Mặc định Automation toàn cục" })

	local ref = kit.el(head, "cat", "button", {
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

	if not st.auto_defs_open then
		return
	end
	if not st.auto_defs_draft then
		st.auto_defs_draft = shared.clone_exec_config(bdata.automation_defaults)
	end
	local draft = st.auto_defs_draft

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

function M.render_card(kit: any, parent: any, a: any, show_bot: boolean, now_sec: number?, on_edit: (any) -> ())
	local aid = tostring(a.id or "")
	local bref = tostring(a.bot_ref or "")
	local cpart = "auto_" .. string.gsub(aid, "[^%w_%-]", "_")
	local ckey = parent.key .. "/" .. cpart

	local card = kit.el(parent, cpart, "div", {
		class = if a.enabled then "ov-auto-card" else "ov-auto-card off",
		on = {
			confirm = function(u, ev)
				if ev.value == "confirm" then
					shared.send(u, "bot_auto_delete", { bot_ref = bref, automation_id = aid })
				end
			end,
		},
	})

	local top = kit.el(card, "top", "div", { class = "ov-auto-top" })
	local info = kit.el(top, "info", "div", { class = "ov-auto-info" })
	kit.el(info, "nm", "span", { class = "ov-auto-nm", text = tostring(a.name or "Automation") })
	kit.el(info, "k", "span", { class = "ov-badge run", text = tostring(a.trigger_kind or "cron") })
	kit.el(info, "sp", "span", { class = "ov-badge total", text = cron.format_trigger_display(a.trigger_kind, a.trigger_spec) })
	if cron.is_cron_kind(a.trigger_kind) then
		kit.el(info, "raw", "span", { class = "ov-code-chip", text = cron.extract_spec_input(a.trigger_kind, a.trigger_spec) })
	end
	if show_bot then
		kit.el(info, "bot", "span", { class = "ov-host", text = tostring(a.bot_name or bref) })
	end

	local acts = kit.el(top, "acts", "div", { class = "ov-auto-acts" })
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
		on = { click = on_edit },
	})
	kit.el(ed_b, "i", "span", { class = "ov-ico-sm", icon = "pen" })

	kit.el(acts, "tg", "button", {
		class = if a.enabled then "ov-switch on" else "ov-switch",
		title = if a.enabled then "Tắt automation" else "Bật automation",
		on = {
			click = function(u)
				shared.send(u, "bot_auto_toggle", { bot_ref = bref, automation_id = aid, enabled = not a.enabled })
			end,
		},
	})

	local del_b = kit.el(acts, "del", "button", {
		class = "ov-ibtn-sm bad",
		title = "Xóa automation",
		on = {
			click = function(u)
				u.confirm(ckey, {
					title = "Xóa automation \"" .. tostring(a.name) .. "\"?",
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

	if type(a.prompt) == "string" and a.prompt ~= "" then
		kit.el(card, "pr", "div", { class = "ov-auto-prompt", text = a.prompt })
	end

	local meta = kit.el(card, "meta", "div", { class = "ov-auto-meta" })
	if a.next_run_at and a.next_run_at > 0 and a.enabled then
		kit.el(meta, "nxt", "span", { text = "Chạy kế: " .. shared.format_rel_time(a.next_run_at, now_sec) })
	end
	if a.last_run_at and a.last_run_at > 0 then
		local ls = tostring(a.last_status or "")
		kit.el(meta, "lst", "span", { text = "Gần nhất: " .. shared.format_rel_time(a.last_run_at, now_sec) .. (if ls ~= "" then (" (" .. ls .. ")") else "") })
	end
	if type(a.last_summary) == "string" and a.last_summary ~= "" then
		kit.el(meta, "sum", "span", { class = "ov-auto-sum", text = a.last_summary })
	end
end

return M
