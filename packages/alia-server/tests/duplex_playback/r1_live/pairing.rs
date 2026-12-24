//! The operator transfers only server.pub to the isolated device's single-use
//! .pairing-permit over a trusted channel. Only Embedded can consume the permit.
use super::*;
use alia_proto::binding::{BindingState, BindingStatus};
use base64::{Engine, engine::general_purpose::STANDARD};
#[cfg(unix)]
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::{fs, io::Write, path::Path};
use tempfile::TempDir;

const WAIT: Duration = Duration::from_secs(120);

pub(super) fn loopback_endpoint(endpoint: &str) -> anyhow::Result<()> {
    let address = endpoint
        .strip_prefix("http://")
        .and_then(|host| host.parse::<std::net::SocketAddr>().ok())
        .ok_or_else(|| anyhow::anyhow!("an explicit loopback HTTP socket address is required"))?;
    ensure!(
        address.ip().is_loopback() && address.port() != 0,
        "use a loopback SSH tunnel with an explicit port"
    );
    Ok(())
}

pub(super) fn private_directory(prefix: &str) -> std::io::Result<TempDir> {
    let mut builder = tempfile::Builder::new();
    builder.prefix(prefix);
    #[cfg(unix)]
    builder.permissions(fs::Permissions::from_mode(0o700));
    builder.tempdir()
}

fn private_file(path: &Path) -> std::io::Result<fs::File> {
    let mut options = fs::OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    options.mode(0o600);
    options.open(path)
}

async fn await_operator(directory: TempDir) -> anyhow::Result<()> {
    let ready = directory.path().join("pairing-ready");
    tokio::time::timeout(WAIT, async {
        loop {
            match fs::symlink_metadata(&ready) {
                Ok(meta) => {
                    ensure!(meta.is_file() && meta.len() == 0, "invalid pairing gate");
                    #[cfg(unix)]
                    ensure!(
                        meta.nlink() == 1
                            && meta.mode() & 0o7777 == 0o600
                            && meta.uid() == directory.path().metadata()?.uid(),
                        "pairing gate must be a private owner-only file"
                    );
                    return Ok::<_, anyhow::Error>(());
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .map_err(|_| anyhow::anyhow!("operator pairing deadline expired"))??;
    directory.close()?;
    Ok(())
}

pub(super) async fn target_status(
    channel: &EmbeddedChannel,
    id: &str,
    public: &str,
) -> anyhow::Result<BindingStatus> {
    let status = channel
        .binding_client()
        .await?
        .get_binding_status(())
        .await?
        .into_inner();
    ensure!(
        !id.trim().is_empty()
            && status.device_id == id
            && status.device_public_key.len() == 32
            && STANDARD.encode(&status.device_public_key) == public,
        "field device does not match the trusted identity"
    );
    Ok(status)
}

pub(super) async fn verify_unbound(
    channel: &EmbeddedChannel,
    id: &str,
    public: &str,
) -> anyhow::Result<()> {
    let status = target_status(channel, id, public).await?;
    ensure!(
        !status.is_bound
            && status.state == BindingState::Unbound as i32
            && status.bound_server_id.is_empty(),
        "field node must use a fresh unbound private state"
    );
    Ok(())
}

pub(super) struct Pairing<'a> {
    directory: TempDir,
    id: &'a str,
    public: &'a str,
}

impl<'a> Pairing<'a> {
    pub(super) async fn begin(
        channel: &EmbeddedChannel,
        id: &'a str,
        public: &'a str,
        server: &[u8; 32],
    ) -> anyhow::Result<Self> {
        verify_unbound(channel, id, public).await?;
        let directory = private_directory("alia-r1-pair-")?;
        let mut file = private_file(&directory.path().join("server.pub"))?;
        file.write_all(STANDARD.encode(server).as_bytes())?;
        Ok(Self {
            directory,
            id,
            public,
        })
    }

    // Never emit a live operator request from an unattended regression.
    pub(super) fn notify_operator(&self) {
        mark(
            "pairing_required",
            json!({"directory":self.directory.path(),"timeout_sec":WAIT.as_secs()}),
        );
    }

    pub(super) async fn bind(self, live: &mut Live, base: &str) -> anyhow::Result<()> {
        await_operator(self.directory).await?;
        let channel = live.channel.as_ref().unwrap();
        // The target or its owner may have changed during operator verification.
        verify_unbound(channel, self.id, self.public).await?;
        live.attempted_bind = Some((self.id.to_owned(), self.public.to_owned()));
        let bound = channel
            .execute_action(ChannelAction {
                name: "bind_device".into(),
                params: json!({"server_id":live.server_id,"server_name":"R1 field acceptance",
                           "server_endpoint":base,"require_confirmation":false}),
            })
            .await?;
        ensure!(bound["success"] == true, "field device rejected pairing");
        ensure!(
            bound["device_id"] == self.id && bound["device_public_key"] == self.public,
            "unexpected field device in bind response"
        );
        let status = target_status(channel, self.id, self.public).await?;
        ensure!(
            status.is_bound
                && status.state == BindingState::Bound as i32
                && status.bound_server_id == live.server_id,
            "field binding not confirmed"
        );
        Ok(())
    }
}

#[test]
fn only_explicit_loopback_tunnels_are_accepted() {
    for endpoint in ["http://127.0.0.1:50051", "http://[::1]:1234"] {
        loopback_endpoint(endpoint).unwrap();
    }
    for endpoint in [
        "",
        "http://127.0.0.1",
        "http://127.0.0.1:0",
        "http://127.0.0.1:1/path",
        "http://localhost:1",
        "http://0.0.0.0:1",
        "http://[::]:1",
        "http://192.0.2.1:1",
        "http://127.0.0.1:1?other",
        "https://127.0.0.1:1",
    ] {
        assert!(loopback_endpoint(endpoint).is_err());
    }
}

#[tokio::test(start_paused = true)]
async fn missing_or_invalid_operator_gate_fails_closed_and_removes_the_export() {
    let directory = private_directory("alia-r1-gate-").unwrap();
    let root = directory.path().to_owned();
    let start = tokio::time::Instant::now();
    assert!(await_operator(directory).await.is_err());
    assert!(start.elapsed() >= WAIT);
    assert!(!root.exists());

    let directory = private_directory("alia-r1-gate-").unwrap();
    let root = directory.path().to_owned();
    let outside = tempfile::NamedTempFile::new().unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(outside.path(), root.join("pairing-ready")).unwrap();
    #[cfg(not(unix))]
    fs::create_dir(root.join("pairing-ready")).unwrap();
    assert!(await_operator(directory).await.is_err());
    assert!(!root.exists() && outside.path().is_file());

    #[cfg(unix)]
    {
        let directory = private_directory("alia-r1-gate-").unwrap();
        let ready = directory.path().join("pairing-ready");
        private_file(&ready)
            .unwrap()
            .set_permissions(fs::Permissions::from_mode(0o644))
            .unwrap();
        assert!(await_operator(directory).await.is_err());
        assert!(!ready.exists());
    }
}

#[tokio::test]
async fn field_pairing_requires_matching_identity_and_real_single_use_permit() {
    with_db_context(
        None,
        |f, slot| {
            Box::pin(async move {
                let id = "isolated-pairing-fixture";
                let device = ed25519_dalek::SigningKey::from_bytes(&[8; 32]).verifying_key();
                let public = STANDARD.encode(device.as_bytes());
                Runtime::initialize_for(slot, f, 4096, CHANNEL, id, device).await;
                let runtime = slot.as_ref().unwrap();
                let channel = &runtime.scene.channel;
                let root = &runtime._directory.0;
                let server = alia_server::auth::load_server_keypair(&root.join("server.key"))
                    .unwrap()
                    .public_key_bytes();
                let mut live = Live {
                    channel: Some(channel.clone()),
                    server_id: "server".into(),
                    ..Live::default()
                };
                let base = "http://127.0.0.1:1234";
                // Runtime starts with an existing owner. Do not publish any permit for it.
                assert!(Pairing::begin(channel, id, &public, &server).await.is_err());
                assert!(runtime.binding.status().await.server_id.as_deref() == Some("server"));
                runtime.binding.unbind("server").await.unwrap();
                assert!(
                    Pairing::begin(channel, "wrong", &public, &server)
                        .await
                        .is_err()
                );
                assert!(
                    Pairing::begin(channel, id, &STANDARD.encode([0; 32]), &server)
                        .await
                        .is_err()
                );

                // A local approval marker alone can never authorize a bind.
                let request = Pairing::begin(channel, id, &public, &server).await.unwrap();
                private_file(&request.directory.path().join("pairing-ready")).unwrap();
                assert!(request.bind(&mut live, base).await.is_err());
                assert!(runtime.binding.status().await.server_id.is_none());

                let request = Pairing::begin(channel, id, &public, &server).await.unwrap();
                let delayed = Pairing::begin(channel, id, &public, &server).await.unwrap();
                let export = request.directory.path().to_owned();
                let source = export.join("server.pub");
                #[cfg(unix)]
                {
                    assert_eq!(export.metadata().unwrap().mode() & 0o777, 0o700);
                    assert_eq!(source.metadata().unwrap().mode() & 0o777, 0o600);
                }
                assert_eq!(fs::read_dir(&export).unwrap().count(), 1);
                let permit = root.join("device.pairing-permit");
                private_file(&permit)
                    .unwrap()
                    .write_all(&fs::read(source).unwrap())
                    .unwrap();
                private_file(&export.join("pairing-ready")).unwrap();
                request.bind(&mut live, base).await.unwrap();
                assert!(!permit.exists() && !export.exists());
                assert!(runtime.binding.status().await.server_id.as_deref() == Some("server"));
                // An approval that arrives after another binding must not dispatch.
                let mut late = Live {
                    channel: Some(channel.clone()),
                    server_id: "late".into(),
                    ..Live::default()
                };
                private_file(&delayed.directory.path().join("pairing-ready")).unwrap();
                assert!(delayed.bind(&mut late, base).await.is_err());
                assert!(late.attempted_bind.is_none());
                assert!(runtime.binding.status().await.server_id.as_deref() == Some("server"));
                live.close().await;
                assert!(runtime.binding.status().await.server_id.is_none());
            })
        },
        |slot| async move {
            if let Some(runtime) = slot {
                runtime.close().await;
            }
        },
    )
    .await;
}
