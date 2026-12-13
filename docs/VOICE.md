# Voice chat

`vimp.asi` has its own voice chat. It sends the microphone in 20 ms Opus frames over the game's UDP connection, and the
server passes each frame on to the right players. It works on its own as proximity chat. FiveM voice resources such
as pma-voice can also drive it through the Mumble natives, without changes.

## In the game

| `vimp.ini` key | Default | What it does |
|---|---|---|
| `voice` | `1` | `0` turns voice off: no microphone, no speakers |
| `voice_key` | `N` | Push-to-talk key: a letter, `F1`..`F12`, `CAPSLOCK`, `LALT`, or a virtual-key number |
| `voice_mode` | `ptt` | `open` keeps the microphone open whenever it is louder than `voice_vad` |
| `voice_vad` | `0.02` | Loudness that opens the microphone in `open` mode (RMS, 0..1) |
| `voice_range` | `15` | Metres you are heard at, until a resource sets its own distance |
| `voice_volume`, `mic_gain` | `1` | Volume of others' voices, and of your own microphone |
| `voice_input_device` | empty | The microphone: a Windows endpoint id. Empty follows Windows' default |
| `voice_output_device` | empty | The speakers or headphones, the same way |
| `voice_hud` | `1` | `0` hides the voice chip and the talking players, on the right above the game's prompts |

### Seeing that you are heard

Bottom right, a chip shows your push-to-talk key while you are quiet. While you talk it says **TALKING**, with your
microphone's level, and under it what the server says became of your voice (`VOICE_ACK`, four times a second):

| Line | Meaning |
|---|---|
| HEARD BY 2 PLAYERS | Your voice reaches the server, and it passes it on to that many players |
| NOBODY IN RANGE HEARS YOU | It reaches the server, but nobody is in range (or in your channel) |
| THE SERVER MUTED YOU | A server script muted you (`MumbleSetPlayerMuted`) |
| NO REPLY FROM THE SERVER | This server answered before, and now does not: your voice may not arrive |
| SENDING TO THE SERVER | A server too old to answer |

THE MICROPHONE HEARS NOTHING shows when you talk and the microphone gives silence. Above the chip are the players
talking now; their name tags get moving bars and an aqua edge, and so does their row in the player list (F3).

### Settings (F2, and the launcher)

The F2 menu's *Microphone and speakers* rows:
- choose the microphone and the speakers from Windows' list (read again each time the menu opens);
- show the microphone's level live (the tick is where `open` mode starts talking);
- *Hear yourself*: your microphone in your headphones, only for you, off when the menu closes;
- *Test the speakers*: two short notes where the voices play.

The launcher's Settings has the same: both lists, a level meter with *Hear yourself*, and a test sound. It writes
the same keys to `larp\mods\vimp.ini`, and a running game switches devices within a second.

The debug panel (F11) has a `voice:` line:
- whether you are talking;
- the microphone level;
- frames sent, played and made up for loss;
- whether a script or plain proximity decides who hears you;
- who is talking right now.

## How it works

- **Microphone:** the microphone (waveIn, 48 kHz mono) is encoded with Opus at 32 kbit/s in 20 ms frames, with in-band
  error correction. While you talk, each frame goes to the server as one `VOICE` datagram. See
  [PROTOCOL.md](PROTOCOL.md).
- **Routing:** the server passes a frame on as `VOICE_FROM` to:
  - every member of the frame's channels, and everyone listening to those channels, the way Mumble handles a voice
    target;
  - the players the frame names;
  - with the proximity flag, every player within `range` metres. The server caps the range at 100 m and checks it
    against its own positions.
    By proximity a listener hears at most its 8 nearest talkers at once (a talker counts for 300 ms after its last
    frame); a farther one is heard when one of them stops or when it comes nearer than the farthest of them.
    Channels and named players (radio, phone) are not counted. The idea comes from sixm.

  The server also caps each player at 75 frames a second. A player a server script has muted reaches no one.
- **Playback:** each speaker gets a short buffer against network jitter. Playback starts after 60 ms of voice. A lost
  frame is rebuilt from the next frame's error-correction data, or guessed by the decoder. The buffer is cut back if it
  grows past 160 ms.
- **Placement:** speakers are mixed in stereo (waveOut):
  - by distance and by side, relative to the camera;
  - a resource's volume override plays a speaker flat at that volume;
  - an audio submix plays as a band-limited radio voice.

## Resources (pma-voice)

The client prelude (`server/src/prelude.lua`) keeps what scripts set through FiveM's voice natives, and hands it to
`vimp.asi` once a frame when it changes:

| Natives | Effect |
|---|---|
| `MumbleSetVoiceChannel`, `NetworkSetVoiceChannel` | The channel you are in (sent as `VOICE_STATE`) |
| `MumbleAddVoiceChannelListen`, `MumbleRemoveVoiceChannelListen` | The channels you hear |
| `MumbleSetVoiceTarget`, `MumbleAddVoiceTargetChannel`, `MumbleAddVoiceTargetPlayerByServerId` and the rest | Who your frames are for. Once a target is set, it replaces plain proximity. |
| `MumbleSetTalkerProximity` | The range sent with each frame, used for the distance falloff |
| `MumbleSetVolumeOverrideByServerId`, `MumbleSetSubmixForServerId` | Volume and radio effect for one speaker |
| `MumbleSetActive`, `NetworkSetVoiceActive` | Mute your microphone |
| `MumbleIsPlayerTalking`, `NetworkIsPlayerTalking` | True while frames from that player arrive (or while you talk) |
| `SetControlNormal(_, 249, 1.0)` | Holds push-to-talk; pma-voice's radio uses it |

## Tests

- `voice_test 127.0.0.1:7799` runs two clients against a real `vimp-server`. One talks a 440 Hz tone. The test checks
  the pitch and level the other hears in each case:
  - by channel, and on another channel (where nothing should be heard);
  - by distance, in range and out of range;
  - by name;
  - with 20 % of the datagrams lost.
- `voice_test --talk 127.0.0.1:7799 60` is a player that talks two alternating notes to everyone and reports what it
  hears. Use it to test the game against a talking player.
- `voice_test` also checks, without a server, that *Hear yourself* plays the microphone back and that the test chime
  plays and stops; and, with one, that the speaker is told how many players its voice reached.
- `voice_test` with `voice_test_tone=1` and `dev=1` in the game's `vimp.ini`: the game talks a test tone 3 s of every
  5 instead of the microphone, to see the indicator without speaking.
- `scripts_test` prints what pma-voice set: channel, listened channels, target and range.
