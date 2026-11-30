//! Kura (蔵) — a database client for the terminal (SQLite, PostgreSQL, MySQL/MariaDB).
//!
//! `kura` opens the terminal UI (see `tui`); `kura tui` is the same. The rules (Safe Mode,
//! pools, history) live in `core`; this file reads the command line and starts the UI.

mod core;
mod db;
mod ops;
mod store;
mod tui;
mod update;

use crate::core::Core;
use std::path::PathBuf;

pub const APP_NAME: &str = "Kura";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

const WEB_REMOVED: &str = "the web UI was removed in 0.2.0; run `kura` (the terminal UI)";

// ---------------------------------------------------------------- main

/// `kura add-connection`: what to save (a hidden helper for `make dev-connections`).
#[derive(Debug, Default)]
struct AddConnection {
    name: String,
    driver: String,
    host: String,
    port: Option<u16>,
    user: String,
    /// Name of the environment variable that holds the password (never the password itself).
    password_env: Option<String>,
    database: String,
    file: String,
    tag: String,
}

struct Args {
    data_dir: Option<PathBuf>,
    demo: bool,
    /// `kura update`: rebuild and reinstall from the source folder.
    update: bool,
    /// `kura update --no-pull`: rebuild what is in the source folder now.
    no_pull: bool,
    add_connection: Option<AddConnection>,
}

fn parse_args() -> Args {
    parse_args_from(std::env::args().skip(1)).unwrap_or_else(|msg| {
        eprintln!("kura: {msg}");
        std::process::exit(2);
    })
}

fn parse_add_connection(it: impl Iterator<Item = String>, a: &mut Args) -> Result<(), String> {
    let mut c = AddConnection::default();
    let mut it = it;
    while let Some(arg) = it.next() {
        let mut value = |what: &str| it.next().ok_or(format!("{arg} needs {what}"));
        match arg.as_str() {
            "--data-dir" => a.data_dir = Some(PathBuf::from(value("a folder")?)),
            "--name" => c.name = value("a name")?,
            "--driver" => c.driver = value("sqlite, postgres or mysql")?,
            "--host" => c.host = value("a host")?,
            "--port" => c.port = Some(value("a number from 1 to 65535")?.parse::<u16>().ok().filter(|p| *p >= 1).ok_or("--port needs a number from 1 to 65535")?),
            "--user" => c.user = value("a user name")?,
            "--password-env" => c.password_env = Some(value("an environment variable name")?),
            "--database" => c.database = value("a database name")?,
            "--file" => c.file = value("a file")?,
            "--tag" => c.tag = value("a tag")?,
            other => return Err(format!("add-connection does not take {other}")),
        }
    }
    if c.name.trim().is_empty() {
        return Err("add-connection needs --name".into());
    }
    if !["sqlite", "postgres", "mysql"].contains(&c.driver.as_str()) {
        return Err("add-connection needs --driver sqlite, postgres or mysql".into());
    }
    if c.driver == "sqlite" && c.file.is_empty() {
        return Err("add-connection with --driver sqlite needs --file".into());
    }
    a.add_connection = Some(c);
    Ok(())
}

/// Read the command line (without the program name); the `Err` text is what to tell the user.
fn parse_args_from(args: impl Iterator<Item = String>) -> Result<Args, String> {
    let mut a = Args { data_dir: None, demo: false, update: false, no_pull: false, add_connection: None };
    let mut it = args.peekable();
    if it.next_if(|a| a == "update").is_some() {
        a.update = true;
        for arg in it {
            match arg.as_str() {
                "--no-pull" => a.no_pull = true,
                other => return Err(format!("update does not take {other} (only --no-pull)")),
            }
        }
        return Ok(a);
    }
    if it.next_if(|a| a == "add-connection").is_some() {
        parse_add_connection(it, &mut a)?;
        return Ok(a);
    }
    // `tui` is the default; naming it is allowed.
    it.next_if(|a| a == "tui");
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--port" | "--no-open" | "--screenshot" | "--shot-route" | "--shot-size" => return Err(WEB_REMOVED.into()),
            "--data-dir" => a.data_dir = Some(it.next().map(PathBuf::from).ok_or("--data-dir needs a folder")?),
            "--demo" => a.demo = true,
            "-V" | "--version" => {
                println!("{APP_NAME} {VERSION} ({})", update::COMMIT);
                std::process::exit(0);
            }
            "-h" | "--help" => {
                println!(
                    "{APP_NAME} {VERSION} — terminal database client\n\n\
                     Usage: kura [tui] [--data-dir DIR] [--demo]\n\
                     \x20      kura update [--no-pull]   rebuild and reinstall from the source folder\n\
                     \x20      kura --version\n\n\
                     Development:\n\
                     \x20      kura add-connection --data-dir DIR --name N --driver sqlite|postgres|mysql [options]"
                );
                std::process::exit(0);
            }
            other => eprintln!("kura: ignoring unknown option {other}"),
        }
    }
    Ok(a)
}

/// Save one connection unless the name is taken. The password comes from the environment
/// variable the caller named, so it never shows in the process list and is never printed.
async fn add_connection(core: &Core, c: AddConnection) -> anyhow::Result<()> {
    let existing = core.list_connections().await.map_err(|e| anyhow::anyhow!(e.message))?;
    let name = c.name.trim().to_string();
    if existing["connections"].as_array().is_some_and(|l| l.iter().any(|x| x["name"] == name.as_str())) {
        println!("Already saved: {name}");
        return Ok(());
    }
    let password = match &c.password_env {
        Some(var) => std::env::var(var).map_err(|_| anyhow::anyhow!("environment variable {var} is not set"))?,
        None => String::new(),
    };
    let conn = store::Connection {
        name: name.clone(),
        // Like the TUI form: a server connection with no host means the local one.
        host: if c.host.trim().is_empty() && c.driver != "sqlite" { "127.0.0.1".into() } else { c.host },
        driver: c.driver,
        port: c.port,
        user: c.user,
        password,
        database: c.database,
        file: c.file,
        tag: c.tag,
        ..Default::default()
    };
    core.create_connection(conn).await.map_err(|e| anyhow::anyhow!(e.message))?;
    println!("Saved {name}");
    Ok(())
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args = parse_args();
    if args.update {
        return update::run(!args.no_pull);
    }
    let data_dir = args.data_dir.clone().unwrap_or_else(|| dirs::data_dir().unwrap_or_else(std::env::temp_dir).join(APP_NAME));
    let st = store::Store::new(data_dir)?;
    if let Some(c) = args.add_connection {
        return add_connection(&Core::new(st), c).await;
    }
    if args.demo {
        core::seed_demo(&st).await?;
    }
    tui::run(Core::new(st)).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Args, String> {
        parse_args_from(args.iter().map(|s| s.to_string()))
    }

    #[test]
    fn no_subcommand_and_tui_both_open_the_ui_with_the_data_dir() {
        let a = parse(&[]).unwrap();
        assert!(!a.update && a.add_connection.is_none() && a.data_dir.is_none() && !a.demo);
        for args in [&["--data-dir", "/x", "--demo"][..], &["tui", "--data-dir", "/x", "--demo"]] {
            let a = parse(args).unwrap();
            assert!(a.demo && !a.update && a.add_connection.is_none(), "{args:?}");
            assert_eq!(a.data_dir, Some(PathBuf::from("/x")));
        }
        assert_eq!(parse(&["--data-dir"]).err().as_deref(), Some("--data-dir needs a folder"));
    }

    #[test]
    fn web_options_are_refused_with_the_removal_message() {
        for bad in [&["--port", "5000"][..], &["--no-open"], &["--screenshot", "a.png"], &["--shot-route", "#/x"], &["--shot-size", "1x1"], &["tui", "--port", "1"], &["--demo", "--port"]] {
            assert_eq!(parse(bad).err().as_deref(), Some(WEB_REMOVED), "{bad:?}");
        }
    }

    #[test]
    fn update_subcommand_takes_only_no_pull() {
        let a = parse(&["update"]).unwrap();
        assert!(a.update && !a.no_pull);
        assert!(parse(&["update", "--no-pull"]).unwrap().no_pull);
        assert!(parse(&["update", "--port", "1"]).is_err());
        assert!(!parse(&["--demo", "update"]).unwrap().update);
    }

    #[test]
    fn add_connection_reads_every_field() {
        let a = parse(&[
            "add-connection", "--data-dir", "/d", "--name", "Docker Postgres", "--driver", "postgres", "--host", "127.0.0.1",
            "--port", "15432", "--user", "postgres", "--password-env", "KURA_DEV_PW", "--database", "shop", "--tag", "development",
        ])
        .unwrap();
        assert_eq!(a.data_dir, Some(PathBuf::from("/d")));
        let c = a.add_connection.unwrap();
        assert_eq!((c.name.as_str(), c.driver.as_str(), c.host.as_str()), ("Docker Postgres", "postgres", "127.0.0.1"));
        assert_eq!((c.port, c.user.as_str(), c.database.as_str(), c.tag.as_str()), (Some(15432), "postgres", "shop", "development"));
        assert_eq!(c.password_env.as_deref(), Some("KURA_DEV_PW"));
        let c = parse(&["add-connection", "--name", "f", "--driver", "sqlite", "--file", "/tmp/a.db"]).unwrap().add_connection.unwrap();
        assert_eq!(c.file, "/tmp/a.db");
        assert!(c.password_env.is_none() && c.port.is_none());
    }

    #[test]
    fn add_connection_checks_its_input() {
        let err = |args: &[&str]| parse(args).err().unwrap_or_default();
        assert_eq!(err(&["add-connection", "--driver", "mysql"]), "add-connection needs --name");
        assert_eq!(err(&["add-connection", "--name", "n"]), "add-connection needs --driver sqlite, postgres or mysql");
        assert_eq!(err(&["add-connection", "--name", "n", "--driver", "oracle"]), "add-connection needs --driver sqlite, postgres or mysql");
        assert_eq!(err(&["add-connection", "--name", "n", "--driver", "sqlite"]), "add-connection with --driver sqlite needs --file");
        assert_eq!(err(&["add-connection", "--name", "n", "--driver", "mysql", "--port", "0"]), "--port needs a number from 1 to 65535");
        assert_eq!(err(&["add-connection", "--name", "n", "--driver", "mysql", "--port", "x"]), "--port needs a number from 1 to 65535");
        assert_eq!(err(&["add-connection", "--name"]), "--name needs a name");
        assert_eq!(err(&["add-connection", "--name", "n", "--driver", "mysql", "--bogus"]), "add-connection does not take --bogus");
    }

    #[tokio::test]
    async fn add_connection_saves_once_and_reads_the_password_from_the_environment() {
        let dir = std::env::temp_dir().join(format!("kura-addconn-{}", uuid::Uuid::new_v4()));
        let core = Core::new(store::Store::new(dir.clone()).unwrap());
        std::env::set_var("KURA_TEST_ADDCONN_PW", "s3cret");
        let spec = || AddConnection {
            name: "Docker MySQL".into(),
            driver: "mysql".into(),
            host: "127.0.0.1".into(),
            port: Some(13306),
            user: "root".into(),
            password_env: Some("KURA_TEST_ADDCONN_PW".into()),
            database: "shop".into(),
            tag: "development".into(),
            ..Default::default()
        };
        add_connection(&core, spec()).await.unwrap();
        add_connection(&core, spec()).await.unwrap();
        let saved = store::Store::new(dir.clone()).unwrap().load().unwrap();
        assert_eq!(saved.connections.len(), 1);
        assert_eq!(saved.connections[0].password, "s3cret");
        assert_eq!(saved.connections[0].port, Some(13306));
        let mut missing = spec();
        missing.name = "Other".into();
        missing.password_env = Some("KURA_TEST_ADDCONN_UNSET".into());
        assert!(add_connection(&core, missing).await.is_err());
        let _ = std::fs::remove_dir_all(dir);
    }
}
