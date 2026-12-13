//! The default resource worldsync (testdata/example/resources/worldsync): the server's clock and weather, through the
//! real script runtime, and the client's rules against stand-in natives.

use std::collections::HashMap;
use std::path::PathBuf;

use vimp_server::resources::Resource;
use vimp_server::script::{Out, Runtime};

fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../testdata/example/resources/worldsync")
}

/// GlobalState.worldsync as the server last set it, as a Lua-readable table, read through a scratch Lua.
fn state(rt: &Runtime) -> HashMap<String, String> {
    let (_, _, packed) = rt.replicated_state().into_iter().find(|(b, k, _)| b == "global" && k == "worldsync").expect("published");
    // msgpack map of short strings to ints, bools and short strings: enough to read it here.
    let mut out = HashMap::new();
    let mut i = 0;
    let n = match packed[i] {
        b @ 0x80..=0x8f => (b & 0x0f) as usize,
        b => panic!("not a small map: {b:#x}"),
    };
    i += 1;
    let read = |i: &mut usize| -> String {
        let b = packed[*i];
        *i += 1;
        match b {
            0x00..=0x7f => b.to_string(),
            0xa0..=0xbf => {
                let l = (b & 0x1f) as usize;
                let s = String::from_utf8(packed[*i..*i + l].to_vec()).unwrap();
                *i += l;
                s
            }
            0xc2 => "false".into(),
            0xc3 => "true".into(),
            0xcd => {
                let v = u16::from_be_bytes([packed[*i], packed[*i + 1]]);
                *i += 2;
                v.to_string()
            }
            0xce => {
                let v = u32::from_be_bytes(packed[*i..*i + 4].try_into().unwrap());
                *i += 4;
                v.to_string()
            }
            0xcb => {
                let v = f64::from_be_bytes(packed[*i..*i + 8].try_into().unwrap());
                *i += 8;
                v.to_string()
            }
            b => panic!("unexpected msgpack byte {b:#x}"),
        }
    };
    for _ in 0..n {
        let k = read(&mut i);
        let v = read(&mut i);
        out.insert(k, v);
    }
    out
}

fn prints(rt: &mut Runtime) -> Vec<String> {
    rt.take_out().into_iter().filter_map(|o| if let Out::Print(s) = o { Some(s) } else { None }).collect()
}

fn runtime(convars: &[(&str, &str)]) -> Runtime {
    let mut rt = Runtime::new(convars.iter().map(|(k, v)| (k.to_string(), (v.to_string(), false))).collect());
    let r = Resource::load("worldsync", &dir()).unwrap();
    for (k, v) in r.declared_convars() {
        rt.default_convar(&k, &v);
    }
    rt.start(&r).unwrap();
    rt
}

#[test]
fn the_server_keeps_one_clock_and_weather_from_its_convars_commands_and_exports() {
    let mut rt = runtime(&[("worldsync_time", "08:30"), ("worldsync_weather", "rain"), ("worldsync_frozen", "true")]);
    let s = state(&rt);
    assert_eq!((s["h"].as_str(), s["m"].as_str(), s["frozen"].as_str()), ("8", "30", "true"));
    assert_eq!(s["weather"], "RAIN", "names go upper case");
    assert_eq!((s["minuteMs"].as_str(), s["transition"].as_str()), ("2000", "15"), "the manifest's defaults");
    prints(&mut rt);

    // The console may (system.console has every command); bad input is refused with a usage line.
    assert!(rt.command("time 18:45", 0));
    assert!(rt.command("weather THUNDER 30", 0));
    let s = state(&rt);
    assert_eq!((s["h"].as_str(), s["m"].as_str(), s["weather"].as_str(), s["transition"].as_str()), ("18", "45", "THUNDER", "30"));
    assert!(rt.command("time 25 00", 0));
    assert!(rt.command("weather not-a-weather!", 0));
    let p = prints(&mut rt);
    assert!(p.iter().any(|l| l.contains("usage: /time")) && p.iter().any(|l| l.contains("usage: /weather")), "{p:#?}");
    assert_eq!(state(&rt)["h"], "18");
    // A player without the right may not.
    assert!(rt.command("time 06:00", 7));
    assert!(prints(&mut rt).iter().any(|l| l.contains("Access denied")));
    assert_eq!(state(&rt)["h"], "18");
}

#[test]
fn the_clock_runs_at_the_set_pace_unless_frozen() {
    // 100 real ms per game minute: 0.35 s is three and a half game minutes.
    let mut rt = runtime(&[("worldsync_time", "23:59"), ("worldsync_minute_ms", "100")]);
    let rev0: u32 = state(&rt)["rev"].parse().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(350));
    assert!(rt.command("freezetime", 0));
    let s = state(&rt);
    assert_eq!((s["h"].as_str(), s["m"].as_str(), s["frozen"].as_str()), ("0", "2", "true"), "past midnight: {s:?}");
    assert!(s["rev"].parse::<u32>().unwrap() > rev0);
    std::thread::sleep(std::time::Duration::from_millis(250));
    assert!(rt.command("freezetime", 0));
    let s = state(&rt);
    assert_eq!((s["m"].as_str(), s["frozen"].as_str()), ("2", "false"), "frozen, it did not move: {s:?}");
    prints(&mut rt);
}

/// client.lua in a Lua of its own, with the game's natives stood in for: it sets the clock when it is off by more
/// than 2 game minutes, not on every update, pauses it when frozen, and changes the weather once per change.
#[test]
fn the_client_sets_the_clock_only_when_it_is_off_and_the_weather_once() {
    let lua = mlua::Lua::new();
    lua.load(
        r#"
        calls, clock, timer, handlers, threads = {}, { h = 10, m = 0, s = 0 }, 0, {}, {}
        function GetGameTimer() return timer end
        function GetClockHours() return clock.h end
        function GetClockMinutes() return clock.m end
        function GetClockSeconds() return clock.s end
        function SetClockTime(h, m, s) clock = { h = h, m = m, s = s }; calls[#calls + 1] = ('clock %d:%02d'):format(h, m) end
        function PauseClock(p) calls[#calls + 1] = 'pause ' .. tostring(p) end
        function GetHashKey(s) return #s end
        function SetWeatherType(h, a, b, over, secs) calls[#calls + 1] = ('weather %d %s %.0f'):format(h, tostring(over), secs) end
        function AddStateBagChangeHandler(key, filter, fn) handlers[#handlers + 1] = fn end
        function CreateThread(fn) threads[#threads + 1] = coroutine.create(fn) end
        function Wait(ms) coroutine.yield(ms) end
        GlobalState = {}
        function push(v) for _, f in ipairs(handlers) do f('global', 'worldsync', v) end end
        function step() for _, t in ipairs(threads) do coroutine.resume(t) end end
        "#,
    )
    .exec()
    .unwrap();
    lua.load(std::fs::read_to_string(dir().join("client.lua")).unwrap()).exec().unwrap();
    let calls = |lua: &mlua::Lua| -> Vec<String> {
        let v: Vec<String> = lua.load("local c = calls; calls = {}; return c").eval().unwrap();
        v
    };
    lua.load("step()").exec().unwrap();
    // The first word: everything is set.
    lua.load("push({ h = 18, m = 30, s = 0, minuteMs = 2000, frozen = false, weather = 'RAIN', transition = 15, rev = 1 })").exec().unwrap();
    assert_eq!(calls(&lua), vec!["clock 18:30", "pause false", "weather 4 true 15"]);
    // The game's clock runs on by itself: 10 s later (5 game minutes) it agrees, and nothing is set again.
    lua.load("timer = 10000; clock = { h = 18, m = 35, s = 0 }; step()").exec().unwrap();
    lua.load("push({ h = 18, m = 35, s = 0, minuteMs = 2000, frozen = false, weather = 'RAIN', transition = 15, rev = 2 })").exec().unwrap();
    let c = calls(&lua);
    assert!(c.is_empty(), "{c:?}");
    // It drifted 3 minutes: put right. The weather changes: set once.
    lua.load("timer = 20000; clock = { h = 18, m = 37, s = 0 }; step()").exec().unwrap();
    assert_eq!(calls(&lua), vec!["clock 18:40"]);
    lua.load("push({ h = 18, m = 40, s = 0, minuteMs = 2000, frozen = true, weather = 'CLEAR', transition = 0, rev = 3 })").exec().unwrap();
    lua.load("step()").exec().unwrap();
    assert_eq!(calls(&lua), vec!["pause true", "weather 5 false 0"]);
    // Across midnight, 23:59 against 00:00 is one minute off, not 1439.
    lua.load("clock = { h = 23, m = 59, s = 0 }; push({ h = 0, m = 0, s = 0, minuteMs = 2000, frozen = true, weather = 'CLEAR', transition = 0, rev = 4 }); step()").exec().unwrap();
    let c = calls(&lua);
    assert!(c.is_empty(), "{c:?}");
}

#[test]
fn the_weather_can_change_by_itself_to_a_weather_next_to_it() {
    // A change every ~60 ms, for the test.
    let mut rt = runtime(&[("worldsync_cycle", "true"), ("worldsync_cycle_minutes", "0.001-0.001"), ("worldsync_weather", "CLEAR")]);
    let mut seen = vec![state(&rt)["weather"].clone()];
    for _ in 0..40 {
        std::thread::sleep(std::time::Duration::from_millis(20));
        rt.tick();
        let w = state(&rt)["weather"].clone();
        if seen.last() != Some(&w) {
            seen.push(w);
        }
    }
    assert!(seen.len() >= 3, "it changed: {seen:?}");
    let next = |a: &str, b: &str| match a {
        "EXTRASUNNY" => ["CLEAR", "CLOUDS"].contains(&b),
        "CLEAR" => ["EXTRASUNNY", "CLOUDS", "CLEAR"].contains(&b),
        "CLOUDS" => ["CLEAR", "OVERCAST", "EXTRASUNNY"].contains(&b),
        "OVERCAST" => ["CLOUDS", "RAIN", "CLEARING"].contains(&b),
        "RAIN" => ["THUNDER", "CLEARING", "OVERCAST"].contains(&b),
        "THUNDER" => ["RAIN", "CLEARING"].contains(&b),
        "CLEARING" => ["CLEAR", "CLOUDS"].contains(&b),
        _ => false,
    };
    for w in seen.windows(2) {
        assert!(next(&w[0], &w[1]), "{} -> {} is not a step: {seen:?}", w[0], w[1]);
    }
    assert_eq!(state(&rt)["transition"], "60");
    prints(&mut rt);
}
