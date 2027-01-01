--!strict
-- Unit test suite for `plugin/lib/popout.luau` (model throttle/trailing write,
-- durable command queue). Runs with a mocked `_G.tern`.

local files: { [string]: string } = {}
local dirs: { [string]: boolean } = {}
local remove_fail: { [string]: boolean } = {}

local function json_escape(s: string): string
	return '"' .. string.gsub(s, '[%c"\\]', function(c: string)
		if c == '"' then return '\\"' end
		if c == "\\" then return "\\\\" end
		if c == "\n" then return "\\n" end
		if c == "\r" then return "\\r" end
		if c == "\t" then return "\\t" end
		return string.format("\\u%04x", string.byte(c))
	end) .. '"'
end

local function mock_json_encode(val: any): string
	local t = type(val)
	if val == nil then
		return "null"
	elseif t == "boolean" then
		return if val then "true" else "false"
	elseif t == "number" then
		return tostring(val)
	elseif t == "string" then
		return json_escape(val)
	elseif t == "table" then
		local n = 0
		local is_array = true
		for k in pairs(val) do
			n += 1
			if type(k) ~= "number" or k < 1 or k ~= math.floor(k) then
				is_array = false
			end
		end
		if is_array and n > 0 then
			for i = 1, n do
				if val[i] == nil then
					is_array = false
					break
				end
			end
		end
		if is_array and n > 0 then
			local parts = {}
			for i = 1, n do
				parts[i] = mock_json_encode(val[i])
			end
			return "[" .. table.concat(parts, ",") .. "]"
		end
		local items = {}
		for k, v in pairs(val) do
			if type(k) == "number" or type(k) == "string" then
				table.insert(items, { tostring(k), v })
			end
		end
		table.sort(items, function(a: any, b: any) return a[1] < b[1] end)
		local parts = {}
		for _, kv in ipairs(items) do
			table.insert(parts, json_escape(kv[1]) .. ":" .. mock_json_encode(kv[2]))
		end
		return "{" .. table.concat(parts, ",") .. "}"
	end
	error("cannot encode " .. t)
end

local function mock_json_decode(s: string): any
	local pos = 1
	local function skip_ws()
		pos = string.find(s, "[^ \t\r\n]", pos) or (#s + 1)
	end
	local parse_value: () -> any
	local function parse_string(): string
		pos += 1
		local out = {}
		while true do
			local c = string.sub(s, pos, pos)
			if c == "" then error("unterminated string") end
			if c == '"' then
				pos += 1
				break
			end
			if c == "\\" then
				local esc = string.sub(s, pos + 1, pos + 1)
				pos += 2
				if esc == '"' or esc == "\\" or esc == "/" then
					table.insert(out, esc)
				elseif esc == "b" then
					table.insert(out, "\b")
				elseif esc == "f" then
					table.insert(out, "\f")
				elseif esc == "n" then
					table.insert(out, "\n")
				elseif esc == "r" then
					table.insert(out, "\r")
				elseif esc == "t" then
					table.insert(out, "\t")
				elseif esc == "u" then
					local hex = string.sub(s, pos, pos + 3)
					pos += 4
					local code = tonumber(hex, 16) :: number
					if code < 0x80 then
						table.insert(out, string.char(code))
					elseif code < 0x800 then
						table.insert(out, string.char(0xC0 + math.floor(code / 0x40), 0x80 + code % 0x40))
					else
						table.insert(out, string.char(
							0xE0 + math.floor(code / 0x1000),
							0x80 + math.floor(code / 0x40) % 0x40,
							0x80 + code % 0x40
						))
					end
				else
					error("bad escape")
				end
			else
				table.insert(out, c)
				pos += 1
			end
		end
		return table.concat(out)
	end
	local function parse_number(): number
		local start = pos
		local _, e = string.find(s, "-?%d+%.?%d*[eE]?[%+%-]?%d*", pos)
		if not e then error("bad number") end
		pos = e + 1
		return tonumber(string.sub(s, start, e)) :: number
	end
	local function parse_array(): { any }
		pos += 1
		local arr = {}
		skip_ws()
		if string.sub(s, pos, pos) == "]" then
			pos += 1
			return arr
		end
		while true do
			skip_ws()
			table.insert(arr, parse_value())
			skip_ws()
			local c = string.sub(s, pos, pos)
			if c == "," then
				pos += 1
			elseif c == "]" then
				pos += 1
				break
			else
				error("bad array")
			end
		end
		return arr
	end
	local function parse_object(): { [string]: any }
		pos += 1
		local obj = {}
		skip_ws()
		if string.sub(s, pos, pos) == "}" then
			pos += 1
			return obj
		end
		while true do
			skip_ws()
			if string.sub(s, pos, pos) ~= '"' then error("bad object key") end
			local k = parse_string()
			skip_ws()
			if string.sub(s, pos, pos) ~= ":" then error("bad colon") end
			pos += 1
			skip_ws()
			local v = parse_value()
			if v ~= nil then
				obj[k] = v
			end
			skip_ws()
			local c = string.sub(s, pos, pos)
			if c == "," then
				pos += 1
			elseif c == "}" then
				pos += 1
				break
			else
				error("bad object")
			end
		end
		return obj
	end
	parse_value = function(): any
		skip_ws()
		local c = string.sub(s, pos, pos)
		if c == "{" then
			return parse_object()
		elseif c == "[" then
			return parse_array()
		elseif c == '"' then
			return parse_string()
		elseif c == "t" then
			pos += 4
			return true
		elseif c == "f" then
			pos += 5
			return false
		elseif c == "n" then
			pos += 4
			return nil
		else
			return parse_number()
		end
	end
	local v = parse_value()
	skip_ws()
	if pos <= #s then error("trailing JSON") end
	return v
end

local now = 100000
local timers: { { at: number, fn: (any) -> (), cancelled: boolean } } = {}

local function mock_timer(ms: number, fn: (any) -> ())
	local t = { at = now + ms, fn = fn, cancelled = false }
	table.insert(timers, t)
	return {
		cancel = function()
			t.cancelled = true
		end,
	}
end

local function active_timers(): number
	local n = 0
	for _, t in ipairs(timers) do
		if not t.cancelled then n += 1 end
	end
	return n
end

local function advance(ms: number)
	local target = now + ms
	while true do
		local best_i: number? = nil
		local best_at: number? = nil
		for i, t in ipairs(timers) do
			if not t.cancelled and t.at <= target and (best_at == nil or t.at < best_at) then
				best_i = i
				best_at = t.at
			end
		end
		if not best_i or not best_at then
			break
		end
		now = best_at
		local t = table.remove(timers, best_i)
		t.fn(nil)
	end
	now = target
end

local function dir_list(dir: string): { string }
	local prefix = dir .. "/"
	local out = {}
	for p in pairs(files) do
		if string.sub(p, 1, #prefix) == prefix then
			local rest = string.sub(p, #prefix + 1)
			if not string.find(rest, "/", 1, true) then
				table.insert(out, rest)
			end
		end
	end
	table.sort(out)
	return out
end

local mock_tern = {
	plugin = { data = "/mock" },
	fs = {
		exists = function(p: string) return files[p] ~= nil or dirs[p] == true end,
		read = function(p: string)
			if files[p] == nil then error("no file: " .. p) end
			return files[p]
		end,
		write = function(p: string, s: string)
			files[p] = s
		end,
		remove = function(p: string)
			if remove_fail[p] then error("remove failed: " .. p) end
			files[p] = nil
		end,
		mkdir = function(p: string)
			dirs[p] = true
		end,
		list = function(p: string)
			return dir_list(p)
		end,
	},
	json = {
		encode = function(v: any)
			return mock_json_encode(v)
		end,
		decode = function(s: string)
			return mock_json_decode(s)
		end,
	},
	now = function() return now end,
	timer = mock_timer,
}
_G.tern = mock_tern

local popout = require("../lib/popout")

local passed = 0
local function check(cond: any, msg: string)
	assert(cond, "FAIL: " .. msg)
	passed += 1
end
check(tern == mock_tern, "mock tern is installed")

local cmds_dir = "/mock/popout-cmds"
local model_path = "/mock/popout-model.json"

local function reset_env()
	for k in pairs(files) do files[k] = nil end
	for k in pairs(dirs) do dirs[k] = nil end
	for k in pairs(remove_fail) do remove_fail[k] = nil end
	for i = #timers, 1, -1 do timers[i] = nil end
	now = 100000
	popout.clear_model_cache()
end

local function model_written(): any
	local raw = files[model_path]
	if raw == nil then return nil end
	return mock_json_decode(raw)
end

local function cmd_json(act: string, ts: number?): string
	return mock_json_encode({ act = act, payload = { n = act }, ts = ts or os.time() })
end

-- 1. Model throttle boundary: 139 ms throttled, 140 ms allowed
reset_env()
check(popout.write_model({ v = 1 }, false) == true, "initial model write")
advance(139)
check(popout.write_model({ v = 2 }, false) == false, "139 ms is throttled")
check(model_written().v == 1, "throttled write does not touch the file yet")

reset_env()
check(popout.write_model({ v = 1 }, false) == true, "initial model write")
advance(140)
check(popout.write_model({ v = 2 }, false) == true, "140 ms is not throttled")
check(model_written().v == 2, "write at 140 ms persisted")

-- 2. Trailing write carries the latest model with one pending timer
reset_env()
check(popout.write_model({ v = 1 }, false) == true, "initial model write")
advance(10)
check(popout.write_model({ v = 2 }, false) == false, "call at 10 ms throttled")
check(active_timers() == 1, "one trailing timer scheduled")
advance(40)
check(popout.write_model({ v = 3 }, false) == false, "call at 50 ms throttled")
check(active_timers() == 1, "still one trailing timer")
check(model_written().v == 1, "file unchanged before trailing timer")
advance(89)
check(model_written().v == 1, "trailing timer not fired before 140 ms")
advance(1)
check(model_written().v == 3, "trailing write carries the latest model")
check(active_timers() == 0, "trailing timer cleared after firing")

-- 3. clear_model_cache cancels the pending trailing write
reset_env()
check(popout.write_model({ v = 1 }, false) == true, "initial model write")
advance(10)
check(popout.write_model({ v = 2 }, false) == false, "throttled call schedules trailing")
popout.clear_model_cache()
advance(200)
check(model_written().v == 1, "clear_model_cache cancels pending trailing write")
check(popout.write_model({ v = 3 }, false) == true, "write after clear_model_cache is immediate")

-- 4. Force bypasses throttle and dedupe
reset_env()
check(popout.write_model({ v = 1 }, false) == true, "initial model write")
advance(10)
check(popout.write_model({ v = 1 }, true) == true, "force writes even when throttled and identical")

-- 5. Half-written command survives, then is delivered once when complete
reset_env()
local half_name = "000000000101_0001.json"
local half_full = cmds_dir .. "/" .. half_name
local complete = cmd_json("open_overview")
files[half_full] = string.sub(complete, 1, math.floor(#complete / 2))
local out = popout.drain_cmds()
check(#out == 0, "half-written command is not delivered")
check(files[half_full] ~= nil, "half-written command is not removed")
files[half_full] = complete
out = popout.drain_cmds()
check(#out == 1 and out[1].act == "open_overview", "completed command delivered")
check(files[half_full] == nil, "delivered command removed")
out = popout.drain_cmds()
check(#out == 0, "delivered command not repeated")

-- 6. Permanently corrupt command removed after 5 s and does not block forever
reset_env()
local bad_full = cmds_dir .. "/000000000102_0001.json"
local good_full = cmds_dir .. "/000000000102_0002.json"
files[bad_full] = '{"act":"broken'
files[good_full] = cmd_json("dock_popout")
out = popout.drain_cmds()
check(#out == 0, "corrupt earlier command blocks later command")
check(files[bad_full] ~= nil, "corrupt command kept during grace")
advance(5000)
out = popout.drain_cmds()
check(#out == 0 and files[bad_full] ~= nil, "corrupt command kept at exactly 5 s")
advance(1)
out = popout.drain_cmds()
check(files[bad_full] == nil, "corrupt command removed after more than 5 s")
check(#out == 1 and out[1].act == "dock_popout", "later command delivered after corrupt removal")
check(files[good_full] == nil, "later command removed after delivery")

-- 7. Ordering: a later complete command waits for an earlier incomplete one
reset_env()
local first_full = cmds_dir .. "/000000000103_0001.json"
local second_full = cmds_dir .. "/000000000103_0002.json"
local first_json = cmd_json("first")
files[first_full] = string.sub(first_json, 1, 10)
files[second_full] = cmd_json("second")
out = popout.drain_cmds()
check(#out == 0, "later complete command does not overtake earlier incomplete")
check(files[second_full] ~= nil, "waiting later command stays on disk")
files[first_full] = first_json
out = popout.drain_cmds()
check(#out == 2 and out[1].act == "first" and out[2].act == "second", "commands execute in filename order")

-- 8. Remove failure: command executes at most once and is cleaned up later
reset_env()
local once_full = cmds_dir .. "/000000000104_0001.json"
files[once_full] = cmd_json("once")
remove_fail[once_full] = true
out = popout.drain_cmds()
check(#out == 1 and out[1].act == "once", "command delivered despite remove failure")
check(files[once_full] ~= nil, "failed remove leaves the file")
advance(1000)
out = popout.drain_cmds()
check(#out == 0, "command is not delivered twice when remove fails")
check(files[once_full] ~= nil, "file remains while remove keeps failing")
remove_fail[once_full] = nil
out = popout.drain_cmds()
check(#out == 0, "no duplicate after cleanup succeeds")
check(files[once_full] == nil, "file removed once remove works")

-- 9. Tracking entries drop for files that vanish
reset_env()
local vanish_full = cmds_dir .. "/000000000105_0001.json"
files[vanish_full] = '{"act":"x'
out = popout.drain_cmds()
check(#out == 0, "corrupt file tracked")
files[vanish_full] = nil
out = popout.drain_cmds()
check(#out == 0, "vanished file pruned")
advance(4000)
files[vanish_full] = '{"act":"x'
out = popout.drain_cmds()
check(#out == 0 and files[vanish_full] ~= nil, "recreated corrupt file gets fresh grace")
advance(4999)
out = popout.drain_cmds()
check(#out == 0 and files[vanish_full] ~= nil, "fresh grace still active before 5 s")
advance(2)
out = popout.drain_cmds()
check(#out == 0 and files[vanish_full] == nil, "recreated corrupt file removed after fresh 5 s")

-- 10. Existing 30 s expiry stays and push_cmd roundtrips in order
reset_env()
local old_full = cmds_dir .. "/000000000001_0001.json"
files[old_full] = cmd_json("old", os.time() - 31)
out = popout.drain_cmds()
check(#out == 0 and files[old_full] == nil, "expired command dropped and removed")

reset_env()
popout.push_cmd("a", { x = 1 })
popout.push_cmd("b", { x = 2 })
out = popout.drain_cmds()
check(#out == 2 and out[1].act == "a" and out[2].act == "b", "push_cmd roundtrips in order")
check(out[2].payload.x == 2, "push_cmd keeps payload")

print("ALL " .. tostring(passed) .. " POPOUT SPEC CHECKS PASSED")
