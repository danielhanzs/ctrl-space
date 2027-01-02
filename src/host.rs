// SPDX-License-Identifier: GPL-3.0-only

//! The system's programs and files, from wherever Ctrl Space runs: directly, or
//! from a Flatpak sandbox, which has neither, through `flatpak-spawn --host`.

use std::{path::PathBuf, sync::LazyLock};

static FLATPAK: LazyLock<bool> = LazyLock::new(|| std::path::Path::new("/.flatpak-info").exists());

pub fn in_flatpak() -> bool {
    *FLATPAK
}

/// A host program, to give arguments to. In a sandbox it ends with Ctrl Space.
pub fn command(program: &str) -> tokio::process::Command {
    if in_flatpak() {
        let mut command = tokio::process::Command::new("flatpak-spawn");
        command.args(["--host", "--watch-bus", program]);
        command
    } else {
        tokio::process::Command::new(program)
    }
}

/// A detached host program that outlives Ctrl Space even inside Flatpak.
fn detached_command(program: &str) -> tokio::process::Command {
    if in_flatpak() {
        let mut command = tokio::process::Command::new("flatpak-spawn");
        command.args(["--host", program]);
        command
    } else {
        tokio::process::Command::new(program)
    }
}

const MAX_STDOUT: u64 = 8 * 1024 * 1024;
const MAX_STDERR: u64 = 256 * 1024;

/// Runs a host program to its end, at most `secs` seconds (then it's
/// ended): what it printed, or what went wrong (its error output).
pub async fn output(program: &str, args: &[&str], secs: u64) -> Result<String, String> {
    use tokio::io::AsyncReadExt;

    // A shell's script is the user's own command (a script card's, a
    // tile's): it may hold a token, so it stays out of the journal. As
    // may an address asked of curl ("user:password@", "?token=").
    let shown = if matches!(program, "sh" | "curl") { "…".to_string() } else { args.join(" ") };
    let mut child = match command(program)
        .args(args)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
    {
        Ok(child) => child,
        Err(err) => return Err(format!("{program}: {err}")),
    };
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let collect = async {
        let mut read_stdout = Box::pin(async {
            let mut buf = Vec::new();
            if let Some(out) = stdout {
                out.take(MAX_STDOUT + 1).read_to_end(&mut buf).await.map_err(|e| format!("{program}: {e}"))?;
            }
            Ok::<Vec<u8>, String>(buf)
        });
        let mut read_stderr = Box::pin(async {
            let mut buf = Vec::new();
            if let Some(err) = stderr {
                err.take(MAX_STDERR).read_to_end(&mut buf).await.map_err(|e| format!("{program}: {e}"))?;
            }
            Ok::<Vec<u8>, String>(buf)
        });
        let (out_buf, err_buf) = tokio::select! {
            res = &mut read_stdout => {
                let out_buf = res?;
                if out_buf.len() as u64 > MAX_STDOUT {
                    _ = child.kill().await;
                    _ = child.wait().await;
                    tracing::warn!("{program} {shown}: output exceeded {MAX_STDOUT} bytes");
                    return Err(format!("{program}: output too large"));
                }
                let err_buf = read_stderr.await?;
                (out_buf, err_buf)
            }
            res = &mut read_stderr => {
                let err_buf = res?;
                let out_buf = read_stdout.await?;
                if out_buf.len() as u64 > MAX_STDOUT {
                    _ = child.kill().await;
                    _ = child.wait().await;
                    tracing::warn!("{program} {shown}: output exceeded {MAX_STDOUT} bytes");
                    return Err(format!("{program}: output too large"));
                }
                (out_buf, err_buf)
            }
        };
        let status = child.wait().await.map_err(|e| format!("{program}: {e}"))?;
        if status.success() {
            Ok(String::from_utf8_lossy(&out_buf).into_owned())
        } else {
            let err = String::from_utf8_lossy(&err_buf).trim().to_string();
            // Silent failures ("not found" from `command -v`) are answers.
            if !err.is_empty() {
                tracing::warn!("{program} {shown}: {err}");
            }
            Err(err)
        }
    };
    match tokio::time::timeout(std::time::Duration::from_secs(secs), collect).await {
        Ok(res) => res,
        Err(_) => {
            _ = child.kill().await;
            _ = child.wait().await;
            tracing::warn!("{program} {shown}: no answer in {secs} s");
            Err(format!("{program}: no answer"))
        }
    }
}

/// `N` bytes from the kernel's random source; none without one.
pub fn random<const N: usize>() -> Option<[u8; N]> {
    use std::io::Read;
    let mut bytes = [0u8; N];
    std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut bytes)).ok()?;
    Some(bytes)
}

/// `N` random bytes encoded as lowercase hex.
pub fn hex_random<const N: usize>() -> Option<String> {
    let bytes = random::<N>()?;
    let mut out = String::with_capacity(N * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(out, "{b:02x}");
    }
    Some(out)
}

/// Validates that `raw` is a well-formed `http://` or `https://` URL and
/// returns its normalized string form.
pub fn safe_web_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return None;
    }
    let parsed = url::Url::parse(trimmed).ok()?;
    matches!(parsed.scheme(), "http" | "https").then(|| parsed.to_string())
}

/// Opens a validated `http://` or `https://` URL with the desktop's browser.
pub fn open_url(raw: &str) -> bool {
    let Some(url) = safe_web_url(raw) else {
        tracing::warn!("refused to open non-web URL");
        return false;
    };
    spawn("xdg-open", &[url.as_str()]);
    true
}

/// Validates that `path` is an absolute path without control chars or `..` segments.
pub fn safe_local_path(path: &str) -> bool {
    if !path.starts_with('/') || path.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return false;
    }
    !std::path::Path::new(path)
        .components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
}

/// Opens an absolute filesystem path with the desktop's default handler.
pub fn open_path(path: &str) -> bool {
    if !safe_local_path(path) {
        tracing::warn!("refused to open unsafe local path");
        return false;
    }
    // `safe_local_path` guarantees a leading `/`, so `path` cannot be parsed as an option
    // (standard `xdg-open` rejects `--` as an unexpected option).
    spawn("xdg-open", &[path]);
    true
}

/// A host program for a thread of its own to start and wait for (`command`
/// is the runtime's). In a sandbox it outlives Ctrl Space.
pub fn blocking(program: &str) -> std::process::Command {
    if in_flatpak() {
        let mut command = std::process::Command::new("flatpak-spawn");
        command.args(["--host", program]);
        command
    } else {
        std::process::Command::new(program)
    }
}

/// Starts a host program and leaves it be.
pub fn spawn(program: &str, args: &[&str]) {
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        let mut cmd = detached_command(program);
        cmd.args(args);
        match cmd.spawn() {
            // Reaped asynchronously by Tokio's child watcher without keeping an OS thread per app.
            Ok(mut child) => {
                handle.spawn(async move {
                    _ = child.wait().await;
                });
            }
            Err(err) => tracing::warn!("cannot run {program}: {err}"),
        }
        return;
    }
    match blocking(program).args(args).spawn() {
        // Reaped by a thread when outside a Tokio runtime, not left a zombie.
        Ok(mut child) => {
            std::thread::spawn(move || child.wait());
        }
        Err(err) => tracing::warn!("cannot run {program}: {err}"),
    }
}

/// The user's configuration directory on the host: in a sandbox,
/// XDG_CONFIG_HOME points into ~/.var/app instead.
pub fn config_dir() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    if in_flatpak() {
        return home.map(|h| h.join(".config"));
    }
    std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| home.map(|h| h.join(".config")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_web_url_allows_only_http_and_https() {
        assert_eq!(safe_web_url("https://example.com/a?b=1").as_deref(), Some("https://example.com/a?b=1"));
        assert_eq!(safe_web_url("http://localhost:8080").as_deref(), Some("http://localhost:8080/"));
        assert_eq!(safe_web_url("file:///etc/passwd"), None);
        assert_eq!(safe_web_url("javascript:alert(1)"), None);
        assert_eq!(safe_web_url("ssh://host"), None);
        assert_eq!(safe_web_url("https://example.com/\nfoo"), None);
    }

    #[test]
    fn safe_local_path_rejects_traversal_and_control_chars() {
        assert!(safe_local_path("/home/user/Videos/clip.mp4"));
        assert!(!safe_local_path("relative/file.mp4"));
        assert!(!safe_local_path("/home/user/../etc/passwd"));
        assert!(!safe_local_path("/home/user/file\0.mp4"));
        assert!(!safe_local_path("/home/user/file\n.mp4"));
        assert!(!safe_local_path("/home/user/file\x7f.mp4"));
    }

    #[test]
    fn hex_random_returns_expected_length() {
        let a = hex_random::<16>().expect("urandom");
        let b = hex_random::<16>().expect("urandom");
        assert_eq!(a.len(), 32);
        assert!(a.bytes().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(a, b);
    }
}
