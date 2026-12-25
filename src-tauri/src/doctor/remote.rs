//! Read-only remote diagnostics. The only selectable targets come from the host's
//! own tunnel settings or listener, never a caller-supplied URL or Host header.
use super::{DoctorCheck, DoctorStatus};
use crate::remote::{
    tunnel::{
        self,
        se_relay::{self, QuicProbe},
        TunnelConfig, TunnelProviderKind as Provider,
    },
    PublishMode, RemoteAccessIntentStore, RemoteServerState, TunnelConfigStore,
};
use std::{
    future::Future,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{Arc, OnceLock, Weak},
    time::Duration,
};
use tokio::time::timeout;

// Shared-live requests and the desktop must see the same host, even when a
// different project is active. A weak reference cannot keep that host alive.
static DESKTOP: OnceLock<(Weak<RemoteServerState>, PathBuf)> = OnceLock::new();
pub(crate) fn register(host: &Arc<RemoteServerState>, dir: PathBuf) {
    if DESKTOP.set((Arc::downgrade(host), dir)).is_err() {
        log::warn!("doctor: desktop already registered");
    }
}

pub(crate) struct Listener {
    pub address: SocketAddr,
    pub mode: PublishMode,
    pub origin: Option<String>,
}

const STEPS:[(&str,&str,&str);7]=[
    ("address","Address resolution","Check the publish hostname in Remote Access and retry after resolving DNS."),
    ("service","Local remote service","Enable Remote Access and check that its local port is available."),
    ("tunnel","Tunnel program","Install the selected provider (cloudflared, frpc or OpenSSH) and verify its executable is on PATH."),
    ("relay","Relay reachability","Check the published address and allow inbound TCP on the configured relay port."),
    ("quic","UDP / QUIC","Allow UDP on the relay port in the host firewall and cloud security group."),
    ("hostKey","Host identity","Verify the host fingerprint with the operator before updating the trusted key or relay pin."),
    ("login","Login authentication","Pair the device again using the current access link or check the server token file."),
];

fn row(index: usize, status: DoctorStatus, detail: &str) -> DoctorCheck {
    let (id, label, fix) = STEPS[index];
    if status == DoctorStatus::Fail {
        log::warn!("doctor: remote check failed step={id}");
        tracing::warn!(step = id, "remote check failed");
    }
    DoctorCheck {
        id: format!("remote.{id}"),
        category: "remote".into(),
        label: label.into(),
        status,
        detail: detail.into(),
        remediation: (status == DoctorStatus::Fail).then(|| fix.into()),
    }
}

pub(crate) fn offline() -> Vec<DoctorCheck> {
    let mut rows = skipped("Desktop not running");
    rows[1] = row(
        1,
        DoctorStatus::Fail,
        "Desktop unreachable; start Se Manager and retry",
    );
    rows
}

fn skipped(reason: &str) -> Vec<DoctorCheck> {
    (0..STEPS.len())
        .map(|i| row(i, DoctorStatus::Skip, reason))
        .collect()
}

pub(crate) fn checks(dir: &Path, web_login: Option<bool>) -> Vec<DoctorCheck> {
    log::info!("doctor: starting remote checks");
    let (dir, listener) = match DESKTOP.get() {
        Some((host, path)) => (
            path.as_path(),
            host.upgrade().and_then(|h| h.doctor_snapshot()),
        ),
        // Receiving this protected request proves the standalone server is live.
        None if web_login.is_some() => {
            let mut result = skipped("No desktop tunnel on standalone server");
            result[1] = row(1, DoctorStatus::Pass, "Server accepted this request");
            result[6] = login(web_login == Some(true));
            return result;
        }
        None => (dir, None),
    };
    let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return offline();
    };
    let result = runtime.block_on(diagnose(dir.to_owned(), listener, web_login));
    runtime.shutdown_background();
    result
}

fn login(ok: bool) -> DoctorCheck {
    if ok {
        row(
            6,
            DoctorStatus::Pass,
            "Host accepted the current credential",
        )
    } else {
        row(6, DoctorStatus::Fail, "No valid login credential")
    }
}

async fn step(index: usize, seconds: u64, probe: impl Future<Output = bool>) -> DoctorCheck {
    match timeout(Duration::from_secs(seconds), probe).await {
        Ok(true) => row(index, DoctorStatus::Pass, "Verified"),
        Ok(false) => row(index, DoctorStatus::Fail, "Check failed"),
        Err(_) => row(index, DoctorStatus::Fail, "Check timed out"),
    }
}

async fn program(provider: Provider) -> bool {
    let (path, flag) = match provider {
        Provider::SeRelay => return true, // linked in-process connector
        Provider::CloudflareQuick | Provider::CloudflareNamed => (
            crate::remote::cloudflared::detect_cloudflared_path(),
            "--version",
        ),
        Provider::Frp => (tunnel::detect_frpc_path(), "--version"),
        Provider::SshReverse => ("ssh".into(), "-V"),
    };
    let mut cmd = tokio::process::Command::new(path);
    #[cfg(windows)]
    cmd.creation_flags(0x08000000);
    cmd.arg(flag)
        .kill_on_drop(true)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .await
        .is_ok_and(|s| s.success())
}

fn target(config: &TunnelConfig, listener: Option<&Listener>) -> Option<(String, u16)> {
    if config.provider == Provider::SeRelay {
        let host =
            se_relay::relay_public_host(config, config.ssh_host.as_deref().unwrap_or("")).ok()?;
        if host.is_empty()
            || host
                .chars()
                .any(|c| c.is_control() || c.is_whitespace() || "@?#".contains(c))
        {
            return None;
        }
        return Some((host, config.effective_se_relay_port()));
    }
    let origin = listener
        .and_then(|s| s.origin.clone())
        .or_else(|| config.public_origin().ok())?;
    let url = url::Url::parse(&origin).ok()?;
    Some((url.host_str()?.to_string(), url.port_or_known_default()?))
}

async fn diagnose(
    dir: PathBuf,
    listener: Option<Listener>,
    web_login: Option<bool>,
) -> Vec<DoctorCheck> {
    let mut rows = skipped("Skipped after an earlier failure");
    let active_mode = listener.as_ref().map(|s| s.mode);
    let loaded = timeout(
        Duration::from_secs(2),
        tokio::task::spawn_blocking(move || {
            let intent = RemoteAccessIntentStore::new(dir.clone()).load()?;
            let mode = active_mode.unwrap_or(intent.publish_mode);
            let config = if (intent.wanted || active_mode.is_some())
                && matches!(mode, PublishMode::Tunnel | PublishMode::Hybrid)
            {
                TunnelConfigStore::new(dir).load()
            } else {
                Ok(TunnelConfig::default())
            };
            config.map(|cfg| (intent, cfg))
        }),
    )
    .await;
    let Ok(Ok(Ok((intent, cfg)))) = loaded else {
        rows[0] = row(0, DoctorStatus::Fail, "Cannot read remote settings");
        return rows;
    };
    if !intent.wanted && listener.is_none() {
        return skipped("Remote Access is disabled");
    }
    let mode = listener.as_ref().map_or(intent.publish_mode, |s| s.mode);
    let tunnel = matches!(mode, PublishMode::Tunnel | PublishMode::Hybrid);
    let relay = tunnel && cfg.provider == Provider::SeRelay;
    let public = tunnel.then(|| target(&cfg, listener.as_ref())).flatten();
    let optional_address = !tunnel || cfg.provider == Provider::CloudflareQuick && public.is_none();
    if optional_address {
        rows[0] = row(0, DoctorStatus::Skip, "No public hostname required");
    } else {
        rows[0] = step(0, 2, async {
            let Some((host, port)) = &public else {
                return false;
            };
            tokio::net::lookup_host((host.as_str(), *port))
                .await
                .is_ok_and(|mut addrs| addrs.next().is_some())
        })
        .await;
        if rows[0].status == DoctorStatus::Fail {
            return rows;
        }
    }
    rows[1] = step(1, 2, async {
        let Some(s) = &listener else {
            return false;
        };
        // A tailnet-only listener requires bearer auth on /health. Check the
        // bound socket rather than sending any credential over the network.
        tokio::net::TcpStream::connect(s.address).await.is_ok()
    })
    .await;
    if rows[1].status == DoctorStatus::Fail {
        return rows;
    }
    if tunnel {
        rows[2] = step(2, 2, program(cfg.provider)).await;
        if rows[2].status == DoctorStatus::Fail {
            return rows;
        }
        if relay {
            rows[2].detail = "Built-in se-relay connector".into();
        }
        rows[3] = step(3, 4, async {
            let Some((host, port)) = &public else {
                return false;
            };
            if relay {
                se_relay::probe_tcp(host, *port).await
            } else {
                tokio::net::TcpStream::connect((host.as_str(), *port))
                    .await
                    .is_ok()
            }
        })
        .await;
        if rows[3].status == DoctorStatus::Fail {
            return rows;
        }
    } else {
        rows[2] = row(2, DoctorStatus::Skip, "No public tunnel selected");
        rows[3] = row(3, DoctorStatus::Skip, "No public tunnel selected");
    }
    if let Some((host, port)) = public.filter(|_| relay) {
        let Some(pin) = cfg
            .se_relay_spki_sha256
            .as_deref()
            .filter(|p| p.len() == 64 && p.bytes().all(|b| b.is_ascii_hexdigit()))
        else {
            rows[4] = row(
                4,
                DoctorStatus::Skip,
                "A trusted host key is required for QUIC",
            );
            rows[5] = row(5, DoctorStatus::Fail, "Missing or invalid relay pin");
            return rows;
        };
        let mut verified = false;
        rows[4] = step(4, 5, async {
            let outcome = se_relay::probe_pinned_quic(&host, port, pin).await;
            verified = outcome == QuicProbe::Verified;
            outcome != QuicProbe::Unreachable
        })
        .await;
        if rows[4].status == DoctorStatus::Fail {
            return rows;
        }
        rows[5] = step(5, 1, async { verified }).await;
        if rows[5].status == DoctorStatus::Fail {
            return rows;
        }
    } else {
        rows[4] = row(4, DoctorStatus::Skip, "No se-relay transport selected");
        if tunnel && cfg.provider == Provider::SshReverse {
            rows[5] = step(5, 2, async {
                let Some(host) = cfg.ssh_host.as_deref() else {
                    return false;
                };
                let name = match cfg.ssh_port.unwrap_or(22) {
                    22 => host.to_owned(),
                    port => format!("[{host}]:{port}"),
                };
                let mut command = tokio::process::Command::new("ssh-keygen");
                #[cfg(windows)]
                command.creation_flags(0x08000000);
                command
                    .args(["-F", &name])
                    .kill_on_drop(true)
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .status()
                    .await
                    .is_ok_and(|s| s.success())
            })
            .await;
            rows[5].detail = "OpenSSH known_hosts lookup".into();
            if rows[5].status == DoctorStatus::Fail {
                return rows;
            }
        } else {
            rows[5] = row(5, DoctorStatus::Skip, "No pinned host selected");
        }
    }
    rows[6] = step(6, 2, async {
        if tunnel
            && cfg.provider == Provider::SshReverse
            && listener.as_ref().is_none_or(|s| s.origin.is_none())
        {
            return false;
        }
        if let Some(ok) = web_login {
            return ok;
        }
        tokio::task::spawn_blocking(|| {
            DESKTOP
                .get()
                .and_then(|(host, _)| host.upgrade())
                .is_some_and(|h| h.doctor_login())
        })
        .await
        .unwrap_or(false)
    })
    .await;
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use DoctorStatus::{Fail, Pass, Skip};

    #[tokio::test]
    async fn timeout_has_a_fix() {
        let row = step(0, 0, std::future::pending()).await;
        assert_eq!(row.status, Fail);
        assert!(row.remediation.is_some());
    }

    #[tokio::test]
    async fn lan_and_login_do_not_require_a_tunnel() {
        let dir = tempfile::tempdir().unwrap();
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        for ok in [true, false] {
            let listener = Listener {
                address: socket.local_addr().unwrap(),
                mode: PublishMode::Lan,
                origin: None,
            };
            let rows = diagnose(dir.path().into(), Some(listener), Some(ok)).await;
            assert_eq!(rows[1].status, Pass);
            assert!(rows[2..6].iter().all(|r| r.status == Skip));
            assert_eq!(rows[6].status, if ok { Pass } else { Fail });
        }
    }

    #[tokio::test]
    async fn relay_probe_checks_identity_without_mutating_config() {
        let dir = tempfile::tempdir().unwrap();
        let local = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let relay = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let cfg = TunnelConfig {
            provider: Provider::SeRelay,
            se_relay_spki_sha256: Some("sentinel-pin".into()),
            se_relay_public_hostname: Some("127.0.0.1".into()),
            se_relay_port: Some(relay.local_addr().unwrap().port()),
            ..Default::default()
        };
        tokio::fs::create_dir_all(dir.path().join("remote-tunnel"))
            .await
            .unwrap();
        let path = dir.path().join("remote-tunnel/config.json");
        let original = serde_json::to_vec(&cfg).unwrap();
        tokio::fs::write(&path, &original).await.unwrap();
        let task = tokio::spawn(async move {
            let (mut stream, _) = relay.accept().await.unwrap();
            let mut bytes = [0; 17];
            stream.read_exact(&mut bytes).await.unwrap();
            assert_eq!(&bytes, b"GET /relay-status");
            stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n").await.unwrap();
        });
        let listener = Listener {
            address: local.local_addr().unwrap(),
            mode: PublishMode::Tunnel,
            origin: None,
        };
        let rows = diagnose(dir.path().into(), Some(listener), Some(true)).await;
        assert_eq!(
            rows.iter().map(|r| r.status).collect::<Vec<_>>(),
            vec![Pass, Pass, Pass, Pass, Skip, Fail, Skip]
        );
        task.await.unwrap();
        assert!(!serde_json::to_string(&rows).unwrap().contains("sentinel"));
        assert_eq!(tokio::fs::read(&path).await.unwrap(), original);
    }

    #[tokio::test]
    async fn invalid_address_skips_every_dependent_check() {
        let dir = tempfile::tempdir().unwrap();
        let tunnel = dir.path().join("remote-tunnel");
        tokio::fs::create_dir_all(&tunnel).await.unwrap();
        tokio::fs::write(
            tunnel.join("remote-access.json"),
            br#"{"wanted":true,"publishMode":"tunnel"}"#,
        )
        .await
        .unwrap();
        tokio::fs::write(
            tunnel.join("config.json"),
            br#"{"provider":"seRelay","seRelayPublicHostname":"sentinel@localhost"}"#,
        )
        .await
        .unwrap();
        let rows = diagnose(dir.path().into(), None, None).await;
        assert_eq!(rows[0].status, Fail);
        assert!(rows[1..]
            .iter()
            .all(|r| r.status == Skip && r.remediation.is_none()));
        assert!(!serde_json::to_string(&rows).unwrap().contains("sentinel"));
    }

    #[test]
    fn standalone_uses_authenticated_request_not_client_path() {
        let dir = tempfile::tempdir().unwrap();
        let rows = checks(dir.path(), Some(true));
        assert_eq!(rows.len(), 7);
        assert_eq!(rows[1].status, Pass);
        assert_eq!(rows[6].status, Pass);
        assert!(checks(dir.path(), None).iter().all(|r| r.status == Skip));
    }
}
