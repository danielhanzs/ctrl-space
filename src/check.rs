// SPDX-License-Identifier: GPL-3.0-only

//! `cosmic-ext-applet-ctrl-space --check`: what Ctrl Space finds on this system, one
//! line a service, for when a tile or card doesn't show and why isn't clear.
//! Idea from cosmic-control-center-applet.

use crate::{audio, calendar, desktop, keyboard, sys, tasks};

fn line(name: &str, found: Result<String, String>) {
    match found {
        Ok(what) => println!("  ✓ {name:<22} {what}"),
        Err(why) => println!("  ✗ {name:<22} {why}"),
    }
}

fn shown<T, E: std::fmt::Display>(result: Result<T, E>, what: impl FnOnce(T) -> String) -> Result<String, String> {
    result.map(what).map_err(|e| e.to_string())
}

pub fn run() {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("a runtime");
    runtime.block_on(async {
        println!("Ctrl Space {}{}", env!("CARGO_PKG_VERSION"), if crate::host::in_flatpak() { " (Flatpak)" } else { "" });
        // The clock as COSMIC's Date & Time settings have it, which Ctrl Space follows.
        let (military, first) = crate::config::cosmic_clock();
        crate::i18n::set_hours(military);
        let hours = match military {
            Some(true) => "24-hour",
            Some(false) => "12-hour",
            None => "the region's hours",
        };
        let week = match first {
            Some(day) => format!("weeks from {}", ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"][usize::from(day)]),
            None => "the region's weeks".into(),
        };
        line("Clock", Ok(format!("{hours}, {week}: {}", crate::i18n::clock(jiff::civil::time(14, 30, 0, 0)))));
        let prefs = crate::config::Prefs::load_shared();
        let (
            net_res,
            dns_res,
            bt_res,
            bat_res,
            charge_res,
            profiles_res,
            bright_res,
            monitors,
            kblight,
            sound,
            cals_res,
            task_res,
            media_res,
            gamemode_res,
            usage_res,
            layouts_res,
            recent_res,
        ) = tokio::join!(
            sys::network(),
            sys::dns(),
            sys::bluetooth(),
            sys::battery(),
            sys::charge_limit(),
            sys::profiles(),
            sys::brightness(),
            crate::ddc::monitors(),
            sys::keyboard_light(),
            audio::read(),
            async {
                match crate::bus::session().await {
                    Ok(conn) => shown(calendar::open_all(&conn, "Calendar", "OpenCalendar").await, |c| format!("{} calendar(s)", c.len())),
                    Err(err) => Err(err.to_string()),
                }
            },
            tasks::open(),
            crate::media::read(None, false),
            desktop::gamemode(),
            crate::usage::read(),
            crate::platform::keyboard::read(),
            crate::recent_files::check_status(&prefs.recent_files),
        );
        line(
            "NetworkManager",
            shown(net_res, |n| match n.primary {
                Some(p) => format!("connected: {}{}", p.name, if n.wifi_enabled { "" } else { ", Wi-Fi off" }),
                None => "not connected".into(),
            }),
        );
        line(
            "DNS",
            match dns_res {
                Some(d) => Ok(d.name().unwrap_or("automatic").into()),
                None => Ok("the connection's own servers".into()),
            },
        );
        line(
            "BlueZ",
            shown(bt_res, |b| match b.adapter {
                Some(_) => format!("{}, {} device(s)", if b.powered { "on" } else { "off" }, b.devices.len()),
                None => "no adapter".into(),
            }),
        );
        line(
            "UPower battery",
            shown(bat_res, |b| b.map_or_else(|| "no battery".into(), |b| format!("{:.0}%", b.percent))),
        );
        line(
            "Charge limit",
            match charge_res {
                Some((_, on, end)) => Ok(if on { format!("on, to {end}%") } else { "off".into() }),
                None => Err("not supported by this battery or UPower".into()),
            },
        );
        line("Power profiles", shown(profiles_res, |p| format!("{} of {}", p.active, p.available.join(", "))));
        line(
            "Screen brightness",
            shown(bright_res, |b| b.map_or_else(|| "none".into(), |b| format!("{:.0}%", b * 100.0))),
        );
        line(
            "Monitors (DDC/CI)",
            if monitors.is_empty() {
                Err("none answer: check /dev/i2c-* permissions (i2c group) or ddcutil in Flatpak".into())
            } else {
                Ok(monitors.iter().map(|m| format!("{} {}/{}", m.name, m.level, m.max)).collect::<Vec<_>>().join(", "))
            },
        );
        line(
            "Keyboard backlight",
            match kblight {
                Some((name, level, max)) => Ok(format!("{name}: {level}/{max}")),
                None => Err("none found".into()),
            },
        );
        line(
            "Sound (wpctl, pactl)",
            if sound.outputs.is_empty() {
                Err("no outputs: is PipeWire running, with wpctl and pactl?".into())
            } else {
                Ok(format!("{} output(s), volume {:.0}%", sound.outputs.len(), sound.volume * 100.0))
            },
        );
        line("Calendars (EDS)", cals_res);
        line(
            "Task lists (EDS)",
            match task_res {
                Some(tasks) => Ok(format!("{} open to-do(s)", tasks.len())),
                None => Err("no task service".into()),
            },
        );
        line(
            "Media (MPRIS)",
            Ok(media_res.map_or_else(|| "nothing playing".into(), |m| format!("{} — {}", m.artist, m.title))),
        );
        line(
            "Game Mode",
            match gamemode_res {
                Some(on) => Ok(if on { "on".into() } else { "off".into() }),
                None => Err("not installed".into()),
            },
        );
        for p in usage_res {
            let found = p.limits.iter().map(|l| format!("{} {:.0}%", crate::app::window_name(&l.window), l.percent)).collect::<Vec<_>>().join(", ");
            line(&format!("{} usage", p.name), Ok(found));
        }
        let layouts = layouts_res.0;
        let layout_names = if layouts.is_empty() { keyboard::layouts() } else { layouts };
        line(
            "Keyboard layouts",
            if layout_names.is_empty() {
                Err("none set on this desktop".into())
            } else {
                Ok(layout_names.iter().map(|l| l.name.as_str()).collect::<Vec<_>>().join(", "))
            },
        );
        line("Recent files", recent_res);
    });
}
