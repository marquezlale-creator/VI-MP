fx_version 'cerulean'
game 'common'
lua54 'yes'
description 'Checkpoint races: tracks made in the game with /race record, the server judges every checkpoint'

server_script 'server.lua'
client_script 'client.lua'

convar_category 'Races' {
	'Checkpoint races',
	{
		{ 'Seconds of countdown before the start', '$races_countdown', 'CV_INT', '5' },
		{ 'Metres around a checkpoint that count', '$races_radius', 'CV_INT', '12' },
		{ 'Minutes before a race is called off', '$races_limit_minutes', 'CV_INT', '15' },
	}
}
