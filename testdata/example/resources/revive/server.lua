-- revive, server: a player whose game says they died is down (Player(id).state.down); another player within
-- revive_reach metres may revive them (E in their game), and with revive_auto_seconds they get up alone after that
-- long. The server checks the distance and that they are down, so a game cannot revive anyone anywhere. Off unless
-- ensured. The idea comes from 4PlayersCoop's revive; written for VI:MP as a resource.
-- Not tried in the game yet: the server side is tested (server/tests), the client's natives are the game's own.

local reach = GetConvarInt('revive_reach', 3)
local auto = GetConvarInt('revive_auto_seconds', 0)
local downAt = {}

local function dist(a, b)
	return #(GetEntityCoords(GetPlayerPed(a)) - GetEntityCoords(GetPlayerPed(b)))
end

local function up(id, by)
	if not downAt[id] then return end
	downAt[id] = nil
	Player(id).state:set('down', false, true)
	TriggerClientEvent('revive:up', id, by or 0)
end

-- The server's own death event (baseevents): no client script needed to know.
AddEventHandler('baseevents:onPlayerDied', function() downAt[source] = GetGameTimer(); Player(source).state:set('down', true, true) end)
AddEventHandler('baseevents:onPlayerKilled', function() downAt[source] = GetGameTimer(); Player(source).state:set('down', true, true) end)

RegisterNetEvent('revive:help', function(target)
	local src, target = source, tonumber(target) or 0
	if target == src or not downAt[target] or downAt[src] then return end
	if dist(src, target) > reach then return end
	print(('%s revived %s'):format(GetPlayerName(src), GetPlayerName(target)))
	up(target, src)
end)

-- The game respawned the player by itself (its own respawn): no longer down.
RegisterNetEvent('revive:respawned', function() up(source) end)

AddEventHandler('playerDropped', function() downAt[source] = nil end)

if auto > 0 then
	CreateThread(function()
		while true do
			Wait(1000)
			local now = GetGameTimer()
			for id, at in pairs(downAt) do
				if now - at >= auto * 1000 then up(id, 0) end
			end
		end
	end)
end
