-- races, server: checkpoint races judged by the server. A track is a list of points made in the game with
-- /race record <track> (each call adds where the player stands; kept with the resource's KVP). /race join <track>
-- opens or joins its lobby, /race start (the one who opened it) counts down, then the server follows every racer:
-- the next checkpoint counts only within races_radius metres and in order, a jump of over 150 m between two looks
-- (a teleport) puts a racer out, and the places and times go to everyone in the race. /race leave, /race list,
-- /race laps <n>, /race delete <track> (its maker). Ideas from GotTwoApples' and gecko-vimp's race modes, Kerosene's
-- race notes; written for VI:MP. The client side (blips) is not tried in the game yet; the server side is tested.

local countdown = GetConvarInt('races_countdown', 5)
local radius = GetConvarInt('races_radius', 12)
local limitMs = GetConvarInt('races_limit_minutes', 15) * 60000
local MAX_POINTS, MAX_NAME, TELEPORT = 64, 24, 150.0

local tracks = {}   -- name -> { maker = license, points = { {x, y, z}... }, laps = n }
local races = {}    -- track name -> { host, state = 'lobby'|'countdown'|'racing', racers = { [id] = {...} }, startAt }
local inRace = {}   -- player id -> track name

local function say(target, text) TriggerClientEvent('chat:addMessage', target, { args = { 'race', text } }) end

local function licenseOf(id)
	for _, v in ipairs(GetPlayerIdentifiers(id)) do
		if v:sub(1, 8) == 'license:' then return v end
	end
	return 'player:' .. GetPlayerName(id)
end

local function save(name)
	local t = tracks[name]
	if t then SetResourceKvp('track:' .. name, json.encode(t)) else DeleteResourceKvp('track:' .. name) end
end

local function load()
	if not StartFindKvp then return end
	local h = StartFindKvp('track:')
	if h == -1 then return end
	while true do
		local k = FindKvp(h)
		if not k then break end
		local ok, t = pcall(json.decode, GetResourceKvpString(k) or '')
		if ok and type(t) == 'table' and type(t.points) == 'table' then tracks[k:sub(7)] = t end
	end
	EndFindKvp(h)
end
load()

local function posOf(id)
	local p = GetEntityCoords(GetPlayerPed(id))
	return p
end

local function dist(p, q) return math.sqrt((p.x - q[1]) ^ 2 + (p.y - q[2]) ^ 2 + (p.z - q[3]) ^ 2) end

local function sendNext(id, race, r)
	local t = tracks[race.track]
	local cp = t.points[r.next]
	TriggerClientEvent('races:next', id, cp[1], cp[2], cp[3], r.next, #t.points, r.lap, t.laps or 1)
end

local function leave(id, why)
	local name = inRace[id]
	if not name then return end
	inRace[id] = nil
	local race = races[name]
	if not race then return end
	race.racers[id] = nil
	TriggerClientEvent('races:done', id)
	if why then say(id, why) end
	if next(race.racers) == nil then races[name] = nil end
end

local function finish(name)
	local race = races[name]
	if not race then return end
	local list = {}
	for id, r in pairs(race.racers) do list[#list + 1] = { id = id, r = r } end
	table.sort(list, function(a, b)
		if a.r.time and b.r.time then return a.r.time < b.r.time end
		if a.r.time or b.r.time then return a.r.time ~= nil end
		return a.id < b.id
	end)
	for _, e in ipairs(list) do
		local lines = {}
		for i, o in ipairs(list) do
			lines[#lines + 1] = o.r.time and ('%d. %s %.2f s'):format(i, GetPlayerName(o.id), o.r.time / 1000)
				or ('-. %s %s'):format(GetPlayerName(o.id), o.r.out or 'did not finish')
		end
		say(e.id, name .. ': ' .. table.concat(lines, ', '))
		inRace[e.id] = nil
		TriggerClientEvent('races:done', e.id)
	end
	TriggerEvent('races:finished', name, list[1] and list[1].r.time and list[1].id or nil)
	races[name] = nil
end

local function start(name)
	local race = races[name]
	race.state = 'countdown'
	for id in pairs(race.racers) do say(id, ('%s starts in %d s'):format(name, countdown)) end
	SetTimeout(countdown * 1000, function()
		if races[name] ~= race then return end
		race.state, race.startAt = 'racing', GetGameTimer()
		for id, r in pairs(race.racers) do
			r.last = posOf(id)
			say(id, 'Go!')
			sendNext(id, race, r)
		end
	end)
end

-- Every 200 ms: each racer's place against its next checkpoint.
CreateThread(function()
	while true do
		Wait(200)
		local now = GetGameTimer()
		for name, race in pairs(races) do
			if race.state == 'racing' then
				local t, open = tracks[name], 0
				for id, r in pairs(race.racers) do
					if not r.time and not r.out then
						local p = posOf(id)
						if r.last and #(p - r.last) > TELEPORT then
							r.out = 'out (moved too far at once)'
							say(id, 'Out of the race: you moved over 150 m at once')
							TriggerClientEvent('races:done', id)
						else
							r.last = p
							if dist(p, t.points[r.next]) <= radius then
								r.next = r.next + 1
								if r.next > #t.points then r.next, r.lap = 1, r.lap + 1 end
								if r.lap > (t.laps or 1) then
									r.time = now - race.startAt
									race.places = (race.places or 0) + 1
									say(id, ('Finished %d. in %.2f s'):format(race.places, r.time / 1000))
									TriggerClientEvent('races:done', id)
								else
									sendNext(id, race, r)
								end
							end
						end
					end
					if not r.time and not r.out then open = open + 1 end
				end
				if open == 0 or now - race.startAt > limitMs then finish(name) end
			end
		end
	end
end)

RegisterCommand('race', function(src, args)
	if src == 0 then return end
	local verb, name = args[1] or 'list', args[2]
	if name then name = name:lower():gsub('[^%w_%-]', ''):sub(1, MAX_NAME) end
	if verb == 'list' then
		local names = {}
		for n, t in pairs(tracks) do names[#names + 1] = ('%s (%d points%s)'):format(n, #t.points, races[n] and ', ' .. races[n].state or '') end
		table.sort(names)
		say(src, #names > 0 and table.concat(names, ', ') or 'no tracks: /race record <name> where each checkpoint goes')
	elseif verb == 'record' and name and name ~= '' then
		local t = tracks[name]
		if t and t.maker ~= licenseOf(src) then return say(src, name .. ' is someone else\'s track') end
		if races[name] then return say(src, name .. ' is being raced') end
		t = t or { maker = licenseOf(src), points = {}, laps = 1 }
		if #t.points >= MAX_POINTS then return say(src, ('at most %d points'):format(MAX_POINTS)) end
		local p = posOf(src)
		t.points[#t.points + 1] = { p.x, p.y, p.z }
		tracks[name] = t
		save(name)
		say(src, ('%s: checkpoint %d'):format(name, #t.points))
	elseif verb == 'laps' and name and tracks[name] then
		local n = math.floor(tonumber(args[3]) or 0)
		if tracks[name].maker ~= licenseOf(src) or n < 1 or n > 20 then return say(src, '/race laps <your track> <1-20>') end
		tracks[name].laps = n
		save(name)
		say(src, ('%s: %d laps'):format(name, n))
	elseif verb == 'delete' and name and tracks[name] then
		if tracks[name].maker ~= licenseOf(src) then return say(src, name .. ' is someone else\'s track') end
		if races[name] then return say(src, name .. ' is being raced') end
		tracks[name] = nil
		save(name)
		say(src, name .. ' deleted')
	elseif verb == 'join' and name and tracks[name] then
		if #tracks[name].points < 2 then return say(src, name .. ' needs at least 2 points') end
		if inRace[src] then leave(src) end
		local race = races[name]
		if race and race.state ~= 'lobby' then return say(src, name .. ' has started') end
		if not race then
			race = { track = name, host = src, state = 'lobby', racers = {} }
			races[name] = race
		end
		race.racers[src] = { next = 1, lap = 1 }
		inRace[src] = name
		for id in pairs(race.racers) do say(id, ('%s joined %s (%d in)'):format(GetPlayerName(src), name, (function() local n = 0 for _ in pairs(race.racers) do n = n + 1 end return n end)())) end
		if race.host == src then say(src, '/race start when everyone is in') end
	elseif verb == 'start' then
		local race = inRace[src] and races[inRace[src]]
		if not race or race.host ~= src or race.state ~= 'lobby' then return say(src, 'only the one who opened a lobby starts it') end
		start(race.track)
	elseif verb == 'leave' then
		leave(src, 'left the race')
	else
		say(src, '/race list | record <track> | laps <track> <n> | delete <track> | join <track> | start | leave')
	end
end)

AddEventHandler('playerDropped', function() leave(source) end)
