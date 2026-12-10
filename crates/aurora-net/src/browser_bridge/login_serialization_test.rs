//! Disconnected test seam: no transport, real credentials or egress authority.

use super::login_attempt::BoundSession;
use crate::login::{LastExec, LoginRequest, Platform, StartLocation, inspect_serialized_test_request};

const URI: &str = "https://synthetic.invalid/login";

enum SyntheticAccount {
    One,
    Two,
}

async fn check_live(session: &BoundSession) -> bool {
    session.live().await && !session.is_closed()
}

// Liveness is a point-in-time check, not an atomic guarantee against a
// concurrent close or revocation during serialization or callback execution.
async fn inspect(session: &BoundSession, account: SyntheticAccount, inspect: impl FnOnce(&[u8])) -> bool {
    if !check_live(session).await {
        return false;
    }
    let request = LoginRequest {
        login_uri: URI.into(),
        username: match account {
            SyntheticAccount::One => "SyntheticOne",
            SyntheticAccount::Two => "SyntheticTwo",
        }
        .into(),
        password: "synthetic-only".into(),
        start: StartLocation::Home,
        agree_to_tos: false,
        read_critical: false,
        mfa_token: String::new(),
        mfa_hash: String::new(),
        mac: String::new(),
        id0: String::new(),
        last_exec: LastExec::default(),
        platform: Platform::default(),
        accepted_next_servers: vec![],
        accepted_unencrypted: vec![],
        quic_enabled: false,
    };
    if session.is_closed() {
        return false;
    }
    inspect_serialized_test_request(&request, URI, inspect).is_ok()
}

#[tokio::test]
async fn bound_sessions_serialize_only_their_own_synthetic_values() {
    let (worker1, db1, dir1) = super::broker_database::tests::fixture();
    let (worker2, db2, dir2) = super::broker_database::tests::fixture();
    let s1 = worker1.session().unwrap().redeem_bound(&[b'a'; 43]).await.unwrap();
    let s2 = worker2.session().unwrap().redeem_bound(&[b'a'; 43]).await.unwrap();
    for (session, account, own, other) in [
        (&s1, SyntheticAccount::One, "SyntheticOne", "SyntheticTwo"),
        (&s2, SyntheticAccount::Two, "SyntheticTwo", "SyntheticOne"),
    ] {
        assert!(
            inspect(session, account, |bytes| {
                let xml = std::str::from_utf8(bytes).unwrap();
                assert!(xml.contains(own));
                assert!(!xml.contains(other));
            })
            .await
        );
    }
    drop((s1, s2, worker1, worker2, db1, db2));
    let _ = std::fs::remove_dir_all(dir1);
    let _ = std::fs::remove_dir_all(dir2);
}

#[tokio::test]
async fn revoked_and_closed_sessions_never_invoke_the_serializer_callback() {
    let (worker1, db1, dir1) = super::broker_database::tests::fixture();
    let (worker2, db2, dir2) = super::broker_database::tests::fixture();
    let revoked = worker1.session().unwrap().redeem_bound(&[b'a'; 43]).await.unwrap();
    let lost = worker2.session().unwrap().redeem_bound(&[b'a'; 43]).await.unwrap();
    db1.execute("DELETE FROM sessions", []).unwrap();
    lost.close();
    assert!(!inspect(&revoked, SyntheticAccount::One, |_| panic!("revoked")).await);
    assert!(!inspect(&lost, SyntheticAccount::Two, |_| panic!("closed")).await);
    drop((revoked, lost, worker1, worker2, db1, db2));
    let _ = std::fs::remove_dir_all(dir1);
    let _ = std::fs::remove_dir_all(dir2);
}
