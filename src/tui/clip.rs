//! Copying text to the system clipboard. A helper program (`pbcopy`, `wl-copy`, `xclip`) gets the
//! text on stdin; where none is available the text goes out as an OSC 52 sequence, which most
//! terminals (and tmux with `set-clipboard on`) turn into a clipboard write. No crate is needed
//! for either, so even the base64 is written here.

use super::app::{Action, Fx};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::AsyncWriteExt;

/// The most text a copy takes, in bytes: an OSC 52 sequence that long already stresses a terminal.
pub const MAX_COPY: usize = 1024 * 1024;

/// The most text sent as OSC 52, in bytes: its base64 then stays under about 1 MB, which is
/// what terminals take.
pub const MAX_OSC52: usize = 750_000;

pub const OSC52_TOO_BIG: &str = "Too large for the terminal clipboard (over 750 KB)";

/// Where a copy can go, tried in order.
#[derive(Debug, Clone, PartialEq)]
pub enum Sink {
    Cmd { program: String, args: Vec<String> },
    Osc52,
}

/// What a finished copy reports. `osc52` is the sequence the terminal still has to be sent: the
/// task must not write to the screen itself, so the event loop does it between two draws.
#[derive(Debug, Clone, Default)]
pub struct Copied {
    pub chars: usize,
    pub osc52: Option<String>,
    /// The text went out as OSC 52: the terminal may ignore it, so success cannot be claimed.
    pub via_osc52: bool,
}

/// Standard base64 with padding (RFC 4648).
pub fn base64(data: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let n = chunk.iter().enumerate().fold(0u32, |acc, (i, b)| acc | (u32::from(*b) << (16 - 8 * i)));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ABC[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// The sequence that asks the terminal to put `text` on the clipboard.
pub fn osc52(text: &str) -> String {
    format!("\x1b]52;c;{}\x07", base64(text.as_bytes()))
}

/// One cell as a TSV field: NULL is empty, and a tab or a line break becomes `\t`, `\n` or `\r`
/// so the row stays one line of fields.
pub fn tsv_cell(v: Option<&str>) -> String {
    let mut out = String::new();
    for c in v.unwrap_or("").chars() {
        match c {
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            c => out.push(c),
        }
    }
    out
}

/// A row as tab-separated text.
pub fn tsv_row<'a>(cells: impl IntoIterator<Item = Option<&'a str>>) -> String {
    cells.into_iter().map(tsv_cell).collect::<Vec<_>>().join("\t")
}

/// The sinks to try. `setting` is `KURA_CLIPBOARD`, which exists so tests and demos never touch
/// the real clipboard: `osc52` forces the sequence, `cmd:<path>` uses that program alone (and its
/// failure is reported, not hidden by a fallback). Anything else is the normal choice: `pbcopy` on
/// macOS, `wl-copy` or `xclip` on Linux when `on_path` finds them, and OSC 52 as the last resort.
pub fn plan(setting: Option<&str>, macos: bool, on_path: &dyn Fn(&str) -> bool) -> Vec<Sink> {
    match setting {
        Some("osc52") => return vec![Sink::Osc52],
        Some(s) if s.starts_with("cmd:") && s.len() > 4 => return vec![Sink::Cmd { program: s[4..].to_string(), args: Vec::new() }],
        _ => {}
    }
    let mut out = Vec::new();
    if macos {
        out.push(Sink::Cmd { program: "pbcopy".into(), args: Vec::new() });
    } else {
        // Both, in this order: a `wl-copy` that fails (no Wayland session) falls through to `xclip`.
        if on_path("wl-copy") {
            out.push(Sink::Cmd { program: "wl-copy".into(), args: Vec::new() });
        }
        if on_path("xclip") {
            out.push(Sink::Cmd { program: "xclip".into(), args: vec!["-selection".into(), "clipboard".into()] });
        }
    }
    out.push(Sink::Osc52);
    out
}

fn on_path(name: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(name).is_file()))
}

/// Run `program`, hand it `text` on stdin and wait for it (a helper that forks into the
/// background, like `xclip`, exits at once).
async fn run_cmd(program: &str, args: &[String], text: &str) -> Result<(), String> {
    let mut child = tokio::process::Command::new(program)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("could not run {program}: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        // A helper that never reads would block the write for ever.
        match tokio::time::timeout(Duration::from_secs(5), stdin.write_all(text.as_bytes())).await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => return Err(format!("could not write to {program}: {e}")),
            Err(_) => return Err(format!("{program} did not take the text")),
        }
    }
    match tokio::time::timeout(Duration::from_secs(5), child.wait()).await {
        Ok(Ok(s)) if s.success() => Ok(()),
        Ok(Ok(s)) => Err(format!("{program} exited with {s}")),
        Ok(Err(e)) => Err(format!("could not wait for {program}: {e}")),
        Err(_) => Err(format!("{program} did not finish")),
    }
}

/// Copy `text` by the first sink that works. The only place `KURA_CLIPBOARD` is read.
pub async fn copy(text: String) -> Result<Copied, String> {
    copy_with(std::env::var("KURA_CLIPBOARD").ok().as_deref(), text).await
}

pub async fn copy_with(setting: Option<&str>, text: String) -> Result<Copied, String> {
    let chars = text.chars().count();
    let mut last = String::from("no clipboard is available");
    for sink in plan(setting, cfg!(target_os = "macos"), &on_path) {
        match sink {
            Sink::Cmd { program, args } => match run_cmd(&program, &args, &text).await {
                Ok(()) => return Ok(Copied { chars, osc52: None, via_osc52: false }),
                Err(e) => last = e,
            },
            Sink::Osc52 if text.len() > MAX_OSC52 => last = OSC52_TOO_BIG.to_string(),
            Sink::Osc52 => return Ok(Copied { chars, osc52: Some(osc52(&text)), via_osc52: true }),
        }
    }
    Err(last)
}

/// Ask the runner to copy `text`, unless it is too big to.
pub fn request(text: String, fx: &mut Fx) {
    if text.len() > MAX_COPY {
        fx.warn(format!("Not copied: {} bytes is over the 1 MB limit", text.len()));
    } else {
        fx.actions.push(Action::Copy { text });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_the_rfc_vectors() {
        for (plain, coded) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foob", "Zm9vYg=="), ("fooba", "Zm9vYmE="), ("foobar", "Zm9vYmFy")] {
            assert_eq!(base64(plain.as_bytes()), coded, "{plain:?}");
        }
        // Bytes with the high bit set, and a multi-byte character.
        assert_eq!(base64(&[0xff, 0xfe, 0xfd]), "//79");
        assert_eq!(base64("สวัสดี".as_bytes()), "4Liq4Lin4Lix4Liq4LiU4Li1");
    }

    #[test]
    fn osc52_wraps_the_base64_text() {
        assert_eq!(osc52("hello"), "\x1b]52;c;aGVsbG8=\x07");
        assert_eq!(osc52(""), "\x1b]52;c;\x07");
    }

    #[test]
    fn tsv_escapes_tabs_and_line_breaks() {
        assert_eq!(tsv_cell(None), "");
        assert_eq!(tsv_cell(Some("a\tb\nc\r\nd")), "a\\tb\\nc\\r\\nd");
        assert_eq!(tsv_row([Some("1"), None, Some("x\ty")]), "1\t\tx\\ty");
        assert_eq!(tsv_row(std::iter::empty::<Option<&str>>()), "");
    }

    #[test]
    fn the_sink_is_chosen_by_platform_and_what_is_installed() {
        let none = |_: &str| false;
        let pbcopy = Sink::Cmd { program: "pbcopy".into(), args: vec![] };
        assert_eq!(plan(None, true, &none), vec![pbcopy, Sink::Osc52]);
        let wl = Sink::Cmd { program: "wl-copy".into(), args: vec![] };
        let xclip = Sink::Cmd { program: "xclip".into(), args: vec!["-selection".into(), "clipboard".into()] };
        assert_eq!(plan(None, false, &|n| n == "wl-copy" || n == "xclip"), vec![wl.clone(), xclip.clone(), Sink::Osc52]);
        assert_eq!(plan(None, false, &|n| n == "wl-copy"), vec![wl, Sink::Osc52]);
        assert_eq!(plan(None, false, &|n| n == "xclip"), vec![xclip, Sink::Osc52]);
        assert_eq!(plan(None, false, &none), vec![Sink::Osc52]);
        // The test switch: no real helper is ever chosen.
        assert_eq!(plan(Some("osc52"), true, &|_| true), vec![Sink::Osc52]);
        assert_eq!(plan(Some("cmd:/tmp/sink.sh"), true, &|_| true), vec![Sink::Cmd { program: "/tmp/sink.sh".into(), args: vec![] }]);
        // An unknown value or an empty command is the normal choice.
        assert_eq!(plan(Some("cmd:"), false, &none), vec![Sink::Osc52]);
        assert_eq!(plan(Some("what"), false, &none), vec![Sink::Osc52]);
    }

    #[test]
    fn a_copy_over_one_megabyte_is_refused() {
        let mut fx = Fx::default();
        request("x".repeat(MAX_COPY + 1), &mut fx);
        assert!(fx.actions.is_empty());
        assert!(fx.status.as_ref().is_some_and(|(m, warn)| *warn && m.contains("1 MB")), "{:?}", fx.status);
        let mut fx = Fx::default();
        request("x".repeat(MAX_COPY), &mut fx);
        assert!(matches!(fx.actions.as_slice(), [Action::Copy { .. }]));
    }

    #[tokio::test]
    async fn osc52_copy_hands_the_sequence_back_to_the_loop() {
        let done = copy_with(Some("osc52"), "a\tb".into()).await.unwrap();
        assert_eq!(done.chars, 3);
        assert!(done.via_osc52);
        assert_eq!(done.osc52.as_deref(), Some("\x1b]52;c;YQli\x07"));
        // the sequence is capped well under a megabyte of base64
        let big = "x".repeat(MAX_OSC52 + 1);
        assert_eq!(copy_with(Some("osc52"), big).await.unwrap_err(), OSC52_TOO_BIG);
        let edge = copy_with(Some("osc52"), "x".repeat(MAX_OSC52)).await.unwrap();
        assert!(edge.osc52.is_some_and(|s| s.len() < 1024 * 1024));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_command_gets_the_text_on_stdin_and_a_failing_one_is_reported() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("kura-clip-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let out = dir.join("got.txt");
        let script = dir.join("sink.sh");
        std::fs::write(&script, format!("#!/bin/sh\ncat > '{}'\n", out.display())).unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let done = copy_with(Some(&format!("cmd:{}", script.display())), "one\ttwo\nสวัสดี".into()).await.unwrap();
        assert_eq!((done.chars, done.osc52, done.via_osc52), (14, None, false));
        assert_eq!(std::fs::read_to_string(&out).unwrap(), "one\ttwo\nสวัสดี");
        let bad = copy_with(Some(&format!("cmd:{}", dir.join("missing").display())), "x".into()).await;
        assert!(bad.is_err_and(|e| e.contains("could not run")));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
