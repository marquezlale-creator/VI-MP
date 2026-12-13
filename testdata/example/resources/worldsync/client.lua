-- worldsync, client: shows the server's time of day and weather (server.lua) in this game.
-- The clock is set only when it is more than 2 game minutes off (or the server changed it), so it does not jump
-- every few seconds; between the server's updates it is worked out from when the last one came.

local last, got, applied = nil, 0, { rev = nil, weather = nil, frozen = nil }

local function wanted()
	if not last then return nil end
	local t = last.h * 60 + last.m + last.s / 60
	if not last.frozen then t = t + (GetGameTimer() - got) / math.max(100, last.minuteMs or 2000) end
	return t % (24 * 60)
end

local function apply(force)
	local w = last
	local t = wanted()
	if not w or not t then return end
	local now = GetClockHours() * 60 + GetClockMinutes() + GetClockSeconds() / 60
	local off = math.abs(now - t)
	off = math.min(off, 24 * 60 - off)
	if force or off > 2 then
		local whole = math.floor(t)
		SetClockTime(whole // 60, whole % 60, math.floor((t - whole) * 60), false)
	end
	if force or applied.frozen ~= w.frozen then
		PauseClock(w.frozen and true or false, false)
		applied.frozen = w.frozen
	end
	if applied.weather ~= w.weather then
		local secs = tonumber(w.transition) or 0
		SetWeatherType(GetHashKey(w.weather), true, true, secs > 0, secs + 0.0, false, true)
		applied.weather = w.weather
	end
end

local function take(value)
	if type(value) ~= 'table' or not value.h then return end
	last, got = value, GetGameTimer()
	-- The first word from the server sets everything; after that only what is off.
	apply(applied.rev == nil)
	applied.rev = value.rev
end

AddStateBagChangeHandler('worldsync', 'global', function(_, _, value) take(value) end)

CreateThread(function()
	take(GlobalState.worldsync)
	while true do
		Wait(1000)
		apply(false)
	end
end)
