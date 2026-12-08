//! Offline: cargo test --workspace --test php_interop -- --ignored
//! Requires PHP CLI with pdo_sqlite on the same host as Rust.
use aurora_account_authority::Authority;
use rusqlite::Connection;
use std::{
    io::{BufRead, BufReader, Write},
    path::PathBuf,
    process::{Child, Command, Stdio},
};

struct Fixture {
    dir: PathBuf,
    child: Option<Child>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        if let Some(child) = &mut self.child {
            let _ = child.kill();
            let _ = child.wait();
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[test]
#[ignore = "requires PHP CLI with pdo_sqlite; offline interop test"]
fn php_migration_issue_replay_and_revoke() {
    let dir = std::env::temp_dir().join(format!(
        "aurora-php-interop-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos()
    ));
    std::fs::create_dir(&dir).expect("create isolated directory");
    let mut fixture = Fixture { dir, child: None };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&fixture.dir, std::fs::Permissions::from_mode(0o700)).expect("private directory");
    }
    let config = fixture.dir.join("config.php");
    std::fs::write(&config, "<?php return [];\n").expect("synthetic configuration");
    let worker = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../backend/tests/authority_interop_worker.php");
    fixture.child = Some(
        Command::new("php")
            .arg(worker)
            .env("TASIA_ACCOUNT_DATA_DIR", &fixture.dir)
            .env("TASIA_ACCOUNT_PRIVATE_CONFIG", config)
            .env_remove("TASIA_PRIVATE_CONFIG")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("PHP CLI required"),
    );
    let child = fixture.child.as_mut().expect("worker");
    let mut input = child.stdin.take().expect("stdin");
    let mut output = BufReader::new(child.stdout.take().expect("stdout"));
    let mut ticket = String::new();
    output.read_line(&mut ticket).expect("ticket pipe");
    let ticket = ticket.trim_end();
    assert_eq!(ticket.len(), 43, "worker did not issue a ticket");
    let db = Connection::open(fixture.dir.join("accounts.sqlite3")).expect("PHP database");
    let mut authority = Authority::new(db).expect("authority");
    let binding = authority.redeem(ticket.as_bytes()).expect("redeem").expect("binding");
    assert!(authority.live(&binding).expect("live"));
    assert!(authority.redeem(ticket.as_bytes()).expect("replay").is_none());
    writeln!(input, "replay").expect("request");
    input.flush().expect("flush");
    let mut reply = String::new();
    output.read_line(&mut reply).expect("reply");
    assert_eq!(reply, "ok\n", "PHP must reject Rust-consumed ticket");
    writeln!(input, "revoke").expect("request");
    input.flush().expect("flush");
    reply.clear();
    output.read_line(&mut reply).expect("reply");
    assert_eq!(reply, "ok\n", "PHP revocation");
    assert!(!authority.live(&binding).expect("revoked"));
    drop(authority);
    assert!(child.wait().expect("worker exit").success(), "PHP worker failed");
}
