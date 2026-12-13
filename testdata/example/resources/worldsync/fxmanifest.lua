fx_version 'cerulean'
game 'common'
lua54 'yes'
description 'One time of day and one weather for everyone, kept by the server'

server_script 'server.lua'
client_script 'client.lua'

convar_category 'World' {
	'Time and weather',
	{
		{ 'Start time (HH:MM)', '$worldsync_time', 'CV_STRING', '12:00' },
		{ 'Real milliseconds per game minute', '$worldsync_minute_ms', 'CV_INT', '2000' },
		{ 'Time stands still', '$worldsync_frozen', 'CV_BOOL', 'false' },
		{ 'Weather', '$worldsync_weather', 'CV_STRING', 'CLEAR' },
		{ 'Seconds a weather change takes', '$worldsync_transition', 'CV_INT', '15' },
		{ 'The weather changes by itself', '$worldsync_cycle', 'CV_BOOL', 'false' },
		{ 'Minutes between changes (from-to)', '$worldsync_cycle_minutes', 'CV_STRING', '8-20' },
	}
}
