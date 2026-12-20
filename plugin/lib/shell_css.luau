--!strict
-- Dynamic `tern.css("sidebar_layout", ...)` generator covering all 5 Tern layouts
-- (Tiles, Studio, Float, Rail, Dock), tabs-h & tabs-v, Left & Right docking,
-- Docked & GPU Auto-hide glass drawer, and Windows CSD / macOS traffic lights.

local M = {}

local last_css_src = "__init__"

local function clamp_width(raw: any): number
	local n = if type(raw) == "number" then math.floor(raw + 0.5) else 340
	if n < 220 then
		return 220
	end
	if n > 760 then
		return 760
	end
	return n
end

local function build_css(persisted: { [string]: any }, pinned: boolean?): string
	if persisted.visible == false then
		return ""
	end

	local w = clamp_width(persisted.width_px)
	local side = if persisted.side == "right" then "right" else "left"
	local auto_hide = (persisted.auto_hide == true) or (persisted.dock_mode == "floating")
	local is_pinned = pinned == true

	local lines: { string } = {}
	local function add(s: string)
		table.insert(lines, s)
	end

	-- Shared tokens and hiding Tern's default vertical tab column contents
	add(string.format("html { --sb-w: %dpx; --sb-strip: 8px; }", w))
	add(
		"html #sidebar > .tn-vt, "
			.. "html #sidebar > .tn-vt-ghosts, "
			.. "html #sidebar > .tn-vt-find, "
			.. "html #sidebar > .tn-ib-foot, "
			.. "html #sidebar > .tn-vt-grip, "
			.. "html #sidebar > .tn-up, "
			.. "html #sidebar > .tn-kick { display: none !important; }"
	)

	-- Base #sidebar frame visible in BOTH horizontal & vertical tab orientations
	add(
		string.format(
			"html #sidebar {\n"
				.. "\tposition: fixed !important;\n"
				.. "\tdisplay: flex !important;\n"
				.. "\tflex-direction: column !important;\n"
				.. "\tz-index: 26 !important;\n"
				.. "\ttop: 0 !important;\n"
				.. "\tbottom: 0 !important;\n"
				.. "\twidth: %dpx !important;\n"
				.. "\tpadding: 0 !important;\n"
				.. "\tmargin: 0 !important;\n"
				.. "\toverflow: visible !important;\n"
				.. "\tbackground: var(--bg-2, var(--bg-3)) !important;\n"
				.. "\topacity: 1 !important;\n"
				.. "\tpointer-events: auto !important;\n"
				.. "\tcontainer-type: inline-size;\n"
				.. "\tcontainer-name: sidebar;\n"
				.. "}",
			w
		)
	)

	-- Top clearance across all 5 layouts x tabs-h / tabs-v
	add(
		"html.tabs-h:is(.lay-tiles, .lay-studio) #sidebar {\n"
			.. "\ttop: calc(var(--tn-bar, 40px) / var(--tn-zoom, 1)) !important;\n"
			.. "}"
	)
	add(
		"html.tabs-h:is(.lay-float, .lay-dock, .lay-rail) #sidebar {\n"
			.. "\ttop: 0 !important;\n"
			.. "}"
	)
	-- Safe top padding when float/dock/rail runs behind macOS traffic lights or Windows CSD controls
	if side == "left" then
		add(
			"html.tabs-h.lay-float:is(.tl-sys, .csd-tl) #sidebar > .plugin-mount[data-plugin=\"sidebar-app\"][data-mount=\"sidebar\"] {\n"
				.. "\tpadding-top: calc(max(8px, var(--tl-inset, 40px)) / var(--tn-zoom, 1));\n"
				.. "}"
		)
	else
		add(
			"html.tabs-h.lay-float.csd #sidebar > .plugin-mount[data-plugin=\"sidebar-app\"][data-mount=\"sidebar\"] {\n"
				.. "\tpadding-top: calc(40px / var(--tn-zoom, 1));\n"
				.. "}"
		)
		add(
			"html.tabs-h.lay-dock.csd #sidebar > .plugin-mount[data-plugin=\"sidebar-app\"][data-mount=\"sidebar\"] {\n"
				.. "\tpadding-top: calc(36px / var(--tn-zoom, 1));\n"
				.. "}"
		)
	end

	-- Vertical tab orientation alignment
	if side == "left" then
		add(
			string.format(
				"html.tabs-v { --vt-w: %dpx !important; --vt-room: %dpx !important; }",
				w,
				if auto_hide then 8 else w
			)
		)
		add(
			"html.tabs-v:is(.lay-tiles, .lay-studio) #sidebar {\n"
				.. "\ttop: calc(var(--tn-bar, 40px) / var(--tn-zoom, 1)) !important;\n"
				.. "}"
		)
		add(
			"html.tabs-v:is(.lay-rail, .lay-float) #sidebar {\n"
				.. "\ttop: calc(var(--tn-rail-top, 52px) / var(--tn-zoom, 1) + 38px) !important;\n"
				.. "}"
		)
		if auto_hide then
			add("html.tabs-v.lay-tiles #tabbar { left: 0 !important; }")
			add("html.tabs-v:is(.lay-rail, .lay-float) #sidebar { top: 0 !important; }")
		else
			add(string.format("html.tabs-v.lay-tiles #tabbar { left: %dpx !important; }", w))
			add(
				string.format(
					"html.tabs-v:is(.lay-rail, .lay-float) #tabbar { width: %dpx !important; left: 0 !important; right: auto !important; }",
					w
				)
			)
		end
	else
		-- When sidebar sits on the right while tabs-v is active, keep Tern's left column collapsed
		add("html.tabs-v { --vt-room: 0px !important; }")
		add("html.tabs-v:is(.lay-tiles, .lay-studio) #sidebar { top: calc(var(--tn-bar, 40px) / var(--tn-zoom, 1)) !important; }")
		add("html.tabs-v:is(.lay-rail, .lay-float) #tabbar { display: none !important; }")
		add("html.tabs-v.lay-tiles #tabbar { left: 0 !important; }")
		add("html.tabs-v.lay-float.csd #sidebar > .plugin-mount[data-plugin=\"sidebar-app\"][data-mount=\"sidebar\"] { padding-top: calc(40px / var(--tn-zoom, 1)); }")
	end

	-- Placement & panel/widgetbar space reservation
	if not auto_hide then
		if side == "left" then
			add(
				"html #sidebar {\n"
					.. "\tleft: 0 !important;\n"
					.. "\tright: auto !important;\n"
					.. "\ttransform: none !important;\n"
					.. "\tborder-right: 1px solid var(--l2) !important;\n"
					.. "\tborder-left: none !important;\n"
					.. "}"
			)
			add(string.format("html main#panel { left: calc(%dpx * var(--tn-zoom, 1)) !important; right: 0 !important; }", w))
			add(string.format("html.tabs-h.lay-float #tabbar { left: calc(%dpx * var(--tn-zoom, 1)) !important; right: 0 !important; }", w))
			add(string.format("html footer#widgetbar { left: %dpx !important; right: 0 !important; }", w))
			-- Rail horizontal mode: place sidebar beside Rail column so Rail stays usable
			add("html.lay-rail.tabs-h #sidebar { left: var(--rail-w, 212px) !important; }")
			add(
				string.format(
					"html.lay-rail.tabs-h main#panel { left: calc((var(--rail-w, 212px) + %dpx) * var(--tn-zoom, 1)) !important; }",
					w
				)
			)
			add(
				string.format(
					"html.lay-rail.tabs-h footer#widgetbar { left: calc(var(--rail-w, 212px) + %dpx) !important; }",
					w
				)
			)
			add(string.format("html.tabs-v .tp { left: calc(%dpx * var(--tn-zoom, 1)) !important; }", w))
		else
			add(
				"html #sidebar {\n"
					.. "\tleft: auto !important;\n"
					.. "\tright: 0 !important;\n"
					.. "\ttransform: none !important;\n"
					.. "\tborder-left: 1px solid var(--l2) !important;\n"
					.. "\tborder-right: none !important;\n"
					.. "}"
			)
			add("html main#panel { right: calc(var(--sb-w) * var(--tn-zoom, 1)) !important; }")
			add(string.format("html.tabs-h.lay-float #tabbar { left: 0 !important; right: calc(%dpx * var(--tn-zoom, 1)) !important; }", w))
			add("html.tabs-v main#panel { left: 0 !important; }")
			add("html.lay-rail.tabs-h main#panel { left: calc(var(--rail-w, 212px) * var(--tn-zoom, 1)) !important; }")
			add(string.format("html footer#widgetbar { right: %dpx !important; }", w))
		end
	else
		-- Auto-hide GPU glass drawer: panel keeps full width minus 8px edge strip
		local closed_tx = if side == "left" then string.format("calc(8px - %dpx)", w) else string.format("calc(%dpx - 8px)", w)
		local edge_side = if side == "left" then "left: 0 !important; right: auto !important;" else "right: 0 !important; left: auto !important;"
		local pill_pos = if side == "left" then "right: 2px;" else "left: 2px;"
		local drawer_shadow = if side == "left"
			then "0 0 0 0.5px var(--pop-edge), 2px 0 4px light-dark(rgb(0 0 0/6%), rgb(0 0 0/30%)), 18px 0 48px -16px light-dark(rgb(0 0 0/22%), rgb(0 0 0/55%))"
			else "0 0 0 0.5px var(--pop-edge), -2px 0 4px light-dark(rgb(0 0 0/6%), rgb(0 0 0/30%)), -18px 0 48px -16px light-dark(rgb(0 0 0/22%), rgb(0 0 0/55%))"
		local open_transform = if is_pinned then "none" else closed_tx
		local open_bg = if is_pinned then "var(--pop-fill, var(--bg-2))" else "transparent"
		local open_filter = if is_pinned then "var(--pop-filter, none)" else "none"
		local open_shadow = if is_pinned then drawer_shadow else "none"
		local inner_opacity = if is_pinned then "1" else "0"
		local pill_opacity = if is_pinned then "0" else "1"

		add(
			string.format(
				"html #sidebar {\n"
					.. "\t%s\n"
					.. "\tz-index: 40 !important;\n"
					.. "\ttransform: translateX(%s) !important;\n"
					.. "\tbackground: %s !important;\n"
					.. "\tbackdrop-filter: %s !important;\n"
					.. "\tbox-shadow: %s !important;\n"
					.. "\tborder: none !important;\n"
					.. "\ttransition: transform 0.22s var(--ease, ease-out), background-color 0.2s var(--ease, ease-out), backdrop-filter 0.22s var(--ease, ease-out), box-shadow 0.2s var(--ease, ease-out) !important;\n"
					.. "}",
				edge_side,
				if is_pinned then "0px" else open_transform,
				open_bg,
				open_filter,
				open_shadow
			)
		)
		add(
			string.format(
				"html #sidebar > .plugin-mount[data-plugin=\"sidebar-app\"][data-mount=\"sidebar\"] {\n"
					.. "\topacity: %s;\n"
					.. "\ttransition: opacity 0.16s var(--ease, ease-out);\n"
					.. "}",
				inner_opacity
			)
		)
		add(
			string.format(
				"html #sidebar::after {\n"
					.. "\tcontent: '';\n"
					.. "\tposition: absolute;\n"
					.. "\ttop: 50%%;\n"
					.. "\t%s\n"
					.. "\twidth: 3px;\n"
					.. "\theight: 44px;\n"
					.. "\tmargin-top: -22px;\n"
					.. "\tborder-radius: 2px;\n"
					.. "\tbackground: var(--fill-4, rgb(128 128 128 / 45%%));\n"
					.. "\topacity: %s;\n"
					.. "\tpointer-events: none;\n"
					.. "\ttransition: opacity 0.16s var(--ease, ease-out);\n"
					.. "}",
				pill_pos,
				pill_opacity
			)
		)
		add(
			string.format(
				"html #sidebar:hover, html #sidebar:focus-within {\n"
					.. "\ttransform: none !important;\n"
					.. "\tbackground: var(--pop-fill, var(--bg-2)) !important;\n"
					.. "\tbackdrop-filter: var(--pop-filter, none) !important;\n"
					.. "\tbox-shadow: %s !important;\n"
					.. "}\n"
					.. "html #sidebar:hover > .plugin-mount[data-plugin=\"sidebar-app\"][data-mount=\"sidebar\"],\n"
					.. "html #sidebar:focus-within > .plugin-mount[data-plugin=\"sidebar-app\"][data-mount=\"sidebar\"] { opacity: 1 !important; }\n"
					.. "html #sidebar:hover::after, html #sidebar:focus-within::after { opacity: 0 !important; }",
				drawer_shadow
			)
		)
		if side == "left" then
			add("html main#panel { left: calc(8px * var(--tn-zoom, 1)) !important; right: 0 !important; }")
			add("html footer#widgetbar { left: 8px !important; right: 0 !important; }")
			add("html.lay-rail.tabs-h #sidebar { left: var(--rail-w, 212px) !important; }")
			add("html.lay-rail.tabs-h main#panel { left: calc((var(--rail-w, 212px) + 8px) * var(--tn-zoom, 1)) !important; }")
			add("html.lay-rail.tabs-h footer#widgetbar { left: calc(var(--rail-w, 212px) + 8px) !important; }")
		else
			add("html main#panel { right: calc(8px * var(--tn-zoom, 1)) !important; }")
			add("html.tabs-v main#panel { left: 0 !important; }")
			add("html.lay-rail.tabs-h main#panel { left: calc(var(--rail-w, 212px) * var(--tn-zoom, 1)) !important; }")
			add("html footer#widgetbar { right: 8px !important; }")
		end
	end

	return table.concat(lines, "\n")
end

function M.apply(persisted: { [string]: any }, pinned: boolean?)
	local src = build_css(persisted, pinned)
	if src == last_css_src then
		return
	end
	last_css_src = src
	pcall(tern.css, "sidebar_layout", src)
end

function M.clear()
	if last_css_src == "" then
		return
	end
	last_css_src = ""
	pcall(tern.css, "sidebar_layout", "")
end

return M
