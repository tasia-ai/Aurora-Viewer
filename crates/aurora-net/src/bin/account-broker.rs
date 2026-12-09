//! Disabled unless explicitly invoked by a trusted socket supervisor.

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("account broker is Linux-only");
    std::process::exit(1);
}

#[cfg(target_os = "linux")]
mod linux {
    use aurora_account_authority::Authority;
    use aurora_net::browser_bridge::{broker_config::BrokerConfig, broker_database::DatabaseWorker, broker_listener};
    use rusqlite::{Connection, OpenFlags};
    use socket2::{Socket, Type};
    use std::{env, io, os::fd::FromRawFd, path::Path};
    use tokio::net::UnixListener;

    fn invalid() -> io::Error {
        io::Error::new(io::ErrorKind::InvalidInput, "broker configuration or socket rejected")
    }

    fn checked_listener(socket: Socket) -> io::Result<std::os::unix::net::UnixListener> {
        if !socket.local_addr()?.is_unix() || socket.r#type()? != Type::STREAM || !socket.is_listener()? {
            return Err(invalid());
        }
        socket.set_nonblocking(true)?;
        Ok(socket.into())
    }

    fn activated_socket() -> io::Result<Socket> {
        if env::var("LISTEN_PID").ok().and_then(|s| s.parse::<u32>().ok()) != Some(std::process::id())
            || env::var("LISTEN_FDS").as_deref() != Ok("1")
        {
            return Err(invalid());
        }
        // SAFETY: F_GETFD only inspects fd 3. Startup is single-threaded and
        // the trusted supervisor transfers its one open activation descriptor
        // exclusively to this process; no other Rust object owns it.
        if unsafe { libc::fcntl(3, libc::F_GETFD) } < 0 {
            return Err(invalid());
        }
        // SAFETY: The successful F_GETFD above established fd 3 is open; this
        // process has not created another owner or closed it in the meantime.
        // Ownership transfers exactly once, and Socket closes it on every path.
        Ok(unsafe { Socket::from_raw_fd(3) })
    }

    pub fn run() -> io::Result<()> {
        let args: Vec<_> = env::args_os().collect();
        if args.len() != 3 {
            return Err(invalid());
        }
        let uid = args[1].to_str().ok_or_else(invalid)?;
        // SAFETY: geteuid has no arguments or preconditions.
        let account_uid = unsafe { libc::geteuid() };
        let config = BrokerConfig::validate(uid, Path::new(&args[2]), account_uid).ok_or_else(invalid)?;
        let listener = checked_listener(activated_socket()?)?;
        // Opening an existing database only: never silently create an empty one.
        let db = Connection::open_with_flags(&config.database, OpenFlags::SQLITE_OPEN_READ_WRITE).map_err(|_| invalid())?;
        let authority = Authority::new(db).map_err(|_| invalid())?;
        let worker = DatabaseWorker::start(authority).map_err(|_| invalid())?;
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
        runtime.block_on(async move {
            // proxy-guard: checked_listener accepts only an inherited Unix-domain listener, not an outgoing socket.
            let listener = UnixListener::from_std(listener)?;
            let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
            let mut interrupt = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())?;
            broker_listener::serve(listener, worker, config.bridge_uid, async {
                tokio::select! {
                    _ = term.recv() => {},
                    _ = interrupt.recv() => {},
                }
            })
            .await
        })
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        #[test]
        fn refuses_network_and_non_listener_sockets() {
            let tcp = Socket::new(socket2::Domain::IPV4, Type::STREAM, None).expect("unbound socket");
            assert!(checked_listener(tcp).is_err());
            let (a, _) = std::os::unix::net::UnixStream::pair().expect("local pair");
            assert!(checked_listener(Socket::from(a)).is_err());
        }
    }
}

#[cfg(target_os = "linux")]
fn main() {
    if linux::run().is_err() {
        // Do not print errors: paths, SQLite details and protocol data are private.
        eprintln!("account broker stopped");
        std::process::exit(1);
    }
}
