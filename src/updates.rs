// SPDX-License-Identifier: GPL-3.0-only

//! Updates waiting: system packages (`apt`, `dnf`, or `checkupdates`) and Flatpaks.

use std::time::Duration;

use crate::host;

/// Runs `program` with `LC_ALL=C` up to two minutes; returns up to 2 MiB of
/// stdout if exit status is in `ok_codes`.
async fn run_status(program: &str, args: &[&str], ok_codes: &[i32]) -> Option<String> {
    use tokio::io::AsyncReadExt;
    const MAX_OUT: u64 = 2 * 1024 * 1024;
    let mut cmd = host::command("env");
    cmd.arg("LC_ALL=C")
        .arg(program)
        .args(args)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    let mut child = cmd.spawn().ok()?;
    let stdout = child.stdout.take()?;
    let work = async {
        let mut buf = Vec::new();
        stdout.take(MAX_OUT).read_to_end(&mut buf).await.ok()?;
        let status = child.wait().await.ok()?;
        let code = status.code()?;
        ok_codes.contains(&code).then(|| String::from_utf8_lossy(&buf).into_owned())
    };
    tokio::time::timeout(Duration::from_secs(120), work).await.ok().flatten()
}

fn parse_apt(out: &str) -> usize {
    out.lines().filter(|l| l.contains("upgradable from")).count()
}

fn parse_dnf(out: &str) -> usize {
    out.lines()
        .map(str::trim)
        .take_while(|l| !l.starts_with("Obsoleting"))
        .filter(|l| !l.is_empty() && !l.starts_with("Last") && !l.starts_with("Security:"))
        .filter(|l| {
            let mut fields = l.split_whitespace();
            let first = fields.next().unwrap_or_default();
            first.contains('.') && fields.next().is_some() && fields.next().is_some()
        })
        .count()
}

fn parse_arch(out: &str) -> usize {
    out.lines().filter(|l| l.contains(" -> ")).count()
}

fn parse_flatpak(out: &str) -> usize {
    let mut apps: Vec<&str> = out.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    // The same app in the user's and the system's installation.
    apps.sort_unstable();
    apps.dedup();
    apps.len()
}

#[derive(Clone, Copy)]
enum PkgMgr {
    Apt,
    Dnf,
    Arch,
}

static PKG_MGR: std::sync::OnceLock<PkgMgr> = std::sync::OnceLock::new();

async fn system_updates() -> usize {
    if let Some(mgr) = PKG_MGR.get().copied() {
        return match mgr {
            PkgMgr::Apt => run_status("apt", &["list", "--upgradable"], &[0])
                .await
                .as_deref()
                .map_or(0, parse_apt),
            PkgMgr::Dnf => run_status("dnf", &["check-update", "-q"], &[0, 100])
                .await
                .as_deref()
                .map_or(0, parse_dnf),
            PkgMgr::Arch => run_status("checkupdates", &[], &[0, 2])
                .await
                .as_deref()
                .map_or(0, parse_arch),
        };
    }
    if let Some(out) = run_status("apt", &["list", "--upgradable"], &[0]).await {
        _ = PKG_MGR.set(PkgMgr::Apt);
        return parse_apt(&out);
    }
    if let Some(out) = run_status("dnf", &["check-update", "-q"], &[0, 100]).await {
        _ = PKG_MGR.set(PkgMgr::Dnf);
        return parse_dnf(&out);
    }
    if let Some(out) = run_status("checkupdates", &[], &[0, 2]).await {
        _ = PKG_MGR.set(PkgMgr::Arch);
        return parse_arch(&out);
    }
    0
}

/// How many updates wait, packages and Flatpaks together.
pub async fn count() -> usize {
    let (packages, flatpak) = tokio::join!(
        system_updates(),
        run_status("flatpak", &["remote-ls", "--updates", "--columns=application"], &[0]),
    );
    packages + flatpak.as_deref().map_or(0, parse_flatpak)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_apt_output() {
        let out = "Listing... Done\n\
                   curl/noble-updates 8.5.0-2ubuntu10.5 amd64 [upgradable from: 8.5.0-2ubuntu10.4]\n\
                   git/noble-updates 1:2.43.0-1ubuntu7.2 amd64 [upgradable from: 1:2.43.0-1ubuntu7.1]\n";
        assert_eq!(parse_apt(out), 2);
        assert_eq!(parse_apt("Listing... Done\n"), 0);
        assert_eq!(parse_apt(""), 0);
    }

    #[test]
    fn parses_dnf_output() {
        let out = "\n\
                   Last metadata expiration check: 0:12:34 ago.\n\
                   firefox.x86_64                  133.0-1.fc41              updates\n\
                   kernel-core.x86_64              6.11.8-300.fc41           updates\n\
                   Obsoleting Packages\n\
                   old-pkg.x86_64                  1.0-1.fc41                updates\n\
                   Security: kernel-core-6.11.8-300.fc41.x86_64 is an installed security update\n";
        assert_eq!(parse_dnf(out), 2);
        assert_eq!(parse_dnf(""), 0);
    }

    #[test]
    fn parses_arch_output() {
        let out = "linux 6.11.5.arch1-1 -> 6.11.6.arch1-1\n\
                   mesa 1:24.2.5-1 -> 1:24.2.6-1\n";
        assert_eq!(parse_arch(out), 2);
        assert_eq!(parse_arch(""), 0);
    }

    #[test]
    fn parses_and_dedups_flatpak_output() {
        let out = "org.gnome.Calculator\n\ncom.valvesoftware.Steam\norg.gnome.Calculator\n  \n";
        assert_eq!(parse_flatpak(out), 2);
        assert_eq!(parse_flatpak(""), 0);
    }
}
