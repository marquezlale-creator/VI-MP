-- VI:MP's FiveM-compatible scripting layer, run in every resource's Lua state before its scripts.
-- The host (Rust) gives `__host` (primitives) and `msgpack`; this builds the FiveM API on them:
-- the scheduler (CreateThread, Wait, SetTimeout, promises), events, exports, commands, convars,
-- state bags, vectors and function references. Shared by the server and, later, vimp.asi.

local host = __host
__host = nil
local RES = host.resource_name()
local IS_SERVER = host.is_server()

-- ---- vectors ---------------------------------------------------------------------------------
local vec_mt = {}
local names = { x = 1, y = 2, z = 3, w = 4 }
local function mkvec(n, ...)
	local v = { ... }
	for i = 1, n do v[i] = tonumber(v[i]) or 0.0 end
	return setmetatable(v, vec_mt[n])
end
local function vop(op)
	return function(a, b)
		local n = type(a) == 'table' and rawlen(a) or rawlen(b)
		local r = {}
		for i = 1, n do
			local x, y = a, b
			if type(a) == 'table' then x = rawget(a, i) or 0.0 end
			if type(b) == 'table' then y = rawget(b, i) or 0.0 end
			r[i] = op(x, y)
		end
		return mkvec(n, table.unpack(r, 1, n))
	end
end
for n = 2, 4 do
	vec_mt[n] = {
		__vimp_vec = n,
		__index = function(v, k)
			local i = names[k]
			if i and i <= n then return rawget(v, i) end
			if k == 'xy' then return mkvec(2, v[1], v[2]) end
			if k == 'xyz' and n >= 3 then return mkvec(3, v[1], v[2], v[3]) end
			return nil
		end,
		__newindex = function(v, k, val)
			local i = names[k]
			if i and i <= n then rawset(v, i, val) end
		end,
		__add = vop(function(a, b) return a + b end),
		__sub = vop(function(a, b) return a - b end),
		__mul = vop(function(a, b) return a * b end),
		__div = vop(function(a, b) return a / b end),
		__unm = function(v)
			local r = {}
			for i = 1, n do r[i] = -rawget(v, i) end
			return mkvec(n, table.unpack(r, 1, n))
		end,
		__len = function(v)
			local s = 0
			for i = 1, n do s = s + rawget(v, i) ^ 2 end
			return math.sqrt(s)
		end,
		__eq = function(a, b)
			for i = 1, n do if rawget(a, i) ~= rawget(b, i) then return false end end
			return true
		end,
		__tostring = function(v)
			local p = {}
			for i = 1, n do p[i] = tostring(rawget(v, i)) end
			return ('vector%d(%s)'):format(n, table.concat(p, ', '))
		end,
	}
end
-- CfxLua (third_party/cfxlua) has vectors as a type of its own, FiveM's: these are for a plain Lua.
if not _VERSION:find('LuaGLM', 1, true) then
	function vector2(x, y) return mkvec(2, x, y) end
	function vector3(x, y, z)
		if type(x) == 'table' then return mkvec(3, x[1], x[2], x[3]) end
		return mkvec(3, x, y or x, z or x)
	end
	function vector4(x, y, z, w) return mkvec(4, x, y, z, w) end
	vec = vector3
end

-- ---- the scheduler -----------------------------------------------------------------------------
-- A thread: a coroutine, when it wakes, and the `source` it ran with.
local threads = {}
local current = nil
-- The scheduler's own: resource code may get watched versions of these (the watchdog, at the end).
local co_resume = coroutine.resume

local function step(t, ...)
	local prev = current
	current = t
	source = t.src
	local ok, res = co_resume(t.co, ...)
	current = prev
	source = prev and prev.src or nil
	if not ok then
		host.error(debug.traceback(t.co, tostring(res)))
		return
	end
	if coroutine.status(t.co) ~= 'dead' then
		t.wake = host.now() + (tonumber(res) or 0)
		threads[#threads + 1] = t
	end
end

local function spawn(fn, src, ...)
	step({ co = coroutine.create(fn), src = src, wake = 0 }, ...)
end

Citizen = {}
function Citizen.CreateThread(fn) spawn(fn, nil) end
function Citizen.CreateThreadNow(fn) spawn(fn, nil) end
function Citizen.Wait(ms)
	if not current or coroutine.running() ~= current.co then
		error('Wait() outside a thread: use CreateThread', 2)
	end
	coroutine.yield(ms or 0)
end
function Citizen.SetTimeout(ms, fn)
	spawn(function()
		Citizen.Wait(ms)
		fn()
	end, nil)
end
function Citizen.Trace(s) host.print(tostring(s)) end
CreateThread = Citizen.CreateThread
CreateThreadNow = Citizen.CreateThreadNow
Wait = Citizen.Wait
SetTimeout = Citizen.SetTimeout

-- The host calls this every tick: wake the threads that are due.
function __vimp_tick()
	local now = host.now()
	local due, keep = {}, {}
	for _, t in ipairs(threads) do
		if t.wake <= now then due[#due + 1] = t else keep[#keep + 1] = t end
	end
	threads = keep
	for _, t in ipairs(due) do step(t) end
end

-- promises (the subset resources use)
promise = {}
promise.__index = promise
function promise.new() return setmetatable({ state = 0 }, promise) end
function promise:resolve(v)
	if self.state == 0 then self.state, self.value = 1, v end
end
function promise:reject(e)
	if self.state == 0 then self.state, self.value = 2, e end
end
function promise:next(f)
	CreateThread(function()
		local v = Citizen.Await(self)
		f(v)
	end)
end
function Citizen.Await(p)
	while p.state == 0 do Citizen.Wait(0) end
	if p.state == 2 then error(p.value, 2) end
	return p.value
end

-- ---- the resources' database (server): oxmysql's MySQL.*, mysql-async's MySQL.Async / MySQL.Sync ----------
-- The host runs the SQL on a thread of its own (server/src/db.rs, SQLite); answers come back through
-- __vimp_db_reply. A callback gets the result (nil on an error, which is printed); `.await` waits for it in a thread.
if host.db_submit then
	local calls = {}
	function __vimp_db_reply(id, ok, result)
		local cb = calls[id]
		calls[id] = nil
		if cb then spawn(function() cb(ok, result) end, nil) end
	end
	local function submit(kind, sql, params)
		local id, err = host.db_submit(kind, sql, params)
		if not id then error('[oxmysql] ' .. tostring(err), 3) end
		return id
	end
	local function call(kind, sql, params, cb)
		if type(params) == 'function' then params, cb = nil, params end
		calls[submit(kind, sql, params)] = function(ok, r)
			if not ok then
				print('^1[oxmysql] ' .. tostring(r) .. '^0')
				if kind == 'transaction' then r = false else r = nil end  -- oxmysql: false for a failed transaction
			end
			if cb then cb(r) end
		end
	end
	local function await(kind, sql, params)
		local p = promise.new()
		calls[submit(kind, sql, params)] = function(ok, r)
			if ok then
				p:resolve(r)
			elseif kind == 'transaction' then  -- oxmysql: a failed transaction is false, not an error
				print('^1[oxmysql] ' .. tostring(r) .. '^0')
				p:resolve(false)
			else
				p:reject('[oxmysql] ' .. tostring(r))
			end
		end
		return Citizen.Await(p)
	end
	local function kind(k)
		return setmetatable({ await = function(sql, params) return await(k, sql, params) end }, {
			__call = function(_, sql, params, cb) return call(k, sql, params, cb) end,
		})
	end
	MySQL = {
		query = kind('query'), execute = kind('query'), single = kind('single'), scalar = kind('scalar'),
		insert = kind('insert'), update = kind('update'), prepare = kind('prepare'), transaction = kind('transaction'),
		rawExecute = kind('query'),
		ready = function(cb) SetTimeout(0, cb) end,
		isReady = function() return true end,
		awaitConnection = function() return true end,
	}
	MySQL.Async = {
		fetchAll = function(sql, p, cb) call('query', sql, p, cb) end,
		fetchScalar = function(sql, p, cb) call('scalar', sql, p, cb) end,
		fetchSingle = function(sql, p, cb) call('single', sql, p, cb) end,
		execute = function(sql, p, cb) call('update', sql, p, cb) end,
		insert = function(sql, p, cb) call('insert', sql, p, cb) end,
		transaction = function(q, p, cb) call('transaction', q, p, cb) end,
	}
	MySQL.Sync = {
		fetchAll = function(sql, p) return await('query', sql, p) end,
		fetchScalar = function(sql, p) return await('scalar', sql, p) end,
		fetchSingle = function(sql, p) return await('single', sql, p) end,
		execute = function(sql, p) return await('update', sql, p) end,
		insert = function(sql, p) return await('insert', sql, p) end,
		transaction = function(q, p) return await('transaction', q, p) end,
	}
	-- exports.oxmysql:<name>(...) when no resource named oxmysql runs (prelude_compat looks here).
	__vimp_oxmysql = {}
	for _, k in ipairs({ 'query', 'execute', 'single', 'scalar', 'insert', 'update', 'prepare', 'transaction', 'rawExecute' }) do
		__vimp_oxmysql[k] = function(sql, params, cb) return MySQL[k](sql, params, cb) end
		__vimp_oxmysql[k .. '_async'] = function(sql, params) return MySQL[k].await(sql, params) end
	end
	__vimp_oxmysql.isReady = function() return true end
	__vimp_oxmysql.awaitConnection = function() return true end
end

-- ---- function references -------------------------------------------------------------------------
-- A function passed to another resource (or over the network) travels as "resource:id".
local refs, nextRef = {}, 0
function __vimp_reffunc(fn)
	nextRef = nextRef + 1
	refs[nextRef] = fn
	return RES .. ':' .. nextRef
end
function __vimp_callref(id, payload)
	local fn = refs[tonumber(id)]
	if not fn then error('no such function reference ' .. tostring(id)) end
	return msgpack.pack_args(fn(msgpack.unpack_args(payload)))
end
local ref_mt = {
	__call = function(self, ...)
		return msgpack.unpack_args(host.call_ref(self.__cfx_functionReference, msgpack.pack_args(...)))
	end,
}
function __vimp_makeref(r)
	local res, id = r:match('^(.*):(%d+)$')
	if res == RES then return refs[tonumber(id)] end
	return setmetatable({ __cfx_functionReference = r }, ref_mt)
end

-- ---- events --------------------------------------------------------------------------------------
local handlers, netSafe, nextKey = {}, {}, 0
local invoking = nil

function AddEventHandler(name, fn)
	nextKey = nextKey + 1
	handlers[name] = handlers[name] or {}
	handlers[name][#handlers[name] + 1] = { key = nextKey, fn = fn }
	return { key = nextKey, name = name }
end
function RemoveEventHandler(h)
	local list = h and handlers[h.name]
	if not list then return end
	for i, e in ipairs(list) do
		if e.key == h.key then table.remove(list, i) return end
	end
end
function RegisterNetEvent(name, fn)
	netSafe[name] = true
	if fn then return AddEventHandler(name, fn) end
end
RegisterServerEvent = RegisterNetEvent
AddNetEventHandler = RegisterNetEvent

-- The host: event `name` with packed arguments. `src`: the player it came from (net events) or nil.
function __vimp_dispatch(name, payload, src, fromNet, invoker)
	if fromNet and not netSafe[name] then return end
	local list = handlers[name]
	if not list or #list == 0 then return end
	local args = table.pack(msgpack.unpack_args(payload))
	local prevInv = invoking
	invoking = invoker
	for _, h in ipairs({ table.unpack(list) }) do
		spawn(function() h.fn(table.unpack(args, 1, args.n)) end, src)
	end
	invoking = prevInv
end

function TriggerEvent(name, ...)
	host.trigger_local(name, msgpack.pack_args(...))
end

-- ---- playerConnecting (server) -------------------------------------------------------------------
-- FiveM's deferrals. The host keeps them (one per resource and connection) and decides; here they are
-- only said. `id` is the temporary source of the player who is connecting.
if IS_SERVER then
	-- The text of an Adaptive Card's TextBlocks, in order: all of a card VI:MP shows.
	local function cardText(node, out, depth)
		if type(node) ~= 'table' or depth > 16 then return out end
		if node.type == 'TextBlock' and type(node.text) == 'string' then out[#out + 1] = node.text end
		for _, key in ipairs({ 'body', 'items', 'columns' }) do
			if type(node[key]) == 'table' then
				for _, child in ipairs(node[key]) do cardText(child, out, depth + 1) end
			end
		end
		return out
	end

	function __vimp_connecting(playerName, id)
		local list = handlers['playerConnecting']
		if not list or #list == 0 then return end
		local function say(op, text) host.deferral(id, op, text == nil and '' or tostring(text)) end
		local function setKickReason(reason) say('reason', reason) end
		local deferrals = {
			defer = function() say('defer') end,
			update = function(message) say('update', message) end,
			presentCard = function(card)
				if type(card) == 'string' then
					local ok, v = pcall(json.decode, card)
					card = ok and v or nil
				end
				say('card', table.concat(cardText(card, {}, 0), ' '))
			end,
			done = function(reason)
				if reason == nil then
					say('done')
				else
					say('reject', type(reason) == 'string' and reason or 'Unknown error')
				end
			end,
			-- Data for the client's loading screen: VI:MP has none.
			handover = function() end,
		}
		for _, h in ipairs({ table.unpack(list) }) do
			spawn(function() h.fn(playerName, setKickReason, deferrals) end, id)
		end
	end
end

function GetInvokingResource()
	if invoking == RES then return nil end
	return invoking
end

if IS_SERVER then
	-- Like `start x` / `stop x` on the console, but needing no command right (FiveM's natives): it happens once
	-- the script that asked has returned. True if it was asked for.
	function StartResource(name) return host.resource_op('start', tostring(name)) end
	function StopResource(name) return host.resource_op('stop', tostring(name)) end
	function TriggerClientEvent(name, target, ...)
		host.trigger_client(name, tostring(target), msgpack.pack_args(...))
	end
	function TriggerClientEventInternal(name, target, payload, len)
		host.trigger_client(name, tostring(target), payload)
	end
	-- In pieces, at so many bytes a second (0: 25 000), so a large event does not hold back the others.
	TriggerLatentClientEvent = function(name, target, bps, ...)
		host.trigger_client_latent(name, tostring(target), msgpack.pack_args(...), tonumber(bps) or 0)
	end
	function TriggerLatentClientEventInternal(name, target, payload, len, bps)
		host.trigger_client_latent(name, tostring(target), payload, tonumber(bps) or 0)
	end
else
	function TriggerServerEvent(name, ...)
		host.trigger_server(name, msgpack.pack_args(...))
	end
	TriggerLatentServerEvent = function(name, bps, ...)
		host.trigger_server_latent(name, msgpack.pack_args(...), tonumber(bps) or 0)
	end
	function TriggerServerEventInternal(name, payload, len)
		host.trigger_server(name, payload)
	end
	function TriggerLatentServerEventInternal(name, payload, len, bps)
		host.trigger_server_latent(name, payload, tonumber(bps) or 0)
	end
end

-- ---- exports -------------------------------------------------------------------------------------
local myExports = {}
function __vimp_export(name, payload, invoker)
	local fn = myExports[name]
	if not fn then error(('no such export %s in resource %s'):format(name, RES)) end
	local prev = invoking
	invoking = invoker
	-- In a coroutine of ours: an export may Wait (FiveM allows it). If it does, it carries on as a
	-- thread here and the caller gets no results.
	local t = { co = coroutine.create(fn), src = source, wake = 0 }
	local args = table.pack(msgpack.unpack_args(payload))
	local prevCur = current
	current = t
	local r = table.pack(co_resume(t.co, table.unpack(args, 1, args.n)))
	current = prevCur
	invoking = prev
	if not r[1] then error(debug.traceback(t.co, tostring(r[2])), 0) end
	if coroutine.status(t.co) ~= 'dead' then
		t.wake = host.now() + (tonumber(r[2]) or 0)
		threads[#threads + 1] = t
		return msgpack.pack_args()
	end
	return msgpack.pack_args(table.unpack(r, 2, r.n))
end
local proxies = {}
exports = setmetatable({}, {
	__call = function(_, name, fn) myExports[name] = fn end,
	__index = function(_, res)
		if proxies[res] then return proxies[res] end
		local proxy
		proxy = setmetatable({}, {
			__index = function(_, fname)
				return function(first, ...)
					local args = table.pack(...)
					if first ~= proxy then args = table.pack(first, ...) end
					if res == RES then
						local fn = myExports[fname]
						if not fn then error(('no such export %s in resource %s'):format(fname, res), 2) end
						return fn(table.unpack(args, 1, args.n))
					end
					return msgpack.unpack_args(host.call_export(res, fname, msgpack.pack_args(table.unpack(args, 1, args.n))))
				end
			end,
		})
		proxies[res] = proxy
		return proxy
	end,
})

-- ---- commands --------------------------------------------------------------------------------------
local commands = {}
function RegisterCommand(name, fn, restricted)
	commands[name:lower()] = fn
	host.register_command(name:lower(), restricted and true or false)
end
function __vimp_command(name, src, raw)
	local fn = commands[name]
	if not fn then return end
	local args = {}
	for w in raw:gmatch('%S+') do args[#args + 1] = w end
	table.remove(args, 1)
	spawn(function() fn(src, args, raw) end, src)
end
function ExecuteCommand(line) host.execute(line) end

-- ---- convars ---------------------------------------------------------------------------------------
function GetConvar(name, def) return host.get_convar(name) or def end
function GetConvarInt(name, def)
	local v = tonumber(host.get_convar(name))
	if v then return math.floor(v) end
	return def
end
function GetConvarFloat(name, def) return tonumber(host.get_convar(name)) or def end
function GetConvarBool(name, def)
	local v = host.get_convar(name)
	if v == nil then return def end
	return v == 'true' or v == '1'
end
if IS_SERVER then
	function SetConvar(name, v) host.set_convar(name, tostring(v), false) end
	function SetConvarReplicated(name, v) host.set_convar(name, tostring(v), true) end
	SetConvarServerInfo = SetConvarReplicated
end

-- ---- state bags ------------------------------------------------------------------------------------
local bags = {}
local function bag(name)
	if bags[name] then return bags[name] end
	local b = {}
	local methods = {
		set = function(self, k, v, replicated)
			host.state_set(name, k, msgpack.pack(v), replicated ~= false)
		end,
	}
	setmetatable(b, {
		__index = function(_, k)
			if methods[k] then return methods[k] end
			local p = host.state_get(name, k)
			if p == nil then return nil end
			return msgpack.unpack(p)
		end,
		__newindex = function(_, k, v) host.state_set(name, k, msgpack.pack(v), true) end,
	})
	bags[name] = b
	return b
end
GlobalState = bag('global')
function Player(id) return { state = bag('player:' .. tostring(id)) } end
function Entity(id) return { state = bag('entity:' .. tostring(id)) } end
if not IS_SERVER then
	LocalPlayer = Player(host.my_server_id())
end

local stateHandlers, nextState = {}, 0
function AddStateBagChangeHandler(key, filter, fn)
	nextState = nextState + 1
	stateHandlers[nextState] = { key = key, filter = filter, fn = fn }
	return nextState
end
function RemoveStateBagChangeHandler(id) stateHandlers[id] = nil end
function __vimp_statechange(bagName, key, payload, replicated)
	local value = msgpack.unpack(payload)
	for _, h in pairs(stateHandlers) do
		if (h.key == nil or h.key == '' or h.key == key) and (h.filter == nil or h.filter == '' or h.filter == bagName) then
			spawn(function() h.fn(bagName, key, value, 0, replicated) end, nil)
		end
	end
end
function GetPlayerFromStateBagName(name)
	local id = name:match('^player:(%d+)$')
	return id and tonumber(id) or 0
end
function GetEntityFromStateBagName(name)
	local id = name:match('^entity:(%d+)$')
	return id and tonumber(id) or 0
end

-- ---- players (server) -------------------------------------------------------------------------
-- On the server a player's ped is its id (the network id of its entity).
if IS_SERVER then
	function GetPlayers()
		local r = {}
		for i, id in ipairs(host.players()) do r[i] = tostring(id) end
		return r
	end
	function GetNumPlayerIndices() return #host.players() end
	function GetPlayerFromIndex(i)
		local id = host.players()[i + 1]
		return id and tostring(id) or nil
	end
	function GetPlayerName(id) return host.player_name(tonumber(id) or 0) end
	function GetPlayerPed(id) return tonumber(id) or 0 end
	function DoesEntityExist(ent)
		local id = tonumber(ent) or 0
		return host.entity_exists(id) or host.player_pos(id) ~= nil
	end
	function GetEntityCoords(ent)
		local id = tonumber(ent) or 0
		local p = host.entity_pos(id) or host.player_pos(id)
		if not p then return vector3(0.0, 0.0, 0.0) end
		return vector3(p[1], p[2], p[3])
	end
	function GetPlayerIdentifiers(id)
		local n = GetPlayerName(id)
		if not n then return {} end
		return { 'vimp:' .. n }
	end
	function GetPlayerIdentifier(id, i) return GetPlayerIdentifiers(id)[(i or 0) + 1] end
	function GetNumPlayerIdentifiers(id) return #GetPlayerIdentifiers(id) end
	function GetPlayerEndpoint(id) return host.player_endpoint(tonumber(id) or 0) end
	function GetPlayerPing(id) return 0 end
	function DropPlayer(id, reason) host.drop_player(tonumber(id) or 0, tostring(reason or '')) end
	-- Voice: a muted player's voice reaches no one (docs/VOICE.md).
	local muted = {}
	function MumbleSetPlayerMuted(id, m)
		id = tonumber(id) or 0
		muted[id] = m and true or nil
		host.voice_mute(id, m and true or false)
	end
	function MumbleIsPlayerMuted(id) return muted[tonumber(id) or 0] == true end
end

-- ---- players, voice, keys, NUI (client) ----------------------------------------------------------
-- Player indices: ours is the game's own (GetPlayerIndex); another player's is 1000 + its server id
-- (the game has no index for them). Their peds are the ones VI:MP made.
if not IS_SERVER then
	local REMOTE = 1000
	local function nat(n) return host.native(n) end
	local function me() return host.my_server_id() end
	function PlayerId()
		local f = nat('GetPlayerIndex')
		return f and f() or 0
	end
	local function isMe(p) return p == -1 or p == PlayerId() end
	function GetPlayerServerId(p)
		if isMe(p) then return me() end
		if p >= REMOTE then return p - REMOTE end
		return 0
	end
	function GetPlayerFromServerId(id)
		if id == me() then return PlayerId() end
		if host.player_name(id) then return REMOTE + id end
		return -1
	end
	function GetActivePlayers()
		local r = { PlayerId() }
		for _, id in ipairs(host.players()) do r[#r + 1] = REMOTE + id end
		return r
	end
	function GetPlayerPed(p)
		if isMe(p) then return PlayerPedId() end
		if p >= REMOTE then return host.player_ped(p - REMOTE) or 0 end
		return 0
	end
	function GetPlayerName(p)
		if isMe(p) then return host.player_name(me()) end
		if p >= REMOTE then return host.player_name(p - REMOTE) end
		return nil
	end
	function NetworkIsPlayerActive(p) return isMe(p) or (p >= REMOTE and host.player_name(p - REMOTE) ~= nil) end
	NetworkIsPlayerConnected = NetworkIsPlayerActive
	function NetworkIsSessionStarted() return true end
	function NetworkIsInSpectatorMode() return false end
	function GetRenderingCam() return -1 end
	-- Holding INPUT_PUSH_TO_TALK (249) from a script talks (pma-voice's radio does it every frame).
	function SetControlNormal(_, control, value)
		if control == 249 and (value or 0) > 0 and host.voice_ptt then host.voice_ptt() end
	end
	function DisableControlAction() end
	function IsPlayerDead(p)
		if isMe(p) then
			local f = nat('IsPlayerDead')
			return f and f(PlayerId()) or false
		end
		return false
	end

	-- Voice (docs/VOICE.md). Scripts drive it as they drive FiveM's Mumble: the channel we are in,
	-- the channels we listen to, the voice target we talk to (channels and players), the distance
	-- we are heard at, and per-speaker volume and effects. What they set is kept here and handed
	-- to vimp.asi's voice once a frame (host.voice), when it changed. Until a script sets a voice
	-- target, vimp.asi talks to everyone near (its own proximity chat).
	local voice = { proximity = 3.0, channel = 0, target = 0, targets = {}, listens = {}, overrides = {},
		submixes = {}, muted = false }
	__vimp_voice = voice
	local voiceDirty = false  -- only a resource that uses voice hands it over
	local function changed() voiceDirty = true end
	CreateThread(function()
		while true do
			if voiceDirty and host.voice then
				voiceDirty = false
				host.voice(voice)
			end
			Wait(0)
		end
	end)
	function MumbleIsConnected() return true end
	function MumbleSetServerAddress() end
	function MumbleSetVoiceTarget(t) voice.target = t; changed() end
	function MumbleClearVoiceTarget(t) voice.targets[t] = nil; changed() end
	local function tgt(t)
		voice.targets[t] = voice.targets[t] or { channels = {}, players = {} }
		changed()
		return voice.targets[t]
	end
	function MumbleClearVoiceTargetChannels(t) tgt(t).channels = {} end
	function MumbleClearVoiceTargetPlayers(t) tgt(t).players = {} end
	function MumbleAddVoiceTargetChannel(t, ch) tgt(t).channels[ch] = true end
	function MumbleRemoveVoiceTargetChannel(t, ch) tgt(t).channels[ch] = nil end
	function MumbleAddVoiceTargetPlayerByServerId(t, id) tgt(t).players[id] = true end
	function MumbleRemoveVoiceTargetPlayerByServerId(t, id) tgt(t).players[id] = nil end
	MumbleAddVoiceTargetPlayer = function(t, p) MumbleAddVoiceTargetPlayerByServerId(t, GetPlayerServerId(p)) end
	function MumbleSetVoiceChannel(ch) voice.channel = ch; changed() end
	function MumbleGetVoiceChannelFromServerId(id)
		if id == me() then return voice.channel end
		return Player(id).state.assignedChannel or 0
	end
	function MumbleAddVoiceChannelListen(ch) voice.listens[ch] = true; changed() end
	function MumbleRemoveVoiceChannelListen(ch) voice.listens[ch] = nil; changed() end
	function MumbleSetTalkerProximity(d) voice.proximity = d; changed() end
	function MumbleGetTalkerProximity() return voice.proximity end
	NetworkSetTalkerProximity = MumbleSetTalkerProximity
	NetworkGetTalkerProximity = MumbleGetTalkerProximity
	function MumbleSetAudioInputDistance() end
	function MumbleSetAudioOutputDistance() end
	function MumbleSetAudioInputIntent() end
	-- Talking: our own voice going out, or a frame from that player in the last quarter second.
	function MumbleIsPlayerTalking(p)
		return host.voice_talking and host.voice_talking(GetPlayerServerId(p)) or false
	end
	NetworkIsPlayerTalking = MumbleIsPlayerTalking
	function MumbleSetVolumeOverrideByServerId(id, v) voice.overrides[id] = v; changed() end
	MumbleSetVolumeOverride = function(p, v) MumbleSetVolumeOverrideByServerId(GetPlayerServerId(p), v) end
	-- Any effect a script puts on a speaker plays as a radio (band-limited) voice.
	function MumbleSetSubmixForServerId(id, submix)
		voice.submixes[id] = (submix and submix ~= -1) and submix or nil
		changed()
	end
	function MumbleSetActive(b) voice.muted = not b; changed() end
	function NetworkSetVoiceActive(b) voice.muted = not b; changed() end
	function NetworkSetVoiceChannel(ch) voice.channel = ch; changed() end
	function NetworkClearVoiceChannel() voice.channel = 0; changed() end

	-- FiveM's audio submixes (radio and phone effects): ids, no effect yet.
	local nextSubmix = 0
	function CreateAudioSubmix()
		nextSubmix = nextSubmix + 1
		return nextSubmix
	end
	function AddAudioSubmixOutput() end
	function SetAudioSubmixEffectRadioFx() end
	function SetAudioSubmixEffectParamInt() end
	function SetAudioSubmixEffectParamFloat() end
	function SetAudioSubmixOutputVolumes() end

	-- The player's Discord status: what the launcher shows in Discord while the game runs (cli/src/discord.rs).
	-- SetDiscordAppId picks the server's own Discord application (its images); without one the launcher uses
	-- VI:MP's, or shows nothing. Buttons take http(s) links only.
	local function presence(key, value)
		if host.rich_presence then host.rich_presence(key, value ~= nil and tostring(value) or nil) end
	end
	function SetRichPresence(text) presence("text", text) end
	function SetDiscordAppId(id) presence("app", id) end
	function SetDiscordRichPresenceAsset(name) presence("asset", name) end
	function SetDiscordRichPresenceAssetText(text) presence("asset_text", text) end
	function SetDiscordRichPresenceAssetSmall(name) presence("small", name) end
	function SetDiscordRichPresenceAssetSmallText(text) presence("small_text", text) end
	function SetDiscordRichPresenceAction(index, label, url)
		local i = tonumber(index)
		if i ~= 0 and i ~= 1 then return end
		if label and url and tostring(url):match("^https?://") then
			presence("button" .. (i + 1), tostring(label) .. "\t" .. tostring(url))
		else
			presence("button" .. (i + 1), nil)
		end
	end

	-- NUI: the resource's `ui_page` in a browser over the game (vimp.exe's WebView2, client/nui.cpp).
	-- SendNUIMessage reaches the page as a `message` event; the page's fetch('https://<resource>/<name>', body)
	-- calls the RegisterNUICallback of that name, with the body decoded as JSON and a function that answers it.
	local nuiCallbacks = {}
	local hasPage = host.nui_has_page and host.nui_has_page() or false
	function SendNUIMessage(msg)
		if not host.nui_message then return end
		host.nui_message(json.encode(msg))
	end
	SendNuiMessage = SendNUIMessage
	function RegisterNUICallback(name, cb)
		nuiCallbacks[tostring(name)] = cb
		-- With no page, a callback whose name says "ready" or "loaded" is called once, a second after it is set
		-- (pma-voice waits for 'uiReady' from a page it would have had).
		local n = tostring(name):lower()
		if not hasPage and (n:find('ready') or n:find('loaded')) then
			SetTimeout(1000, function() cb({}, function() end) end)
		end
	end
	function RegisterNuiCallbackType() end
	function __vimp_nui_call(name, body, id)
		local cb = nuiCallbacks[name]
		local answered = false
		local function answer(r)
			if answered then return end
			answered = true
			if r == nil then r = {} end
			host.nui_reply(id, json.encode(r))
		end
		if not cb then return answer({}) end
		local data = {}
		if body and body ~= '' then
			local ok, v = pcall(json.decode, body)
			data = ok and v or body
		end
		spawn(function() cb(data, answer) end, nil)
	end
	local nuiFocus, nuiCursor = false, false
	function SetNuiFocus(focus, cursor)
		nuiFocus, nuiCursor = focus and true or false, cursor and true or false
		if host.nui_focus then host.nui_focus(nuiFocus, nuiCursor) end
	end
	function SetNuiFocusKeepInput() end
	function IsNuiFocused() return nuiFocus or nuiCursor end
	function IsNuiFocusKeepingInput() return false end

	-- Entities FiveM makes in one call; GTA VI makes them over a few frames, so these wait (call them from a thread).
	-- The model is the game's 64-bit key (GET_ENTITY_MODEL of a car shows one), not a GTA V name hash.
	function CreateVehicle(model, x, y, z, heading)
		if type(x) == 'table' or type(x) == 'vector3' then x, y, z, heading = x.x, x.y, x.z, y end
		local ticket = host.spawn_vehicle(tonumber(model) or 0, x + 0.0, y + 0.0, z + 0.0, (heading or 0.0) + 0.0)
		if not ticket then return 0 end
		while true do
			local r = host.spawn_result(ticket)
			if r ~= nil then return r or 0 end
			Wait(0)
		end
	end
	-- GTA VI keeps weapons as inventory items: `weapon` is the item's hash (joaat of its WEAPONSPEC_* name, or
	-- that name), not a GTA V weapon hash. Only the player's own ped can be given one; the others see it once
	-- it is in the hand, as any weapon. Returns true, or false and why ("unknown weapon", "refused", "not allowed").
	function GiveWeaponToPed(ped, weapon, ammo)
		return host.give_weapon(ped, weapon, math.floor(tonumber(ammo) or 120))
	end
	function DeleteEntity(e) host.delete_entity(e) end
	DeleteVehicle = DeleteEntity
	DeletePed = DeleteEntity
	DeleteObject = DeleteEntity
	-- FiveM gives the ground's height as a second result.
	function GetGroundZFor_3dCoord(x, y, z)
		if type(x) == 'table' or type(x) == 'vector3' then x, y, z = x.x, x.y, x.z end
		local g = host.ground_z(x + 0.0, y + 0.0, (z or 1000.0) + 0.0)
		return g ~= nil, g or 0.0
	end
	GetGroundZFor3dCoord = GetGroundZFor_3dCoord
	-- A model is a 64-bit key in GTA VI; the plain native keeps 32 bits of it.
	function GetEntityModel(e) return host.entity_model(e) end
	function GetVehiclePedIsIn(ped, last)
		if last then
			local f = nat('GetPlayersLastVehicle')
			return f and f() or 0
		end
		if not IsPedInAnyVehicle(ped, false, false, false) then return 0 end
		return GetVehiclePedIsUsing(ped, false)
	end

	-- Keys: RegisterKeyMapping('+cmd', desc, 'keyboard', 'LMENU') runs +cmd on press and -cmd on release.
	function RegisterKeyMapping(cmd, desc, mapper, key) host.key_mapping(cmd, tostring(mapper or 'keyboard'), tostring(key or '')) end
	local rawKeys = {}
	function RegisterRawKeymap(name, onDown, onUp, vk)
		rawKeys[name] = { down = onDown, up = onUp }
		host.raw_keymap(name, tonumber(vk) or 0)
	end
	function __vimp_rawkey(name, down)
		local k = rawKeys[name]
		local f = k and (down and k.down or k.up)
		if f then spawn(f, nil) end
	end

	-- FiveM says the voice server is reached; VI:MP's is always "reached".
	-- Each resource hears it once, from its own state (not TriggerEvent: that would reach the others again).
	SetTimeout(500, function() __vimp_dispatch('mumbleConnected', msgpack.pack_args('vimp', false), nil, false, RES) end)

	-- Everything else by its FiveM name: the game's natives (natives_fivem.inc), looked up once.
	local missing = {}
	setmetatable(_G, {
		__index = function(_, k)
			if type(k) ~= 'string' or missing[k] or not k:match('^%u') then return nil end
			local f = host.native(k)
			if f then
				rawset(_G, k, f)
			else
				missing[k] = true
			end
			return f
		end,
	})
end

-- ---- loading scripts -------------------------------------------------------------------------------
-- FiveM's Lua takes `name` as the hash of "name" (a number at compile time); plain Lua does not.
-- The host loads every script through here: backtick literals outside strings and comments become
-- their hash, then the chunk is compiled as text.
local function backticks(src)
	if not src:find('`', 1, true) then return src end
	local out, i, n = {}, 1, #src
	local function long_level(at)
		local j = at + 1
		while src:sub(j, j) == '=' do j = j + 1 end
		if src:sub(j, j) == '[' then return j - at - 1, j + 1 end
		return nil
	end
	local function skip_long(from, level)
		local close = ']' .. string.rep('=', level) .. ']'
		local e = src:find(close, from, true)
		return e and e + #close or n + 1
	end
	local start = 1
	while i <= n do
		local c = src:sub(i, i)
		if c == '-' and src:sub(i + 1, i + 1) == '-' then
			local level, after = nil, nil
			if src:sub(i + 2, i + 2) == '[' then level, after = long_level(i + 2) end
			if level then
				i = skip_long(after, level)
			else
				local e = src:find('\n', i, true)
				i = e and e + 1 or n + 1
			end
		elseif c == '"' or c == "'" then
			i = i + 1
			while i <= n do
				local d = src:sub(i, i)
				if d == '\\' then
					i = i + 2
				elseif d == c or d == '\n' then
					i = i + 1
					break
				else
					i = i + 1
				end
			end
		elseif c == '[' then
			local level, after = long_level(i)
			if level then i = skip_long(after, level) else i = i + 1 end
		elseif c == '`' then
			local e = src:find('`', i + 1, true)
			if not e then break end
			out[#out + 1] = src:sub(start, i - 1)
			out[#out + 1] = tostring(host.joaat(src:sub(i + 1, e - 1)))
			i = e + 1
			start = i
		else
			i = i + 1
		end
	end
	out[#out + 1] = src:sub(start)
	return table.concat(out)
end
local loadText = load
function __vimp_load(src, name)
	return loadText(backticks(src), name, 't')
end

-- ---- key-value storage per resource, kept on disk (the client's vimp-kvp-*.txt, the server's kvp/*.json) ----
if host.kvp_set then
	function SetResourceKvp(k, v) host.kvp_set(tostring(k), tostring(v)) end
	SetResourceKvpNoSync = SetResourceKvp
	function SetResourceKvpInt(k, v) host.kvp_set(tostring(k), tostring(math.floor(tonumber(v) or 0))) end
	SetResourceKvpIntNoSync = SetResourceKvpInt
	function SetResourceKvpFloat(k, v) host.kvp_set(tostring(k), tostring(tonumber(v) or 0.0)) end
	SetResourceKvpFloatNoSync = SetResourceKvpFloat
	function GetResourceKvpString(k) return host.kvp_get(tostring(k)) end
	function GetResourceKvpInt(k) return math.floor(tonumber(host.kvp_get(tostring(k))) or 0) end
	function GetResourceKvpFloat(k) return tonumber(host.kvp_get(tostring(k))) or 0.0 end
	function DeleteResourceKvp(k) host.kvp_set(tostring(k), nil) end
	DeleteResourceKvpNoSync = DeleteResourceKvp
	function FlushResourceKvp() end
	-- StartFindKvp('prefix') gives a handle; FindKvp(handle) the next key, nil at the end.
	if host.kvp_find then
		local finds, nextFind = {}, 0
		function StartFindKvp(prefix)
			nextFind = nextFind + 1
			finds[nextFind] = { keys = host.kvp_find(tostring(prefix or '')), i = 0 }
			return nextFind
		end
		function FindKvp(handle)
			local f = finds[handle]
			if not f then return nil end
			f.i = f.i + 1
			return f.keys[f.i]
		end
		function EndFindKvp(handle) finds[handle] = nil end
	end
end

-- ---- the rest -------------------------------------------------------------------------------------
function GetCurrentResourceName() return RES end
function IsDuplicityVersion() return IS_SERVER end
function GetGameName() return host.get_convar('gamename') or 'fivem' end
function GetGameTimer() return host.now() end
function LoadResourceFile(res, path) return host.load_file(res, path) end
function GetResourceState(res) return host.resource_state(res) end
function GetResourcePath(res) return host.resource_path(res) end
function GetNumResources() return #host.resources() end
function GetResourceByFindIndex(i) return host.resources()[i + 1] end
function GetHashKey(s) return host.joaat(tostring(s)) end
joaat = GetHashKey

print = function(...)
	local p = table.pack(...)
	for i = 1, p.n do p[i] = tostring(p[i]) end
	host.print(table.concat(p, ' ', 1, p.n))
end

-- The server's watchdog (vimp_script_instruction_limit) raises an error in a call that runs too long. Once it has,
-- pcall, xpcall and coroutine.resume in that call pass the error on instead of catching it, so a loop around them
-- cannot keep the server busy for good. Until the call ends; then everything is as in plain Lua again.
if host.watchdog_tripped then
	local tripped = host.watchdog_tripped
	local function pass(ok, ...)
		if not ok and tripped() then error((...), 0) end
		return ok, ...
	end
	local rawpcall, rawxpcall, rawresume = pcall, xpcall, coroutine.resume
	pcall = function(f, ...) return pass(rawpcall(f, ...)) end
	xpcall = function(f, h, ...) return pass(rawxpcall(f, h, ...)) end
	coroutine.resume = function(co, ...) return pass(rawresume(co, ...)) end
end
