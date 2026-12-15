--!strict
-- TTbot host half: adds tern-bot to PATH in spawned panes, exposes host status widget,
-- and formats read-only tern-bot CLI outputs via command lenses.

local BOT_APP_NAME = if tern.runtime.os == "windows" then "tern-bot.exe" else "tern-bot"

local function resolve_bot_dir(): string?
	local base = tern.plugin.dir
	local dirs = {
		base .. "/../target/release",
		base,
		base .. "/../target/debug",
	}
	for _, d in ipairs(dirs) do
		local ok_ex, exists = pcall(tern.fs.exists, d .. "/" .. BOT_APP_NAME)
		if ok_ex and exists then
			return d
		end
	end
	return nil
end

local function resolve_bot_exe(): string?
	local dir = resolve_bot_dir()
	if not dir then
		return nil
	end
	return dir .. "/" .. BOT_APP_NAME
end

-- ---------------------------------------------------------------------------
-- Spawn filter: expose tern-bot binary inside every Tern pane on this host
-- ---------------------------------------------------------------------------
tern.on("spawn", function(spec: SpawnSpec): SpawnSpec?
	local bin_dir = resolve_bot_dir()
	if not bin_dir then
		return nil
	end
	local sep = if tern.runtime.os == "windows" then ";" else ":"
	local base = spec.env.PATH or spec.env.Path or tern.getenv("PATH") or tern.getenv("Path") or ""
	local next_path = if string.find(base, bin_dir, 1, true)
		then base
		elseif base == "" then bin_dir
		else bin_dir .. sep .. base
	spec.env.PATH = next_path
	if spec.env.Path then
		spec.env.Path = next_path
	end
	return spec
end)

-- ---------------------------------------------------------------------------
-- Host chrome widget: summarizes bots & needs-you running on this host
-- ---------------------------------------------------------------------------
local widget_cache = {
	text = "Bots",
	tone = "muted",
	title = "TTbot status on this host",
}

local function poll_host_status()
	local exe = resolve_bot_exe()
	if not exe then
		return
	end
	pcall(function()
		tern.process.run({ exe, "status", "--json" }, { timeout_ms = 3000 }, function(res: ProcessResult)
			if res.status ~= 0 or res.stdout == "" then
				return
			end
			local ok_d, data = pcall(tern.json.decode, res.stdout)
			if not ok_d or type(data) ~= "table" then
				return
			end
			local bots = tonumber(data.bots) or 0
			local ny = tonumber(data.needs_you) or 0
			local next_text = tostring(bots) .. " bots"
			local next_tone = "muted"
			if ny > 0 then
				next_text ..= " · " .. tostring(ny) .. " chờ"
				next_tone = "warn"
			elseif bots > 0 then
				next_tone = "accent"
			end
			if next_text ~= widget_cache.text or next_tone ~= widget_cache.tone then
				widget_cache.text = next_text
				widget_cache.tone = next_tone
				pcall(tern.chrome.refresh)
			end
		end)
	end)
end

tern.chrome.widget("bots-host", {
	name = "TTbot (Host)",
	description = "Bots and Needs-You count on this machine",
	icon = "sparkle",
	styles = { "text" },
	render = function(_pane: StatusPaneInfo?): WidgetView?
		return {
			text = widget_cache.text,
			tone = widget_cache.tone,
			title = widget_cache.title,
		}
	end,
})

local function schedule_status_poll()
	tern.timer(20000, function()
		poll_host_status()
		schedule_status_poll()
	end)
end

poll_host_status()
schedule_status_poll()

-- ---------------------------------------------------------------------------
-- Command lens: pretty JSON summary for tern-bot CLI commands
-- ---------------------------------------------------------------------------
type BotLensState = {
	cmd: string,
	lines: { string },
	status: number?,
}

tern.lens.define("bot-cli", {
	open = function(run: LensRun, _cx: EffectCx): BotLensState
		return {
			cmd = run.typed,
			lines = {},
			status = nil,
		}
	end,
	line = function(state: BotLensState, l: LensLine)
		table.insert(state.lines, l.text)
	end,
	finish = function(state: BotLensState, status: number)
		state.status = status
	end,
	view = function(state: BotLensState): Node?
		if state.status == nil then
			return nil
		end
		local joined = table.concat(state.lines, "\n")
		local ok_j, tree = pcall(tern.parse.json_tree, joined)
		if ok_j and tree then
			return tern.ui.card(
				{ tern.ui.span(state.cmd, "strong") },
				{ tree },
				{ icon = "sparkle" }
			)
		end
		return nil
	end,
})
