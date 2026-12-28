--!strict
-- Lightweight reader for Virtual Office department assignments.
-- Prefers the compact real-time cache written by virtual-office/plugin/bridge.ts
-- (`../virtual-office/departments-cache.json`) and falls back to the local
-- `../virtual-office/office-layout.json` when running without a remote bridge.

export type DeptInfo = {
	id: string,
	name: string,
	color: string,
	order: number,
}

local M = {}

local MAX_CACHE_BYTES = 131072
local REFRESH_INTERVAL_SECS = 2

local UNMAPPED_DEPT: DeptInfo = {
	id = "",
	name = "Chưa phân phòng",
	color = "",
	order = 99999,
}

local RECEPTION_DEPT: DeptInfo = {
	id = "reception",
	name = "Lễ Tân",
	color = "#64748b",
	order = 10001,
}

local ASSISTANT_DEPT: DeptInfo = {
	id = "assistant",
	name = "Trợ lý",
	color = "#ec4899",
	order = 10002,
}

local primary_path: string? = nil
local fallback_path: string? = nil
local last_check_sec = 0
local last_raw: string? = nil

local dept_by_id: { [string]: DeptInfo } = {}
local by_ref: { [string]: string } = {}
local by_slug: { [string]: string } = {}
local by_slug_is_local: { [string]: boolean } = {}

local function trim(s: any): string
	if type(s) ~= "string" then
		return ""
	end
	return (string.gsub(s, "^%s*(.-)%s*$", "%1"))
end

local function reset_index()
	dept_by_id = {}
	by_ref = {}
	by_slug = {}
	by_slug_is_local = {}
end

local function register_ref(ref_raw: any, dept_id_raw: any)
	local ref = string.lower(trim(ref_raw))
	local dept_id = string.lower(trim(dept_id_raw))
	if ref == "" or dept_id == "" then
		return
	end
	by_ref[ref] = dept_id
	local slash = string.find(ref, "/", 1, true)
	if slash then
		local host = string.sub(ref, 1, slash - 1)
		local slug = string.sub(ref, slash + 1)
		if slug ~= "" then
			local is_local = (host == "local")
			if by_slug[slug] == nil or (by_slug_is_local[slug] == true and not is_local) then
				by_slug[slug] = dept_id
				by_slug_is_local[slug] = is_local
			end
		end
	end
end

local function parse_payload(decoded: any)
	reset_index()
	if type(decoded) ~= "table" then
		return
	end

	-- Compact departments-cache.json format
	if type(decoded.departments) == "table" then
		for idx, d in ipairs(decoded.departments) do
			if type(d) == "table" then
				local id = string.lower(trim(d.id))
				if id ~= "" then
					dept_by_id[id] = {
						id = id,
						name = if trim(d.name) ~= "" then trim(d.name) else id,
						color = trim(d.color),
						order = tonumber(d.order) or idx,
					}
				end
			end
		end
	-- Full office-layout.json format
	elseif type(decoded.rooms) == "table" then
		local order_idx = 0
		for _, r in ipairs(decoded.rooms) do
			if type(r) == "table" and trim(r.kind) == "department" then
				local id = string.lower(trim(r.id))
				if id ~= "" then
					order_idx += 1
					dept_by_id[id] = {
						id = id,
						name = if trim(r.name) ~= "" then trim(r.name) else id,
						color = trim(r.color),
						order = order_idx,
					}
				end
			end
		end
	end

	if type(decoded.placements) == "table" then
		-- Process non-local keys deterministically, preferring non-local entries for by_slug.
		local keys: { string } = {}
		for k in pairs(decoded.placements) do
			if type(k) == "string" then
				table.insert(keys, k)
			end
		end
		table.sort(keys)
		for _, ref in ipairs(keys) do
			local pl = decoded.placements[ref]
			if type(pl) == "string" then
				register_ref(ref, pl)
			elseif type(pl) == "table" and type(pl.departmentId) == "string" then
				register_ref(ref, pl.departmentId)
			end
		end
	end

	if type(decoded.receptionBotRef) == "string" and trim(decoded.receptionBotRef) ~= "" then
		dept_by_id[RECEPTION_DEPT.id] = RECEPTION_DEPT
		register_ref(decoded.receptionBotRef, RECEPTION_DEPT.id)
	end

	if type(decoded.assistantBotRefs) == "table" then
		local any_ast = false
		for _, aref in ipairs(decoded.assistantBotRefs) do
			if type(aref) == "string" and trim(aref) ~= "" then
				any_ast = true
				register_ref(aref, ASSISTANT_DEPT.id)
			end
		end
		if any_ast then
			dept_by_id[ASSISTANT_DEPT.id] = ASSISTANT_DEPT
		end
	end
end

local function read_candidate(path: string?): string?
	if not path or path == "" then
		return nil
	end
	if type(tern) ~= "table" or type(tern.fs) ~= "table" or type(tern.fs.read) ~= "function" then
		return nil
	end
	local ok_ex, exists = pcall(tern.fs.exists, path)
	if ok_ex and not exists then
		return nil
	end
	local ok_r, raw = pcall(tern.fs.read, path, MAX_CACHE_BYTES)
	if ok_r and type(raw) == "string" and raw ~= "" then
		return raw
	end
	return nil
end

function M.init(sidebar_data_dir: string)
	local base = string.gsub(trim(sidebar_data_dir), "[/\\]+$", "")
	local parent = string.match(base, "^(.*)[/\\][^/\\]+$")
	if parent and parent ~= "" then
		primary_path = parent .. "/virtual-office/departments-cache.json"
		fallback_path = parent .. "/virtual-office/office-layout.json"
	else
		primary_path = nil
		fallback_path = nil
	end
	last_check_sec = 0
	last_raw = nil
	reset_index()
end

function M.load_from_table(decoded: any)
	last_raw = nil
	last_check_sec = 0
	parse_payload(decoded)
end

function M.reset_for_test()
	primary_path = nil
	fallback_path = nil
	last_check_sec = 0
	last_raw = nil
	reset_index()
end

function M.refresh_if_due(now_sec: number?, force: boolean?): boolean
	if not primary_path and not fallback_path then
		return false
	end
	local now = now_sec or os.time()
	if not force and last_check_sec > 0 and (now - last_check_sec) < REFRESH_INTERVAL_SECS then
		return false
	end
	last_check_sec = now

	local raw = read_candidate(primary_path) or read_candidate(fallback_path)
	if not raw then
		return false
	end
	if raw == last_raw then
		return false
	end
	if type(tern) ~= "table" or type(tern.json) ~= "table" or type(tern.json.decode) ~= "function" then
		return false
	end
	local ok_d, decoded = pcall(tern.json.decode, raw)
	if not ok_d or type(decoded) ~= "table" then
		return false
	end
	parse_payload(decoded)
	last_raw = raw
	return true
end

function M.resolve(host_name: string?, host_kind: string?, slug: string?, bot_ref: string?): DeptInfo
	local dept_id: string? = nil
	local br = string.lower(trim(bot_ref))
	if br ~= "" then
		dept_id = by_ref[br]
	end
	local sl = string.lower(trim(slug))
	if not dept_id and sl ~= "" then
		local hn = string.lower(trim(host_name))
		if hn ~= "" then
			dept_id = by_ref[hn .. "/" .. sl]
		end
		if not dept_id and (host_kind == "local" or hn == "local") then
			dept_id = by_ref["local/" .. sl]
		end
		if not dept_id then
			dept_id = by_slug[sl]
		end
	end
	if dept_id and dept_by_id[dept_id] then
		return dept_by_id[dept_id]
	end
	return UNMAPPED_DEPT
end

return M
