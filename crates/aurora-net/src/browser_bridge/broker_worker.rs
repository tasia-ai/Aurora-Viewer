//! Test-only, disabled direct-child prototype. It is not safe for production:
//! descendants can escape, and cleanup can wait indefinitely after a failed kill.

use std::{io, path::PathBuf, process::Stdio, time::Duration};
use tokio::{
    process::{Child, ChildStdin, ChildStdout, Command},
    sync::{mpsc, oneshot, watch},
    task::{JoinHandle, JoinSet},
    time::sleep,
};

const MAX_WORKERS: usize = 32;
const WORKER_LIFETIME: Duration = Duration::from_secs(30);

/// Trusted operator configuration only; never derive paths from a request.
pub struct WorkerConfig {
    executable: PathBuf,
    script: PathBuf,
}

impl WorkerConfig {
    pub fn new(executable: PathBuf, script: PathBuf) -> io::Result<Self> {
        if !executable.is_absolute() || !script.is_absolute() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "absolute worker paths required"));
        }
        Ok(Self { executable, script })
    }
}

/// Pipes only; dropping this guard requests termination. Child ownership
/// remains in the supervisor until the OS has reaped it.
pub struct Worker {
    pub stdin: ChildStdin,
    pub stdout: ChildStdout,
    cancel: Option<oneshot::Sender<()>>,
}

impl Drop for Worker {
    fn drop(&mut self) {
        if let Some(cancel) = self.cancel.take() {
            let _ = cancel.send(());
        }
    }
}

enum Request {
    Start(oneshot::Sender<io::Result<Worker>>),
    Shutdown,
}

/// Own this alongside the broker runtime and await shutdown before stopping
/// that runtime. It is not a listener or an account authority.
pub struct Supervisor {
    sender: mpsc::Sender<Request>,
    task: JoinHandle<io::Result<()>>,
}

impl Supervisor {
    pub fn new(config: WorkerConfig, limit: usize) -> io::Result<Self> {
        Self::with_lifetime(config, limit, WORKER_LIFETIME)
    }

    fn with_lifetime(config: WorkerConfig, limit: usize, lifetime: Duration) -> io::Result<Self> {
        if !(1..=MAX_WORKERS).contains(&limit) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid worker limit"));
        }
        let (sender, receiver) = mpsc::channel(limit);
        let task = tokio::spawn(supervise(config, limit, lifetime, receiver));
        Ok(Self { sender, task })
    }

    /// Reject at capacity rather than queueing an unbounded number of requests.
    pub async fn start(&self) -> io::Result<Worker> {
        let (reply, result) = oneshot::channel();
        self.sender
            .try_send(Request::Start(reply))
            .map_err(|_| io::Error::other("worker supervisor unavailable"))?;
        result.await.map_err(|_| io::Error::other("worker supervisor unavailable"))?
    }

    /// Cancels every worker and waits for all reapers. A caller must not abort
    /// the broker runtime before this completes.
    pub async fn shutdown(self) -> io::Result<()> {
        let _ = self.sender.send(Request::Shutdown).await;
        self.task.await.map_err(|_| io::Error::other("worker supervisor failed"))?
    }
}

async fn supervise(config: WorkerConfig, limit: usize, lifetime: Duration, mut receiver: mpsc::Receiver<Request>) -> io::Result<()> {
    let (stop, _) = watch::channel(false);
    let mut children = JoinSet::new();
    let mut failed = false;
    loop {
        tokio::select! {
            biased;
            result = children.join_next(), if !children.is_empty() => {
                if !matches!(result, Some(Ok(Ok(())))) {
                    failed = true;
                    break;
                }
            }
            request = receiver.recv() => match request {
                Some(Request::Start(reply)) => {
                    if children.len() >= limit {
                        let _ = reply.send(Err(io::Error::other("worker capacity reached")));
                        continue;
                    }
                    let mut command = Command::new(&config.executable);
                    command.arg(&config.script).env_clear().stdin(Stdio::piped())
                        .stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true);
                    match command.spawn() {
                        Ok(mut child) => {
                            let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
                                // Keep ownership even on unexpected pipe setup failure.
                                children.spawn(async move { kill_and_reap(&mut child).await });
                                let _ = reply.send(Err(io::Error::other("worker pipes unavailable")));
                                continue;
                            };
                            let (cancel, cancelled) = oneshot::channel();
                            let mut stopped = stop.subscribe();
                            children.spawn(async move {
                                tokio::select! {
                                    status = child.wait() => match status {
                                        Ok(_) => Ok(()),
                                        Err(_) => {
                                            let _ = kill_and_reap(&mut child).await;
                                            Err(io::Error::other("worker wait failed"))
                                        }
                                    },
                                    _ = cancelled => kill_and_reap(&mut child).await,
                                    _ = stopped.changed() => kill_and_reap(&mut child).await,
                                    _ = sleep(lifetime) => kill_and_reap(&mut child).await,
                                }
                            });
                            let _ = reply.send(Ok(Worker { stdin, stdout, cancel: Some(cancel) }));
                        }
                        Err(_) => {
                            let _ = reply.send(Err(io::Error::other("worker spawn failed")));
                        }
                    }
                }
                Some(Request::Shutdown) | None => break,
            },
        }
    }
    receiver.close();
    let _ = stop.send(true);
    while let Some(result) = children.join_next().await {
        if !matches!(result, Ok(Ok(()))) {
            failed = true;
        }
    }
    if failed {
        Err(io::Error::other("worker cleanup failed"))
    } else {
        Ok(())
    }
}

async fn kill_and_reap(child: &mut Child) -> io::Result<()> {
    // If signaling fails, keep ownership and wait rather than freeing capacity
    // while the child might still exist.
    let _ = child.start_kill();
    child.wait().await.map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, time::SystemTime};
    use tokio::{io::AsyncReadExt, time::timeout};

    fn fixture() -> (WorkerConfig, PathBuf) {
        let unique = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).expect("clock").as_nanos();
        let script = std::env::temp_dir().join(format!("aurora-worker-test-{}-{unique}", std::process::id()));
        fs::write(&script, "read ignored\n").expect("synthetic worker");
        (WorkerConfig::new(PathBuf::from("/bin/sh"), script.clone()).expect("paths"), script)
    }

    #[tokio::test]
    #[ignore = "disabled prototype: descendant containment is not implemented"]
    async fn capacity_and_shutdown_reap_live_worker() {
        let (config, script) = fixture();
        let supervisor = Supervisor::new(config, 1).expect("supervisor");
        let worker = supervisor.start().await.expect("first worker");
        assert!(supervisor.start().await.is_err());
        supervisor.shutdown().await.expect("all children reaped");
        drop(worker);
        fs::remove_file(script).expect("cleanup");
    }

    #[tokio::test]
    #[ignore = "disabled prototype: descendant containment is not implemented"]
    async fn dropped_worker_is_reaped_on_shutdown() {
        let (config, script) = fixture();
        let supervisor = Supervisor::new(config, 1).expect("supervisor");
        drop(supervisor.start().await.expect("worker"));
        supervisor.shutdown().await.expect("cancelled child reaped");
        fs::remove_file(script).expect("cleanup");
    }

    #[tokio::test]
    #[ignore = "disabled prototype: descendant containment is not implemented"]
    async fn cancelled_start_reply_does_not_orphan_a_worker() {
        let (config, script) = fixture();
        let supervisor = Supervisor::new(config, 1).expect("supervisor");
        let (reply, receiver) = oneshot::channel();
        drop(receiver);
        assert!(supervisor.sender.send(Request::Start(reply)).await.is_ok());
        supervisor.shutdown().await.expect("unclaimed worker reaped");
        fs::remove_file(script).expect("cleanup");
    }

    #[tokio::test]
    #[ignore = "disabled prototype: descendant containment is not implemented"]
    async fn lifetime_expires_and_reaps_worker() {
        let (config, script) = fixture();
        let supervisor = Supervisor::with_lifetime(config, 1, Duration::from_millis(40)).expect("supervisor");
        let mut worker = supervisor.start().await.expect("worker");
        let mut byte = [0];
        let n = timeout(Duration::from_secs(5), worker.stdout.read(&mut byte))
            .await
            .expect("deadline")
            .expect("read");
        assert_eq!(n, 0);
        supervisor.shutdown().await.expect("child reaped");
        drop(worker);
        fs::remove_file(script).expect("cleanup");
    }

    #[tokio::test]
    #[ignore = "disabled prototype: descendant containment is not implemented"]
    async fn missing_worker_and_invalid_configuration_fail_closed() {
        assert!(WorkerConfig::new(PathBuf::from("relative"), PathBuf::from("/unused")).is_err());
        let config = WorkerConfig::new(PathBuf::from("/definitely-not-an-executable"), PathBuf::from("/unused")).expect("absolute paths");
        let supervisor = Supervisor::new(config, 1).expect("supervisor");
        assert!(supervisor.start().await.is_err());
        supervisor.shutdown().await.expect("nothing to reap");
    }
}
