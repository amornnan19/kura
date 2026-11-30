//! `--screenshot`: render the running web UI in a headless Chromium and save a PNG.
//!
//! Kura is a web app, so its "window" is the browser page. Headless mode never opens
//! a visible window and never takes focus.

use std::path::{Path, PathBuf};
use std::time::Duration;

fn candidates() -> Vec<(PathBuf, bool)> {
    // (path, needs the keychain-safety flags added by us)
    let mut out: Vec<(PathBuf, bool)> = Vec::new();
    if let Ok(p) = std::env::var("KURA_CHROME") {
        out.push((PathBuf::from(p), true));
    }
    if let Some(home) = dirs::home_dir() {
        // Wrapper that already adds the safe flags.
        out.push((home.join(".local/bin/chrome-headless"), false));
        let cache = home.join("Library/Caches/ms-playwright");
        if let Ok(rd) = std::fs::read_dir(&cache) {
            let mut dirs: Vec<PathBuf> = rd
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.file_name().map(|n| n.to_string_lossy().starts_with("chromium-")).unwrap_or(false))
                .collect();
            dirs.sort();
            for d in dirs.into_iter().rev() {
                for arch in ["chrome-mac-arm64", "chrome-mac", "chrome-mac-x64"] {
                    out.push((
                        d.join(arch)
                            .join("Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing"),
                        true,
                    ));
                }
            }
        }
    }
    for p in [
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        "/Applications/Chromium.app/Contents/MacOS/Chromium",
        "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
        "/Applications/Brave Browser.app/Contents/MacOS/Brave Browser",
        "/usr/bin/google-chrome",
        "/usr/bin/chromium",
        "/usr/bin/chromium-browser",
        "C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe",
        "C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe",
    ] {
        out.push((PathBuf::from(p), true));
    }
    out
}

pub async fn capture(url: &str, out: &Path, size: (u32, u32)) -> anyhow::Result<()> {
    let out = if out.is_absolute() { out.to_path_buf() } else { std::env::current_dir()?.join(out) };
    if let Some(parent) = out.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let _ = std::fs::remove_file(&out);
    let profile = std::env::temp_dir().join(format!("kura-chrome-{}", uuid::Uuid::new_v4()));
    let mut last_err = String::from("no Chromium-based browser found (set KURA_CHROME to its program)");

    for (bin, add_flags) in candidates() {
        if !bin.exists() {
            continue;
        }
        let mut cmd = tokio::process::Command::new(&bin);
        cmd.kill_on_drop(true)
            .arg("--headless=new")
            .arg("--disable-gpu")
            .arg("--hide-scrollbars")
            .arg("--force-device-scale-factor=1")
            .arg(format!("--user-data-dir={}", profile.display()))
            .arg(format!("--window-size={},{}", size.0, size.1))
            .arg("--virtual-time-budget=4000")
            .arg(format!("--screenshot={}", out.display()))
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        if add_flags {
            cmd.arg("--use-mock-keychain")
                .arg("--password-store=basic")
                .arg("--no-first-run")
                .arg("--no-default-browser-check");
        }
        cmd.arg(url);
        let run = tokio::time::timeout(Duration::from_secs(60), cmd.status()).await;
        match run {
            Ok(Ok(_)) if out.metadata().map(|m| m.len() > 0).unwrap_or(false) => {
                let _ = std::fs::remove_dir_all(&profile);
                return Ok(());
            }
            Ok(Ok(st)) => last_err = format!("{} exited with {st} without a picture", bin.display()),
            Ok(Err(e)) => last_err = format!("{}: {e}", bin.display()),
            Err(_) => last_err = format!("{} took longer than 60 s", bin.display()),
        }
    }
    let _ = std::fs::remove_dir_all(&profile);
    anyhow::bail!(last_err)
}
