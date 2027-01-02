// SPDX-License-Identifier: GPL-3.0-only

//! systemd's services, the system's or the user's, through the host's
//! `systemctl`: their state, starting, stopping and restarting them (polkit
//! asks for a password where the system's need one), and their journal.

use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq)]
pub struct Unit {
    /// "nginx.service"
    pub name: String,
    pub description: String,
    /// "active", "inactive", "failed", "activating"…
    pub active: String,
    /// "running", "dead", "exited"…
    pub sub: String,
}

/// Made-up services for previews: what the machine runs is the user's.
pub fn preview() -> Vec<Unit> {
    [
        ("nginx.service", "A high performance web server", "active", "running"),
        ("postgresql.service", "PostgreSQL database server", "active", "running"),
        ("redis-server.service", "Advanced key-value store", "inactive", "dead"),
        ("backup.service", "Nightly backup", "failed", "failed"),
        ("ssh.service", "OpenBSD Secure Shell server", "active", "running"),
        ("cups.service", "CUPS Scheduler", "active", "running"),
    ]
    .into_iter()
    .map(|(name, description, active, sub)| Unit { name: name.into(), description: description.into(), active: active.into(), sub: sub.into() })
    .collect()
}

impl Unit {
    pub fn running(&self) -> bool {
        matches!(self.active.as_str(), "active" | "activating" | "reloading")
    }

    pub fn failed(&self) -> bool {
        self.active == "failed"
    }

    /// Its name without ".service".
    pub fn short(&self) -> &str {
        self.name.strip_suffix(".service").unwrap_or(&self.name)
    }
}

/// `systemctl [--user] --no-pager <args>`: the options before the
/// arguments, which may end with `--` and a unit.
fn argv<'a>(user: bool, args: &[&'a str]) -> Vec<&'a str> {
    let mut argv = Vec::with_capacity(args.len() + 2);
    if user {
        argv.push("--user");
    }
    argv.push("--no-pager");
    argv.extend_from_slice(args);
    argv
}

async fn systemctl(user: bool, args: &[&str]) -> Result<String, String> {
    // Starting one may wait on a password, and on the service.
    crate::host::output("systemctl", &argv(user, args), 120).await
}

type DbusUnitRow = (
    String,
    String,
    String,
    String,
    String,
    String,
    zbus::OwnedObjectPath,
    u32,
    String,
    zbus::OwnedObjectPath,
);

fn merge_dbus(loaded: &[DbusUnitRow], files: &[(String, String)]) -> Vec<Unit> {
    let mut units: BTreeMap<String, Unit> = BTreeMap::new();
    for (name, description, load, active, sub, _, _, _, _, _) in loaded {
        if !name.ends_with(".service") || load == "not-found" {
            continue;
        }
        units.insert(
            name.clone(),
            Unit {
                name: name.clone(),
                description: description.clone(),
                active: active.clone(),
                sub: sub.clone(),
            },
        );
    }
    for (path, state) in files {
        let name = path.rsplit('/').next().unwrap_or(path.as_str());
        if !name.ends_with(".service") || name.contains("@.") || state == "masked" || units.contains_key(name) {
            continue;
        }
        units.insert(
            name.to_string(),
            Unit {
                name: name.to_string(),
                description: String::new(),
                active: "inactive".into(),
                sub: state.clone(),
            },
        );
    }
    units.into_values().collect()
}

async fn systemd_conn(user: bool) -> zbus::Result<zbus::Connection> {
    if user {
        crate::bus::session().await
    } else {
        crate::bus::system().await
    }
}

async fn list_dbus(user: bool) -> Option<Vec<Unit>> {
    let conn = systemd_conn(user).await.ok()?;
    let (loaded, files) = tokio::join!(
        conn.call_method(
            Some("org.freedesktop.systemd1"),
            "/org/freedesktop/systemd1",
            Some("org.freedesktop.systemd1.Manager"),
            "ListUnits",
            &(),
        ),
        conn.call_method(
            Some("org.freedesktop.systemd1"),
            "/org/freedesktop/systemd1",
            Some("org.freedesktop.systemd1.Manager"),
            "ListUnitFiles",
            &(),
        ),
    );
    let loaded: Vec<DbusUnitRow> = loaded.ok()?.body().deserialize().ok()?;
    let files: Vec<(String, String)> = files.ok().and_then(|r| r.body().deserialize().ok()).unwrap_or_default();
    Some(merge_dbus(&loaded, &files))
}

async fn act_dbus(user: bool, action: &'static str, unit: &str) -> Result<(), String> {
    let method = match action {
        "start" => "StartUnit",
        "stop" => "StopUnit",
        "restart" => "RestartUnit",
        _ => return Err(format!("unsupported unit action: {action}")),
    };
    let conn = systemd_conn(user).await.map_err(|e| e.to_string())?;
    let proxy = zbus::Proxy::new(
        &conn,
        "org.freedesktop.systemd1",
        "/org/freedesktop/systemd1",
        "org.freedesktop.systemd1.Manager",
    )
    .await
    .map_err(|e| e.to_string())?;
    proxy
        .call_with_flags::<_, _, zbus::OwnedObjectPath>(
            method,
            zbus::proxy::MethodFlags::ALLOW_INTERACTIVE_AUTH,
            &(unit, "replace"),
        )
        .await
        .map(drop)
        .map_err(|e| e.to_string())
}

/// The services: the ones loaded, with their state, and the installed ones
/// that aren't (to start). Uses native systemd D-Bus outside Flatpak,
/// falling back to `systemctl` on error or inside Flatpak.
pub async fn list(user: bool) -> Option<Vec<Unit>> {
    if !crate::host::in_flatpak()
        && let Some(units) = list_dbus(user).await
    {
        return Some(units);
    }
    let (loaded, files) = tokio::join!(
        systemctl(user, &["list-units", "--type=service", "--all", "--output=json"]),
        systemctl(user, &["list-unit-files", "--type=service", "--output=json"]),
    );
    Some(merge(&loaded.ok()?, &files.unwrap_or_default()))
}

fn merge(loaded: &str, files: &str) -> Vec<Unit> {
    let mut units: BTreeMap<String, Unit> = BTreeMap::new();
    let rows = |text: &str| serde_json::from_str::<Vec<serde_json::Value>>(text).unwrap_or_default();
    for u in rows(loaded) {
        let field = |key: &str| u[key].as_str().unwrap_or_default().to_string();
        let name = field("unit");
        // "not-found": a name something wants, with nothing installed.
        if name.is_empty() || field("load") == "not-found" {
            continue;
        }
        units.insert(name.clone(), Unit { name, description: field("description"), active: field("active"), sub: field("sub") });
    }
    for f in rows(files) {
        let name = f["unit_file"].as_str().unwrap_or_default();
        let state = f["state"].as_str().unwrap_or_default();
        // Templates need an instance to start; masked ones can't be.
        if name.is_empty() || name.contains("@.") || state == "masked" || units.contains_key(name) {
            continue;
        }
        units.insert(
            name.to_string(),
            Unit { name: name.to_string(), description: String::new(), active: "inactive".into(), sub: state.into() },
        );
    }
    units.into_values().collect()
}

/// "start", "stop" or "restart"; what went wrong, if it did.
pub async fn act(user: bool, action: &'static str, unit: String) -> Result<(), String> {
    if !crate::host::in_flatpak() {
        match act_dbus(user, action, &unit).await {
            Ok(()) => return Ok(()),
            Err(err) => tracing::debug!("systemd D-Bus {action} {unit} fell back to systemctl: {err}"),
        }
    }
    systemctl(user, &[action, "--", &unit]).await.map(drop)
}

/// Its journal, followed, in a terminal.
pub fn logs(user: bool, unit: &str) {
    let mut args = vec!["journalctl"];
    if user {
        args.push("--user");
    }
    args.extend(["--follow", "--lines", "200", "--unit", unit]);
    crate::platform::commands::spawn_in_terminal(&args);
}

/// Those whose name or description has `query` (any case); the failed ones
/// first, then the running.
pub fn search<'a>(units: &'a [Unit], query: &str) -> Vec<&'a Unit> {
    let query = query.trim().to_lowercase();
    let mut found: Vec<&Unit> = units
        .iter()
        .filter(|u| {
            crate::clipboard::contains_ignore_case(&u.name, &query)
                || crate::clipboard::contains_ignore_case(&u.description, &query)
        })
        .collect();
    found.sort_by(|a, b| (!a.failed(), !a.running(), a.name.as_str()).cmp(&(!b.failed(), !b.running(), b.name.as_str())));
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_and_finds() {
        let loaded = r#"[{"unit":"nginx.service","load":"loaded","active":"active","sub":"running","description":"A web server"},
            {"unit":"backup.service","load":"loaded","active":"failed","sub":"failed","description":"Nightly backup"},
            {"unit":"ghost.service","load":"not-found","active":"inactive","sub":"dead","description":"ghost.service"}]"#;
        let files = r#"[{"unit_file":"nginx.service","state":"enabled"},{"unit_file":"redis.service","state":"disabled"},
            {"unit_file":"getty@.service","state":"enabled"},{"unit_file":"old.service","state":"masked"}]"#;
        let units = merge(loaded, files);
        let names: Vec<&str> = units.iter().map(|u| u.name.as_str()).collect();
        assert_eq!(names, ["backup.service", "nginx.service", "redis.service"]);
        assert!(units[1].running() && units[0].failed() && !units[2].running());
        assert_eq!(units[2].sub, "disabled");
        let found: Vec<&str> = search(&units, "SERV").iter().map(|u| u.short()).collect();
        assert_eq!(found, ["backup", "nginx", "redis"]);
        assert_eq!(search(&units, "web").len(), 1);
        // Nothing after the unit: after `--`, systemctl takes all as units.
        assert_eq!(argv(true, &["stop", "--", "a.service"]), ["--user", "--no-pager", "stop", "--", "a.service"]);
    }

    #[test]
    fn handles_empty_and_malformed_json() {
        assert!(merge("", "").is_empty());
        assert!(merge("not-json", "also-bad").is_empty());
        let units = merge(r#"[{"unit":"ssh.service","load":"loaded","active":"active","sub":"running","description":"OpenSSH"}]"#, "[]");
        assert!(search(&units, "missing").is_empty());
        assert_eq!(search(&units, "  SSH ").len(), 1);
    }

    #[test]
    fn merges_dbus_units_and_files() {
        let dummy = zbus::OwnedObjectPath::try_from("/org/freedesktop/systemd1/unit/test").unwrap();
        let loaded = vec![
            ("nginx.service".into(), "Web server".into(), "loaded".into(), "active".into(), "running".into(), String::new(), dummy.clone(), 0, String::new(), dummy.clone()),
            ("ghost.service".into(), "Missing".into(), "not-found".into(), "inactive".into(), "dead".into(), String::new(), dummy.clone(), 0, String::new(), dummy.clone()),
            ("home.mount".into(), "Home".into(), "loaded".into(), "active".into(), "mounted".into(), String::new(), dummy.clone(), 0, String::new(), dummy),
        ];
        let files = vec![
            ("/usr/lib/systemd/system/nginx.service".into(), "enabled".into()),
            ("/usr/lib/systemd/system/redis.service".into(), "disabled".into()),
            ("/usr/lib/systemd/system/getty@.service".into(), "enabled".into()),
            ("/etc/systemd/system/old.service".into(), "masked".into()),
            ("/usr/lib/systemd/system/timers.target".into(), "static".into()),
        ];
        let units = merge_dbus(&loaded, &files);
        let names: Vec<&str> = units.iter().map(|u| u.name.as_str()).collect();
        assert_eq!(names, ["nginx.service", "redis.service"]);
        assert!(units[0].running());
        assert_eq!(units[1].sub, "disabled");
    }
}
