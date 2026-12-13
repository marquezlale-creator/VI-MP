//! `vimp nui --port P --hwnd H --pid PID --token T`: resource web pages (FiveM's NUI) over the game.
//!
//! vimp.asi starts this when a resource with a `ui_page` starts (client/nui.cpp). It is a borderless,
//! transparent WebView2 window owned by the game's window (so it stays above it, and hides with it), kept
//! on the game's client area. Each resource's page is an iframe of one root page, served from memory as
//! `http://nui.localhost/<resource>/<file>`. Into every page goes a small script that gives
//! `GetParentResourceName()` and turns `fetch`/`XMLHttpRequest` to `https://<resource>/<name>` into calls to
//! that resource's `RegisterNUICallback`, answered over the socket.
//!
//! While no page holds the focus the window lets the mouse through and never takes the keyboard (a layered
//! window: Windows draws one only once its layer attributes are set, which tao leaves out; without them every
//! page was invisible until one took the focus). When one
//! does (SetNuiFocus), the window comes to the front and the page gets both; then the game gets the
//! foreground back. It ends when the game's process does, or when the socket closes.
//!
//! The socket carries frames: u32 length, then u8 kind and its fields, each u32 length and bytes.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tao::dpi::{PhysicalPosition, PhysicalSize};
use tao::event::Event;
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tao::platform::windows::{WindowBuilderExtWindows, WindowExtWindows};
use tao::window::WindowBuilder;
use wry::http::{header::CONTENT_TYPE, Request, Response};
use wry::{WebContext, WebViewBuilder};

// Frame kinds (client/nui.cpp has the same).
const TO_FILE: u8 = 1;
const TO_PAGE: u8 = 2;
const TO_DROP: u8 = 3;
const TO_MESSAGE: u8 = 4;
const TO_FOCUS: u8 = 5;
const TO_REPLY: u8 = 6;
const FROM_CALL: u8 = 10;
const FROM_HELLO: u8 = 11;

#[repr(C)]
#[derive(Default)]
struct Rect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}
#[repr(C)]
#[derive(Default)]
struct Point {
    x: i32,
    y: i32,
}

#[link(name = "user32")]
extern "system" {
    fn GetClientRect(hwnd: isize, r: *mut Rect) -> i32;
    fn ClientToScreen(hwnd: isize, p: *mut Point) -> i32;
    fn IsWindow(hwnd: isize) -> i32;
    fn IsIconic(hwnd: isize) -> i32;
    fn SetForegroundWindow(hwnd: isize) -> i32;
    fn SetLayeredWindowAttributes(hwnd: isize, key: u32, alpha: u8, flags: u32) -> i32;
}

/// Whether the mouse goes through the window to the game. Through: tao makes the window layered
/// (WS_EX_TRANSPARENT | WS_EX_LAYERED), and a layered window is not drawn until its attributes are set
/// (LWA_ALPHA, opaque: the page's own transparency stays).
fn click_through(window: &tao::window::Window, on: bool) {
    let _ = window.set_ignore_cursor_events(on);
    if on {
        unsafe { SetLayeredWindowAttributes(window.hwnd() as isize, 0, 255, 2) };
    }
}
#[link(name = "kernel32")]
extern "system" {
    fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut core::ffi::c_void;
    fn WaitForSingleObject(h: *mut core::ffi::c_void, ms: u32) -> u32;
}

enum Ev {
    Frame(u8, Vec<Vec<u8>>),
    Tick,
    Quit(String),
}

type Files = Arc<Mutex<HashMap<String, HashMap<String, Vec<u8>>>>>;

pub fn run(args: &[String]) -> Result<(), String> {
    let arg = |name: &str| -> Option<String> {
        args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned()
    };
    let port: u16 = arg("--port").and_then(|p| p.parse().ok()).ok_or("nui: --port is needed")?;
    let game: isize = arg("--hwnd").and_then(|h| h.parse::<u64>().ok()).unwrap_or(0) as isize;
    let pid: u32 = arg("--pid").and_then(|p| p.parse().ok()).unwrap_or(0);
    // The game's secret for this window: our HELLO carries it, or the game closes the socket (client/nui.cpp).
    let token = arg("--token").unwrap_or_default();

    let stream = TcpStream::connect(("127.0.0.1", port)).map_err(|e| format!("nui: cannot reach the game: {e}"))?;
    let _ = stream.set_nodelay(true);
    let writer = Arc::new(Mutex::new(stream.try_clone().map_err(|e| e.to_string())?));

    let event_loop = EventLoopBuilder::<Ev>::with_user_event().build();
    let mut builder = WindowBuilder::new()
        .with_title("VI:MP pages")
        .with_decorations(false)
        .with_transparent(true)
        .with_resizable(false)
        .with_focused(false)
        .with_focusable(false)
        .with_skip_taskbar(true)
        .with_undecorated_shadow(false)
        .with_inner_size(PhysicalSize::new(1280u32, 720u32));
    if game != 0 {
        builder = builder.with_owner_window(game);
    }
    let window = builder.build(&event_loop).map_err(|e| format!("nui: cannot open the window: {e}"))?;
    click_through(&window, true);

    // The socket, read on a thread of its own.
    {
        let proxy = event_loop.create_proxy();
        let mut s = stream;
        std::thread::spawn(move || loop {
            let mut len = [0u8; 4];
            if s.read_exact(&mut len).is_err() {
                let _ = proxy.send_event(Ev::Quit("the game closed the socket".into()));
                return;
            }
            let mut body = vec![0u8; u32::from_le_bytes(len) as usize];
            if s.read_exact(&mut body).is_err() || body.is_empty() {
                let _ = proxy.send_event(Ev::Quit("the game closed the socket".into()));
                return;
            }
            let kind = body[0];
            let mut fields = Vec::new();
            let mut p = &body[1..];
            while p.len() >= 4 {
                let n = u32::from_le_bytes([p[0], p[1], p[2], p[3]]) as usize;
                if p.len() < 4 + n {
                    break;
                }
                fields.push(p[4..4 + n].to_vec());
                p = &p[4 + n..];
            }
            if proxy.send_event(Ev::Frame(kind, fields)).is_err() {
                return;
            }
        });
    }
    // Ten times a second: follow the game's window; end with the game.
    {
        let proxy = event_loop.create_proxy();
        std::thread::spawn(move || {
            // SYNCHRONIZE; the handle lives as long as this thread (as this program).
            let proc = if pid != 0 { (unsafe { OpenProcess(0x0010_0000, 0, pid) }) as usize } else { 0 };
            loop {
                std::thread::sleep(Duration::from_millis(100));
                if proc != 0 && unsafe { WaitForSingleObject(proc as *mut core::ffi::c_void, 0) } == 0 {
                    let _ = proxy.send_event(Ev::Quit("the game ended".into()));
                    return;
                }
                if proxy.send_event(Ev::Tick).is_err() {
                    return;
                }
            }
        });
    }

    let files: Files = Arc::new(Mutex::new(HashMap::new()));
    let data = std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("ViMP").join("nui"));
    let mut web = WebContext::new(data);
    let served = files.clone();
    let calls = writer.clone();
    let webview = WebViewBuilder::new_with_web_context(&mut web)
        .with_transparent(true)
        .with_custom_protocol("nui".into(), move |_id, req| serve(&served, req))
        .with_ipc_handler(move |req: Request<String>| {
            // "id\nresource\nname\nbody", from the root page's __vimpCall.
            let mut it = req.body().splitn(4, '\n');
            let (id, res, name, body) = (it.next(), it.next(), it.next(), it.next());
            if let (Some(id), Some(res), Some(name)) = (id, res, name) {
                send(&calls, FROM_CALL, &[res.as_bytes(), name.as_bytes(), body.unwrap_or("").as_bytes(), id.as_bytes()]);
            }
        })
        .with_devtools(std::env::var_os("VIMP_NUI_DEVTOOLS").is_some())
        .with_url("http://nui.localhost/")
        .build(&window)
        .map_err(|e| format!("nui: cannot start WebView2 (is the WebView2 runtime installed?): {e}"))?;
    send(&writer, FROM_HELLO, &[token.as_bytes()]);

    let mut last = (0, 0, 0, 0);
    let mut kb_focus = false;
    let mut cursor_focus = false;
    let mut pages = 0usize;
    event_loop.run(move |event, _, flow| {
        *flow = ControlFlow::Wait;
        let Event::UserEvent(ev) = event else { return };
        match ev {
            Ev::Quit(why) => {
                eprintln!("vimp nui: {why}");
                *flow = ControlFlow::Exit;
            }
            Ev::Tick => {
                if game == 0 {
                    return;
                }
                if unsafe { IsWindow(game) } == 0 {
                    *flow = ControlFlow::Exit;
                    return;
                }
                if unsafe { IsIconic(game) } != 0 {
                    return;
                }
                let mut r = Rect::default();
                let mut p = Point::default();
                unsafe {
                    GetClientRect(game, &mut r);
                    ClientToScreen(game, &mut p);
                }
                let now = (p.x, p.y, r.right - r.left, r.bottom - r.top);
                if now != last && now.2 > 0 && now.3 > 0 {
                    last = now;
                    window.set_outer_position(PhysicalPosition::new(now.0, now.1));
                    window.set_inner_size(PhysicalSize::new(now.2 as u32, now.3 as u32));
                }
            }
            Ev::Frame(kind, f) => {
                let s = |i: usize| f.get(i).map(|b| String::from_utf8_lossy(b).to_string()).unwrap_or_default();
                match kind {
                    TO_FILE => {
                        if let (Some(res), Some(path), Some(bytes)) = (f.first(), f.get(1), f.get(2)) {
                            let res = String::from_utf8_lossy(res).to_string();
                            let path = String::from_utf8_lossy(path).replace('\\', "/");
                            if valid_resource_name(&res) && valid_file_path(&path) {
                                files.lock().unwrap().entry(res).or_default().insert(path, bytes.clone());
                            }
                        }
                    }
                    TO_PAGE => {
                        let (res, path) = (s(0), s(1).replace('\\', "/"));
                        let path = path.trim_start_matches('/').to_string();
                        if !valid_resource_name(&res) || !valid_file_path(&path) {
                            return;
                        }
                        pages += 1;
                        let _ = webview.evaluate_script(&format!(
                            "__vimpPage({},{})",
                            js_str(&res),
                            js_str(&format!("/{}/{}", res, path.trim_start_matches('/')))
                        ));
                    }
                    TO_DROP => {
                        let res = s(0);
                        pages = pages.saturating_sub(1);
                        files.lock().unwrap().remove(&res);
                        let _ = webview.evaluate_script(&format!("__vimpDrop({})", js_str(&res)));
                    }
                    TO_MESSAGE => {
                        // The text is JSON from the game's json.encode: a value JavaScript reads as it is.
                        let json = s(1);
                        let value = if json.trim().is_empty() { "null".to_string() } else { json };
                        let _ = webview.evaluate_script(&format!(
                            "__vimpMsg({},JSON.parse({}))",
                            js_str(&s(0)),
                            js_str(&value)
                        ));
                    }
                    TO_FOCUS => {
                        let (res, kb, cursor) = (s(0), s(1) == "1", s(2) == "1");
                        let wants = kb || cursor;
                        let _ = webview.evaluate_script(&format!(
                            "__vimpFocus({},{},{})",
                            js_str(&res),
                            kb,
                            cursor
                        ));
                        if wants != kb_focus || cursor != cursor_focus {
                            kb_focus = kb;
                            cursor_focus = cursor;
                            click_through(&window, !cursor_focus);
                            window.set_focusable(wants);
                            if wants {
                                unsafe { SetForegroundWindow(window.hwnd()) };
                                if kb {
                                    window.set_focus();
                                }
                                if kb || cursor {
                                    let _ = webview.focus();
                                }
                            } else if game != 0 {
                                unsafe { SetForegroundWindow(game) };
                            }
                        }
                    }
                    TO_REPLY => {
                        let _ = webview.evaluate_script(&format!("__vimpReply({},{})", s(0).parse::<u32>().unwrap_or(0), js_str(&s(1))));
                    }
                    _ => {}
                }
            }
        }
    });
}

fn send(w: &Arc<Mutex<TcpStream>>, kind: u8, fields: &[&[u8]]) {
    let mut body = vec![kind];
    for f in fields {
        body.extend_from_slice(&(f.len() as u32).to_le_bytes());
        body.extend_from_slice(f);
    }
    let mut out = (body.len() as u32).to_le_bytes().to_vec();
    out.extend_from_slice(&body);
    let _ = w.lock().unwrap().write_all(&out);
}

/// A resource name the game may send: 1 to 64 of A-Z a-z 0-9 _ - (client/script_guard.h).
fn valid_resource_name(s: &str) -> bool {
    !s.is_empty() && s.len() <= 64 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// The path of a file in a resource: relative, '/' between non-empty parts, none "." or "..", and no
/// character a URL or Windows path could read another way (client/script_guard.h).
fn valid_file_path(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 260
        && !s.starts_with('/')
        && s.split('/').all(|p| {
            !p.is_empty()
                && p != "."
                && p != ".."
                && !p.chars().any(|c| c.is_control() || matches!(c, '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|'))
        })
}

/// A JavaScript string literal (JSON's rules, which JavaScript reads).
fn js_str(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 2);
    o.push('"');
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            '\u{2028}' => o.push_str("\\u2028"),
            '\u{2029}' => o.push_str("\\u2029"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

fn mime(path: &str) -> &'static str {
    let ext = path.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "ogg" => "audio/ogg",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        _ => "application/octet-stream",
    }
}

fn serve(files: &Files, req: Request<Vec<u8>>) -> Response<std::borrow::Cow<'static, [u8]>> {
    let path = percent_decode(req.uri().path());
    let reply = |status: u16, ty: &str, body: Vec<u8>| {
        Response::builder()
            .status(status)
            .header(CONTENT_TYPE, ty)
            .header("Cache-Control", "no-store")
            .body(std::borrow::Cow::Owned(body))
            .unwrap()
    };
    if path == "/" || path.is_empty() {
        return reply(200, "text/html; charset=utf-8", ROOT.as_bytes().to_vec());
    }
    let rest = path.trim_start_matches('/');
    let (res, file) = rest.split_once('/').unwrap_or((rest, ""));
    let got = files.lock().unwrap().get(res).and_then(|m| m.get(file).cloned());
    match got {
        Some(bytes) if mime(file).starts_with("text/html") => {
            // The page's own scripts run after ours: GetParentResourceName and the callbacks exist from the start.
            let shim = format!("<script>{}</script>", SHIM.replace("__RES__", &js_str(res)));
            let html = String::from_utf8_lossy(&bytes).to_string();
            let lower = html.to_ascii_lowercase();
            let at = lower.find("<head>").map(|i| i + 6).unwrap_or(0);
            let mut out = html[..at].to_string();
            out.push_str(&shim);
            out.push_str(&html[at..]);
            reply(200, mime(file), out.into_bytes())
        }
        Some(bytes) => reply(200, mime(file), bytes),
        None => reply(404, "text/plain", format!("not found: {path}").into_bytes()),
    }
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

/// The root page: one iframe per resource page, the bridge to the window (window.ipc), and the focus.
const ROOT: &str = r#"<!doctype html><html><head><meta charset="utf-8"><style>
html,body{margin:0;width:100%;height:100%;overflow:hidden;background:transparent}
iframe{position:fixed;inset:0;width:100%;height:100%;border:0;background:transparent;pointer-events:none;z-index:1}
iframe.focus{pointer-events:auto;z-index:10}
</style></head><body><script>
const frames={},calls={};let next=1,order=0;
const msg=(w,d)=>{try{w.dispatchEvent(new MessageEvent('message',{data:d}))}catch(e){w.postMessage(d,'*')}};
window.__vimpPage=(res,url)=>{__vimpDrop(res);const el=document.createElement('iframe');el.setAttribute('allowtransparency','true');
 const fr={el,ready:false,q:[],z:++order};frames[res]=fr;el.style.zIndex=String(fr.z);
 el.onload=()=>{fr.ready=true;for(const m of fr.q)msg(el.contentWindow,m);fr.q=[]};
 el.src=url;document.body.appendChild(el)};
window.__vimpDrop=res=>{const fr=frames[res];if(fr){fr.el.remove();delete frames[res]}};
window.__vimpMsg=(res,data)=>{const fr=frames[res];if(!fr)return;if(fr.ready)msg(fr.el.contentWindow,data);else fr.q.push(data)};
window.__vimpFocus=(res,kb,cursor)=>{for(const k in frames){const f=frames[k];if(!f)continue;
 const on=k===res&&(kb||cursor);f.el.classList.toggle('focus',on&&cursor);f.el.style.zIndex=on?'10':String(f.z);
 if(on&&kb){f.el.focus();try{f.el.contentWindow.focus()}catch(e){}}}};
window.__vimpCall=(res,name,body)=>new Promise(ok=>{const id=next++;calls[id]=ok;
 window.ipc.postMessage(id+'\n'+res+'\n'+name+'\n'+(body==null?'{}':String(body)))});
window.__vimpReply=(id,text)=>{const ok=calls[id];delete calls[id];if(ok)ok(text==null||text===''?'{}':text)};
</script></body></html>"#;

/// Put first in every resource page. `https://<resource>/<name>` (a host with no dot) is a callback; the rest
/// goes out as usual.
const SHIM: &str = r#"(function(){var R=__RES__;window.GetParentResourceName=function(){return R};var P=window.parent;
function cb(u){try{var x=new URL(String(u),location.href);var h=x.hostname,p=x.protocol;
 if(p!=='https:'&&p!=='http:')return null;if(h.indexOf('.')>=0&&h!=='localhost')return null;
 var name=decodeURIComponent(x.pathname.replace(/^\//,''));if(!name)return null;
 return[h.replace(/^cfx-nui-/i,''),name]}catch(e){}return null}
function bodyOf(o){if(!o||o.body==null)return'{}';return typeof o.body==='string'?o.body:String(o.body)}
function resp(t){if(t==null||t==='')t='{}';return new Response(t,{status:200,headers:{'Content-Type':'application/json; charset=UTF-8'}})}
var F=window.fetch;window.fetch=function(u,o){var url=u&&typeof u==='object'&&u.url?u.url:u;var c=cb(url);if(!c)return F.apply(this,arguments);
 return P.__vimpCall(c[0],c[1],bodyOf(o)).then(resp)};
var X=window.XMLHttpRequest.prototype,O=X.open,S=X.send,H=X.setRequestHeader;
X.open=function(m,u){this.__v=cb(u);if(!this.__v)return O.apply(this,arguments);this.__vm=m||'POST'};
X.setRequestHeader=function(){if(!this.__v)return H.apply(this,arguments)};
X.send=function(b){var t=this;if(!t.__v)return S.apply(t,arguments);P.__vimpCall(t.__v[0],t.__v[1],b==null?'{}':b).then(function(r){
 ['readyState','status','responseText','response','statusText'].forEach(function(k,i){Object.defineProperty(t,k,{value:[4,200,r,r,'OK'][i],configurable:true})});
 t.getResponseHeader=function(){return'application/json; charset=UTF-8'};t.getAllResponseHeaders=function(){return'content-type: application/json; charset=UTF-8\r\n'};
 ['readystatechange','load','loadend'].forEach(function(e){var h=t['on'+e];if(h)h.call(t,new Event(e));t.dispatchEvent(new Event(e))})})};
})();"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strings_for_javascript() {
        assert_eq!(js_str("a\"b\\c\nd"), r#""a\"b\\c\nd""#);
        assert_eq!(js_str("\u{1}"), "\"\\u0001\"");
    }

    #[test]
    fn pages_get_the_shim_and_files_their_type() {
        let files: Files = Arc::new(Mutex::new(HashMap::new()));
        files.lock().unwrap().entry("menu".into()).or_default().insert("html/index.html".into(), b"<html><head><title>x</title></head></html>".to_vec());
        files.lock().unwrap().entry("menu".into()).or_default().insert("html/app.js".into(), b"1".to_vec());
        let get = |p: &str| serve(&files, Request::builder().uri(format!("http://nui.localhost{p}")).body(Vec::new()).unwrap());
        let page = get("/menu/html/index.html");
        let body = String::from_utf8(page.body().to_vec()).unwrap();
        assert!(body.starts_with("<html><head><script>(function(){var R=\"menu\""), "{body}");
        assert!(body.contains("<title>x</title>"));
        assert_eq!(get("/menu/html/app.js").headers()[CONTENT_TYPE], "text/javascript; charset=utf-8");
        assert_eq!(get("/menu/html/none.js").status(), 404);
        assert_eq!(get("/other/html/app.js").status(), 404);
        assert!(String::from_utf8(get("/").body().to_vec()).unwrap().contains("__vimpCall"));
    }

    #[test]
    fn names_and_paths_from_the_game_are_checked() {
        for ok in ["menu", "my-res_2", "A"] {
            assert!(valid_resource_name(ok), "{ok}");
        }
        for bad in ["", "a.b", "../x", "a/b", "a\\b", "a:b", "a\0b", "evil.com", &"x".repeat(65)] {
            assert!(!valid_resource_name(bad), "{bad}");
        }
        for ok in ["html/index.html", "__vimp_ui_page", "a b/c.js"] {
            assert!(valid_file_path(ok), "{ok}");
        }
        for bad in ["", "/x", "../x", "a/../b", "a//b", "./a", "a\\b", "c:/x", "a:stream", "a\0b", "x?y"] {
            assert!(!valid_file_path(bad), "{bad}");
        }
    }

    #[test]
    fn paths_are_decoded() {
        assert_eq!(percent_decode("/a%20b/c%2Fd"), "/a b/c/d");
        assert_eq!(percent_decode("/a%2"), "/a%2");
    }
}
