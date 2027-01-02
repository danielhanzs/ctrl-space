// SPDX-License-Identifier: GPL-3.0-only

//! The keyboard layouts set in COSMIC Settings, named as xkb names them.
//! Which one is in use, and switching, go through the compositor (see
//! workspaces.rs, which holds the connection).

use std::{
    collections::HashMap,
    sync::LazyLock,
};

use cosmic::cosmic_config::{Config, ConfigGet};

#[derive(Debug, Clone, PartialEq)]
pub struct Layout {
    /// "hu", "us"…
    pub code: String,
    pub variant: String,
    /// "Hungarian", "English (Dvorak)"…
    pub name: String,
}

/// What cosmic-comp keeps; only the layouts are read.
#[derive(Default, serde::Deserialize)]
#[serde(default)]
struct Xkb {
    layout: String,
    variant: String,
}

#[derive(Default)]
struct BaseLst {
    layouts: HashMap<String, String>,
    variants: HashMap<(String, String), String>,
}

impl BaseLst {
    fn load() -> Self {
        let text = std::fs::read_to_string("/usr/share/X11/xkb/rules/base.lst").unwrap_or_default();
        let mut out = Self::default();
        let mut section = "";
        for line in text.lines() {
            if let Some(name) = line.strip_prefix("! ") {
                section = name.trim();
                continue;
            }
            let Some((name, rest)) = line.trim().split_once(char::is_whitespace) else { continue };
            let rest = rest.trim();
            match section {
                "layout" => {
                    out.layouts.entry(name.to_string()).or_insert_with(|| rest.to_string());
                }
                "variant" => {
                    if let Some((code, desc)) = rest.split_once(": ") {
                        out.variants
                            .entry((code.to_string(), name.to_string()))
                            .or_insert_with(|| desc.to_string());
                    }
                }
                _ => {}
            }
        }
        out
    }

    fn describe(&self, code: &str, variant: &str) -> Option<&str> {
        if variant.is_empty() {
            self.layouts.get(code).map(String::as_str)
        } else {
            self.variants.get(&(code.to_string(), variant.to_string())).map(String::as_str)
        }
    }
}

fn base_lst() -> &'static BaseLst {
    static CACHE: LazyLock<BaseLst> = LazyLock::new(BaseLst::load);
    &CACHE
}

pub fn layouts() -> Vec<Layout> {
    let xkb: Xkb = Config::new("com.system76.CosmicComp", 1)
        .and_then(|c| c.get("xkb_config"))
        .unwrap_or_default();
    let table = base_lst();
    parse_with(&xkb.layout, &xkb.variant, |code, variant| table.describe(code, variant).map(str::to_string))
}

/// "us,hu" and ",dvorak" (as many, or fewer, variants) → layouts, named from
/// xkb's base.lst; a name it doesn't have: the code.
#[cfg(test)]
fn parse(layouts: &str, variants: &str, names: &str) -> Vec<Layout> {
    parse_with(layouts, variants, |code, variant| describe(names, code, variant))
}

fn parse_with(layouts: &str, variants: &str, mut lookup: impl FnMut(&str, &str) -> Option<String>) -> Vec<Layout> {
    layouts
        .split(',')
        .zip(variants.split(',').chain(std::iter::repeat("")))
        .filter_map(|(code, variant)| {
            let code = code.trim();
            if code.is_empty() {
                return None;
            }
            let variant = variant.trim().to_string();
            let name = lookup(code, &variant).unwrap_or_else(|| {
                if variant.is_empty() {
                    code.to_uppercase()
                } else {
                    format!("{} ({variant})", code.to_uppercase())
                }
            });
            Some(Layout { code: code.to_string(), variant, name })
        })
        .collect()
}

/// base.lst: "! layout" lines are "  hu  Hungarian", "! variant" lines
/// "  dvorak  us: English (Dvorak)".
#[cfg(test)]
fn describe(names: &str, code: &str, variant: &str) -> Option<String> {
    let mut section = "";
    for line in names.lines() {
        if let Some(name) = line.strip_prefix("! ") {
            section = name.trim();
            continue;
        }
        let Some((name, rest)) = line.trim().split_once(char::is_whitespace) else { continue };
        let rest = rest.trim();
        match section {
            "layout" if variant.is_empty() && name == code => return Some(rest.to_string()),
            "variant" if name == variant => {
                if let Some(description) = rest.strip_prefix(code).and_then(|r| r.strip_prefix(": ")) {
                    return Some(description.to_string());
                }
            }
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_layouts() {
        let names = "! layout\n  us              English (US)\n  hu              Hungarian\n\
                     ! variant\n  dvorak          gb: English (UK, Dvorak)\n  dvorak          us: English (Dvorak)\n";
        let got = parse("hu,us,xx", ",dvorak", names);
        let names: Vec<_> = got.iter().map(|l| l.name.as_str()).collect();
        assert_eq!(names, ["Hungarian", "English (Dvorak)", "XX"]);
        assert_eq!(got[1].variant, "dvorak");
        assert!(parse("", "", "").is_empty());
    }

    #[test]
    fn fallback_names_and_empty_codes() {
        let got = parse("de,,fr", "nodeadkeys,,oss", "");
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].name, "DE (nodeadkeys)");
        assert_eq!(got[1].name, "FR (oss)");
    }
}
