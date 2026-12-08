#!/usr/bin/env python3
"""Offline synthetic process harness; pass the feature-built binary as argv[1]."""
import os
import signal
import socket
import sqlite3
import sys
import tempfile
import time


def launch(binary, descriptor, uid, database):
    pid = os.fork()
    if pid == 0:
        try:
            os.dup2(descriptor, 3, inheritable=True)
            os.environ["LISTEN_PID"] = str(os.getpid())
            os.environ["LISTEN_FDS"] = "1"
            os.execv(binary, [binary, str(uid), database])
        finally:
            os._exit(127)
    return pid


def wait(pid):
    for _ in range(100):
        found, status = os.waitpid(pid, os.WNOHANG)
        if found:
            return os.waitstatus_to_exitcode(status)
        time.sleep(0.05)
    os.kill(pid, signal.SIGKILL)
    os.waitpid(pid, 0)
    raise AssertionError("broker did not exit")


def main():
    assert sys.platform == "linux" and os.geteuid() != 0 and len(sys.argv) == 2
    binary = os.path.abspath(sys.argv[1])
    uid = os.geteuid() + 1
    with tempfile.TemporaryDirectory() as directory:
        database = os.path.join(directory, "synthetic.sqlite")
        with sqlite3.connect(database) as db:
            db.executescript("""
                CREATE TABLE users(id TEXT PRIMARY KEY);
                CREATE TABLE sessions(token_hash TEXT PRIMARY KEY,user_id TEXT,expires_at INTEGER,seen_at INTEGER);
                CREATE TABLE bridge_tickets(ticket_hash TEXT PRIMARY KEY,session_hash TEXT,created_at INTEGER,expires_at INTEGER);
            """)
        endpoint = os.path.join(directory, "socket")
        listener = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        listener.bind(endpoint)
        listener.listen()
        pid = launch(binary, listener.fileno(), uid, database)
        try:
            client = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            client.settimeout(3)
            client.connect(endpoint)
            # The test process has a different UID and must be rejected.
            assert client.recv(1) == b""
            client.close()
            os.kill(pid, signal.SIGTERM)
            assert wait(pid) == 0
            # A manager-held descriptor keeps the endpoint alive after the
            # broker exits. This is a local supervisor simulation, not systemd.
            queued = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            queued.settimeout(0.2)
            queued.connect(endpoint)
            try:
                queued.recv(1)
                raise AssertionError("connection unexpectedly answered before restart")
            except TimeoutError:
                pass
            pid = launch(binary, listener.fileno(), uid, database)
            queued.settimeout(3)
            assert queued.recv(1) == b""
            queued.close()
            os.kill(pid, signal.SIGTERM)
            assert wait(pid) == 0
            listener.close()
        except BaseException:
            try:
                os.kill(pid, signal.SIGKILL)
                os.waitpid(pid, 0)
            except ProcessLookupError:
                pass
            raise
        a, b = socket.socketpair()
        pid = launch(binary, a.fileno(), uid, database)
        a.close()
        b.close()
        assert wait(pid) != 0
        print("synthetic broker startup, UID rejection, shutdown, retained queue and descriptor rejection passed")


if __name__ == "__main__":
    main()
