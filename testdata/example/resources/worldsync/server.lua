-- worldsync, server: the one clock and weather of the server. Everyone's game shows them (client.lua).
-- Ideas from ReVIved-MP, sixm and gecko-vimp (a server clock at so many ms per game minute, a weather with a
-- transition, sent on join and on change); written for VI:MP as a resource, in the spirit of FiveM's vSync.
--
-- server.cfg:  set worldsync_time "08:30"   set worldsync_minute_ms 2000   set worldsync_frozen false
--              set worldsync_weather "CLEAR"   set worldsync_transition 15
-- Commands (ACE command.time, command.weather, command.freezetime):  /time 18 30   /weather RAIN   /freezetime
-- Exports: setTime(h, m[, s]), getTime() -> h, m, s, freezeTime(on), setWeather(name[, seconds]), getWeather()
-- Others read GlobalState.worldsync: { h, m, s, minuteMs, frozen, weather, transition, rev }.
-- set worldsync_cycle true: the weather changes by itself every worldsync_cycle_minutes ("8-20"), to a weather next
-- to it (no clear sky straight to a storm; sixm's weather graph), over a minute. /weather still sets it.

local DAY = 24 * 60

local function bool(v) return v == true or v == 1 or v == '1' or tostring(v):lower() == 'true' end

local minuteMs = math.max(100, GetConvarInt('worldsync_minute_ms', 2000))
local frozen = bool(GetConvar('worldsync_frozen', 'false'))
local weather, transition = 'CLEAR', math.max(0, math.min(600, GetConvarInt('worldsync_transition', 15)))
-- The clock: game minutes since midnight at `baseAt` (GetGameTimer), and the revision others see change.
local baseMinutes, baseAt, rev = 12 * 60, GetGameTimer(), 0

local function minutesNow()
	if frozen then return baseMinutes end
	return (baseMinutes + (GetGameTimer() - baseAt) / minuteMs) % DAY
end

-- A weather name as the game knows it: letters, digits and _, upper case (its hash is GetHashKey of it).
local function weatherName(name)
	name = tostring(name or ''):upper()
	if #name == 0 or #name > 32 or not name:match('^[A-Z0-9_]+$') then return nil end
	return name
end

local function publish()
	rev = rev + 1
	local t = minutesNow()
	local whole = math.floor(t)
	GlobalState.worldsync = {
		h = whole // 60, m = whole % 60, s = math.floor((t - whole) * 60),
		minuteMs = minuteMs, frozen = frozen, weather = weather, transition = transition, rev = rev,
	}
end

local function setTime(h, m, s)
	h, m, s = tonumber(h), tonumber(m or 0), tonumber(s or 0)
	if not h or not m or not s or h < 0 or h > 23 or m < 0 or m > 59 or s < 0 or s > 59 then return false end
	baseMinutes, baseAt = h * 60 + m + s / 60, GetGameTimer()
	publish()
	return true
end

local function getTime()
	local t = minutesNow()
	local whole = math.floor(t)
	return whole // 60, whole % 60, math.floor((t - whole) * 60)
end

local function freezeTime(on)
	baseMinutes, baseAt = minutesNow(), GetGameTimer()
	frozen = on and true or false
	publish()
	return frozen
end

local function setWeather(name, seconds)
	local w = weatherName(name)
	if not w then return false end
	weather = w
	if seconds ~= nil then transition = math.max(0, math.min(600, tonumber(seconds) or transition)) end
	publish()
	return true
end

exports('setTime', setTime)
exports('getTime', getTime)
exports('freezeTime', freezeTime)
exports('setWeather', setWeather)
exports('getWeather', function() return weather end)

local function reply(src, text)
	if src == 0 then print(text) else TriggerClientEvent('chat:addMessage', src, { args = { 'worldsync', text } }) end
end

RegisterCommand('time', function(src, args)
	local h, m = (args[1] or ''):match('^(%d+):(%d+)$')
	if not h then h, m = args[1], args[2] or 0 end
	if setTime(h, m, 0) then reply(src, ('time set to %02d:%02d'):format(tonumber(h), tonumber(m)))
	else reply(src, 'usage: /time HH MM (or HH:MM)') end
end, true)

RegisterCommand('weather', function(src, args)
	if setWeather(args[1], args[2]) then reply(src, 'weather set to ' .. weather)
	else reply(src, 'usage: /weather NAME [seconds] (CLEAR, EXTRASUNNY, CLOUDS, RAIN, THUNDER...)') end
end, true)

RegisterCommand('freezetime', function(src)
	reply(src, freezeTime(not frozen) and 'time stands still' or 'time goes on')
end, true)

-- Start from the convars, then say the time again every 10 s so a game that drifted is put right.
do
	local h, m = GetConvar('worldsync_time', '12:00'):match('^(%d+):(%d+)$')
	if not setTime(h or 12, m or 0, 0) then setTime(12, 0, 0) end
	if not setWeather(GetConvar('worldsync_weather', 'CLEAR')) then setWeather('CLEAR') end
end
CreateThread(function()
	while true do
		Wait(10000)
		publish()
	end
end)

-- Which weathers may follow which: a sky clears or clouds over step by step.
local NEXT = {
	EXTRASUNNY = { 'CLEAR', 'CLOUDS' },
	CLEAR = { 'EXTRASUNNY', 'CLOUDS', 'CLEAR' },
	CLOUDS = { 'CLEAR', 'OVERCAST', 'EXTRASUNNY' },
	OVERCAST = { 'CLOUDS', 'RAIN', 'CLEARING' },
	RAIN = { 'THUNDER', 'CLEARING', 'OVERCAST' },
	THUNDER = { 'RAIN', 'CLEARING' },
	CLEARING = { 'CLEAR', 'CLOUDS' },
}
function __worldsync_next(w) local n = NEXT[w] or NEXT.CLEAR return n[math.random(#n)] end
if bool(GetConvar('worldsync_cycle', 'false')) then
	local a, b = GetConvar('worldsync_cycle_minutes', '8-20'):match('^%s*([%d.]+)%s*%-%s*([%d.]+)%s*$')
	a, b = tonumber(a) or 8, tonumber(b) or 20
	if b < a then a, b = b, a end
	CreateThread(function()
		while true do
			Wait(math.floor((a + math.random() * (b - a)) * 60000))
			setWeather(__worldsync_next(weather), 60)
		end
	end)
end
