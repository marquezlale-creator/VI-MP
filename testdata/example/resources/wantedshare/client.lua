-- wantedshare, client: says our wanted level when it goes up on its own, and takes a teammate's (server.lua): only
-- up, and a level we were given is not said again.
local me = PlayerId()
local given, said = 0, 0

RegisterNetEvent('wantedshare:raise', function(level)
	if level > GetPlayerWantedLevel(me) then
		ViRaisePlayerWantedLevel(me, level)
		given = level
	end
end)

CreateThread(function()
	while true do
		Wait(1000)
		local level = GetPlayerWantedLevel(me)
		if level == 0 then given, said = 0, 0 end
		-- Our own stars only: higher than what we were given, and than what we said.
		if level > given and level > said then
			said = level
			TriggerServerEvent('wantedshare:level', level)
		end
	end
end)
