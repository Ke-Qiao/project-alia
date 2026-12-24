//! A pre-registered OAuth client. All network locations and credential paths
//! come from operator configuration, never from the browser or remote metadata.
use super::{McpServerConfig, McpTransportConfig};
use crate::error::{AppError, Result};
use chrono::{DateTime, Utc};
use oauth2::{
    AuthUrl, ClientId, ClientSecret, CsrfToken, EndpointNotSet, EndpointSet, PkceCodeChallenge,
    PkceCodeVerifier, RedirectUrl, Scope, TokenUrl, basic::BasicClient, url::Url,
};
#[cfg(feature = "tools-http")]
use oauth2::{AuthorizationCode, TokenResponse, basic::BasicTokenType};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    io::{Read, Write},
    path::PathBuf,
    time::{Duration, Instant},
};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OAuthConfig {
    pub issuer: String,
    pub authorization_url: String,
    pub token_url: String,
    pub client_id: String,
    #[serde(default)]
    pub client_secret_env: Option<String>,
    pub callback_origin: String,
    pub console_origin: String,
    pub credential_file: PathBuf,
    #[serde(default)]
    pub scopes: Vec<String>,
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct AuthorizationStart {
    pub authorization_url: String,
    /// Proof held by the tab that initiated this flow.
    pub browser_key: Uuid,
}

#[derive(Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct AuthorizationFinish {
    pub browser_key: Uuid,
    pub receipt: Uuid,
}

#[derive(Deserialize)]
pub struct ProviderCallback {
    pub state: String,
    pub code: Option<String>,
    pub error: Option<String>,
    pub iss: Option<String>,
}

pub(super) struct Attempt {
    started: Instant,
    state: String,
    verifier: PkceCodeVerifier,
    browser_key: Uuid,
    callback: Option<(Uuid, Option<String>)>,
}

pub(super) struct Exchange {
    verifier: PkceCodeVerifier,
    code: String,
}

pub(super) fn stale() -> AppError {
    AppError::Conflict("Authorization has expired or was already handled. Start again.".into())
}

impl Attempt {
    pub fn expired(&self) -> bool {
        self.started.elapsed() >= Duration::from_secs(600)
    }

    pub fn receive(&mut self, query: ProviderCallback, issuer: &str) -> Result<Uuid> {
        if self.expired()
            || self.state != query.state
            || self.callback.is_some()
            || query.iss.as_deref().is_some_and(|value| value != issuer)
        {
            return Err(stale());
        }
        let code = match (query.error, query.code) {
            (Some(_), None) => None,
            (None, Some(code)) if !code.is_empty() && code.len() <= 4096 => Some(code),
            _ => {
                return Err(AppError::Validation(
                    "Invalid authorization response.".into(),
                ));
            }
        };
        let receipt = Uuid::new_v4();
        self.callback = Some((receipt, code));
        Ok(receipt)
    }

    pub fn matches(&self, proof: &AuthorizationFinish) -> bool {
        !self.expired()
            && self.browser_key == proof.browser_key
            && self
                .callback
                .as_ref()
                .is_some_and(|(receipt, _)| *receipt == proof.receipt)
    }

    pub fn exchange(self) -> Option<Exchange> {
        Some(Exchange {
            verifier: self.verifier,
            code: self.callback?.1?,
        })
    }
}

fn trusted_url(value: &str, origin: bool) -> anyhow::Result<Url> {
    let url = Url::parse(value)?;
    let loopback = url.host().is_some_and(|host| match host {
        oauth2::url::Host::Ipv4(ip) => ip.is_loopback(),
        oauth2::url::Host::Ipv6(ip) => ip.is_loopback(),
        oauth2::url::Host::Domain(_) => false,
    });
    anyhow::ensure!(
        url.host().is_some()
            && (url.scheme() == "https" || url.scheme() == "http" && loopback)
            && url.username().is_empty()
            && url.password().is_none()
            && url.fragment().is_none()
            && url.query().is_none()
            && (!origin || url.path() == "/"),
        "OAuth endpoint requires HTTPS (or loopback IP), without userinfo, query or fragment"
    );
    Ok(url)
}

type Client = BasicClient<EndpointSet, EndpointNotSet, EndpointNotSet, EndpointNotSet, EndpointSet>;

impl OAuthConfig {
    pub fn validate(&self, resource: &str) -> anyhow::Result<()> {
        for url in [
            &self.issuer,
            &self.authorization_url,
            &self.token_url,
            resource,
        ] {
            trusted_url(url, false)?;
        }
        for origin in [&self.callback_origin, &self.console_origin] {
            trusted_url(origin, true)?;
        }
        anyhow::ensure!(
            cfg!(all(unix, feature = "tools-http")),
            "MCP OAuth requires tools-http and POSIX credential file permissions"
        );
        anyhow::ensure!(
            self.credential_file.is_absolute()
                && self.credential_file.file_name().is_some()
                && !self.client_id.trim().is_empty(),
            "OAuth credential_file must be absolute and client_id must be set"
        );
        Ok(())
    }

    fn client(&self, id: &str) -> Result<Client> {
        let invalid = || AppError::Unavailable("OAuth client configuration is unavailable");
        let callback = format!(
            "{}/api/v1/tools/mcp/services/{id}/authorization/callback",
            self.callback_origin.trim_end_matches('/')
        );
        let mut client = BasicClient::new(ClientId::new(self.client_id.clone()))
            .set_auth_uri(AuthUrl::new(self.authorization_url.clone()).map_err(|_| invalid())?)
            .set_token_uri(TokenUrl::new(self.token_url.clone()).map_err(|_| invalid())?)
            .set_redirect_uri(RedirectUrl::new(callback).map_err(|_| invalid())?);
        if let Some(name) = &self.client_secret_env {
            client = client.set_client_secret(ClientSecret::new(
                std::env::var(name).map_err(|_| invalid())?,
            ));
        }
        Ok(client)
    }

    pub(super) fn start(&self, id: &str, resource: &str) -> Result<(AuthorizationStart, Attempt)> {
        let client = self.client(id)?;
        let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
        let (url, state) = client
            .authorize_url(CsrfToken::new_random)
            .add_scopes(self.scopes.iter().cloned().map(Scope::new))
            .add_extra_param("resource", resource)
            .set_pkce_challenge(challenge)
            .url();
        let browser_key = Uuid::new_v4();
        Ok((
            AuthorizationStart {
                authorization_url: url.into(),
                browser_key,
            },
            Attempt {
                started: Instant::now(),
                state: state.secret().clone(),
                verifier,
                browser_key,
                callback: None,
            },
        ))
    }

    #[cfg(feature = "tools-http")]
    pub(super) fn redeem(
        self,
        config: McpServerConfig,
        resource: String,
        grant: Exchange,
    ) -> futures::future::BoxFuture<'static, Result<Credential>> {
        Box::pin(async move {
            let rejected =
                || AppError::Unavailable("The provider could not verify the authorization");
            let http = reqwest::Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .retry(reqwest::retry::never())
                .timeout(Duration::from_secs(8))
                .build()
                .map_err(|_| rejected())?;
            let send = TokenHttp(http);
            let token = self
                .client(&config.id)?
                .exchange_code(AuthorizationCode::new(grant.code))
                .set_pkce_verifier(grant.verifier)
                .add_extra_param("resource", resource)
                .request_async(&send)
                .await
                .map_err(|_| rejected())?;
            let access_token = token.access_token().secret();
            if !matches!(token.token_type(), BasicTokenType::Bearer)
                || access_token.is_empty()
                || access_token.len() > 8192
                || !access_token.bytes().all(|c| c.is_ascii_graphic())
            {
                return Err(rejected());
            }
            let expires_at = token
                .expires_in()
                .map(|ttl| {
                    chrono::Duration::from_std(ttl)
                        .ok()
                        .and_then(|duration| Utc::now().checked_add_signed(duration))
                        .filter(|date| *date > Utc::now())
                        .ok_or_else(rejected)
                })
                .transpose()?;
            Ok(Credential {
                binding: binding(&config),
                access_token: access_token.clone(),
                expires_at,
            })
        })
    }
}

#[cfg(feature = "tools-http")]
struct TokenHttp(reqwest::Client);

#[cfg(feature = "tools-http")]
impl<'a> oauth2::AsyncHttpClient<'a> for TokenHttp {
    type Error = std::io::Error;
    type Future = futures::future::BoxFuture<'a, std::io::Result<oauth2::HttpResponse>>;
    fn call(&'a self, request: oauth2::HttpRequest) -> Self::Future {
        Box::pin(exchange_http(self.0.clone(), request))
    }
}
#[cfg(feature = "tools-http")]
async fn exchange_http(
    http: reqwest::Client,
    request: oauth2::HttpRequest,
) -> std::io::Result<oauth2::HttpResponse> {
    let (parts, body) = request.into_parts();
    let mut response = http
        .request(parts.method, parts.uri.to_string())
        .headers(parts.headers)
        .body(body)
        .send()
        .await
        .map_err(|_| std::io::Error::other("provider unavailable"))?;
    let mut result = oauth2::http::Response::builder().status(response.status());
    if let Some(header) = response.headers().get("content-type") {
        result = result.header("content-type", header);
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| std::io::Error::other("invalid provider response"))?
    {
        if bytes.len() + chunk.len() > 32 * 1024 {
            return Err(std::io::Error::other("provider response too large"));
        }
        bytes.extend_from_slice(&chunk);
    }
    result.body(bytes).map_err(std::io::Error::other)
}

fn binding(config: &McpServerConfig) -> String {
    // A reused credential path must never transfer a grant to another principal,
    // resource, provider or OAuth client.
    let bytes = serde_json::to_vec(&(&config.id, config.user_id, &config.transport))
        .expect("serializable service config");
    format!("{:x}", Sha256::digest(bytes))
}

#[derive(Serialize, Deserialize)]
pub(super) struct Credential {
    binding: String,
    pub access_token: String,
    pub expires_at: Option<DateTime<Utc>>,
}
impl Credential {
    pub fn load(config: &McpServerConfig, oauth: &OAuthConfig) -> anyhow::Result<Option<Self>> {
        let file = match std::fs::File::open(&oauth.credential_file) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) => anyhow::bail!("cannot read the configured OAuth credential file"),
        };
        let metadata = file.metadata()?;
        anyhow::ensure!(
            metadata.is_file() && metadata.len() <= 16 * 1024,
            "invalid OAuth credential file"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            anyhow::ensure!(
                metadata.permissions().mode() & 0o077 == 0,
                "OAuth credential file must be private"
            );
        }
        let mut bytes = Vec::new();
        file.take(16 * 1024 + 1).read_to_end(&mut bytes)?;
        let credential: Self = serde_json::from_slice(&bytes)
            .map_err(|_| anyhow::anyhow!("invalid OAuth credential file"))?;
        Ok((credential.binding == binding(config)
            && credential.expires_at.is_none_or(|t| t > Utc::now()))
        .then_some(credential))
    }

    pub fn save(&self, oauth: &OAuthConfig) -> Result<()> {
        let dest = &oauth.credential_file;
        let tmp = dest.with_file_name(format!(".alia-oauth-{}", Uuid::new_v4()));
        let mut opts = std::fs::OpenOptions::new();
        opts.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let unavailable = || AppError::Unavailable("Cannot save the private OAuth credential file");
        let mut file = opts.open(&tmp).map_err(|_| unavailable())?;
        let result = (|| -> std::io::Result<()> {
            file.write_all(&serde_json::to_vec(self)?)?;
            file.sync_all()?;
            std::fs::rename(&tmp, dest)
        })();
        if result.is_err() {
            let _ = std::fs::remove_file(tmp);
        }
        result.map_err(|_| unavailable())
    }
}

pub(super) fn settings(config: &McpServerConfig) -> Option<(&str, &OAuthConfig)> {
    match &config.transport {
        McpTransportConfig::Http {
            url,
            oauth: Some(oauth),
            ..
        } => Some((url, oauth)),
        _ => None,
    }
}

#[cfg(all(test, unix, feature = "tools-http"))]
mod tests {
    use super::*;
    use crate::tools::{BuiltinToolRegistry, mcp::McpManager};
    use std::{os::unix::fs::PermissionsExt, sync::Arc};

    fn service() -> McpServerConfig {
        let transport = McpTransportConfig::Http {
            url: "http://127.0.0.1:39000/mcp".into(),
            token_env: None,
            oauth: Some(OAuthConfig {
                issuer: "http://127.0.0.1:39000".into(),
                authorization_url: "http://127.0.0.1:39000/authorize".into(),
                token_url: "http://127.0.0.1:39000/token".into(),
                client_id: "fixture".into(),
                client_secret_env: None,
                callback_origin: "http://127.0.0.1:39001".into(),
                console_origin: "http://127.0.0.1:39002".into(),
                credential_file: std::env::temp_dir()
                    .join(format!("alia-oauth-{}.json", Uuid::new_v4())),
                scopes: vec!["calendar.read".into()],
            }),
        };
        McpServerConfig {
            id: "calendar".into(),
            display_name: None,
            description: None,
            enabled: true,
            user_id: Uuid::new_v4(),
            require_confirmation: true,
            required_role: None,
            legacy: true,
            transport,
        }
    }

    #[test]
    fn credential_file_is_private_and_bound_to_the_configured_account_and_resource() {
        let mut config = service();
        let (_, oauth) = settings(&config).unwrap();
        let path = oauth.credential_file.clone();
        let credential = Credential {
            binding: binding(&config),
            access_token: "only-a-fixture".into(),
            expires_at: None,
        };
        credential.save(oauth).unwrap();
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert!(Credential::load(&config, oauth).unwrap().is_some());
        config.user_id = Uuid::new_v4();
        let (_, oauth) = settings(&config).unwrap();
        assert!(Credential::load(&config, oauth).unwrap().is_none());
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(Credential::load(&config, oauth).is_err());
        std::fs::remove_file(path).unwrap();
        assert!(trusted_url("http://example.com/token", false).is_err());
    }

    #[test]
    fn an_expired_attempt_cannot_accept_a_provider_callback() {
        let config = service();
        let (resource, oauth) = settings(&config).unwrap();
        let (_, mut attempt) = oauth.start(&config.id, resource).unwrap();
        attempt.started = Instant::now() - Duration::from_secs(601);
        let callback = ProviderCallback {
            state: attempt.state.clone(),
            iss: None,
            code: Some("unredeemed".into()),
            error: None,
        };
        assert!(attempt.receive(callback, &oauth.issuer).is_err());
    }

    #[tokio::test]
    async fn the_original_owner_and_tab_must_complete_a_single_use_grant() {
        let config = service();
        let owner = config.user_id;
        let other = Uuid::new_v4();
        let manager = McpManager::new(Arc::new(BuiltinToolRegistry::new()), &[config]).unwrap();
        manager.start_configured().await.unwrap();
        assert_eq!(
            manager.statuses_for(owner, "user").await[0].state,
            "reauthorize"
        );
        assert!(manager.statuses_for(other, "user").await.is_empty());
        assert!(!manager.statuses_for(other, "admin").await[0].can_reauthorize);
        assert!(matches!(
            manager.start_authorization("calendar", other).await,
            Err(AppError::Forbidden)
        ));
        let challenge = manager
            .start_authorization("calendar", owner)
            .await
            .unwrap();
        let url = Url::parse(&challenge.authorization_url).unwrap();
        let pairs = url
            .query_pairs()
            .collect::<std::collections::BTreeMap<_, _>>();
        assert_eq!(pairs["code_challenge_method"], "S256");
        let callback = || ProviderCallback {
            state: pairs["state"].to_string(),
            iss: None,
            code: None,
            error: Some("access_denied".into()),
        };
        let mut wrong = callback();
        wrong.iss = Some("https://other.example".into());
        assert!(
            manager
                .receive_authorization("calendar", wrong)
                .await
                .is_err()
        );
        let target = manager
            .receive_authorization("calendar", callback())
            .await
            .unwrap();
        let receipt: Uuid = target
            .split_once("#authorization=")
            .unwrap()
            .1
            .parse()
            .unwrap();
        assert!(
            manager
                .receive_authorization("calendar", callback())
                .await
                .is_err()
        );
        let proof = || AuthorizationFinish {
            browser_key: challenge.browser_key,
            receipt,
        };
        assert!(matches!(
            manager
                .finish_authorization("calendar", other, proof())
                .await,
            Err(AppError::Forbidden)
        ));
        assert!(
            manager
                .finish_authorization(
                    "calendar",
                    owner,
                    AuthorizationFinish {
                        browser_key: Uuid::new_v4(),
                        receipt
                    }
                )
                .await
                .is_err()
        );
        assert!(
            matches!(manager.finish_authorization("calendar", owner, proof()).await, Err(AppError::Conflict(ref reason)) if reason.contains("declined"))
        );
        assert!(
            matches!(manager.finish_authorization("calendar", owner, proof()).await, Err(AppError::Conflict(ref reason)) if reason.contains("already handled"))
        );
        assert_eq!(
            manager.statuses_for(owner, "user").await[0].state,
            "reauthorize"
        );
    }
}
