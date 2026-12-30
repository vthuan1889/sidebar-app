--!strict
-- Standalone unit tests for UTF-8-safe truncation helpers in `ui_shared` and `agy`.
-- Pure standalone Luau spec (no _G mutation; works in sandboxed Luau VMs).

local shared = require("../ui/ui_shared")
local agy = require("../lib/agy")

local passed = 0
local function check(cond: any, msg: string)
	assert(cond, "FAIL: " .. msg)
	passed += 1
end

local function assert_valid_utf8(s: string, label: string)
	local len = utf8.len(s)
	check(type(len) == "number", label .. " must be valid UTF-8")
	return len :: number
end

-- 1. Exact failing Studio-Đạo Đức Kinh last_answer string (3-byte 'ợ' spans bytes 118..120)
local failing = "`video-dao-duc-kinh` đã soi phim 60 giây (`ae666ff`): đạt cả bố cục, vùng 18% đáy cho phụ đề và hợp đồng lịch sử nhà Chu. Họ không yêu cầu sửa gì và đã khép luồng, nên tôi không trả lời thêm. Work Item #4 đã đóng từ trước.  Cùng lúc có hai ..."
local failing_len = assert_valid_utf8(failing, "fixture failing")

local t120 = shared.truncate_utf8(failing, 120, "...")
local t120_len = assert_valid_utf8(t120, "shared.truncate_utf8(failing, 120, '...')")
check(t120_len == 123, "truncate_utf8 keeps 120 codepoints + '...' (got " .. tostring(t120_len) .. ")")
check(string.sub(t120, -3) == "...", "truncate_utf8 appends '...'")

for max_len = 0, 250 do
	local out = shared.truncate_utf8(failing, max_len, "...")
	local out_len = assert_valid_utf8(out, "truncate_utf8 max_len=" .. tostring(max_len))
	if max_len <= 0 then
		check(out == "", "truncate_utf8 max_len<=0 returns empty")
	elseif max_len < failing_len then
		check(out_len == max_len + 3, "truncate_utf8 len matches max_len+3 at " .. tostring(max_len))
		check(string.sub(out, -3) == "...", "truncate_utf8 has ellipsis at " .. tostring(max_len))
	else
		check(out == failing, "truncate_utf8 returns original when within limit at " .. tostring(max_len))
	end
end

-- 2. Default ellipsis ("…"), 2-byte, 3-byte, 4-byte emoji, empty/nil, tiny limits
check(shared.truncate_utf8(nil, 10) == "", "nil input returns empty")
check(shared.truncate_utf8("", 10) == "", "empty input returns empty")
check(shared.truncate_utf8("abc", 0) == "", "max_chars=0 returns empty")
check(shared.truncate_utf8("abc", -5) == "", "negative max_chars returns empty")

local mixed = "đợề🎬🔥\n\tabc"
check(shared.truncate_utf8(mixed, 1) == "đ…", "default ellipsis at max_chars=1")
check(shared.truncate_utf8(mixed, 2) == "đợ…", "3-byte char intact at max_chars=2")
check(shared.truncate_utf8(mixed, 5) == "đợề🎬🔥…", "4-byte emoji intact at max_chars=5")
check(shared.truncate_utf8(mixed, 100) == mixed, "within limit preserves string")
assert_valid_utf8(shared.truncate_utf8(mixed, 4, "..."), "mixed 4")

-- Check newline/tab normalization just like ov_bots.truncate_txt
local norm = string.gsub("a\nb\r\nc\td", "[\r\n\t]+", " ")
check(shared.truncate_utf8(norm, 10, "...") == "a b c d", "normalized whitespace preserved")

-- 3. Already-malformed UTF-8 inputs (truncated multibyte, surrogate, overlong, >U+10FFFF)
local bad_inputs = {
	"abc\225\187def",
	"a\237\160\128b",
	"\192\175xyz",
	"\244\144\128\128ok",
	"\255\254",
	"đ\225\187",
}
for idx, bad in ipairs(bad_inputs) do
	for _, lim in ipairs({ 0, 1, 2, 3, 5, 20 }) do
		local out_s = shared.truncate_utf8(bad, lim, "...")
		assert_valid_utf8(out_s, "shared malformed#" .. tostring(idx) .. " lim=" .. tostring(lim))
		if lim == 0 then
			check(out_s == "", "shared malformed lim=0 empty")
		end
	end
end

-- Check exact replacement on truncated 3-byte sequence
local rep_bad1 = shared.truncate_utf8("abc\225\187def", 10, "...")
check(rep_bad1 == "abc\239\191\189\239\191\189def", "truncated multibyte replaced with U+FFFD")
local rep_sur = shared.truncate_utf8("a\237\160\128b", 10, "...")
check(rep_sur == "a\239\191\189\239\191\189\239\191\189b", "UTF-16 surrogate replaced with U+FFFD")

-- 4. agy.short_utf8 and agy.short_text
for _, max_len in ipairs({ 0, 1, 2, 3, 10, 48, 90, 120, 250 }) do
	local out_u = agy.short_utf8(failing, max_len)
	local len_u = assert_valid_utf8(out_u, "agy.short_utf8 failing max=" .. tostring(max_len))
	check(len_u <= math.max(0, max_len), "agy.short_utf8 len <= max_chars at " .. tostring(max_len))

	local out_t = agy.short_text(failing, max_len)
	local len_t = assert_valid_utf8(out_t, "agy.short_text failing max=" .. tostring(max_len))
	check(len_t <= math.max(0, max_len), "agy.short_text len <= max_chars at " .. tostring(max_len))
end

check(agy.short_utf8("đợề🎬🔥", 1) == "…", "agy.short_utf8 max_chars=1 returns ellipsis when longer")
check(agy.short_utf8("đ", 1) == "đ", "agy.short_utf8 max_chars=1 keeps single char")
check(agy.short_utf8("đợề🎬🔥", 2) == "đ…", "agy.short_utf8 max_chars=2 keeps 1 char + ellipsis")
check(agy.short_utf8("đợề🎬🔥", 4) == "đợề…", "agy.short_utf8 max_chars=4 keeps 3 chars + ellipsis")
check(agy.short_utf8("đợề🎬🔥", 5) == "đợề🎬🔥", "agy.short_utf8 exact fit has no ellipsis")
check(agy.short_text(nil, 10) == "", "agy.short_text nil returns empty")
check(agy.short_text("", 10) == "", "agy.short_text empty returns empty")
check(agy.short_text("a\nb\tc", 10) == "a b c", "agy.short_text collapses whitespace")

for idx, bad in ipairs(bad_inputs) do
	for _, lim in ipairs({ 0, 1, 2, 3, 5, 20 }) do
		local out_u = agy.short_utf8(bad, lim)
		local len_u = assert_valid_utf8(out_u, "agy.short_utf8 malformed#" .. tostring(idx) .. " lim=" .. tostring(lim))
		check(len_u <= lim, "agy.short_utf8 malformed len <= lim at " .. tostring(lim))

		local out_t = agy.short_text(bad, lim)
		local len_t = assert_valid_utf8(out_t, "agy.short_text malformed#" .. tostring(idx) .. " lim=" .. tostring(lim))
		check(len_t <= lim, "agy.short_text malformed len <= lim at " .. tostring(lim))
	end
end

-- 5. shared.automation_short_desc & shared.distinct_auto_summary
check(shared.automation_short_desc(nil) == "", "automation_short_desc nil")
check(shared.automation_short_desc({}) == "", "automation_short_desc empty")
check(
	shared.automation_short_desc({ description = "  Quét fleet\n\tmỗi sáng  ", prompt = "Ignore me" }) == "Quét fleet mỗi sáng",
	"automation_short_desc prefers explicit description and collapses whitespace"
)
check(
	shared.automation_short_desc({
		description = "",
		prompt = "Theo dõi Orca upstream cho TTbot trên devmain. 1) Chạy: bash ~/dev/vibe/sidebar-app/scripts/orca-sync.sh ~/dev/vibe/orca .",
	}, 115) == "Theo dõi Orca upstream cho TTbot trên devmain.",
	"automation_short_desc extracts clean first sentence without splitting file extensions"
)
local skill_prompt = "Kiểm tra trạng thái định kỳ 7 hosts theo skill fleet-config-ops (skills/fleet-config-ops/SKILL.md) và Ma trận Baseline 3 tầng: chạy read-only `node fleet-audit.mjs`."
local skill_short = shared.automation_short_desc({ description = "", prompt = skill_prompt }, 115)
assert_valid_utf8(skill_short, "automation_short_desc SKILL.md")
check(string.find(skill_short, "SKILL.md", 1, true) ~= nil, "automation_short_desc does not split at file extension .md")
local long_single_sentence = "Kiểm tra trạng thái định kỳ 7 hosts theo skill fleet-config-ops (skills/fleet-config-ops/SKILL.md) và Ma trận Baseline 3 tầng: chạy read-only"
local short_long = shared.automation_short_desc({ prompt = long_single_sentence }, 80)
assert_valid_utf8(short_long, "automation_short_desc truncated")
check(utf8.len(short_long) :: number == 81, "automation_short_desc truncates to limit + ellipsis")
check(
	shared.automation_short_desc({ prompt = "#   Kiểm tra định kỳ mỗi ngày\nChi tiết bước 2" }) == "Kiểm tra định kỳ mỗi ngày",
	"automation_short_desc strips markdown heading prefix"
)
check(
	shared.automation_short_desc({ prompt = "- Quét lỗi CI sáng nay\nChi tiết" }) == "Quét lỗi CI sáng nay",
	"automation_short_desc strips markdown bullet prefix"
)

check(shared.distinct_auto_summary(nil) == nil, "distinct_auto_summary nil")
check(shared.distinct_auto_summary({ last_summary = "   " }) == nil, "distinct_auto_summary blank")
check(
	shared.distinct_auto_summary({
		prompt = "Kiểm tra lỗi hằng ngày\nChi tiết 1",
		last_summary = "Kiểm tra lỗi hằng ngày  Chi tiết 1",
	}) == nil,
	"distinct_auto_summary suppresses whitespace-equivalent prompt echo"
)
local long_p = string.rep("Theo dõi hệ thống liên tục mỗi giờ. ", 4)
check(
	shared.distinct_auto_summary({
		prompt = long_p,
		last_summary = string.sub(long_p, 1, 80),
	}) == nil,
	"distinct_auto_summary suppresses >=60 byte prompt prefix echo"
)
check(
	shared.distinct_auto_summary({
		prompt = long_p,
		last_summary = "ui_command_timeout: Tern window did not respond in time",
	}) == "ui_command_timeout: Tern window did not respond in time",
	"distinct_auto_summary keeps real error summary"
)
check(
	shared.distinct_auto_summary({
		prompt = "Run check",
		last_summary = "Đã kích hoạt",
	}) == "Đã kích hoạt",
	"distinct_auto_summary keeps concise status summary"
)

print("ALL " .. tostring(passed) .. " UTF8 TRUNCATE SPEC CHECKS PASSED")
