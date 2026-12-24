use std::fs::{File, OpenOptions};
use std::io::Read;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[cfg(unix)]
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};

use alia_transport::{
    DEFAULT_AUTH_MAX_SKEW, bind_payload, ensure_recent_timestamp, handoff_completion_payload,
    handoff_intent_payload, verify_auth_token, verify_payload,
};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use tokio::sync::RwLock;
use tracing::{info, warn};

use crate::module::traits::DiscoveryMetadata;
use crate::storage::EmbeddedStore;

const BINDING_STATE_KEY: &str = "binding_state";
const DEFAULT_CONFIRMATION_FILE: &str = "run/bind-confirmation";
const DEFAULT_CONFIRMATION_MAX_AGE: Duration = Duration::from_secs(5 * 60);
const MAX_CONFIRMATION_FILE_BYTES: u64 = 128;
const HANDOFF_TTL_SECS: u64 = 5 * 60;

/// Binding state machine: UNBOUND → BOUND, BOUND → HANDOFF_PENDING → BOUND (new server).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BindingState {
    Unbound,
    Bound,
    HandoffPending,
}

/// Persistent binding data written to disk.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BindingData {
    pub state: BindingState,
    pub server_id: Option<String>,
    pub server_name: Option<String>,
    pub server_endpoint: Option<String>,
    pub server_public_key: Option<Vec<u8>>,
    pub bound_since: Option<String>,
    #[serde(skip)]
    pub dev_skip_auth: bool,
    #[serde(default)]
    pub handoff_token_hash: Option<Vec<u8>>,
    #[serde(default)]
    pub handoff_expires_at: Option<u64>,
    #[serde(default)]
    pub pending_server_id: Option<String>,
    #[serde(default)]
    pub pending_server_name: Option<String>,
    #[serde(default)]
    pub pending_server_endpoint: Option<String>,
    #[serde(default)]
    pub pending_server_public_key: Option<Vec<u8>>,
}

impl BindingData {
    pub fn discovery_metadata(&self) -> DiscoveryMetadata {
        let status = match self.state {
            BindingState::Unbound => "unbound",
            BindingState::Bound => "bound",
            BindingState::HandoffPending => "handoff_pending",
        };

        DiscoveryMetadata {
            status: status.to_string(),
            server_id: self.server_id.clone(),
            capabilities: Vec::new(),
            attributes: HashMap::new(),
        }
    }
}

impl Default for BindingData {
    fn default() -> Self {
        Self {
            state: BindingState::Unbound,
            server_id: None,
            server_name: None,
            server_endpoint: None,
            server_public_key: None,
            bound_since: None,
            dev_skip_auth: false,
            handoff_token_hash: None,
            handoff_expires_at: None,
            pending_server_id: None,
            pending_server_name: None,
            pending_server_endpoint: None,
            pending_server_public_key: None,
        }
    }
}

pub struct BindingManager {
    data: RwLock<BindingData>,
    store: EmbeddedStore,
    physical_confirmation_required: bool,
    confirmation_file: PathBuf,
    confirmation_max_age: Duration,
}

impl BindingManager {
    pub fn new(store: EmbeddedStore, _max_attempts: u32, _lockout_duration_secs: u64) -> Self {
        Self {
            data: RwLock::new(BindingData::default()),
            store,
            physical_confirmation_required: true,
            confirmation_file: PathBuf::from(DEFAULT_CONFIRMATION_FILE),
            confirmation_max_age: DEFAULT_CONFIRMATION_MAX_AGE,
        }
    }

    /// Configure the local, single-use confirmation file used for first binding.
    pub fn with_confirmation_file(mut self, path: impl Into<PathBuf>, max_age: Duration) -> Self {
        self.confirmation_file = path.into();
        self.confirmation_max_age = max_age;
        self
    }

    /// Explicitly opt out of the physical confirmation gate.
    ///
    /// The default is fail-closed (`true`). This switch exists for deployments that
    /// intentionally provide a different, external confirmation mechanism.
    pub fn with_physical_confirmation_required(mut self, required: bool) -> Self {
        self.physical_confirmation_required = required;
        self
    }

    /// Load binding state from SQLite, or start fresh if no state exists.
    pub async fn load(&self) -> Result<()> {
        let Some(mut loaded) = self
            .store
            .load_json::<BindingData>(BINDING_STATE_KEY)
            .await?
        else {
            return Ok(());
        };

        // `dev_skip_auth` is intentionally never serialized. Persisted legacy dev
        // bindings therefore remain fail-closed until the startup migration opts
        // into `recover_legacy_dev_binding`.
        loaded.dev_skip_auth = false;

        if loaded.state == BindingState::HandoffPending
            && (!handoff_is_complete(&loaded) || handoff_is_expired(&loaded))
        {
            warn!(
                server_id = loaded.server_id.as_deref().unwrap_or("unknown"),
                "rolling back incomplete or expired handoff to the original bound server"
            );
            let mut recovered = loaded.clone();
            rollback_handoff(&mut recovered);

            if let Err(error) = self.save_data(&recovered).await {
                // Retain the loaded pending state in memory on a write failure. This
                // is fail-closed and never exposes the device as unbound.
                *self.data.write().await = loaded;
                return Err(error);
            }
            loaded = recovered;
        }

        *self.data.write().await = loaded;
        Ok(())
    }

    pub async fn persist(&self) -> Result<()> {
        let data = self.data.read().await.clone();
        if data.dev_skip_auth {
            return Ok(());
        }
        self.save_data(&data).await
    }

    async fn save_data(&self, data: &BindingData) -> Result<()> {
        self.store.save_json(BINDING_STATE_KEY, data).await
    }

    #[doc(hidden)]
    pub async fn update_for_test(&self, state: BindingState, server_id: Option<String>) {
        let mut data = self.data.write().await;
        data.state = state;
        data.server_id = server_id;
    }

    #[doc(hidden)]
    pub async fn expire_handoff_for_test(&self) -> Result<()> {
        let mut data = self.data.write().await;
        if data.state != BindingState::HandoffPending {
            bail!("no handoff pending");
        }
        let mut expired = data.clone();
        expired.handoff_expires_at = Some(0);
        self.save_data(&expired).await?;
        *data = expired;
        Ok(())
    }

    /// Return whether startup found the old persisted development binding shape:
    /// `Bound` without a server public key and with a loopback endpoint.
    pub async fn needs_legacy_recovery(&self) -> bool {
        let data = self.data.read().await;
        data.state == BindingState::Bound
            && data.server_public_key.is_none()
            && data
                .server_endpoint
                .as_deref()
                .is_some_and(endpoint_is_loopback)
            && !data.dev_skip_auth
    }

    /// Recover the legacy persisted development binding format.
    ///
    /// Only the exact legacy shape (`Bound`, no public key, loopback endpoint) is
    /// reset. A real or malformed non-local binding and a handoff in progress are
    /// never modified. Persistence happens before the in-memory state is committed.
    pub async fn recover_legacy_dev_binding(&self) -> Result<bool> {
        let mut data = self.data.write().await;
        if data.state != BindingState::Bound
            || data.server_public_key.is_some()
            || !data
                .server_endpoint
                .as_deref()
                .is_some_and(endpoint_is_loopback)
            || data.dev_skip_auth
        {
            return Ok(false);
        }

        let recovered = BindingData::default();
        self.save_data(&recovered).await?;
        *data = recovered;
        warn!("recovered legacy persisted development binding to unbound state");
        Ok(true)
    }

    /// Bind to a server.
    pub async fn bind(
        &self,
        server_id: &str,
        server_name: &str,
        server_endpoint: &str,
        server_public_key: &[u8],
        auth_token: &[u8],
        issued_at: u64,
    ) -> Result<()> {
        ensure_recent_timestamp(issued_at, DEFAULT_AUTH_MAX_SKEW)?;

        let payload = bind_payload(
            server_id,
            server_name,
            server_endpoint,
            server_public_key,
            issued_at,
        );
        verify_payload(server_public_key, &payload, auth_token)?;

        let fingerprint = sha256_hex(server_public_key);
        let confirmation = if self.physical_confirmation_required {
            info!(
                server_public_key_fingerprint = %fingerprint,
                confirmation_file = %self.confirmation_file.display(),
                "bind request requires local confirmation"
            );
            match validate_confirmation_file(
                &self.confirmation_file,
                self.confirmation_max_age,
                &fingerprint,
            ) {
                Ok(confirmation) => Some(confirmation),
                Err(error) => {
                    warn!(
                        server_public_key_fingerprint = %fingerprint,
                        confirmation_file = %self.confirmation_file.display(),
                        error = %error,
                        "local bind confirmation rejected"
                    );
                    return Err(error);
                }
            }
        } else {
            None
        };

        let mut data = self.data.write().await;
        if data.state != BindingState::Unbound {
            bail!(
                "device is not unbound (current server: {})",
                data.server_id.as_deref().unwrap_or("unknown")
            );
        }

        let bound = BindingData {
            state: BindingState::Bound,
            server_id: Some(server_id.to_string()),
            server_name: Some(server_name.to_string()),
            server_endpoint: Some(server_endpoint.to_string()),
            server_public_key: Some(server_public_key.to_vec()),
            bound_since: Some(chrono::Utc::now().to_rfc3339()),
            ..BindingData::default()
        };

        // Consume first so a successful persisted bind can never leave a reusable
        // confirmation behind. If persistence fails, the operator must confirm
        // again and the in-memory state remains unchanged.
        if let Some(confirmation) = confirmation {
            confirmation.consume()?;
        }
        self.save_data(&bound).await?;
        *data = bound;
        info!(server_id, "device bound");
        Ok(())
    }

    /// Unbind from the current server.
    pub async fn unbind(&self, server_id: &str) -> Result<()> {
        let mut data = self.data.write().await;

        match data.state {
            BindingState::Bound => {
                if data.server_id.as_deref() != Some(server_id) {
                    bail!("server_id mismatch");
                }
            }
            _ => bail!("not bound"),
        }

        let unbound = BindingData::default();
        self.save_data(&unbound).await?;
        *data = unbound;

        info!(server_id, "device unbound");
        Ok(())
    }

    /// Prepare handoff to a new server. Returns a handoff token.
    pub async fn prepare_handoff(
        &self,
        current_server_id: &str,
        new_server_id: &str,
        new_server_name: &str,
        new_endpoint: &str,
        new_server_public_key: &[u8],
        authorization: &[u8],
        issued_at: u64,
    ) -> Result<(Vec<u8>, u64)> {
        ensure_recent_timestamp(issued_at, DEFAULT_AUTH_MAX_SKEW)?;

        let mut data = self.data.write().await;
        if data.state != BindingState::Bound {
            bail!("not bound");
        }
        if data.server_id.as_deref() != Some(current_server_id) {
            bail!("server_id mismatch");
        }
        let current_server_public_key = data
            .server_public_key
            .as_deref()
            .ok_or_else(|| anyhow::anyhow!("missing bound server public key"))?;
        let payload = handoff_intent_payload(
            current_server_id,
            new_server_id,
            new_server_name,
            new_endpoint,
            new_server_public_key,
            issued_at,
        );
        verify_payload(current_server_public_key, &payload, authorization)?;

        // The plaintext token is returned once. Only its SHA-256 hash is persisted.
        let token: Vec<u8> = (0..32).map(|_| rand::random::<u8>()).collect();
        let expires_at = unix_timestamp().saturating_add(HANDOFF_TTL_SECS);

        let mut pending = data.clone();
        pending.state = BindingState::HandoffPending;
        pending.handoff_token_hash = Some(sha256_bytes(&token).to_vec());
        pending.handoff_expires_at = Some(expires_at);
        pending.pending_server_id = Some(new_server_id.to_string());
        pending.pending_server_name = Some(new_server_name.to_string());
        pending.pending_server_endpoint = Some(new_endpoint.to_string());
        pending.pending_server_public_key = Some(new_server_public_key.to_vec());

        self.save_data(&pending).await?;
        *data = pending;

        info!(expires_at, "handoff prepared");
        Ok((token, expires_at))
    }

    /// Complete handoff with a valid token.
    pub async fn complete_handoff(
        &self,
        token: &[u8],
        new_server_id: &str,
        new_server_name: &str,
        new_endpoint: &str,
        new_server_public_key: &[u8],
        authorization: &[u8],
        issued_at: u64,
    ) -> Result<()> {
        ensure_recent_timestamp(issued_at, DEFAULT_AUTH_MAX_SKEW)?;

        let mut data = self.data.write().await;
        if data.state != BindingState::HandoffPending {
            bail!("no handoff pending");
        }

        if handoff_is_expired(&data) {
            let mut recovered = data.clone();
            rollback_handoff(&mut recovered);
            self.save_data(&recovered).await?;
            *data = recovered;
            bail!("handoff token expired");
        }

        let presented_hash = sha256_bytes(token);
        let stored_hash = data.handoff_token_hash.as_deref().unwrap_or_default();
        if !constant_time_eq(stored_hash, &presented_hash) {
            bail!("invalid handoff token");
        }
        if data.pending_server_id.as_deref() != Some(new_server_id) {
            bail!("new_server_id mismatch");
        }
        if data.pending_server_name.as_deref() != Some(new_server_name) {
            bail!("new_server_name mismatch");
        }
        if data.pending_server_endpoint.as_deref() != Some(new_endpoint) {
            bail!("new_server_endpoint mismatch");
        }
        if data.pending_server_public_key.as_deref() != Some(new_server_public_key) {
            bail!("new_server_public_key mismatch");
        }

        let payload = handoff_completion_payload(
            token,
            new_server_id,
            new_server_name,
            new_endpoint,
            new_server_public_key,
            issued_at,
        );
        verify_payload(new_server_public_key, &payload, authorization)?;

        let mut bound = data.clone();
        bound.state = BindingState::Bound;
        bound.server_id = Some(new_server_id.to_string());
        bound.server_name = Some(new_server_name.to_string());
        bound.server_endpoint = Some(new_endpoint.to_string());
        bound.server_public_key = Some(new_server_public_key.to_vec());
        bound.bound_since = Some(chrono::Utc::now().to_rfc3339());
        clear_pending_handoff(&mut bound);

        self.save_data(&bound).await?;
        *data = bound;

        info!(new_server_id, "handoff completed");
        Ok(())
    }

    /// Get current binding status.
    pub async fn status(&self) -> BindingData {
        if let Err(error) = self.recover_expired_handoff().await {
            warn!(error = %error, "failed to persist expired handoff recovery");
        }
        self.data.read().await.clone()
    }

    async fn recover_expired_handoff(&self) -> Result<bool> {
        let mut data = self.data.write().await;
        if data.state != BindingState::HandoffPending || !handoff_is_expired(&data) {
            return Ok(false);
        }

        let mut recovered = data.clone();
        rollback_handoff(&mut recovered);
        self.save_data(&recovered).await?;
        *data = recovered;
        warn!("expired handoff rolled back to the original bound server");
        Ok(true)
    }

    /// Seed a local development binding without cryptographic handshaking.
    /// This is intentionally explicit and config-gated for same-machine testing.
    pub async fn seed_dev_binding(
        &self,
        server_id: &str,
        server_name: &str,
        server_endpoint: &str,
    ) -> Result<()> {
        if !endpoint_is_loopback(server_endpoint) {
            bail!("dev binding endpoint must use a loopback host");
        }

        let mut data = self.data.write().await;
        if data.state != BindingState::Unbound {
            bail!("dev binding can only seed an unbound device");
        }

        data.state = BindingState::Bound;
        data.server_id = Some(server_id.to_string());
        data.server_name = Some(server_name.to_string());
        data.server_endpoint = Some(server_endpoint.to_string());
        data.server_public_key = None;
        data.bound_since = Some(chrono::Utc::now().to_rfc3339());
        data.dev_skip_auth = true;

        info!(server_id, server_endpoint, "dev binding seeded");
        Ok(())
    }

    pub async fn verify_grpc_auth(&self, token: &str, required_scope: &str) -> Result<()> {
        let data = self.data.read().await;
        if data.state == BindingState::Unbound {
            bail!("device is not bound to a server");
        }
        if data.dev_skip_auth {
            warn!(required_scope, "skipping gRPC auth for local dev binding");
            return Ok(());
        }
        let server_id = data
            .server_id
            .as_deref()
            .ok_or_else(|| anyhow::anyhow!("device is not bound to a server"))?;
        let server_public_key = data
            .server_public_key
            .as_deref()
            .ok_or_else(|| anyhow::anyhow!("missing bound server public key"))?;

        verify_auth_token(
            token,
            server_public_key,
            server_id,
            required_scope,
            DEFAULT_AUTH_MAX_SKEW,
        )?;
        Ok(())
    }
}

struct ValidatedConfirmation {
    path: PathBuf,
    file: File,
    #[cfg(unix)]
    device: u64,
    #[cfg(unix)]
    inode: u64,
}

impl ValidatedConfirmation {
    fn consume(self) -> Result<()> {
        let current = std::fs::symlink_metadata(&self.path)
            .with_context(|| format!("checking confirmation file {}", self.path.display()))?;
        if !current.file_type().is_file() || current.file_type().is_symlink() {
            bail!("confirmation path is no longer a regular file");
        }

        #[cfg(unix)]
        if current.dev() != self.device || current.ino() != self.inode {
            bail!("confirmation file changed during bind");
        }

        // Keep the validated handle alive until the final identity check above.
        drop(self.file);
        std::fs::remove_file(&self.path)
            .with_context(|| format!("consuming confirmation file {}", self.path.display()))?;
        Ok(())
    }
}

fn validate_confirmation_file(
    path: &Path,
    max_age: Duration,
    expected_fingerprint: &str,
) -> Result<ValidatedConfirmation> {
    let path_metadata = std::fs::symlink_metadata(path)
        .with_context(|| format!("reading confirmation file metadata at {}", path.display()))?;
    if path_metadata.file_type().is_symlink() || !path_metadata.file_type().is_file() {
        bail!("confirmation path must be a regular non-symlink file");
    }

    #[cfg(unix)]
    if path_metadata.permissions().mode() & 0o022 != 0 {
        bail!("confirmation file must not be group- or world-writable");
    }

    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    options.custom_flags(libc::O_CLOEXEC | libc::O_NOFOLLOW);

    let mut file = options
        .open(path)
        .with_context(|| format!("opening confirmation file {}", path.display()))?;
    let metadata = file
        .metadata()
        .with_context(|| format!("reading confirmation file metadata at {}", path.display()))?;
    if !metadata.file_type().is_file() {
        bail!("confirmation path must be a regular file");
    }

    #[cfg(unix)]
    {
        if metadata.permissions().mode() & 0o022 != 0 {
            bail!("confirmation file must not be group- or world-writable");
        }
        if metadata.dev() != path_metadata.dev() || metadata.ino() != path_metadata.ino() {
            bail!("confirmation file changed while opening");
        }
    }

    if metadata.len() > MAX_CONFIRMATION_FILE_BYTES {
        bail!("confirmation file is too large");
    }

    // Operators may correct an existing confirmation file in place, so freshness
    // follows the last content modification rather than the inode creation time.
    let modified_at = metadata
        .modified()
        .context("reading confirmation file timestamp")?;
    let age = SystemTime::now()
        .duration_since(modified_at)
        .context("confirmation file timestamp is in the future")?;
    if age > max_age {
        bail!("confirmation file is stale");
    }

    let mut raw = Vec::with_capacity(metadata.len() as usize);
    file.read_to_end(&mut raw)
        .context("reading confirmation file")?;
    if raw.len() as u64 > MAX_CONFIRMATION_FILE_BYTES {
        bail!("confirmation file is too large");
    }
    let confirmation = std::str::from_utf8(&raw)
        .context("confirmation file is not UTF-8")?
        .trim();
    if confirmation.len() != 64
        || !confirmation
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        bail!("confirmation file must contain one lowercase SHA-256 fingerprint");
    }
    if confirmation != expected_fingerprint {
        bail!("confirmation fingerprint does not match the requesting server");
    }

    Ok(ValidatedConfirmation {
        path: path.to_path_buf(),
        #[cfg(unix)]
        device: metadata.dev(),
        #[cfg(unix)]
        inode: metadata.ino(),
        file,
    })
}

fn sha256_bytes(value: &[u8]) -> [u8; 32] {
    Sha256::digest(value).into()
}

fn sha256_hex(value: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let digest = sha256_bytes(value);
    let mut output = String::with_capacity(digest.len() * 2);
    for byte in digest {
        output.push(HEX[(byte >> 4) as usize] as char);
        output.push(HEX[(byte & 0x0f) as usize] as char);
    }
    output
}

fn unix_timestamp() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn handoff_is_complete(data: &BindingData) -> bool {
    data.server_id
        .as_deref()
        .is_some_and(|value| !value.is_empty())
        && data
            .server_public_key
            .as_deref()
            .is_some_and(|value| value.len() == 32)
        && data
            .handoff_token_hash
            .as_deref()
            .is_some_and(|value| value.len() == 32)
        && data.handoff_expires_at.is_some()
        && data
            .pending_server_id
            .as_deref()
            .is_some_and(|value| !value.is_empty())
        && data
            .pending_server_name
            .as_deref()
            .is_some_and(|value| !value.is_empty())
        && data
            .pending_server_endpoint
            .as_deref()
            .is_some_and(|value| !value.is_empty())
        && data
            .pending_server_public_key
            .as_deref()
            .is_some_and(|value| value.len() == 32)
}

fn handoff_is_expired(data: &BindingData) -> bool {
    data.handoff_expires_at
        .is_none_or(|expires_at| unix_timestamp() >= expires_at)
}

fn clear_pending_handoff(data: &mut BindingData) {
    data.handoff_token_hash = None;
    data.handoff_expires_at = None;
    data.pending_server_id = None;
    data.pending_server_name = None;
    data.pending_server_endpoint = None;
    data.pending_server_public_key = None;
}

fn rollback_handoff(data: &mut BindingData) {
    data.state = BindingState::Bound;
    clear_pending_handoff(data);
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut difference = 0_u8;
    for (left, right) in left.iter().zip(right) {
        difference |= left ^ right;
    }
    difference == 0
}

fn endpoint_is_loopback(endpoint: &str) -> bool {
    let Some((scheme, remainder)) = endpoint.trim().split_once("://") else {
        return false;
    };
    if scheme != "http" && scheme != "https" {
        return false;
    }

    let authority = remainder.split('/').next().unwrap_or_default();
    if authority.is_empty() || authority.contains('@') {
        return false;
    }
    if let Ok(address) = authority.parse::<SocketAddr>() {
        return address.ip().is_loopback();
    }
    if let Ok(address) = authority.parse::<IpAddr>() {
        return address.is_loopback();
    }

    let host = if let Some(bracketed) = authority.strip_prefix('[') {
        let Some((host, suffix)) = bracketed.split_once(']') else {
            return false;
        };
        if !suffix.is_empty() && (!suffix.starts_with(':') || suffix[1..].parse::<u16>().is_err()) {
            return false;
        }
        host
    } else if let Some((host, port)) = authority.rsplit_once(':') {
        if port.parse::<u16>().is_err() {
            return false;
        }
        host
    } else {
        authority
    };

    host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<IpAddr>()
            .is_ok_and(|address| address.is_loopback())
}
