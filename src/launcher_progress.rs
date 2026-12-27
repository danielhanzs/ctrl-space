// SPDX-License-Identifier: GPL-3.0-only

//! Live download and file-copy progress reported by desktop apps over the
//! standard `com.canonical.Unity.LauncherEntry` `Update` session D-Bus signal
//! (used by Firefox, Chromium, Nautilus, COSMIC Files, Dolphin, Transmission,
//! Steam, Telegram, and others).

use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use cosmic::iced::{Subscription, stream};
use futures::{SinkExt, StreamExt};
use zbus::{MatchRule, MessageStream, OwnedVariant};

const MAX_URI_LEN: usize = 256;
const MAX_NAME_LEN: usize = 64;
const MAX_TRACKED_APPS: usize = 32;
const THROTTLE_WINDOW: Duration = Duration::from_millis(100);
const MIN_PROGRESS_DELTA: f32 = 0.01;

#[derive(Debug, Clone, PartialEq)]
pub struct Update {
    pub app_uri: String,
    pub name: String,
    pub visible: bool,
    pub progress: f32,
}

#[derive(Debug, Clone)]
pub struct Entry {
    pub app_uri: String,
    pub name: String,
    pub progress: f32,
    pub updated_at: Instant,
}

fn sanitize(raw: &str, max_chars: usize) -> String {
    raw.chars().filter(|c| !c.is_control()).take(max_chars).collect()
}

/// Derives a short human-readable app name from a `LauncherEntry` URI such as
/// `application://org.gnome.Nautilus.desktop` or `application://firefox.desktop`.
pub fn app_name(app_uri: &str) -> String {
    let raw = sanitize(app_uri, MAX_URI_LEN);
    let raw = raw.strip_prefix("application://").unwrap_or(&raw);
    let raw = raw.strip_suffix(".desktop").unwrap_or(raw);
    let segment = raw.rsplit('.').next().unwrap_or(raw);
    let cleaned = segment.replace(['-', '_'], " ");
    let mut chars = cleaned.chars();
    let named: String = match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => raw.to_string(),
    };
    named.chars().take(MAX_NAME_LEN).collect()
}

/// Parses a `LauncherEntry.Update` property map.
/// Returns `None` for updates that don't touch progress (e.g. badge-count-only),
/// empty URIs, or non-finite (`NaN` / `Infinity`) progress values.
pub fn parse_update(app_uri: &str, props: &HashMap<String, OwnedVariant>) -> Option<Update> {
    let clean_uri = sanitize(app_uri.trim(), MAX_URI_LEN);
    if clean_uri.is_empty() {
        return None;
    }
    let has_visible = props.contains_key("progress-visible");
    let has_progress = props.contains_key("progress");
    if !has_visible && !has_progress {
        return None;
    }
    let visible = props
        .get("progress-visible")
        .and_then(|v| bool::try_from(v).ok())
        .unwrap_or(true);
    let raw_progress = props
        .get("progress")
        .and_then(|v| f64::try_from(v).ok())
        .unwrap_or(0.0);
    if !raw_progress.is_finite() {
        return None;
    }
    let progress = raw_progress.clamp(0.0, 1.0) as f32;
    Some(Update {
        name: app_name(&clean_uri),
        app_uri: clean_uri,
        visible,
        progress,
    })
}

/// Throttles high-frequency progress signals while always letting visibility
/// changes and completion (`>= 1.0`) through immediately.
fn should_emit(
    prev: Option<(bool, f32, Instant)>,
    visible: bool,
    progress: f32,
    now: Instant,
) -> bool {
    let Some((last_visible, last_progress, sent_at)) = prev else {
        return true;
    };
    if visible != last_visible || progress >= 1.0 {
        return true;
    }
    (progress - last_progress).abs() >= MIN_PROGRESS_DELTA
        || now.saturating_duration_since(sent_at) >= THROTTLE_WINDOW
}

/// Watches `com.canonical.Unity.LauncherEntry.Update` signals on the session bus.
pub fn subscription() -> Subscription<Update> {
    Subscription::run(|| {
        stream::channel(16, async |mut out| {
            let rule = MatchRule::builder()
                .msg_type(zbus::message::Type::Signal)
                .interface("com.canonical.Unity.LauncherEntry")
                .member("Update")
                .build();
            let signals = match (crate::bus::session().await, rule) {
                (Ok(conn), Ok(rule)) => {
                    MessageStream::for_match_rule(rule, &conn, std::num::NonZero::new(64)).await
                }
                (Err(err), _) | (_, Err(err)) => Err(err),
            };
            match signals {
                Ok(mut signals) => {
                    let mut last_sent: HashMap<String, (bool, f32, Instant)> = HashMap::new();
                    while let Some(Ok(msg)) = signals.next().await {
                        if let Ok((uri, props)) =
                            msg.body().deserialize::<(String, HashMap<String, OwnedVariant>)>()
                            && let Some(update) = parse_update(&uri, &props)
                        {
                            let now = Instant::now();
                            let prev = last_sent.get(&update.app_uri).copied();
                            if !should_emit(prev, update.visible, update.progress, now) {
                                continue;
                            }
                            if !update.visible || update.progress >= 1.0 {
                                last_sent.remove(&update.app_uri);
                            } else {
                                if last_sent.len() >= MAX_TRACKED_APPS
                                    && !last_sent.contains_key(&update.app_uri)
                                {
                                    last_sent.clear();
                                }
                                last_sent.insert(
                                    update.app_uri.clone(),
                                    (update.visible, update.progress, now),
                                );
                            }
                            _ = out.send(update).await;
                        }
                    }
                }
                Err(err) => tracing::warn!("cannot watch LauncherEntry progress: {err}"),
            }
            futures::future::pending().await
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use zbus::Variant;

    #[test]
    fn formats_app_names() {
        assert_eq!(app_name("application://firefox.desktop"), "Firefox");
        assert_eq!(app_name("application://org.gnome.Nautilus.desktop"), "Nautilus");
        assert_eq!(app_name("application://com.system76.CosmicFiles.desktop"), "CosmicFiles");
        assert_eq!(app_name("application://my-downloader.desktop"), "My downloader");
    }

    #[test]
    fn parses_progress_updates() {
        let mut props = HashMap::new();
        props.insert("progress-visible".into(), OwnedVariant::from(true));
        props.insert("progress".into(), OwnedVariant::from(0.42_f64));
        let u = parse_update("application://firefox.desktop", &props).unwrap();
        assert_eq!(u.name, "Firefox");
        assert!(u.visible);
        assert!((u.progress - 0.42).abs() < 0.001);

        // Clamps out-of-range progress.
        props.insert("progress".into(), OwnedVariant::from(1.8_f64));
        assert_eq!(parse_update("application://firefox.desktop", &props).unwrap().progress, 1.0);

        // Hidden progress reports visible = false.
        props.insert("progress-visible".into(), OwnedVariant::from(false));
        assert!(!parse_update("application://firefox.desktop", &props).unwrap().visible);

        // Ignores count-only updates.
        let mut count_only = HashMap::new();
        count_only.insert("count".into(), OwnedVariant::try_from(Variant::from(3_i64)).unwrap());
        count_only.insert("count-visible".into(), OwnedVariant::from(true));
        assert!(parse_update("application://firefox.desktop", &count_only).is_none());
    }

    #[test]
    fn rejects_non_finite_and_sanitizes_strings() {
        let mut props = HashMap::new();
        props.insert("progress-visible".into(), OwnedVariant::from(true));
        props.insert("progress".into(), OwnedVariant::from(f64::NAN));
        assert!(parse_update("application://firefox.desktop", &props).is_none());

        props.insert("progress".into(), OwnedVariant::from(f64::INFINITY));
        assert!(parse_update("application://firefox.desktop", &props).is_none());

        props.insert("progress".into(), OwnedVariant::from(f64::NEG_INFINITY));
        assert!(parse_update("application://firefox.desktop", &props).is_none());

        props.insert("progress".into(), OwnedVariant::from(0.5_f64));
        let long_uri = format!("application://\n\r{}.desktop", "a".repeat(400));
        let u = parse_update(&long_uri, &props).unwrap();
        assert!(u.app_uri.len() <= MAX_URI_LEN);
        assert!(u.name.chars().count() <= MAX_NAME_LEN);
        assert!(!u.app_uri.chars().any(char::is_control));
        assert!(!u.name.chars().any(char::is_control));
        assert!(parse_update("   \n\t ", &props).is_none());
    }

    #[test]
    fn throttles_small_rapid_deltas() {
        let t0 = Instant::now();
        assert!(should_emit(None, true, 0.1, t0));
        assert!(!should_emit(Some((true, 0.1, t0)), true, 0.105, t0 + Duration::from_millis(20)));
        assert!(should_emit(Some((true, 0.1, t0)), true, 0.115, t0 + Duration::from_millis(20)));
        assert!(should_emit(Some((true, 0.1, t0)), true, 0.102, t0 + Duration::from_millis(120)));
        assert!(should_emit(Some((true, 0.1, t0)), false, 0.1, t0 + Duration::from_millis(5)));
        assert!(should_emit(Some((true, 0.995, t0)), true, 1.0, t0 + Duration::from_millis(5)));
    }
}
