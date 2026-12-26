//! A session ends when its phone is gone, and only then.
use super::*;

struct Phone {
    bridge: DirectDesktopBridge,
    session: tokio::task::JoinHandle<()>,
}

fn paired() -> (Arc<RemoteAccessAuthority>, RemotePrincipal) {
    let authority = Arc::new(RemoteAccessAuthority::for_tests("liveness-test-legacy"));
    let paired = authority
        .pair_device(crate::web::devices::PairRequest {
            code: authority.issue_pairing_code().unwrap().code,
            name: "Desktop liveness test".into(),
            platform: "test".into(),
        })
        .unwrap();
    authority
        .set_device_scopes(&paired.device_id, vec!["screen.view".into()])
        .unwrap();
    let principal = authority.verify_bearer(&paired.device_token).unwrap();
    (authority, principal)
}

fn connect(
    authority: &Arc<RemoteAccessAuthority>,
    principal: &RemotePrincipal,
    service: &Arc<DesktopService>,
) -> Phone {
    let registry = Arc::new(super::super::upgraded_connections::UpgradedConnectionRegistry::new());
    let ticket = registry
        .admit_device(UpgradedConnectionKind::Desktop, principal.device_id())
        .unwrap();
    let (to_client, outbound_rx) = mpsc::channel(2);
    let (inbound_tx, from_client) = mpsc::channel(64);
    let session = tokio::spawn(run_with_io(
        ChannelSink::new(to_client),
        ChannelSource { rx: from_client },
        Arc::clone(authority),
        Some(principal.clone()),
        "127.0.0.1".parse().unwrap(),
        ticket,
        Arc::clone(service),
        None,
        None,
    ));
    Phone {
        bridge: DirectDesktopBridge {
            outbound_rx,
            inbound_tx,
        },
        session,
    }
}

impl Phone {
    /// Reads for `period`, answering heartbeats if asked to. Returns the close
    /// frame when the host ended the session.
    async fn run(&mut self, period: Duration, answer: bool) -> Option<CloseFrame> {
        let deadline = tokio::time::Instant::now() + period;
        loop {
            match tokio::time::timeout_at(deadline, self.bridge.outbound_rx.recv()).await {
                Err(_) => return None,
                Ok(Some(Message::Ping(data))) if answer => {
                    self.bridge
                        .inbound_tx
                        .send(Message::Pong(data))
                        .await
                        .unwrap();
                }
                Ok(Some(Message::Close(frame))) => return frame,
                Ok(Some(Message::Text(text))) => panic!("unexpected message {text}"),
                Ok(Some(_)) => {}
                Ok(None) => panic!("the session ended without a close frame"),
            }
        }
    }
}

#[tokio::test(start_paused = true)]
async fn a_silent_phone_is_dropped_without_an_error_code() {
    let (authority, principal) = paired();
    let service = DesktopService::for_tests(true, false);
    let mut phone = connect(&authority, &principal, &service);
    let started = tokio::time::Instant::now();
    let close = phone
        .run(Duration::from_secs(120), false)
        .await
        .expect("a lost phone must not keep its session");
    assert_eq!(close.code, 1001);
    let elapsed = started.elapsed();
    assert!(
        (Duration::from_secs(45)..Duration::from_secs(60)).contains(&elapsed),
        "ended after {elapsed:?}"
    );
    phone.session.await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn a_phone_that_only_answers_heartbeats_stays_connected() {
    let (authority, principal) = paired();
    let service = DesktopService::for_tests(true, false);
    let mut phone = connect(&authority, &principal, &service);
    assert!(phone.run(Duration::from_secs(600), true).await.is_none());
    // Losing it afterwards still ends the session.
    assert!(phone.run(Duration::from_secs(120), false).await.is_some());
}

#[tokio::test(start_paused = true)]
async fn a_new_session_ends_only_the_dead_one_of_the_same_device() {
    for alive in [false, true] {
        let (authority, principal) = paired();
        let service = DesktopService::for_tests(true, false);
        let mut old = connect(&authority, &principal, &service);
        assert!(old.run(Duration::from_secs(1), true).await.is_none());
        let _new = connect(&authority, &principal, &service);
        let close = old.run(Duration::from_secs(8), alive).await;
        assert_eq!(close.is_none(), alive);
    }

    // Another device never triggers the check.
    let (authority, principal) = paired();
    let (other_authority, other_principal) = paired();
    let service = DesktopService::for_tests(true, false);
    let mut old = connect(&authority, &principal, &service);
    assert!(old.run(Duration::from_secs(1), true).await.is_none());
    let _other = connect(&other_authority, &other_principal, &service);
    assert!(old.run(Duration::from_secs(8), false).await.is_none());
}

#[tokio::test]
async fn video_never_takes_the_room_kept_for_control_messages() {
    let (tx, mut rx) = mpsc::channel(VIDEO_QUEUE + CONTROL_RESERVE);
    let mut dropped = 0;
    for _ in 0..VIDEO_QUEUE + 3 {
        assert!(send_frame(&tx, vec![1], 0, |_| dropped += 1));
    }
    assert_eq!(dropped, 3);
    for _ in 0..CONTROL_RESERVE {
        assert!(send_json(&tx, json!({"type":"control_state"})));
    }
    assert!(send_heartbeat(&tx), "a full queue is not a closed one");
    for _ in 0..VIDEO_QUEUE {
        assert!(matches!(rx.recv().await, Some(Outbound::Video { .. })));
    }
    drop(rx);
    assert!(!send_heartbeat(&tx));
    assert!(!send_frame(&tx, vec![1], 0, |_| panic!(
        "closed is not pressure"
    )));
}

#[test]
fn the_transports_repair_request_is_a_valid_client_message() {
    assert!(matches!(
        serde_json::from_str::<ClientMessage>(RECOVER_REQUEST),
        Ok(ClientMessage::Recover { .. })
    ));
}
