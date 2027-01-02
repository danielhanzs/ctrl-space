// SPDX-License-Identifier: GPL-3.0-only

//! Desktop actions mapped to commands through one factory.

use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex},
};

use super::{Desktop, env};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Terminal,
    Settings(&'static [&'static str]),
    Files,
    TextEditor,
    AppStore,
    Screenshot,
    Overview,
    LogOut,
    Restart,
    ShutDown,
}

fn first_of(candidates: &[&str], have: &dyn Fn(&str) -> bool) -> Option<Vec<String>> {
    candidates
        .iter()
        .find(|p| have(p))
        .map(|p| vec![(*p).to_string()])
}

fn argv(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|s| (*s).to_string()).collect()
}

pub fn resolve_for(desktop: Desktop, action: Action, have: &dyn Fn(&str) -> bool) -> Option<Vec<String>> {
    match action {
        Action::Terminal => match desktop {
            Desktop::Cosmic => Some(argv(&["cosmic-term"])),
            Desktop::Kde => have("konsole").then(|| argv(&["konsole"])),
            Desktop::Xfce => first_of(
                &["xfce4-terminal", "xdg-terminal-exec", "x-terminal-emulator", "foot", "kitty", "alacritty"],
                have,
            ),
            Desktop::Lxqt => first_of(
                &["qterminal", "xdg-terminal-exec", "x-terminal-emulator", "foot", "kitty", "alacritty"],
                have,
            ),
            _ => first_of(
                &["xdg-terminal-exec", "x-terminal-emulator", "foot", "kitty", "alacritty"],
                have,
            ),
        },
        Action::Settings(page) => match desktop {
            Desktop::Cosmic => {
                let mut cmd = vec!["cosmic-settings".to_string()];
                cmd.extend(page.iter().map(|s| (*s).to_string()));
                Some(cmd)
            }
            Desktop::Kde => have("systemsettings").then(|| argv(&["systemsettings"])),
            Desktop::Xfce => have("xfce4-settings-manager").then(|| argv(&["xfce4-settings-manager"])),
            Desktop::Lxqt => have("lxqt-config").then(|| argv(&["lxqt-config"])),
            Desktop::Budgie => have("budgie-control-center").then(|| argv(&["budgie-control-center"])),
            _ => None,
        },
        Action::Files => match desktop {
            Desktop::Cosmic => Some(argv(&["cosmic-files"])),
            Desktop::Kde => have("dolphin").then(|| argv(&["dolphin"])),
            Desktop::Xfce if have("thunar") => Some(argv(&["thunar"])),
            Desktop::Lxqt if have("pcmanfm-qt") => Some(argv(&["pcmanfm-qt"])),
            Desktop::Budgie if have("nemo") => Some(argv(&["nemo"])),
            _ => have("xdg-open").then(|| {
                let home = std::env::var("HOME").unwrap_or_else(|_| "/".into());
                vec!["xdg-open".into(), home]
            }),
        },
        Action::TextEditor => match desktop {
            Desktop::Cosmic => Some(argv(&["cosmic-edit"])),
            Desktop::Kde => have("kate").then(|| argv(&["kate"])),
            Desktop::Xfce => have("mousepad").then(|| argv(&["mousepad"])),
            Desktop::Lxqt => have("featherpad").then(|| argv(&["featherpad"])),
            _ => None,
        },
        Action::AppStore => match desktop {
            Desktop::Cosmic => Some(argv(&["cosmic-store"])),
            Desktop::Kde => have("plasma-discover").then(|| argv(&["plasma-discover"])),
            _ => None,
        },
        Action::Screenshot => match desktop {
            Desktop::Cosmic => Some(argv(&["cosmic-screenshot"])),
            Desktop::Kde => have("spectacle").then(|| argv(&["spectacle"])),
            Desktop::Xfce if have("xfce4-screenshooter") => Some(argv(&["xfce4-screenshooter"])),
            Desktop::Lxqt if have("screengrab") => Some(argv(&["screengrab"])),
            Desktop::Budgie if have("budgie-screenshot") => Some(argv(&["budgie-screenshot"])),
            _ => (have("grim") && have("slurp") && have("sh")).then(|| {
                argv(&[
                    "sh",
                    "-c",
                    "geom=$(slurp) && [ -n \"$geom\" ] && grim -g \"$geom\" \"${XDG_PICTURES_DIR:-$HOME/Pictures}/screenshot-$(date +%Y%m%d-%H%M%S).png\"",
                ])
            }),
        },
        Action::Overview => match desktop {
            Desktop::Cosmic => Some(argv(&["cosmic-workspaces"])),
            Desktop::Kde => have("qdbus6").then(|| {
                argv(&[
                    "qdbus6",
                    "org.kde.kglobalaccel",
                    "/component/kwin",
                    "invokeShortcut",
                    "Overview",
                ])
            }),
            _ => None,
        },
        Action::LogOut => match desktop {
            Desktop::Cosmic => Some(argv(&["cosmic-osd", "log-out"])),
            Desktop::Kde => have("qdbus6").then(|| argv(&["qdbus6", "org.kde.Shutdown", "/Shutdown", "logout"])),
            Desktop::Hyprland => have("hyprctl").then(|| argv(&["hyprctl", "dispatch", "exit"])),
            Desktop::Sway => have("swaymsg").then(|| argv(&["swaymsg", "exit"])),
            Desktop::Niri => have("niri").then(|| argv(&["niri", "msg", "action", "quit"])),
            Desktop::Labwc => have("labwc").then(|| argv(&["labwc", "--exit"])),
            Desktop::River => have("riverctl").then(|| argv(&["riverctl", "exit"])),
            Desktop::Xfce => have("xfce4-session-logout").then(|| argv(&["xfce4-session-logout", "--logout"])),
            Desktop::Lxqt => have("lxqt-leave").then(|| argv(&["lxqt-leave", "--logout"])),
            Desktop::Budgie => have("budgie-session-quit").then(|| argv(&["budgie-session-quit", "--logout"])),
            Desktop::Wayfire | Desktop::Gnome | Desktop::Other => None,
        },
        Action::Restart => match desktop {
            Desktop::Cosmic => Some(argv(&["cosmic-osd", "restart"])),
            Desktop::Kde => have("qdbus6").then(|| {
                argv(&["qdbus6", "org.kde.Shutdown", "/Shutdown", "logoutAndReboot"])
            }),
            _ => have("systemctl").then(|| argv(&["systemctl", "reboot"])),
        },
        Action::ShutDown => match desktop {
            Desktop::Cosmic => Some(argv(&["cosmic-osd", "shutdown"])),
            Desktop::Kde => have("qdbus6").then(|| {
                argv(&["qdbus6", "org.kde.Shutdown", "/Shutdown", "logoutAndShutdown"])
            }),
            _ => have("systemctl").then(|| argv(&["systemctl", "poweroff"])),
        },
    }
}

pub(crate) fn on_path(program: &str) -> bool {
    if crate::host::in_flatpak() {
        const KNOWN: &[&str] = &[
            "konsole", "xfce4-terminal", "xdg-terminal-exec", "x-terminal-emulator",
            "foot", "kitty", "alacritty", "qterminal", "systemsettings",
            "xfce4-settings-manager", "lxqt-config", "budgie-control-center",
            "dolphin", "thunar", "pcmanfm-qt", "nemo", "xdg-open", "kate",
            "mousepad", "featherpad", "plasma-discover", "spectacle",
            "xfce4-screenshooter", "screengrab", "budgie-screenshot", "grim",
            "slurp", "sh", "qdbus6", "hyprctl", "swaymsg", "niri", "labwc",
            "riverctl", "xfce4-session-logout", "lxqt-leave", "budgie-session-quit",
            "systemctl", "kscreen-doctor", "wlr-randr", "swaync-client", "makoctl",
            "dunstctl", "plasma-apply-colorscheme", "xfconf-query", "gsettings",
        ];
        static HOST_BINS: LazyLock<std::collections::HashSet<String>> = LazyLock::new(|| {
            let mut cmd = crate::host::blocking("sh");
            cmd.args([
                "-c",
                "for p in \"$@\"; do command -v \"$p\" >/dev/null 2>&1 && printf '%s\\n' \"$p\"; done",
                "sh",
            ])
            .args(KNOWN);
            let Ok(out) = cmd.output() else {
                return std::collections::HashSet::new();
            };
            String::from_utf8_lossy(&out.stdout)
                .lines()
                .map(str::to_string)
                .collect()
        });
        if KNOWN.contains(&program) {
            return HOST_BINS.contains(program);
        }
        static EXTRA_HOST_CACHE: LazyLock<Mutex<HashMap<String, bool>>> =
            LazyLock::new(|| Mutex::new(HashMap::new()));
        if let Some(&found) = EXTRA_HOST_CACHE.lock().unwrap_or_else(|e| e.into_inner()).get(program) {
            return found;
        }
        let found = crate::host::blocking("sh")
            .args(["-c", "command -v \"$1\" >/dev/null 2>&1", "sh", program])
            .status()
            .is_ok_and(|s| s.success());
        let mut cache = EXTRA_HOST_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if cache.len() < 256 {
            cache.insert(program.to_string(), found);
        }
        return found;
    }

    static CACHE: LazyLock<Mutex<HashMap<String, bool>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
    if let Some(&found) = CACHE.lock().unwrap_or_else(|e| e.into_inner()).get(program) {
        return found;
    }
    let is_exec = |path: &std::path::Path| {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path).is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111 != 0))
    };
    let found = if program.contains('/') {
        is_exec(std::path::Path::new(program))
    } else {
        std::env::var_os("PATH").is_some_and(|paths| {
            std::env::split_paths(&paths).any(|dir| is_exec(&dir.join(program)))
        })
    };
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if cache.len() < 256 {
        cache.insert(program.to_string(), found);
    }
    found
}

/// Zero-allocation availability check for UI `view()` paths.
pub fn is_available(action: Action) -> bool {
    let desktop = env().desktop;
    let any = |candidates: &[&str]| candidates.iter().any(|p| on_path(p));
    match action {
        Action::Terminal => match desktop {
            Desktop::Cosmic => true,
            Desktop::Kde => on_path("konsole"),
            Desktop::Xfce => any(&["xfce4-terminal", "xdg-terminal-exec", "x-terminal-emulator", "foot", "kitty", "alacritty"]),
            Desktop::Lxqt => any(&["qterminal", "xdg-terminal-exec", "x-terminal-emulator", "foot", "kitty", "alacritty"]),
            _ => any(&["xdg-terminal-exec", "x-terminal-emulator", "foot", "kitty", "alacritty"]),
        },
        Action::Settings(_) => match desktop {
            Desktop::Cosmic => true,
            Desktop::Kde => on_path("systemsettings"),
            Desktop::Xfce => on_path("xfce4-settings-manager"),
            Desktop::Lxqt => on_path("lxqt-config"),
            Desktop::Budgie => on_path("budgie-control-center"),
            _ => false,
        },
        Action::Files => match desktop {
            Desktop::Cosmic => true,
            Desktop::Kde => on_path("dolphin"),
            Desktop::Xfce => on_path("thunar") || on_path("xdg-open"),
            Desktop::Lxqt => on_path("pcmanfm-qt") || on_path("xdg-open"),
            Desktop::Budgie => on_path("nemo") || on_path("xdg-open"),
            _ => on_path("xdg-open"),
        },
        Action::TextEditor => match desktop {
            Desktop::Cosmic => true,
            Desktop::Kde => on_path("kate"),
            Desktop::Xfce => on_path("mousepad"),
            Desktop::Lxqt => on_path("featherpad"),
            _ => false,
        },
        Action::AppStore => match desktop {
            Desktop::Cosmic => true,
            Desktop::Kde => on_path("plasma-discover"),
            _ => false,
        },
        Action::Screenshot => match desktop {
            Desktop::Cosmic => true,
            Desktop::Kde => on_path("spectacle"),
            Desktop::Xfce => on_path("xfce4-screenshooter") || (on_path("grim") && on_path("slurp") && on_path("sh")),
            Desktop::Lxqt => on_path("screengrab") || (on_path("grim") && on_path("slurp") && on_path("sh")),
            Desktop::Budgie => on_path("budgie-screenshot") || (on_path("grim") && on_path("slurp") && on_path("sh")),
            _ => on_path("grim") && on_path("slurp") && on_path("sh"),
        },
        Action::Overview => match desktop {
            Desktop::Cosmic => true,
            Desktop::Kde => on_path("qdbus6"),
            _ => false,
        },
        Action::LogOut => match desktop {
            Desktop::Cosmic => true,
            Desktop::Kde => on_path("qdbus6"),
            Desktop::Hyprland => on_path("hyprctl"),
            Desktop::Sway => on_path("swaymsg"),
            Desktop::Niri => on_path("niri"),
            Desktop::Labwc => on_path("labwc"),
            Desktop::River => on_path("riverctl"),
            Desktop::Xfce => on_path("xfce4-session-logout"),
            Desktop::Lxqt => on_path("lxqt-leave"),
            Desktop::Budgie => on_path("budgie-session-quit"),
            Desktop::Wayfire | Desktop::Gnome | Desktop::Other => false,
        },
        Action::Restart | Action::ShutDown => match desktop {
            Desktop::Cosmic => true,
            Desktop::Kde => on_path("qdbus6"),
            _ => on_path("systemctl"),
        },
    }
}

pub fn resolve(action: Action) -> Option<Vec<String>> {
    resolve_for(env().desktop, action, &on_path)
}

pub fn in_terminal(args: &[&str]) -> Option<Vec<String>> {
    let mut cmd = resolve(Action::Terminal)?;
    let base = cmd
        .first()
        .and_then(|s| std::path::Path::new(s).file_name())
        .and_then(|n| n.to_str())
        .unwrap_or("");
    match base {
        "xdg-terminal-exec" => {}
        "xfce4-terminal" => cmd.push("-x".into()),
        _ => cmd.push("-e".into()),
    }
    cmd.extend(args.iter().map(|s| (*s).to_string()));
    Some(cmd)
}

pub fn spawn(action: Action) {
    if let Some(cmd) = resolve(action) {
        let Some((prog, args)) = cmd.split_first() else { return };
        let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
        crate::host::spawn(prog, &arg_refs);
    }
}

pub fn spawn_in_terminal(args: &[&str]) {
    if let Some(cmd) = in_terminal(args) {
        let Some((prog, rest)) = cmd.split_first() else { return };
        let arg_refs: Vec<&str> = rest.iter().map(String::as_str).collect();
        crate::host::spawn(prog, &arg_refs);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cosmic_keeps_its_commands() {
        let all = |_: &str| true;
        assert_eq!(
            resolve_for(Desktop::Cosmic, Action::Settings(&["vpn"]), &all),
            Some(vec!["cosmic-settings".into(), "vpn".into()])
        );
        assert_eq!(
            resolve_for(Desktop::Cosmic, Action::LogOut, &all),
            Some(vec!["cosmic-osd".into(), "log-out".into()])
        );
    }

    #[test]
    fn terminal_falls_back_in_order() {
        let only_foot = |p: &str| p == "foot";
        assert_eq!(
            resolve_for(Desktop::Sway, Action::Terminal, &only_foot),
            Some(vec!["foot".into()])
        );
        assert_eq!(resolve_for(Desktop::Sway, Action::Terminal, &|_| false), None);
    }

    #[test]
    fn missing_program_hides_action() {
        assert_eq!(resolve_for(Desktop::Kde, Action::AppStore, &|_| false), None);
        assert_eq!(resolve_for(Desktop::Wayfire, Action::LogOut, &|_| true), None);
    }

    #[test]
    fn xfce_lxqt_budgie_commands() {
        let all = |_: &str| true;
        assert_eq!(resolve_for(Desktop::Xfce, Action::Terminal, &all), Some(vec!["xfce4-terminal".into()]));
        assert_eq!(resolve_for(Desktop::Xfce, Action::Settings(&[]), &all), Some(vec!["xfce4-settings-manager".into()]));
        assert_eq!(resolve_for(Desktop::Xfce, Action::Files, &all), Some(vec!["thunar".into()]));
        assert_eq!(resolve_for(Desktop::Xfce, Action::TextEditor, &all), Some(vec!["mousepad".into()]));
        assert_eq!(resolve_for(Desktop::Xfce, Action::Screenshot, &all), Some(vec!["xfce4-screenshooter".into()]));
        assert_eq!(resolve_for(Desktop::Xfce, Action::LogOut, &all), Some(vec!["xfce4-session-logout".into(), "--logout".into()]));

        assert_eq!(resolve_for(Desktop::Lxqt, Action::Terminal, &all), Some(vec!["qterminal".into()]));
        assert_eq!(resolve_for(Desktop::Lxqt, Action::Settings(&[]), &all), Some(vec!["lxqt-config".into()]));
        assert_eq!(resolve_for(Desktop::Lxqt, Action::Files, &all), Some(vec!["pcmanfm-qt".into()]));
        assert_eq!(resolve_for(Desktop::Lxqt, Action::TextEditor, &all), Some(vec!["featherpad".into()]));
        assert_eq!(resolve_for(Desktop::Lxqt, Action::Screenshot, &all), Some(vec!["screengrab".into()]));
        assert_eq!(resolve_for(Desktop::Lxqt, Action::LogOut, &all), Some(vec!["lxqt-leave".into(), "--logout".into()]));

        assert_eq!(resolve_for(Desktop::Budgie, Action::Settings(&[]), &all), Some(vec!["budgie-control-center".into()]));
        assert_eq!(resolve_for(Desktop::Budgie, Action::Files, &all), Some(vec!["nemo".into()]));
        assert_eq!(resolve_for(Desktop::Budgie, Action::Screenshot, &all), Some(vec!["budgie-screenshot".into()]));
        assert_eq!(resolve_for(Desktop::Budgie, Action::LogOut, &all), Some(vec!["budgie-session-quit".into(), "--logout".into()]));

        let only_grim = |p: &str| matches!(p, "grim" | "slurp" | "sh");
        assert_eq!(
            resolve_for(Desktop::Xfce, Action::Screenshot, &only_grim),
            Some(vec![
                "sh".into(),
                "-c".into(),
                "geom=$(slurp) && [ -n \"$geom\" ] && grim -g \"$geom\" \"${XDG_PICTURES_DIR:-$HOME/Pictures}/screenshot-$(date +%Y%m%d-%H%M%S).png\"".into(),
            ])
        );
    }
}
