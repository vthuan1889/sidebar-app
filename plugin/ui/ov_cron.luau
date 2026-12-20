--!strict
-- [ui.overview] Pure Luau visual Cron Builder & trigger spec codec (all 6 trigger kinds).

local M = {}

M.TRIGGER_KINDS = {
	{ id = "cron", label = "Cron" },
	{ id = "interval", label = "Lặp lại" },
	{ id = "once", label = "Một lần" },
	{ id = "tern_event", label = "Sự kiện" },
	{ id = "look_around", label = "Tự quét" },
	{ id = "memory_upkeep", label = "Memory" },
}

M.CRON_MODES = {
	{ id = "every_minutes", label = "Mỗi phút" },
	{ id = "hourly", label = "Mỗi giờ" },
	{ id = "daily", label = "Hằng ngày" },
	{ id = "weekly", label = "Hằng tuần" },
	{ id = "monthly", label = "Hằng tháng" },
	{ id = "custom", label = "Tùy chỉnh" },
}

local WEEKDAYS = {
	{ idx = 2, label = "T2", cron = 1 },
	{ idx = 3, label = "T3", cron = 2 },
	{ idx = 4, label = "T4", cron = 3 },
	{ idx = 5, label = "T5", cron = 4 },
	{ idx = 6, label = "T6", cron = 5 },
	{ idx = 7, label = "T7", cron = 6 },
	{ idx = 1, label = "CN", cron = 0 },
}

function M.default_picker()
	return {
		mode = "daily",
		every_minutes = 15,
		every_hours = 1,
		hour = 9,
		minute = 0,
		day_of_month = 1,
		weekdays = { false, true, true, true, true, true, false }, -- Lua 1=Sun .. 7=Sat
	}
end

function M.is_cron_kind(kind: string?): boolean
	return kind == "cron" or kind == "memory_upkeep"
end

function M.default_spec_for_kind(kind: string?): string
	if kind == "cron" then
		return "*/15 * * * *"
	elseif kind == "memory_upkeep" then
		return "15 3 * * *"
	elseif kind == "interval" or kind == "look_around" then
		return "15m"
	elseif kind == "once" then
		return "30m"
	end
	return "agent_finished"
end

function M.spec_meta(kind: string?): (string, string)
	if kind == "cron" or kind == "memory_upkeep" then
		return "Biểu thức Cron (5 trường)", "vd: */15 * * * * hoặc 0 9 * * *"
	elseif kind == "interval" or kind == "look_around" then
		return "Chu kỳ lặp lại", "vd: 15m, 2h, 30s…"
	elseif kind == "once" then
		return "Thời gian chạy một lần", "vd: 30m, 2h hoặc at:<unix_ms>…"
	end
	return "Tên sự kiện Tern", "vd: agent_finished, command_finished, *…"
end

function M.extract_spec_input(kind: string?, spec: any): string
	if type(spec) ~= "table" then
		return M.default_spec_for_kind(kind)
	end
	if kind == "cron" or kind == "memory_upkeep" then
		if type(spec.expr) == "string" and spec.expr ~= "" then
			return spec.expr
		end
	elseif kind == "interval" or kind == "look_around" then
		if type(spec.every) == "string" and spec.every ~= "" then
			return spec.every
		end
	elseif kind == "once" then
		if type(spec["in"]) == "string" and spec["in"] ~= "" then
			return spec["in"]
		elseif type(spec.at_ms) == "number" then
			return "at:" .. tostring(math.floor(spec.at_ms))
		end
	else
		if type(spec.event) == "string" and spec.event ~= "" then
			return spec.event
		end
	end
	return M.default_spec_for_kind(kind)
end

function M.build_trigger_spec(kind: string?, spec_txt: string?): { [string]: any }
	local t = string.gsub(tostring(spec_txt or ""), "^%s*(.-)%s*$", "%1")
	if kind == "cron" then
		return { expr = if t ~= "" then t else "0 * * * *" }
	elseif kind == "memory_upkeep" then
		return { expr = if t ~= "" then t else "15 3 * * *" }
	elseif kind == "interval" or kind == "look_around" then
		return { every = if t ~= "" then t else "15m" }
	elseif kind == "once" then
		local at_s = string.match(t, "^at:%s*(%d+)$")
		if at_s then
			return { at_ms = tonumber(at_s) }
		end
		local num = tonumber(t)
		if num and num >= 1000000000000 then
			return { at_ms = math.floor(num) }
		end
		return { ["in"] = if t ~= "" then t else "30m" }
	end
	return { event = if t ~= "" then t else "agent_finished" }
end

local function parse_dow(spec: string): { boolean }?
	local trimmed = string.gsub(spec, "^%s*(.-)%s*$", "%1")
	if trimmed == "" or trimmed == "*" then
		return nil
	end
	local days = { false, false, false, false, false, false, false }
	local any = false
	for part in string.gmatch(trimmed, "[^,]+") do
		local a_s, b_s = string.match(part, "^%s*(%d+)%s*%-%s*(%d+)%s*$")
		if a_s and b_s then
			local a, b = tonumber(a_s), tonumber(b_s)
			if not a or not b or a > 7 or b > 7 or a > b then
				return nil
			end
			for d = a, b do
				local idx = (if d == 7 then 0 else d) + 1
				days[idx] = true
				any = true
			end
		else
			local d_s = string.match(part, "^%s*(%d+)%s*$")
			local d = if d_s then tonumber(d_s) else nil
			if not d or d > 7 then
				return nil
			end
			local idx = (if d == 7 then 0 else d) + 1
			days[idx] = true
			any = true
		end
	end
	return if any then days else nil
end

local function format_dow(days: { boolean }): string
	local all_on = true
	local indices: { number } = {}
	for i = 1, 7 do
		if days[i] then
			table.insert(indices, i - 1)
		else
			all_on = false
		end
	end
	if all_on then
		return "0-6"
	end
	if #indices == 0 then
		return "1-5"
	end
	local parts: { string } = {}
	local i = 1
	while i <= #indices do
		local s = indices[i]
		local e = s
		while i + 1 <= #indices and indices[i + 1] == e + 1 do
			i += 1
			e = indices[i]
		end
		if e - s >= 2 then
			table.insert(parts, tostring(s) .. "-" .. tostring(e))
		elseif e > s then
			table.insert(parts, tostring(s))
			table.insert(parts, tostring(e))
		else
			table.insert(parts, tostring(s))
		end
		i += 1
	end
	return table.concat(parts, ",")
end

local function parse_int_range(s: string, lo: number, hi: number): number?
	if not string.match(s, "^%d+$") then
		return nil
	end
	local n = tonumber(s)
	if n and n >= lo and n <= hi then
		return n
	end
	return nil
end

function M.parse_cron_expr(expr: string?): { [string]: any }
	local st = M.default_picker()
	local fields: { string } = {}
	for w in string.gmatch(tostring(expr or ""), "%S+") do
		table.insert(fields, w)
	end
	if #fields ~= 5 or fields[4] ~= "*" then
		st.mode = "custom"
		return st
	end
	local min_s, hr_s, dom_s, dow_s = fields[1], fields[2], fields[3], fields[5]

	if hr_s == "*" and dom_s == "*" and dow_s == "*" then
		if min_s == "*" then
			st.mode = "every_minutes"
			st.every_minutes = 1
			return st
		end
		local step_s = string.match(min_s, "^%*/(%d+)$")
		local step = if step_s then tonumber(step_s) else nil
		if step and step >= 1 and step <= 59 then
			st.mode = "every_minutes"
			st.every_minutes = step
			return st
		end
	end

	local m = parse_int_range(min_s, 0, 59)
	if m ~= nil then
		if dom_s == "*" and dow_s == "*" then
			if hr_s == "*" then
				st.mode = "hourly"
				st.every_hours = 1
				st.minute = m
				return st
			end
			local hs = string.match(hr_s, "^%*/(%d+)$")
			local h_step = if hs then tonumber(hs) else nil
			if h_step and h_step >= 1 and h_step <= 23 then
				st.mode = "hourly"
				st.every_hours = h_step
				st.minute = m
				return st
			end
			local h = parse_int_range(hr_s, 0, 23)
			if h ~= nil then
				st.mode = "daily"
				st.hour = h
				st.minute = m
				return st
			end
		elseif dom_s == "*" and dow_s ~= "*" then
			local h = parse_int_range(hr_s, 0, 23)
			local days = parse_dow(dow_s)
			if h ~= nil and days ~= nil then
				st.mode = "weekly"
				st.hour = h
				st.minute = m
				st.weekdays = days
				return st
			end
		elseif dow_s == "*" and dom_s ~= "*" then
			local h = parse_int_range(hr_s, 0, 23)
			local d = parse_int_range(dom_s, 1, 31)
			if h ~= nil and d ~= nil then
				st.mode = "monthly"
				st.hour = h
				st.minute = m
				st.day_of_month = d
				return st
			end
		end
	end

	st.mode = "custom"
	return st
end

function M.build_cron_expr(p: any): string?
	local mode = p.mode or "daily"
	if mode == "every_minutes" then
		local n = math.clamp(math.floor(p.every_minutes or 15), 1, 59)
		return if n <= 1 then "* * * * *" else ("*/" .. tostring(n) .. " * * * *")
	elseif mode == "hourly" then
		local h = math.clamp(math.floor(p.every_hours or 1), 1, 23)
		local m = math.clamp(math.floor(p.minute or 0), 0, 59)
		return if h <= 1 then string.format("%d * * * *", m) else string.format("%d */%d * * *", m, h)
	elseif mode == "daily" then
		local h = math.clamp(math.floor(p.hour or 9), 0, 23)
		local m = math.clamp(math.floor(p.minute or 0), 0, 59)
		return string.format("%d %d * * *", m, h)
	elseif mode == "weekly" then
		local h = math.clamp(math.floor(p.hour or 9), 0, 23)
		local m = math.clamp(math.floor(p.minute or 0), 0, 59)
		return string.format("%d %d * * %s", m, h, format_dow(p.weekdays or { false, true, true, true, true, true, false }))
	elseif mode == "monthly" then
		local d = math.clamp(math.floor(p.day_of_month or 1), 1, 31)
		local h = math.clamp(math.floor(p.hour or 9), 0, 23)
		local m = math.clamp(math.floor(p.minute or 0), 0, 59)
		return string.format("%d %d %d * *", m, h, d)
	end
	return nil
end

local function days_match(a: { boolean }, b: { boolean }): boolean
	for i = 1, 7 do
		if (a[i] == true) ~= (b[i] == true) then
			return false
		end
	end
	return true
end

function M.describe_cron_human(expr: string?): string?
	local p = M.parse_cron_expr(expr)
	if p.mode == "every_minutes" then
		return if p.every_minutes <= 1 then "Mỗi phút" else ("Mỗi " .. tostring(p.every_minutes) .. " phút")
	elseif p.mode == "hourly" then
		if p.every_hours <= 1 then
			return string.format("Mỗi giờ vào phút :%02d", p.minute)
		end
		return string.format("Mỗi %d giờ vào phút :%02d", p.every_hours, p.minute)
	elseif p.mode == "daily" then
		return string.format("Hằng ngày %02d:%02d", p.hour, p.minute)
	elseif p.mode == "weekly" then
		local mf = { false, true, true, true, true, true, false }
		local we = { true, false, false, false, false, false, true }
		local all = { true, true, true, true, true, true, true }
		local dlbl = ""
		if days_match(p.weekdays, mf) then
			dlbl = "Thứ 2–6"
		elseif days_match(p.weekdays, we) then
			dlbl = "Cuối tuần"
		elseif days_match(p.weekdays, all) then
			dlbl = "Cả tuần"
		else
			local parts: { string } = {}
			for _, w in ipairs(WEEKDAYS) do
				if p.weekdays[w.idx] then
					table.insert(parts, w.label)
				end
			end
			dlbl = table.concat(parts, ", ")
		end
		return string.format("%s %02d:%02d", dlbl, p.hour, p.minute)
	elseif p.mode == "monthly" then
		return string.format("Ngày %d hằng tháng %02d:%02d", p.day_of_month, p.hour, p.minute)
	end
	return nil
end

function M.format_trigger_display(kind: string?, spec: any): string
	if M.is_cron_kind(kind) then
		local expr = M.extract_spec_input(kind, spec)
		return M.describe_cron_human(expr) or expr
	elseif kind == "interval" or kind == "look_around" then
		return "mỗi " .. M.extract_spec_input(kind, spec)
	elseif kind == "once" then
		return "1 lần: " .. M.extract_spec_input(kind, spec)
	end
	return "sự kiện: " .. M.extract_spec_input(kind, spec)
end

local function stepper(kit: any, parent: any, key: string, lbl: string, val_str: string, on_dec: (any) -> (), on_inc: (any) -> ())
	local grp = kit.el(parent, key, "div", { class = "ov-cron-step" })
	kit.el(grp, "l", "span", { class = "ov-lbl-sm", text = lbl })
	kit.el(grp, "d", "button", { class = "ov-step-btn", text = "−", on = { click = on_dec } })
	kit.el(grp, "v", "span", { class = "ov-step-val", text = val_str })
	kit.el(grp, "i", "button", { class = "ov-step-btn", text = "+", on = { click = on_inc } })
end

function M.render_picker(kit: any, parent: any, p: any, on_change: (any) -> ())
	local box = kit.el(parent, "cron_pk", "div", { class = "ov-cron" })

	local mrow = kit.el(box, "modes", "div", { class = "ov-chip-row" })
	kit.el(mrow, "lbl", "span", { class = "ov-lbl-sm", text = "Kiểu lịch:" })
	for _, m in ipairs(M.CRON_MODES) do
		kit.el(mrow, m.id, "button", {
			class = if p.mode == m.id then "ov-chip on" else "ov-chip",
			text = m.label,
			on = {
				click = function(u)
					p.mode = m.id
					on_change(u)
				end,
			},
		})
	end

	local function render_time_row(pk: any)
		local trow = kit.el(pk, "time", "div", { class = "ov-cron-row" })
		stepper(kit, trow, "hr", "Giờ:", string.format("%02d", p.hour or 9), function(u)
			p.hour = ((p.hour or 9) + 23) % 24
			on_change(u)
		end, function(u)
			p.hour = ((p.hour or 9) + 1) % 24
			on_change(u)
		end)
		stepper(kit, trow, "mn", "Phút:", string.format("%02d", p.minute or 0), function(u)
			p.minute = ((p.minute or 0) + 55) % 60
			on_change(u)
		end, function(u)
			p.minute = ((p.minute or 0) + 5) % 60
			on_change(u)
		end)
		local qrow = kit.el(pk, "qtime", "div", { class = "ov-chip-row" })
		for _, hr in ipairs({ 0, 6, 8, 9, 12, 14, 18, 21 }) do
			kit.el(qrow, "h" .. tostring(hr), "button", {
				class = if (p.hour == hr and p.minute == 0) then "ov-chip on" else "ov-chip",
				text = string.format("%02d:00", hr),
				on = {
					click = function(u)
						p.hour = hr
						p.minute = 0
						on_change(u)
					end,
				},
			})
		end
	end

	if p.mode == "every_minutes" then
		local r = kit.el(box, "em", "div", { class = "ov-cron-row" })
		stepper(kit, r, "s", "Mỗi:", tostring(p.every_minutes or 15) .. "p", function(u)
			p.every_minutes = math.clamp((p.every_minutes or 15) - 1, 1, 59)
			on_change(u)
		end, function(u)
			p.every_minutes = math.clamp((p.every_minutes or 15) + 1, 1, 59)
			on_change(u)
		end)
		for _, n in ipairs({ 5, 10, 15, 20, 30, 45 }) do
			kit.el(r, "q" .. tostring(n), "button", {
				class = if p.every_minutes == n then "ov-chip on" else "ov-chip",
				text = tostring(n) .. "p",
				on = {
					click = function(u)
						p.every_minutes = n
						on_change(u)
					end,
				},
			})
		end
	elseif p.mode == "hourly" then
		local r1 = kit.el(box, "eh", "div", { class = "ov-cron-row" })
		stepper(kit, r1, "h", "Mỗi:", tostring(p.every_hours or 1) .. " giờ", function(u)
			p.every_hours = math.clamp((p.every_hours or 1) - 1, 1, 23)
			on_change(u)
		end, function(u)
			p.every_hours = math.clamp((p.every_hours or 1) + 1, 1, 23)
			on_change(u)
		end)
		stepper(kit, r1, "m", "Phút:", string.format(":%02d", p.minute or 0), function(u)
			p.minute = ((p.minute or 0) + 55) % 60
			on_change(u)
		end, function(u)
			p.minute = ((p.minute or 0) + 5) % 60
			on_change(u)
		end)
		local r2 = kit.el(box, "qm", "div", { class = "ov-chip-row" })
		for _, h in ipairs({ 1, 2, 3, 4, 6, 12 }) do
			kit.el(r2, "h" .. tostring(h), "button", {
				class = if p.every_hours == h then "ov-chip on" else "ov-chip",
				text = tostring(h) .. "h",
				on = {
					click = function(u)
						p.every_hours = h
						on_change(u)
					end,
				},
			})
		end
	elseif p.mode == "daily" then
		render_time_row(box)
	elseif p.mode == "weekly" then
		local wd = kit.el(box, "wd", "div", { class = "ov-chip-row" })
		local days = p.weekdays or { false, true, true, true, true, true, false }
		p.weekdays = days
		for _, w in ipairs(WEEKDAYS) do
			kit.el(wd, "d" .. tostring(w.idx), "button", {
				class = if days[w.idx] then "ov-chip on" else "ov-chip",
				text = w.label,
				on = {
					click = function(u)
						days[w.idx] = not days[w.idx]
						local any = false
						for i = 1, 7 do
							if days[i] then
								any = true
								break
							end
						end
						if not any then
							days[w.idx] = true
						end
						on_change(u)
					end,
				},
			})
		end
		kit.el(wd, "mf", "button", {
			class = "ov-chip",
			text = "T2–T6",
			on = {
				click = function(u)
					p.weekdays = { false, true, true, true, true, true, false }
					on_change(u)
				end,
			},
		})
		kit.el(wd, "we", "button", {
			class = "ov-chip",
			text = "Cuối tuần",
			on = {
				click = function(u)
					p.weekdays = { true, false, false, false, false, false, true }
					on_change(u)
				end,
			},
		})
		kit.el(wd, "all", "button", {
			class = "ov-chip",
			text = "Cả tuần",
			on = {
				click = function(u)
					p.weekdays = { true, true, true, true, true, true, true }
					on_change(u)
				end,
			},
		})
		render_time_row(box)
	elseif p.mode == "monthly" then
		local dr = kit.el(box, "dom", "div", { class = "ov-cron-row" })
		stepper(kit, dr, "d", "Ngày:", tostring(p.day_of_month or 1), function(u)
			p.day_of_month = math.clamp((p.day_of_month or 1) - 1, 1, 31)
			on_change(u)
		end, function(u)
			p.day_of_month = math.clamp((p.day_of_month or 1) + 1, 1, 31)
			on_change(u)
		end)
		for _, d in ipairs({ 1, 5, 10, 15, 20, 28 }) do
			kit.el(dr, "qd" .. tostring(d), "button", {
				class = if p.day_of_month == d then "ov-chip on" else "ov-chip",
				text = "Ng " .. tostring(d),
				on = {
					click = function(u)
						p.day_of_month = d
						on_change(u)
					end,
				},
			})
		end
		render_time_row(box)
	end
end

return M
