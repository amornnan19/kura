//! `kura update`: rebuild and reinstall Kura from the source folder it was built from.

use std::path::Path;
use std::process::Command;

/// Where this binary's source lives (fixed at build time).
pub const SOURCE_DIR: &str = env!("CARGO_MANIFEST_DIR");
/// The git commit this binary was built from, or "unknown".
pub const COMMIT: &str = env!("KURA_COMMIT");

fn git(dir: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git").arg("-C").arg(dir).args(args).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Pull the latest code (unless `pull` is false or it is not safe) and reinstall.
pub fn run(pull: bool) -> anyhow::Result<()> {
    let src = Path::new(SOURCE_DIR);
    let manifest = std::fs::read_to_string(src.join("Cargo.toml")).map_err(|_| {
        anyhow::anyhow!("The Kura source folder {} is gone. Run `make install` from where the source is now.", src.display())
    })?;
    if !manifest.contains("name = \"kura\"") {
        anyhow::bail!("{} does not hold the Kura source any more. Run `make install` from where the source is now.", src.display());
    }
    println!("{} {} ({COMMIT}) — source: {}", crate::APP_NAME, crate::VERSION, src.display());

    if pull {
        match (git(src, &["rev-parse", "--is-inside-work-tree"]), git(src, &["rev-parse", "--abbrev-ref", "@{u}"])) {
            (Some(_), Some(upstream)) => {
                if git(src, &["status", "--porcelain", "--untracked-files=no"]).is_some_and(|s| !s.is_empty()) {
                    println!("Local changes in the source folder: not pulling, building what is there.");
                } else {
                    println!("Pulling {upstream} …");
                    let ok = Command::new("git").arg("-C").arg(src).args(["pull", "--ff-only"]).status()?.success();
                    if !ok {
                        anyhow::bail!("git pull failed; nothing was installed. Fix the source folder or run `kura update --no-pull`.");
                    }
                }
            }
            (Some(_), None) => println!("The current branch has no upstream: not pulling, building what is there."),
            _ => println!("The source folder is not a git checkout: building what is there."),
        }
    }

    // Build first (cargo skips the work when nothing changed), then install only when the new
    // binary differs from the one that is installed.
    println!("Building …");
    let built = Command::new("cargo")
        .args(["build", "--release", "--locked", "--quiet", "--manifest-path"])
        .arg(src.join("Cargo.toml"))
        .status()
        .map_err(|e| anyhow::anyhow!("Could not run cargo ({e}). Is Rust installed and on PATH?"))?
        .success();
    if !built {
        anyhow::bail!("The build failed; the installed Kura was left as it was.");
    }
    let fresh = src.join("target/release/kura");
    let installed = std::env::current_exe().ok().and_then(|p| p.canonicalize().ok());
    let same = match (&installed, std::fs::read(&fresh)) {
        (Some(p), Ok(new)) => std::fs::read(p).is_ok_and(|old| old == new),
        _ => false,
    };
    let now = git(src, &["rev-parse", "--short", "HEAD"]).unwrap_or_else(|| "unknown".into());
    if same {
        println!("Already up to date ({now}).");
        return Ok(());
    }
    println!("Installing …");
    let ok = Command::new("cargo")
        .args(["install", "--locked", "--force", "--offline", "--quiet", "--path"])
        .arg(src)
        .status()
        .map_err(|e| anyhow::anyhow!("Could not run cargo ({e}). Is Rust installed and on PATH?"))?
        .success();
    if !ok {
        anyhow::bail!("cargo install failed; the installed Kura was left as it was.");
    }
    if now == COMMIT.trim_end_matches("-dirty") {
        println!("Kura is reinstalled at {now} (the source changed since the last install).");
    } else {
        println!("Kura is updated: {COMMIT} → {now}.");
    }
    Ok(())
}
