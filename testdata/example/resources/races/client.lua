-- races, client: a blip on the next checkpoint (server.lua says which), cleared at the end. The blip style is the
-- one player blips use; if the game refuses it, the chat still says where the next checkpoint is.
local blip
local STYLE = GetHashKey('blip_style_buddy')

local function clear()
	if blip then pcall(ClearBlip, blip) blip = nil end
end

RegisterNetEvent('races:next', function(x, y, z, index, total, lap, laps)
	clear()
	local ok, b = pcall(BlipAddForCoords, STYLE, vector3(x, y, z))
	if ok and b and b ~= 0 then blip = b end
	local me = GetEntityCoords(PlayerPedId())
	local d = math.floor(#(me - vector3(x, y, z)))
	TriggerEvent('chat:addMessage', { args = { 'race', ('checkpoint %d/%d, lap %d/%d: %d m'):format(index, total, lap, laps, d) } })
end)

RegisterNetEvent('races:done', clear)
AddEventHandler('onResourceStop', function(name) if name == GetCurrentResourceName() then clear() end end)
