--!strict
-- File-based cross-window sync between the Main Tern window ("") and a detached
-- Pop-out Kanban / Command Center window ([ui.popout]).
-- Single Source of Truth stays in the Main window (zero duplicate tern-bot / agy).

local M = {}

local cmd_seq = 0
local last_written_model_json = ""
local last_write_time = 0
local trailing_timer: TimerHandle? = nil
local trailing_model: { [string]: any }? = nil
local MODEL_THROTTLE_MS = 140
local CORRUPT_CMD_GRACE_MS = 5000
local POLL_ALIVE_MS = 100
local POLL_PENDING_MS = 100
local POLL_RETRY_MS = 100
local POLL_START_TIMEOUT_MS = 15000
local cmd_seen: { [string]: number } = {}
local cmd_executed: { [string]: boolean } = {}

export type PollState = {
	known_alive: boolean,
	pending_until_ms: number,
	retry_until_sec: number?,
}

export type PollDecision = {
	drain: boolean,
	clear_cache: boolean,
	poll_ms: number?,
}

local function intent_path(): string
	return tern.plugin.data .. "/popout-intent.json"
end

local function state_path(): string
	return tern.plugin.data .. "/popout-state.json"
end

local function model_path(): string
	return tern.plugin.data .. "/popout-model.json"
end

local function cmds_dir(): string
	return tern.plugin.data .. "/popout-cmds"
end

local function read_json(path: string, max_bytes: number): { [string]: any }?
	local ok_ex, exists = pcall(tern.fs.exists, path)
	if not ok_ex or not exists then
		return nil
	end
	local ok_r, raw = pcall(tern.fs.read, path, max_bytes)
	if not ok_r or type(raw) ~= "string" or raw == "" then
		return nil
	end
	local ok_d, dec = pcall(tern.json.decode, raw)
	if ok_d and type(dec) == "table" then
		return dec :: { [string]: any }
	end
	return nil
end

local function write_json(path: string, obj: { [string]: any }): boolean
	local ok_e, enc = pcall(tern.json.encode, obj)
	if not ok_e or type(enc) ~= "string" then
		return false
	end
	return (pcall(tern.fs.write, path, enc))
end

function M.ensure_dirs()
	pcall(tern.fs.mkdir, tern.plugin.data)
	pcall(tern.fs.mkdir, cmds_dir())
end

function M.write_intent(opts: {
	tab: string?,
	bot_ref: string?,
	detail_tab: string?,
	source_window: string,
})
	M.ensure_dirs()
	write_json(intent_path(), {
		tab = opts.tab,
		bot_ref = opts.bot_ref,
		detail_tab = opts.detail_tab,
		source_window = opts.source_window,
		created_at = os.time(),
	})
end

function M.consume_intent(my_window_key: string): { [string]: any }?
	local now_sec = os.time()
	local intent = read_json(intent_path(), 8192)
	if intent then
		local created = tonumber(intent.created_at) or 0
		local src = tostring(intent.source_window or "")
		if (now_sec - created) <= 15 and src ~= my_window_key then
			pcall(tern.fs.remove, intent_path())
			return intent
		elseif (now_sec - created) > 15 then
			pcall(tern.fs.remove, intent_path())
		end
	end
	-- Seamless hot-reload recovery when `tern plugin reload` runs with pop-out open.
	local st = read_json(state_path(), 8192)
	if st and tostring(st.window_key or "") == my_window_key then
		local grace_until = tonumber(st.reload_grace_until) or 0
		if grace_until >= now_sec then
			return {
				tab = st.tab,
				bot_ref = st.bot_ref,
				detail_tab = st.detail_tab,
				resumed = true,
			}
		end
	end
	return nil
end

function M.write_state(
	window_key: string,
	active: boolean,
	tab: string?,
	bot_ref: string?,
	detail_tab: string?,
	reload_grace_sec: number?
)
	M.ensure_dirs()
	local now_sec = os.time()
	local grace = if reload_grace_sec and reload_grace_sec > 0 then (now_sec + reload_grace_sec) else 0
	write_json(state_path(), {
		window_key = window_key,
		active = active,
		ts = now_sec,
		tab = tab,
		bot_ref = bot_ref,
		detail_tab = detail_tab,
		reload_grace_until = grace,
	})
end

function M.new_poll_state(): PollState
	return {
		known_alive = false,
		pending_until_ms = 0,
		retry_until_sec = nil,
	}
end

function M.poll_mark_pending(state: PollState, now_ms: number)
	state.pending_until_ms = now_ms + POLL_START_TIMEOUT_MS
end

function M.poll_boot(state: PollState, alive: boolean, st: { [string]: any }?, now_sec: number): number?
	state.pending_until_ms = 0
	if alive then
		state.known_alive = true
		state.retry_until_sec = nil
		return POLL_ALIVE_MS
	end
	state.known_alive = false
	local grace = if type(st) == "table" then tonumber(st.reload_grace_until) else nil
	if grace and grace >= now_sec then
		state.retry_until_sec = grace
		return POLL_RETRY_MS
	end
	state.retry_until_sec = nil
	return nil
end

function M.poll_tick(
	state: PollState,
	alive: boolean,
	st: { [string]: any }?,
	now_ms: number,
	now_sec: number
): PollDecision
	if alive then
		state.known_alive = true
		state.pending_until_ms = 0
		state.retry_until_sec = nil
		return { drain = true, clear_cache = false, poll_ms = POLL_ALIVE_MS }
	end
	if state.known_alive then
		state.known_alive = false
		local pending_active = state.pending_until_ms > now_ms
		if not pending_active then
			state.pending_until_ms = 0
		end
		local grace = if type(st) == "table" then tonumber(st.reload_grace_until) else nil
		local retry_active = grace ~= nil and grace >= now_sec
		state.retry_until_sec = if retry_active then grace else nil
		local next_poll = if pending_active then POLL_PENDING_MS elseif retry_active then POLL_RETRY_MS else nil
		return { drain = true, clear_cache = true, poll_ms = next_poll }
	end
	if state.pending_until_ms > 0 then
		if now_ms < state.pending_until_ms then
			return { drain = true, clear_cache = false, poll_ms = POLL_PENDING_MS }
		end
		state.pending_until_ms = 0
		return { drain = true, clear_cache = false, poll_ms = nil }
	end
	if state.retry_until_sec ~= nil then
		if now_sec <= state.retry_until_sec then
			return { drain = false, clear_cache = false, poll_ms = POLL_RETRY_MS }
		end
		state.retry_until_sec = nil
		return { drain = true, clear_cache = false, poll_ms = nil }
	end
	return { drain = false, clear_cache = false, poll_ms = nil }
end

function M.is_popout_alive(my_window_key: string): (boolean, { [string]: any }?)
	local st = read_json(state_path(), 8192)
	if not st then
		return false, nil
	end
	if st.active ~= true then
		return false, st
	end
	if tostring(st.window_key or "") == my_window_key then
		return false, st
	end
	local age = os.time() - (tonumber(st.ts) or 0)
	if age > 12 then
		return false, st
	end
	return true, st
end

function M.clear_model_cache()
	last_written_model_json = ""
	last_write_time = 0
	if trailing_timer then
		trailing_timer:cancel()
		trailing_timer = nil
	end
	trailing_model = nil
end

local function write_model_now(model: { [string]: any }, force: boolean?): boolean
	local ok_e, enc = pcall(tern.json.encode, model)
	if not ok_e or type(enc) ~= "string" then
		return false
	end
	if not force and enc == last_written_model_json then
		return false
	end
	M.ensure_dirs()
	local ok_w = pcall(tern.fs.write, model_path(), enc)
	if ok_w then
		last_written_model_json = enc
		last_write_time = tern.now()
		return true
	end
	return false
end

function M.write_model(model: { [string]: any }, force: boolean?): boolean
	local now = tern.now()
	if not force and (now - last_write_time) < MODEL_THROTTLE_MS then
		trailing_model = model
		if not trailing_timer then
			trailing_timer = tern.timer(MODEL_THROTTLE_MS - (now - last_write_time), function()
				trailing_timer = nil
				local pending = trailing_model
				trailing_model = nil
				if pending then
					write_model_now(pending, false)
				end
			end)
		end
		return false
	end
	if trailing_timer then
		trailing_timer:cancel()
		trailing_timer = nil
	end
	trailing_model = nil
	return write_model_now(model, force)
end

function M.read_model_if_changed(last_raw: string?): (any?, string?)
	local ok_ex, exists = pcall(tern.fs.exists, model_path())
	if not ok_ex or not exists then
		return nil, last_raw
	end
	local ok_r, raw = pcall(tern.fs.read, model_path(), 2 * 1024 * 1024)
	if not ok_r or type(raw) ~= "string" or raw == "" then
		return nil, last_raw
	end
	if raw == last_raw then
		return nil, last_raw
	end
	local ok_d, dec = pcall(tern.json.decode, raw)
	if ok_d and type(dec) == "table" then
		return dec, raw
	end
	return nil, last_raw
end

function M.push_cmd(act: string, payload: { [string]: any }?)
	M.ensure_dirs()
	cmd_seq += 1
	local name = string.format("%012d_%04d.json", os.time(), cmd_seq % 10000)
	local p = if type(payload) == "table" then table.clone(payload) else {}
	p.close_overview = nil
	write_json(cmds_dir() .. "/" .. name, {
		act = act,
		payload = p,
		ts = os.time(),
	})
end

function M.drain_cmds(): { { act: string, payload: { [string]: any } } }
	local dir = cmds_dir()
	local ok_l, files = pcall(tern.fs.list, dir)
	if not ok_l or type(files) ~= "table" then
		return {}
	end
	local present: { [string]: boolean } = {}
	local json_files: { string } = {}
	for _, f in ipairs(files) do
		if type(f) == "string" and string.sub(f, -5) == ".json" then
			table.insert(json_files, f)
			present[f] = true
		end
	end
	for fname in pairs(cmd_seen) do
		if not present[fname] then
			cmd_seen[fname] = nil
		end
	end
	for fname in pairs(cmd_executed) do
		if not present[fname] then
			cmd_executed[fname] = nil
		end
	end
	if #json_files == 0 then
		return {}
	end
	table.sort(json_files)
	local now_sec = os.time()
	local now_ms = tern.now()
	local out: { { act: string, payload: { [string]: any } } } = {}
	for _, fname in ipairs(json_files) do
		local full = dir .. "/" .. fname
		local obj = read_json(full, 256 * 1024)
		if obj then
			cmd_seen[fname] = nil
			if not cmd_executed[fname] then
				if type(obj.act) == "string" and obj.act ~= "" then
					local ts = tonumber(obj.ts) or now_sec
					if (now_sec - ts) <= 30 then
						table.insert(out, {
							act = obj.act,
							payload = if type(obj.payload) == "table" then obj.payload else {},
						})
					end
				end
				cmd_executed[fname] = true
			end
			pcall(tern.fs.remove, full)
		else
			local first = cmd_seen[fname]
			if not first then
				cmd_seen[fname] = now_ms
				break
			end
			if (now_ms - first) <= CORRUPT_CMD_GRACE_MS then
				break
			end
			local ok_rm = pcall(tern.fs.remove, full)
			if not ok_rm then
				break
			end
			cmd_seen[fname] = nil
		end
	end
	return out
end

return M
