fx_version 'cerulean'
game 'common'
lua54 'yes'
description 'Down, not out: a player who dies can be revived by another near them, or gets up after a while'

server_script 'server.lua'
client_script 'client.lua'

convar_category 'Revive' {
	'Revive',
	{
		{ 'Metres a helper may be from the one down', '$revive_reach', 'CV_INT', '3' },
		{ 'Seconds until one gets up alone (0: never)', '$revive_auto_seconds', 'CV_INT', '0' },
	}
}
