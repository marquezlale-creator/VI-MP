-- wantedshare, server: when a player's wanted level goes up, the teammates near them (Player(id).state.pvpTeam, the
-- server's /team) get at least that level too. Only up, and never from stars that were themselves shared, so two
-- friends never keep each other wanted for good. Off unless ensured; the game drops the police unless vimp.ini says
-- freeroam_wanted=1. Ideas from GotTwoApples' shared wanted level and Kerosene's; written for VI:MP.
-- Not tried in the game yet: the server side is tested (server/tests), the client's natives are the game's own.

local range = GetConvarInt('wantedshare_range', 200)
local everyone = GetConvar('wantedshare_everyone', 'false') == 'true'
local last = {}

local function dist(a, b)
	local pa, pb = GetEntityCoords(GetPlayerPed(a)), GetEntityCoords(GetPlayerPed(b))
	return #(pa - pb)
end

RegisterNetEvent('wantedshare:level', function(level)
	local src = source
	level = math.floor(tonumber(level) or 0)
	if level < 1 or level > 5 then return end
	-- At most once a second from one player.
	local now = GetGameTimer()
	if last[src] and now - last[src] < 1000 then return end
	last[src] = now
	local team = Player(src).state.pvpTeam or 0
	for _, other in ipairs(GetPlayers()) do
		local id = tonumber(other)
		if id ~= src then
			local mate = everyone or (team > 0 and (Player(id).state.pvpTeam or 0) == team)
			if mate and dist(src, id) <= range then
				TriggerClientEvent('wantedshare:raise', id, level, src)
			end
		end
	end
end)

AddEventHandler('playerDropped', function() last[source] = nil end)
