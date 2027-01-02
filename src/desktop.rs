// SPDX-License-Identifier: GPL-3.0-only

//! COSMIC's own switches: accessibility (magnifier, color inversion, screen
//! reader, high contrast), the touchpad, keeping awake. Adapted from
//! cosmic-ext-applet-quick-settings, which does these as COSMIC's applets do.

use cosmic::iced::{Subscription, stream};
use futures::SinkExt;

pub use cosmic_settings_a11y_manager_subscription::{AccessibilityEvent, AccessibilityRequest, ColorFilter};
pub use cosmic_settings_accessibility_subscription::{Request as ReaderRequest, Response as ReaderResponse};

pub type A11ySender = cosmic::cctk::sctk::reexports::calloop::channel::Sender<AccessibilityRequest>;

#[derive(Clone, Debug)]
pub enum A11y {
    Ready(A11ySender),
    Event(AccessibilityEvent),
}

/// The magnifier and screen filters, through COSMIC's accessibility protocol.
pub fn a11y() -> Subscription<A11y> {
    Subscription::run(|| {
        stream::channel(8, async |mut out| {
            match cosmic_settings_a11y_manager_subscription::spawn_wayland_connection(1) {
                Ok((tx, mut rx)) => {
                    _ = out.send(A11y::Ready(tx)).await;
                    while let Some(event) = rx.recv().await {
                        if out.send(A11y::Event(event)).await.is_err() {
                            break;
                        }
                    }
                }
                Err(err) => tracing::warn!("no accessibility protocol: {err}"),
            }
            futures::future::pending().await
        })
    })
}

/// The screen reader (Orca), as COSMIC Settings switches it.
pub fn screen_reader() -> Subscription<ReaderResponse> {
    cosmic_settings_accessibility_subscription::subscription()
}

/// High contrast in both the dark and the light theme, as COSMIC's
/// accessibility applet switches it.
pub fn set_high_contrast(enabled: bool) {
    use cosmic::{
        cosmic_config::CosmicConfigEntry,
        cosmic_theme::{CosmicPalette, Theme, ThemeBuilder},
    };
    std::thread::spawn(move || {
        for dark in [true, false] {
            let result = (|| {
                let builder_config = if dark { ThemeBuilder::dark_config()? } else { ThemeBuilder::light_config()? };
                let mut builder = ThemeBuilder::get_entry(&builder_config).unwrap_or_else(|(_, b)| b);
                let palette = builder.palette.inner();
                builder.palette = match (dark, enabled) {
                    (true, true) => CosmicPalette::HighContrastDark(palette),
                    (true, false) => CosmicPalette::Dark(palette),
                    (false, true) => CosmicPalette::HighContrastLight(palette),
                    (false, false) => CosmicPalette::Light(palette),
                };
                builder.write_entry(&builder_config)?;
                let theme_config = if dark { Theme::dark_config()? } else { Theme::light_config()? };
                builder.build().write_entry(&theme_config)?;
                Ok::<(), cosmic::cosmic_config::Error>(())
            })();
            if let Err(err) = result {
                tracing::warn!("cannot set high contrast: {err:?}");
            }
        }
    });
}

// ---------------------------------------------------------------- touchpad

/// cosmic-comp's touchpad settings, as text: only `state` is changed, so the
/// rest (speed, scrolling…) stays as COSMIC Settings left it.
fn touchpad_files() -> (Option<std::path::PathBuf>, Vec<std::path::PathBuf>) {
    const KEY: &str = "com.system76.CosmicComp/v1/input_touchpad";
    let user = crate::host::config_dir().map(|dir| dir.join("cosmic").join(KEY));
    // A sandbox sees the host's /usr under /run/host.
    let data_dirs = if crate::host::in_flatpak() {
        "/run/host/usr/local/share:/run/host/usr/share".to_string()
    } else {
        std::env::var("XDG_DATA_DIRS").unwrap_or_else(|_| "/usr/local/share:/usr/share".into())
    };
    let system = data_dirs.split(':').map(|dir| std::path::Path::new(dir).join("cosmic").join(KEY)).collect();
    (user, system)
}

fn touchpad_text() -> Option<(String, std::path::PathBuf)> {
    const MAX_TOUCHPAD_BYTES: u64 = 64 * 1024;
    let (user, system) = touchpad_files();
    let user = user?;
    // Refuse symlinks on the user config file; fall back to read-only system defaults.
    let text = match crate::config::read_regular_string(&user, MAX_TOUCHPAD_BYTES) {
        Ok(text) => Some(text),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            system.iter().find_map(|p| crate::config::read_regular_string(p, MAX_TOUCHPAD_BYTES).ok())
        }
        Err(_) => None,
    }?;
    Some((text, user))
}

/// Where `state:`'s value is in the RON struct text (only outside string literals and comments).
fn state_value(text: &str) -> Option<std::ops::Range<usize>> {
    let trimmed = text.trim();
    if !(trimmed.starts_with('(') && trimmed.ends_with(')')) {
        return None;
    }
    let bytes = text.as_bytes();
    let (mut i, mut depth, mut in_str) = (0usize, 0usize, false);
    while i < bytes.len() {
        if in_str {
            if bytes[i] == b'\\' {
                i += 2;
                continue;
            }
            if bytes[i] == b'"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        // Skip RON line comments (`// ...`) and block comments (`/* ... */`).
        if bytes[i] == b'/' && i + 1 < bytes.len() {
            if bytes[i + 1] == b'/' {
                i += 2;
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            if bytes[i + 1] == b'*' {
                i += 2;
                let mut comment_depth = 1usize;
                while i + 1 < bytes.len() && comment_depth > 0 {
                    if bytes[i] == b'/' && bytes[i + 1] == b'*' {
                        comment_depth += 1;
                        i += 2;
                    } else if bytes[i] == b'*' && bytes[i + 1] == b'/' {
                        comment_depth -= 1;
                        i += 2;
                    } else {
                        i += 1;
                    }
                }
                continue;
            }
        }
        match bytes[i] {
            b'"' => in_str = true,
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth = depth.checked_sub(1)?,
            _ if depth == 1 && bytes[i..].starts_with(b"state") => {
                let prev_ok = i == 0 || !bytes[i - 1].is_ascii_alphanumeric() && bytes[i - 1] != b'_';
                let after = i + "state".len();
                if prev_ok && text.is_char_boundary(after) && let Some(rest) = text.get(after..) {
                    let ws_len = rest.len() - rest.trim_start().len();
                    if rest[ws_len..].starts_with(':') {
                        let colon = after + ws_len;
                        let val_rest = &text[colon + 1..];
                        let start = colon + 1 + val_rest.len() - val_rest.trim_start().len();
                        let end = start + text[start..].find(|c: char| !c.is_ascii_alphanumeric()).unwrap_or(text.len() - start);
                        if start < end {
                            return Some(start..end);
                        }
                    }
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// None: no touchpad settings at all.
pub fn touchpad() -> Option<bool> {
    let (text, _) = touchpad_text()?;
    Some(&text[state_value(&text)?] != "Disabled")
}

pub fn set_touchpad(enabled: bool) {
    let result = (|| {
        let (mut text, path) = touchpad_text().ok_or("no touchpad settings")?;
        // Refuse if target is a symlink.
        if let Ok(meta) = std::fs::symlink_metadata(&path)
            && meta.file_type().is_symlink()
        {
            return Err("refusing to overwrite symlinked touchpad settings".to_string());
        }
        let range = state_value(&text).ok_or("no state in the touchpad settings")?;
        text.replace_range(range, if enabled { "Enabled" } else { "Disabled" });
        // Written atomically via O_CREAT | O_EXCL temp file for cosmic-comp.
        crate::config::write_atomic(&path, text.as_bytes(), false).map_err(|e| e.to_string())
    })();
    if let Err(err) = result {
        tracing::warn!("cannot set the touchpad: {err}");
    }
}

// ---------------------------------------------------------------- keep awake


const SCREENSAVER: &str = "org.freedesktop.ScreenSaver";

#[derive(Clone, Debug)]
pub struct IdleInhibit {
    screensaver: Option<u32>,
    portal: Option<zbus::OwnedObjectPath>,
    logind: Option<std::sync::Arc<std::os::fd::OwnedFd>>,
}

/// Keeps the screen on and the computer awake; dropping/allowing ends it.
/// Combines ScreenSaver (with XDG Inhibit portal fallback) and systemd-logind
/// so idle & sleep inhibition work across COSMIC 1.12+, Flatpak, and other desktops.
pub async fn inhibit_idle(reason: &str) -> Option<IdleInhibit> {
    let screensaver = match crate::bus::session().await {
        Ok(conn) => conn
            .call_method(
                Some(SCREENSAVER),
                "/org/freedesktop/ScreenSaver",
                Some(SCREENSAVER),
                "Inhibit",
                &(crate::APP_ID, reason),
            )
            .await
            .inspect_err(|e| tracing::debug!("screensaver inhibit unavailable: {e}"))
            .ok()
            .and_then(|r| r.body().deserialize::<u32>().ok()),
        Err(_) => None,
    };

    let portal = if screensaver.is_none() {
        match crate::bus::session().await {
            Ok(conn) => {
                let options: std::collections::HashMap<&str, zbus::Variant<'_>> =
                    std::collections::HashMap::from([("reason", reason.into())]);
                // Flags: 4 (Suspend) | 8 (Idle) = 12
                conn.call_method(
                    Some("org.freedesktop.portal.Desktop"),
                    "/org/freedesktop/portal/desktop",
                    Some("org.freedesktop.portal.Inhibit"),
                    "Inhibit",
                    &("", 12u32, options),
                )
                .await
                .inspect_err(|e| tracing::debug!("portal inhibit unavailable: {e}"))
                .ok()
                .and_then(|r| r.body().deserialize::<zbus::OwnedObjectPath>().ok())
            }
            Err(_) => None,
        }
    } else {
        None
    };

    let logind = match crate::bus::system().await {
        Ok(conn) => conn
            .call_method(
                Some("org.freedesktop.login1"),
                "/org/freedesktop/login1",
                Some("org.freedesktop.login1.Manager"),
                "Inhibit",
                &("idle:sleep", "Ctrl Space", reason, "block"),
            )
            .await
            .inspect_err(|e| tracing::debug!("logind inhibit unavailable: {e}"))
            .ok()
            .and_then(|r| r.body().deserialize::<zbus::OwnedFd>().ok())
            .map(|fd| std::sync::Arc::new(std::os::fd::OwnedFd::from(fd))),
        Err(_) => None,
    };

    if screensaver.is_none() && portal.is_none() && logind.is_none() {
        tracing::warn!("cannot keep awake: screensaver, portal, and logind inhibit all failed");
        return None;
    }
    Some(IdleInhibit { screensaver, portal, logind })
}

pub async fn allow_idle(inhibit: IdleInhibit) {
    let IdleInhibit { screensaver, portal, logind } = inhibit;
    drop(logind);
    if let Ok(conn) = crate::bus::session().await {
        if let Some(cookie) = screensaver {
            _ = conn
                .call_method(
                    Some(SCREENSAVER),
                    "/org/freedesktop/ScreenSaver",
                    Some(SCREENSAVER),
                    "UnInhibit",
                    &(cookie,),
                )
                .await;
        }
        if let Some(req) = portal {
            _ = conn
                .call_method(
                    Some("org.freedesktop.portal.Desktop"),
                    req.as_str(),
                    Some("org.freedesktop.portal.Request"),
                    "Close",
                    &(),
                )
                .await;
        }
    }
}

// ---------------------------------------------------------------- tiling

/// Whether new workspaces tile; the active one is switched through the
/// workspace protocol (`workspaces.rs`).
pub fn autotile() -> bool {
    AUTOTILE.get()
}

pub fn set_autotile(on: bool) {
    AUTOTILE.set(on);
}

const AUTOTILE: crate::config::Flag = crate::config::Flag("com.system76.CosmicComp", "autotile");
pub const ACTIVE_HINT: crate::config::Flag = crate::config::Flag("com.system76.CosmicComp", "active_hint");
pub const FOCUS_FOLLOWS_CURSOR: crate::config::Flag = crate::config::Flag("com.system76.CosmicComp", "focus_follows_cursor");
pub const CURSOR_FOLLOWS_FOCUS: crate::config::Flag = crate::config::Flag("com.system76.CosmicComp", "cursor_follows_focus");

/// COSMIC's tiling and window settings, as the tiling page shows them.
#[derive(Debug, Clone, Copy, Default)]
pub struct Windowing {
    pub new_tiled: bool,
    pub hint: bool,
    pub hint_size: u32,
    pub gap: u32,
    pub focus_follows_cursor: bool,
    pub cursor_follows_focus: bool,
}

impl Windowing {
    pub fn read() -> Self {
        let (hint_size, gap) = hint_and_gap();
        Self {
            new_tiled: autotile(),
            hint: ACTIVE_HINT.get(),
            hint_size,
            gap,
            focus_follows_cursor: FOCUS_FOLLOWS_CURSOR.get(),
            cursor_follows_focus: CURSOR_FOLLOWS_FOCUS.get(),
        }
    }
}

/// The outline round the active window and the gap between tiled ones, in
/// pixels: the theme's (`ThemeBuilder`), as COSMIC Settings keeps them.
pub fn hint_and_gap() -> (u32, u32) {
    use cosmic::{cosmic_config::CosmicConfigEntry, cosmic_theme::ThemeBuilder};
    ThemeBuilder::dark_config()
        .ok()
        .map(|config| ThemeBuilder::get_entry(&config).unwrap_or_else(|(_, b)| b))
        .map_or((0, 0), |b| (b.active_hint, b.gaps.1))
}

/// Sets them as COSMIC Settings does: in the dark and the light theme, the
/// builder and the built one both; the gap never narrower than the outline.
pub fn set_hint_and_gap(hint: u32, gap: u32) {
    use cosmic::{
        cosmic_config::CosmicConfigEntry,
        cosmic_theme::{Theme, ThemeBuilder},
    };
    std::thread::spawn(move || {
        for dark in [true, false] {
            let result = (|| {
                let builder_config = if dark { ThemeBuilder::dark_config()? } else { ThemeBuilder::light_config()? };
                let theme_config = if dark { Theme::dark_config()? } else { Theme::light_config()? };
                let mut builder = ThemeBuilder::get_entry(&builder_config).unwrap_or_else(|(_, b)| b);
                let mut theme = Theme::get_entry(&theme_config).unwrap_or_else(|(_, t)| t);
                let gaps = (builder.gaps.0, gap.max(hint));
                builder.set_active_hint(&builder_config, hint)?;
                builder.set_gaps(&builder_config, gaps)?;
                theme.set_active_hint(&theme_config, hint)?;
                theme.set_gaps(&theme_config, gaps)?;
                Ok::<(), cosmic::cosmic_config::Error>(())
            })();
            if let Err(err) = result {
                tracing::warn!("cannot set the window hint or gaps: {err:?}");
            }
        }
    });
}

#[cfg(test)]
mod tests {
    #[test]
    fn touchpad_state() {
        let text = "(\n    state: DisabledOnExternalMouse,\n    acceleration: None,\n)";
        assert_eq!(&text[super::state_value(text).unwrap()], "DisabledOnExternalMouse");
        // Rejects non-RON or `state:` hidden inside string literals.
        assert!(super::state_value("not ron state: Enabled").is_none());
        assert!(super::state_value("(\n    note: \"state: Enabled\",\n)").is_none());
    }

    #[test]
    fn state_value_skips_utf8_and_comments() {
        let ron = "(\n    // state: Disabled — ékezetes komment\n    /* state: Disabled */\n    note: \"áéíóú\",\n    state: Enabled,\n)";
        let range = super::state_value(ron).expect("found state");
        assert_eq!(&ron[range], "Enabled");
    }

    #[test]
    fn open_self_pidfd_succeeds() {
        assert!(super::open_self_pidfd().is_some());
    }
}

/// A sound of the desktop's sound theme, played and left be: through
/// libcanberra (the user's theme), else freedesktop's file by PipeWire or
/// PulseAudio. `id` is one of Ctrl Space's own names, safe in a shell line.
pub fn sound(id: &'static str) {
    let file = format!("/usr/share/sounds/freedesktop/stereo/{id}.oga");
    let line = format!("exec 2>/dev/null; canberra-gtk-play -i {id} || pw-play {file} || paplay {file}");
    crate::host::spawn("sh", &["-c", &line]);
}

/// A desktop notification, as any app sends one.
pub async fn notify(summary: String, body: String) {
    notify_with(summary, body, Vec::new()).await;
}

/// A notification with buttons, as (key, label); "default" is a click on
/// it. Its id, to know its answers by (`answers`).
/// Ctrl Space's bodies are plain text: escaped, as COSMIC's server reads markup
/// (and links) in them, which an event's title or a file name could carry.
pub async fn notify_with(summary: String, body: String, actions: Vec<(&'static str, String)>) -> Option<u32> {
    send(summary, body, actions, 0).await
}

/// One that comes again and again (the eyes' break): in the place of the
/// one before it, not piled on it.
// ponytail: sent whether anyone is at the screen; skipped while idle, once Ctrl Space watches for that.
pub async fn remind(summary: String, body: String) {
    use std::sync::atomic::{AtomicU32, Ordering};
    static LAST: AtomicU32 = AtomicU32::new(0);
    if let Some(id) = send(summary, body, Vec::new(), LAST.load(Ordering::Relaxed)).await {
        LAST.store(id, Ordering::Relaxed);
    }
}

async fn send(summary: String, body: String, actions: Vec<(&'static str, String)>, replaces: u32) -> Option<u32> {
    let body = body.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    let conn = crate::bus::session().await.ok()?;
    let hints: std::collections::HashMap<&str, zbus::Variant<'_>> =
        std::collections::HashMap::from([("desktop-entry", crate::APP_ID.into())]);
    let actions: Vec<String> = actions.into_iter().flat_map(|(key, label)| [key.to_string(), label]).collect();
    let reply = conn
        .call_method(
            Some(NOTIFICATIONS),
            "/org/freedesktop/Notifications",
            Some(NOTIFICATIONS),
            "Notify",
            &("Ctrl Space", replaces, "alarm-symbolic", summary, body, actions, hints, -1i32),
        )
        .await
        .ok()?;
    reply.body().deserialize().ok()
}

const NOTIFICATIONS: &str = "org.freedesktop.Notifications";

/// What became of a notification: a button pressed (by its key), or gone.
#[derive(Clone, Debug)]
pub enum Answer {
    Invoked(u32, String),
    Closed(u32),
}

/// Every notification's answers on the bus; whose they are, the caller
/// tells by id. Pinned to the unique owner of `org.freedesktop.Notifications`
/// so no other peer on the session bus can forge `ActionInvoked`.
pub fn answers() -> Subscription<Answer> {
    use futures::StreamExt;
    Subscription::run(|| {
        stream::channel(8, async |mut out| {
            let setup = async {
                let conn = crate::bus::session().await?;
                let owner = crate::bus::name_owner(&conn, NOTIFICATIONS).await?;
                let rule = zbus::MatchRule::builder()
                    .msg_type(zbus::message::Type::Signal)
                    .interface(NOTIFICATIONS)
                    .sender(owner.as_str())
                    .build()?;
                let signals = zbus::MessageStream::for_match_rule(rule, &conn, std::num::NonZero::new(16)).await?;
                zbus::Result::Ok((owner, signals))
            };
            match setup.await {
                Ok((owner, mut signals)) => {
                    while let Some(Ok(message)) = signals.next().await {
                        if !message.header().sender().is_some_and(|s| s.as_str() == owner.as_str()) {
                            continue;
                        }
                        let answer = match message.header().member().map(|m| m.as_str()) {
                            Some("ActionInvoked") => message.body().deserialize().ok().map(|(id, key)| Answer::Invoked(id, key)),
                            Some("NotificationClosed") => {
                                message.body().deserialize().ok().map(|(id, _): (u32, u32)| Answer::Closed(id))
                            }
                            _ => None,
                        };
                        if let Some(answer) = answer
                            && out.send(answer).await.is_err()
                        {
                            break;
                        }
                    }
                }
                Err(err) => tracing::warn!("cannot hear notifications' answers: {err}"),
            }
            futures::future::pending().await
        })
    })
}

// ---------------------------------------------------------------- Game Mode

const GAMEMODE: &str = "com.feralinteractive.GameMode";

fn open_self_pidfd() -> Option<std::os::fd::OwnedFd> {
    use std::os::fd::FromRawFd;
    // SAFETY: `pidfd_open(getpid(), 0)` returns a new owned fd on >= 0 or -1 on error.
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, std::process::id() as libc::pid_t, 0u32) };
    if fd >= 0 {
        // SAFETY: `fd` is a valid, freshly opened file descriptor owned exclusively by us.
        Some(unsafe { std::os::fd::OwnedFd::from_raw_fd(fd as std::os::fd::RawFd) })
    } else {
        None
    }
}

/// Feral GameMode: None when it isn't installed; else whether it's on.
/// Asked of the desktop portal. Outside the Flatpak, only once the daemon
/// runs (asking would start it); inside, the sandbox hides its bus name, so
/// the portal's answer is what tells it's there.
pub async fn gamemode() -> Option<bool> {
    let conn = crate::bus::session().await.ok()?;
    let in_flatpak = crate::host::in_flatpak();
    if !in_flatpak {
        let bus = zbus::fdo::DBusProxy::new(&conn).await.ok()?;
        let name = zbus::names::BusName::try_from(GAMEMODE).ok()?;
        if !bus.name_has_owner(name).await.unwrap_or(false) {
            let installed = bus.list_activatable_names().await.unwrap_or_default().iter().any(|n| n.as_str() == GAMEMODE);
            return installed.then_some(false);
        }
    }
    if let Ok(reply) = conn
        .call_method(
            Some("org.freedesktop.portal.Desktop"),
            "/org/freedesktop/portal/desktop",
            Some("org.freedesktop.DBus.Properties"),
            "Get",
            &("org.freedesktop.portal.GameMode", "Active"),
        )
        .await
        && let Ok(value) = reply.body().deserialize::<zbus::OwnedVariant>()
        && let Ok(active) = bool::try_from(value)
    {
        return Some(active);
    }
    if !in_flatpak
        && let Ok(reply) = conn
            .call_method(
                Some(GAMEMODE),
                "/com/feralinteractive/GameMode",
                Some("org.freedesktop.DBus.Properties"),
                "Get",
                &(GAMEMODE, "ClientCount"),
            )
            .await
        && let Ok(value) = reply.body().deserialize::<zbus::OwnedVariant>()
        && let Ok(count) = i32::try_from(value)
    {
        return Some(count > 0);
    }
    None
}

/// Holds GameMode on, as a game would, or lets it go. There's no switch:
/// a registered process is what keeps it on (and its going ends it).
pub async fn hold_gamemode(on: bool) -> bool {
    let Ok(conn) = crate::bus::session().await else { return false };
    let pid = std::process::id() as i32;
    let portal_reply = if let Some(pidfd) = open_self_pidfd() {
        let res = conn
            .call_method(
                Some("org.freedesktop.portal.Desktop"),
                "/org/freedesktop/portal/desktop",
                Some("org.freedesktop.portal.GameMode"),
                if on { "RegisterGameByPIDFd" } else { "UnregisterGameByPIDFd" },
                &(zbus::Fd::from(&pidfd), zbus::Fd::from(&pidfd)),
            )
            .await;
        if res.is_ok() {
            res
        } else {
            conn.call_method(
                Some("org.freedesktop.portal.Desktop"),
                "/org/freedesktop/portal/desktop",
                Some("org.freedesktop.portal.GameMode"),
                if on { "RegisterGame" } else { "UnregisterGame" },
                &(pid,),
            )
            .await
        }
    } else {
        conn.call_method(
            Some("org.freedesktop.portal.Desktop"),
            "/org/freedesktop/portal/desktop",
            Some("org.freedesktop.portal.GameMode"),
            if on { "RegisterGame" } else { "UnregisterGame" },
            &(pid,),
        )
        .await
    };
    let reply = if portal_reply.is_err() && !crate::host::in_flatpak() {
        conn.call_method(
            Some(GAMEMODE),
            "/com/feralinteractive/GameMode",
            Some(GAMEMODE),
            if on { "RegisterGame" } else { "UnregisterGame" },
            &(pid,),
        )
        .await
    } else {
        portal_reply
    };
    // GameMode answers a refusal with a negative number, not an error.
    match reply.and_then(|r| r.body().deserialize::<i32>()) {
        Ok(result) if result >= 0 => true,
        Ok(result) => {
            tracing::warn!("game mode refused: {result}");
            false
        }
        Err(err) => {
            tracing::warn!("game mode: {err}");
            false
        }
    }
}
