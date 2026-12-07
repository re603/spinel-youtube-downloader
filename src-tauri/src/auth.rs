//! YouTube sign-in. The user signs in on Google's own page in a separate
//! window; the app only ever sees the resulting session cookies, which it
//! keeps on this machine encrypted with Windows DPAPI.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use tauri::webview::{Cookie, PageLoadEvent};
use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

use crate::tools::data_dir;

const SIGNIN_LABEL: &str = "signin";
const SIGNIN_URL: &str =
    "https://accounts.google.com/ServiceLogin?service=youtube&continue=https%3A%2F%2Fwww.youtube.com%2F";
const YOUTUBE_URL: &str = "https://www.youtube.com/";
/// Cookies that exist only for a signed-in session.
const SESSION_COOKIES: [&str; 3] = ["SAPISID", "__Secure-3PAPISID", "LOGIN_INFO"];

fn store_path(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(data_dir(app)?.join("session.bin"))
}

fn account_path(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(data_dir(app)?.join("account.bin"))
}

/// Who is signed in, for display. Kept encrypted like the session itself.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct Account {
    pub name: String,
    pub email: String,
    /// Address of the profile picture.
    pub photo: String,
}

/// The signed-in account. Read from the encrypted copy on disk; asked from
/// YouTube with the saved session the first time.
pub async fn account(app: &AppHandle) -> Option<Account> {
    if !is_signed_in(app) {
        return None;
    }
    let path = account_path(app).ok()?;
    if let Ok(bytes) = std::fs::read(&path) {
        if let Some(found) = dpapi::unprotect(&bytes).ok().and_then(|b| serde_json::from_slice(&b).ok()) {
            return Some(found);
        }
    }
    let found = fetch_account(&load(app)?).await?;
    remember_account(app, &found);
    Some(found)
}

fn remember_account(app: &AppHandle, account: &Account) {
    let bytes = serde_json::to_vec(account).ok().and_then(|b| dpapi::protect(&b).ok());
    if let (Ok(path), Some(bytes)) = (account_path(app), bytes) {
        let _ = std::fs::write(path, bytes);
    }
}

/// Asks YouTube whose session this is (the same request its own account
/// menu makes).
async fn fetch_account(netscape: &str) -> Option<Account> {
    let cookies: Vec<String> = netscape
        .lines()
        .filter_map(|line| {
            let line = line.strip_prefix("#HttpOnly_").unwrap_or(line);
            if line.starts_with('#') {
                return None;
            }
            let fields: Vec<&str> = line.split('\t').collect();
            (fields.len() >= 7 && fields[0].ends_with("youtube.com")).then(|| format!("{}={}", fields[5], fields[6]))
        })
        .collect();
    let client = reqwest::Client::builder()
        .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36")
        .timeout(Duration::from_secs(10))
        .build()
        .ok()?;
    let body = client
        .get("https://www.youtube.com/getAccountSwitcherEndpoint")
        .header("Cookie", cookies.join("; "))
        .send()
        .await
        .ok()?
        .error_for_status()
        .ok()?
        .text()
        .await
        .ok()?;
    // The answer starts with a few guard characters before the JSON.
    let json: serde_json::Value = serde_json::from_str(&body[body.find('{')?..]).ok()?;
    let list = &json["data"]["actions"][0]["getMultiPageMenuAction"]["menu"]["multiPageMenuRenderer"]["sections"][0]
        ["accountSectionListRenderer"];
    let header = &list["header"]["googleAccountHeaderRenderer"];
    let items = list["contents"][0]["accountItemSectionRenderer"]["contents"].as_array()?;
    let selected = items
        .iter()
        .map(|i| &i["accountItem"])
        .find(|a| a["isSelected"].as_bool() == Some(true))?;
    let text = |v: &serde_json::Value| v["simpleText"].as_str().unwrap_or_default().to_string();
    let name = text(&selected["accountName"]);
    Some(Account {
        name: if name.is_empty() { text(&header["name"]) } else { name },
        email: text(&header["email"]),
        photo: selected["accountPhoto"]["thumbnails"][0]["url"].as_str().unwrap_or_default().to_string(),
    })
}

fn profile_dir(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(data_dir(app)?.join("signin-profile"))
}

mod dpapi {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CryptProtectData, CryptUnprotectData,
    };

    const CRYPTPROTECT_UI_FORBIDDEN: u32 = 0x1;

    fn run(data: &[u8], protect: bool) -> Result<Vec<u8>, String> {
        let input = CRYPT_INTEGER_BLOB {
            cbData: data.len() as u32,
            pbData: data.as_ptr() as *mut u8,
        };
        let mut output = CRYPT_INTEGER_BLOB { cbData: 0, pbData: null_mut() };
        // SAFETY: `input` points at `data` for the duration of the call; the
        // output buffer is allocated by Windows and released with LocalFree.
        unsafe {
            let ok = if protect {
                CryptProtectData(&input, null(), null(), null(), null(), CRYPTPROTECT_UI_FORBIDDEN, &mut output)
            } else {
                CryptUnprotectData(&input, null_mut(), null(), null(), null(), CRYPTPROTECT_UI_FORBIDDEN, &mut output)
            };
            if ok == 0 {
                return Err("Windows could not protect the saved session.".into());
            }
            let bytes = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
            LocalFree(output.pbData as _);
            Ok(bytes)
        }
    }

    pub fn protect(data: &[u8]) -> Result<Vec<u8>, String> {
        run(data, true)
    }
    pub fn unprotect(data: &[u8]) -> Result<Vec<u8>, String> {
        run(data, false)
    }
}

/// Saves cookies (Netscape cookie-file text) encrypted for the current Windows user.
pub fn save(app: &AppHandle, netscape: &str) -> Result<(), String> {
    let path = store_path(app)?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    std::fs::write(path, dpapi::protect(netscape.as_bytes())?).map_err(|e| e.to_string())
}

/// Returns the saved cookies as Netscape cookie-file text, if signed in.
pub fn load(app: &AppHandle) -> Option<String> {
    let bytes = std::fs::read(store_path(app).ok()?).ok()?;
    String::from_utf8(dpapi::unprotect(&bytes).ok()?).ok()
}

pub fn is_signed_in(app: &AppHandle) -> bool {
    store_path(app).map(|p| p.exists()).unwrap_or(false)
}

fn to_netscape(cookies: &[Cookie<'static>]) -> String {
    let mut out = String::from("# Netscape HTTP Cookie File\n");
    for c in cookies {
        let domain = c.domain().unwrap_or("www.youtube.com");
        let subdomains = domain.starts_with('.');
        let expires = c.expires_datetime().map(|t| t.unix_timestamp()).unwrap_or(0);
        let prefix = if c.http_only().unwrap_or(false) { "#HttpOnly_" } else { "" };
        out.push_str(&format!(
            "{prefix}{domain}\t{}\t{}\t{}\t{expires}\t{}\t{}\n",
            if subdomains { "TRUE" } else { "FALSE" },
            c.path().unwrap_or("/"),
            if c.secure().unwrap_or(false) { "TRUE" } else { "FALSE" },
            c.name(),
            c.value(),
        ));
    }
    out
}

/// Opens Google's sign-in page in its own window. When the window lands on
/// YouTube with a signed-in session, its cookies are saved and it closes.
pub fn open_sign_in(app: &AppHandle) -> Result<(), String> {
    if let Some(w) = app.get_webview_window(SIGNIN_LABEL) {
        let _ = w.set_focus();
        return Ok(());
    }
    let handle = app.clone();
    // YouTube loads more than once after signing in; one reader is enough.
    let busy = Arc::new(AtomicBool::new(false));
    WebviewWindowBuilder::new(
        app,
        SIGNIN_LABEL,
        WebviewUrl::External(SIGNIN_URL.parse().map_err(|_| "Bad sign-in address")?),
    )
    .title("Sign in to YouTube")
    .inner_size(520.0, 720.0)
    .center()
    .data_directory(profile_dir(app)?)
    .on_page_load(move |window, payload| {
        if payload.event() != PageLoadEvent::Finished
            || payload.url().host_str() != Some("www.youtube.com")
        {
            return;
        }
        if busy.swap(true, Ordering::SeqCst) {
            return;
        }
        let app = handle.clone();
        let busy = busy.clone();
        // Reading cookies must not happen on the event thread (it deadlocks on Windows).
        tauri::async_runtime::spawn_blocking(move || {
            finish_sign_in(&app, &window);
            busy.store(false, Ordering::SeqCst);
        });
    })
    .build()
    .map_err(|e| e.to_string())?;
    Ok(())
}

/// Saves the sign-in window's session once it has one, together with whose
/// it is, then closes the window.
fn finish_sign_in(app: &AppHandle, window: &WebviewWindow) {
    let read = || {
        let cookies = window.cookies_for_url(YOUTUBE_URL.parse().unwrap()).ok()?;
        cookies
            .iter()
            .any(|c| SESSION_COOKIES.contains(&c.name()))
            .then(|| to_netscape(&cookies))
    };
    let Some(mut session) = read() else {
        return;
    };
    // In the first moments after signing in the session can still be
    // incomplete, and YouTube then does not say whose it is. The window stays
    // open a little longer and the cookies are read again until it does.
    let mut who = None;
    for attempt in 0..5 {
        if attempt > 0 {
            std::thread::sleep(Duration::from_millis(1200));
            if let Some(newer) = read() {
                session = newer;
            }
        }
        who = tauri::async_runtime::block_on(fetch_account(&session));
        if who.is_some() {
            break;
        }
    }
    if save(app, &session).is_err() {
        return;
    }
    // A different account may have signed in.
    if let Ok(path) = account_path(app) {
        let _ = std::fs::remove_file(path);
    }
    if let Some(who) = &who {
        remember_account(app, who);
    }
    let _ = app.emit("auth-changed", true);
    let _ = window.close();
}

/// Deletes the saved session and the sign-in window's browser profile data.
pub fn sign_out(app: &AppHandle) -> Result<(), String> {
    if let Some(w) = app.get_webview_window(SIGNIN_LABEL) {
        let _ = w.clear_all_browsing_data();
        let _ = w.close();
    }
    if let Ok(path) = store_path(app) {
        if path.exists() {
            std::fs::remove_file(path).map_err(|e| e.to_string())?;
        }
    }
    if let Ok(path) = account_path(app) {
        let _ = std::fs::remove_file(path);
    }
    // The profile folder stays locked for a moment after the window closes,
    // so removal is retried for a few seconds (and again at the next start).
    if let Ok(dir) = profile_dir(app) {
        std::thread::spawn(move || {
            for _ in 0..20 {
                if !dir.exists() || std::fs::remove_dir_all(&dir).is_ok() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(300));
            }
        });
    }
    let _ = app.emit("auth-changed", false);
    Ok(())
}

/// At start-up: when signed out, nothing of an earlier Google session may
/// remain in the sign-in window's profile.
pub fn clean_up(app: &AppHandle) {
    if !is_signed_in(app) {
        if let Ok(dir) = profile_dir(app) {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}
