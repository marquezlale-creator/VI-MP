-- revive, client: E near a player who is down (their state bag says so) asks the server to revive them; when the
-- server says we are up, the game brings us back where we lie.
local function nearestDown()
	local me = PlayerPedId()
	local at = GetEntityCoords(me)
	for _, id in ipairs(GetActivePlayers and GetActivePlayers() or {}) do
		local sid = GetPlayerServerId(id)
		if sid ~= GetPlayerServerId(PlayerId()) and Player(sid).state.down then
			local ped = GetPlayerPed(id)
			if ped ~= 0 and #(GetEntityCoords(ped) - at) <= 3.0 then return sid end
		end
	end
end

RegisterNetEvent('revive:up', function()
	local ped = PlayerPedId()
	ResurrectPed(ped)
	SetEntityHealth(ped, 200, 0, false, false)
end)

CreateThread(function()
	local wasDead = false
	while true do
		Wait(0)
		local dead = IsEntityDead(PlayerPedId())
		if wasDead and not dead and LocalPlayer.state.down then TriggerServerEvent('revive:respawned') end
		wasDead = dead
		if not dead and IsControlJustPressed(0, 38) then  -- E
			local target = nearestDown()
			if target then TriggerServerEvent('revive:help', target) end
		end
	end
end)
