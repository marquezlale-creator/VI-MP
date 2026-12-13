fx_version 'cerulean'
game 'common'
lua54 'yes'
description 'A wanted level shared with nearby teammates (needs freeroam_wanted=1 in vimp.ini)'

server_script 'server.lua'
client_script 'client.lua'

convar_category 'Police' {
	'Shared wanted level',
	{
		{ 'Metres it reaches', '$wantedshare_range', 'CV_INT', '200' },
		{ 'Everyone near, not only teammates (vimp_pvp teams)', '$wantedshare_everyone', 'CV_BOOL', 'false' },
	}
}
