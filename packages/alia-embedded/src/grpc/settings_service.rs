use std::ffi::OsStr;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use prost::Message;
use tempfile::Builder as TempFileBuilder;
use tonic::{Request, Response, Status};
use uuid::Uuid;

use alia_proto::settings::embedded_settings_server::EmbeddedSettings as EmbeddedSettingsTrait;
use alia_proto::settings::{
    DeleteDirectResponseRequest, DeleteDirectResponseResponse, DirectResponseAudioVariant,
    DirectResponseList, DirectResponseRule, SetVolumeRequest,
    SettingsSnapshot as ProtoSettingsSnapshot, UpdateSettingsRequest, VolumeSettings,
};

use super::auth::require_auth;
use crate::binding::BindingManager;
use crate::module::direct_response_playback::{
    MAX_DIRECT_RESPONSE_WAV_BYTES, read_pcm16_wav_blocking, validate_direct_response_wav,
};
use crate::module::motion::MotionRuntime;
use crate::module::traits::DiscoveryBackend;
use crate::module::volume::{
    AUDIO_VOLUME_STATE_KEY, AudioVolumeConfig, AudioVolumeState, MAX_AUDIO_VOLUME, MIN_AUDIO_VOLUME,
};
use crate::plugin::PluginRegistry;
use crate::settings::{EmbeddedSettingsManager, SettingsSnapshot};
use crate::storage::{DirectResponseAudioRecord, DirectResponseRuleRecord, EmbeddedStore};

const MAX_DIRECT_RESPONSE_VARIANTS: usize = 8;
const MAX_DIRECT_RESPONSE_REQUEST_BYTES: usize = 6 * 1024 * 1024;
const MAX_DIRECT_RESPONSE_SLUG_BYTES: usize = 64;
const MAX_DIRECT_RESPONSE_ACTION_BYTES: usize = 128;
const MAX_DIRECT_RESPONSE_KEYWORDS: usize = 32;
const MAX_DIRECT_RESPONSE_KEYWORD_BYTES: usize = 128;
const MAX_DIRECT_RESPONSE_KEYWORDS_BYTES: usize = 4 * 1024;
const MAX_DIRECT_RESPONSE_WEIGHT: f32 = 1_000.0;

pub struct EmbeddedSettingsService {
    binding: Arc<BindingManager>,
    settings: Arc<EmbeddedSettingsManager>,
    state_store: EmbeddedStore,
    volume: AudioVolumeState,
    discovery: Arc<dyn DiscoveryBackend>,
    plugins: Arc<PluginRegistry>,
    motion: Arc<MotionRuntime>,
}

impl EmbeddedSettingsService {
    pub fn new(
        binding: Arc<BindingManager>,
        settings: Arc<EmbeddedSettingsManager>,
        state_store: EmbeddedStore,
        volume: AudioVolumeState,
        discovery: Arc<dyn DiscoveryBackend>,
        plugins: Arc<PluginRegistry>,
        motion: Arc<MotionRuntime>,
    ) -> Self {
        Self {
            binding,
            settings,
            state_store,
            volume,
            discovery,
            plugins,
            motion,
        }
    }

    async fn refresh_discovery_metadata(&self) {
        let mut metadata = self.binding.status().await.discovery_metadata();
        metadata.attributes.insert(
            "provisioning_mode".to_string(),
            self.settings.provisioning_mode().await.to_string(),
        );
        self.motion.enrich_discovery_metadata(&mut metadata);
        self.plugins.enrich_discovery_metadata(&mut metadata).await;
        if let Err(error) = self.discovery.update_metadata(&metadata).await {
            tracing::warn!(error = %error, "failed to refresh discovery metadata");
        }
    }
}

#[tonic::async_trait]
impl EmbeddedSettingsTrait for EmbeddedSettingsService {
    async fn get_settings(
        &self,
        request: Request<()>,
    ) -> Result<Response<ProtoSettingsSnapshot>, Status> {
        require_auth(&self.binding, &request).await?;
        let snapshot = self.settings.snapshot(false).await;
        build_response(snapshot).map(Response::new)
    }

    async fn update_settings(
        &self,
        request: Request<UpdateSettingsRequest>,
    ) -> Result<Response<ProtoSettingsSnapshot>, Status> {
        require_auth(&self.binding, &request).await?;
        let snapshot = self
            .settings
            .update_from_json(&request.get_ref().settings_json)
            .await
            .map_err(|error| Status::invalid_argument(error.to_string()))?;
        if let Some(volume) = volume_patch_from_settings_json(&request.get_ref().settings_json) {
            let mut next = self.volume.get();
            if let Some(capture_volume) = volume.capture_volume {
                next.capture_volume = capture_volume;
            }
            if let Some(playback_volume) = volume.playback_volume {
                next.playback_volume = playback_volume;
            }
            let next = self.volume.set(next);
            self.state_store
                .save_json(AUDIO_VOLUME_STATE_KEY, &next)
                .await
                .map_err(|error| Status::internal(error.to_string()))?;
        }
        self.refresh_discovery_metadata().await;
        build_response(snapshot).map(Response::new)
    }

    async fn get_volume(&self, request: Request<()>) -> Result<Response<VolumeSettings>, Status> {
        require_auth(&self.binding, &request).await?;
        Ok(Response::new(volume_to_proto(self.volume.get())))
    }

    async fn set_volume(
        &self,
        request: Request<SetVolumeRequest>,
    ) -> Result<Response<VolumeSettings>, Status> {
        require_auth(&self.binding, &request).await?;
        let request = request.into_inner();
        let mut next = self.volume.get();

        if request.set_capture_volume {
            next.capture_volume = request.capture_volume;
        }
        if request.set_playback_volume {
            next.playback_volume = request.playback_volume;
        }

        let next = self.volume.set(next);
        self.state_store
            .save_json(AUDIO_VOLUME_STATE_KEY, &next)
            .await
            .map_err(|error| Status::internal(error.to_string()))?;

        Ok(Response::new(volume_to_proto(next)))
    }

    async fn list_direct_responses(
        &self,
        request: Request<()>,
    ) -> Result<Response<DirectResponseList>, Status> {
        require_auth(&self.binding, &request).await?;
        let rules = self
            .state_store
            .list_direct_responses(true)
            .await
            .map_err(|error| Status::internal(error.to_string()))?
            .into_iter()
            .map(record_to_proto)
            .collect();

        Ok(Response::new(DirectResponseList {
            rules,
            requires_restart: true,
        }))
    }

    async fn upsert_direct_response(
        &self,
        request: Request<DirectResponseRule>,
    ) -> Result<Response<DirectResponseRule>, Status> {
        require_auth(&self.binding, &request).await?;
        let prepared = self.proto_to_record(request.into_inner()).await?;
        let saved = persist_prepared_direct_response(&self.state_store, prepared).await?;
        Ok(Response::new(record_to_proto(saved)))
    }

    async fn delete_direct_response(
        &self,
        request: Request<DeleteDirectResponseRequest>,
    ) -> Result<Response<DeleteDirectResponseResponse>, Status> {
        require_auth(&self.binding, &request).await?;
        let id = request.into_inner().id;
        if id <= 0 {
            return Err(Status::invalid_argument(
                "direct response id must be positive",
            ));
        }

        let success = self
            .state_store
            .delete_direct_response(id)
            .await
            .map_err(|error| Status::internal(error.to_string()))?;
        Ok(Response::new(DeleteDirectResponseResponse {
            success,
            requires_restart: true,
        }))
    }
}

fn volume_to_proto(volume: AudioVolumeConfig) -> VolumeSettings {
    VolumeSettings {
        capture_volume: volume.capture_volume,
        playback_volume: volume.playback_volume,
        min_volume: MIN_AUDIO_VOLUME,
        max_volume: MAX_AUDIO_VOLUME,
    }
}

struct VolumePatch {
    capture_volume: Option<f32>,
    playback_volume: Option<f32>,
}

fn volume_patch_from_settings_json(settings_json: &str) -> Option<VolumePatch> {
    let patch = serde_json::from_str::<serde_json::Value>(settings_json).ok()?;
    let audio = patch.get("audio")?;
    let capture_volume = audio
        .get("capture_volume")
        .and_then(serde_json::Value::as_f64)
        .map(|value| value as f32);
    let playback_volume = audio
        .get("playback_volume")
        .and_then(serde_json::Value::as_f64)
        .map(|value| value as f32);

    (capture_volume.is_some() || playback_volume.is_some()).then_some(VolumePatch {
        capture_volume,
        playback_volume,
    })
}

fn build_response(snapshot: SettingsSnapshot) -> Result<ProtoSettingsSnapshot, Status> {
    let settings_json = serde_json::to_string_pretty(&snapshot.settings)
        .map_err(|error| Status::internal(error.to_string()))?;
    Ok(ProtoSettingsSnapshot {
        settings_json,
        provisioning_mode: snapshot.provisioning_mode,
        requires_restart: snapshot.requires_restart,
        settings_path: snapshot.settings_path,
    })
}

impl EmbeddedSettingsService {
    async fn proto_to_record(
        &self,
        rule: DirectResponseRule,
    ) -> Result<PreparedDirectResponse, Status> {
        let snapshot = self.settings.snapshot(false).await;
        let audio_dir = snapshot.settings.direct_response_defaults.audio_dir;
        proto_to_record(rule, &audio_dir).await
    }
}

struct PreparedDirectResponse {
    record: DirectResponseRuleRecord,
    created_files: Vec<PathBuf>,
}

async fn proto_to_record(
    rule: DirectResponseRule,
    audio_dir: &Path,
) -> Result<PreparedDirectResponse, Status> {
    validate_direct_response_rule(&rule)?;
    let slug = direct_response_slug(&rule);
    let keywords: Vec<String> = rule
        .keywords
        .into_iter()
        .map(|keyword| keyword.trim().to_string())
        .filter(|keyword| !keyword.is_empty())
        .collect();

    let action = (!rule.action.trim().is_empty()).then(|| rule.action.trim().to_string());
    if keywords.is_empty() && action.is_none() && rule.slug.trim().is_empty() {
        return Err(Status::invalid_argument(
            "direct response requires at least one keyword, action, or slug",
        ));
    }
    let mut variants = rule.audio_variants;
    if variants.is_empty() && !rule.audio_path.trim().is_empty() {
        variants.push(DirectResponseAudioVariant {
            audio_path: rule.audio_path,
            weight: 1.0,
            audio_data: Vec::new(),
        });
    }
    let prepared_audio = write_audio_variants(variants, audio_dir, &slug).await?;
    let audio_variants = prepared_audio.records;
    if keywords.is_empty() && action.is_none() && audio_variants.is_empty() {
        cleanup_created_files(&prepared_audio.created_files).await;
        return Err(Status::invalid_argument(
            "direct response requires at least one keyword, action, or audio variant",
        ));
    }

    Ok(PreparedDirectResponse {
        record: DirectResponseRuleRecord {
            id: rule.id,
            slug,
            keywords,
            audio_variants,
            action,
            enabled: rule.enabled,
        },
        created_files: prepared_audio.created_files,
    })
}

async fn persist_prepared_direct_response(
    store: &EmbeddedStore,
    prepared: PreparedDirectResponse,
) -> Result<DirectResponseRuleRecord, Status> {
    match store.upsert_direct_response(&prepared.record).await {
        Ok(saved) => Ok(saved),
        Err(error) => {
            cleanup_created_files(&prepared.created_files).await;
            Err(Status::internal(error.to_string()))
        }
    }
}

fn record_to_proto(record: DirectResponseRuleRecord) -> DirectResponseRule {
    DirectResponseRule {
        id: record.id,
        slug: record.slug,
        keywords: record.keywords,
        audio_path: record
            .audio_variants
            .first()
            .map(|variant| variant.audio_path.clone())
            .unwrap_or_default(),
        action: record.action.unwrap_or_default(),
        enabled: record.enabled,
        audio_variants: record
            .audio_variants
            .into_iter()
            .map(|variant| DirectResponseAudioVariant {
                audio_path: variant.audio_path,
                weight: variant.weight,
                audio_data: Vec::new(),
            })
            .collect(),
    }
}

fn direct_response_slug(rule: &DirectResponseRule) -> String {
    let explicit = sanitize_slug(&rule.slug);
    if !explicit.is_empty() {
        return limit_slug(explicit);
    }

    let action = sanitize_slug(&rule.action);
    if !action.is_empty() {
        return limit_slug(action);
    }

    let slug = rule
        .keywords
        .iter()
        .map(|keyword| sanitize_slug(keyword))
        .find(|slug| !slug.is_empty())
        .unwrap_or_else(|| format!("direct-response-{}", Uuid::new_v4()));
    limit_slug(slug)
}

fn limit_slug(slug: String) -> String {
    slug.chars().take(MAX_DIRECT_RESPONSE_SLUG_BYTES).collect()
}

#[allow(clippy::result_large_err)]
fn validate_direct_response_rule(rule: &DirectResponseRule) -> Result<(), Status> {
    if rule.encoded_len() > MAX_DIRECT_RESPONSE_REQUEST_BYTES {
        return Err(Status::resource_exhausted(format!(
            "direct response request exceeds {} bytes",
            MAX_DIRECT_RESPONSE_REQUEST_BYTES
        )));
    }
    if rule.id < 0 {
        return Err(Status::invalid_argument(
            "direct response id must be zero or positive",
        ));
    }

    let slug = rule.slug.trim();
    if slug.len() > MAX_DIRECT_RESPONSE_SLUG_BYTES {
        return Err(Status::invalid_argument(format!(
            "direct response slug exceeds {} bytes",
            MAX_DIRECT_RESPONSE_SLUG_BYTES
        )));
    }
    if !slug.is_empty()
        && (slug.contains('/')
            || slug.contains('\\')
            || Path::new(slug).is_absolute()
            || Path::new(slug).components().any(|component| {
                matches!(
                    component,
                    std::path::Component::ParentDir
                        | std::path::Component::RootDir
                        | std::path::Component::Prefix(_)
                )
            }))
    {
        return Err(Status::invalid_argument(
            "direct response slug must not contain path components",
        ));
    }

    let action = rule.action.trim();
    if action.len() > MAX_DIRECT_RESPONSE_ACTION_BYTES {
        return Err(Status::invalid_argument(format!(
            "direct response action exceeds {} bytes",
            MAX_DIRECT_RESPONSE_ACTION_BYTES
        )));
    }
    if rule.keywords.len() > MAX_DIRECT_RESPONSE_KEYWORDS {
        return Err(Status::invalid_argument(format!(
            "direct response has more than {} keywords",
            MAX_DIRECT_RESPONSE_KEYWORDS
        )));
    }
    let mut keyword_bytes = 0usize;
    for keyword in &rule.keywords {
        let keyword = keyword.trim();
        if keyword.len() > MAX_DIRECT_RESPONSE_KEYWORD_BYTES {
            return Err(Status::invalid_argument(format!(
                "direct response keyword exceeds {} bytes",
                MAX_DIRECT_RESPONSE_KEYWORD_BYTES
            )));
        }
        keyword_bytes = keyword_bytes
            .checked_add(keyword.len())
            .ok_or_else(|| Status::invalid_argument("direct response keywords are too large"))?;
    }
    if keyword_bytes > MAX_DIRECT_RESPONSE_KEYWORDS_BYTES {
        return Err(Status::invalid_argument(format!(
            "direct response keywords exceed {} total bytes",
            MAX_DIRECT_RESPONSE_KEYWORDS_BYTES
        )));
    }

    let variant_count = if rule.audio_variants.is_empty() && !rule.audio_path.trim().is_empty() {
        1
    } else {
        rule.audio_variants.len()
    };
    if variant_count > MAX_DIRECT_RESPONSE_VARIANTS {
        return Err(Status::invalid_argument(format!(
            "direct response has more than {} audio variants",
            MAX_DIRECT_RESPONSE_VARIANTS
        )));
    }
    for variant in &rule.audio_variants {
        validate_audio_variant(variant)?;
    }

    Ok(())
}

#[allow(clippy::result_large_err)]
fn validate_audio_variant(variant: &DirectResponseAudioVariant) -> Result<(), Status> {
    if !variant.weight.is_finite()
        || variant.weight <= 0.0
        || variant.weight > MAX_DIRECT_RESPONSE_WEIGHT
    {
        return Err(Status::invalid_argument(format!(
            "direct response audio weight must be finite and between 0 and {}",
            MAX_DIRECT_RESPONSE_WEIGHT
        )));
    }
    if variant.audio_data.len() > MAX_DIRECT_RESPONSE_WAV_BYTES {
        return Err(Status::resource_exhausted(format!(
            "direct response WAV exceeds {} bytes",
            MAX_DIRECT_RESPONSE_WAV_BYTES
        )));
    }
    if variant.audio_data.is_empty() && variant.audio_path.trim().is_empty() {
        return Err(Status::invalid_argument(
            "direct response audio variant requires audio_data or audio_path",
        ));
    }
    if !variant.audio_data.is_empty() {
        validate_direct_response_wav(&variant.audio_data)
            .map_err(|error| Status::invalid_argument(error.to_string()))?;
    }
    Ok(())
}

fn sanitize_slug(input: &str) -> String {
    input
        .trim()
        .chars()
        .flat_map(char::to_lowercase)
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
                ch
            } else {
                '-'
            }
        })
        .collect::<String>()
        .split('-')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-")
}

async fn write_audio_variants(
    variants: Vec<DirectResponseAudioVariant>,
    audio_root: &Path,
    slug: &str,
) -> Result<PreparedAudioVariants, Status> {
    let mut records = Vec::new();
    let mut created_files = Vec::new();

    for variant in variants {
        let uploaded = !variant.audio_data.is_empty();
        let result = if !uploaded {
            let requested = variant.audio_path.trim();
            resolve_managed_audio_reference(audio_root, requested).await
        } else {
            write_uploaded_audio(audio_root, slug, variant.audio_data).await
        };

        let audio_path = match result {
            Ok(path) => path,
            Err(status) => {
                cleanup_created_files(&created_files).await;
                return Err(status);
            }
        };
        if uploaded {
            created_files.push(audio_path.clone());
        }
        records.push(DirectResponseAudioRecord {
            audio_path: audio_path.display().to_string(),
            weight: variant.weight,
        });
    }

    Ok(PreparedAudioVariants {
        records,
        created_files,
    })
}

struct PreparedAudioVariants {
    records: Vec<DirectResponseAudioRecord>,
    created_files: Vec<PathBuf>,
}

async fn write_uploaded_audio(
    audio_root: &Path,
    slug: &str,
    audio_data: Vec<u8>,
) -> Result<PathBuf, Status> {
    let audio_root = audio_root.to_path_buf();
    let slug = slug.to_string();
    tokio::task::spawn_blocking(move || {
        write_uploaded_audio_blocking(&audio_root, &slug, &audio_data)
    })
    .await
    .map_err(|error| Status::internal(format!("joining direct response writer: {error}")))?
    .map_err(|error| Status::internal(error.to_string()))
}

fn write_uploaded_audio_blocking(
    audio_root: &Path,
    slug: &str,
    audio_data: &[u8],
) -> anyhow::Result<PathBuf> {
    validate_direct_response_wav(audio_data)?;
    let root = absolute_path(audio_root)?;
    ensure_non_symlink_directory(&root, true)?;
    let root_canonical = std::fs::canonicalize(&root)?;

    let variant_dir = root.join(slug);
    ensure_non_symlink_directory(&variant_dir, false)?;
    let variant_dir_canonical = std::fs::canonicalize(&variant_dir)?;
    if !variant_dir_canonical.starts_with(&root_canonical) {
        anyhow::bail!(
            "direct response audio directory escapes the managed root: {}",
            variant_dir.display()
        );
    }

    let temp_id = Uuid::new_v4();
    let mut temp = TempFileBuilder::new()
        .prefix(&format!(".upload-{temp_id}-"))
        .suffix(".tmp")
        .tempfile_in(&variant_dir_canonical)?;
    temp.write_all(audio_data)?;
    temp.as_file().sync_all()?;

    loop {
        let target = variant_dir_canonical.join(format!("{}.wav", Uuid::new_v4()));
        match temp.persist_noclobber(&target) {
            Ok(_) => return Ok(target),
            Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => {
                temp = error.file;
            }
            Err(error) => return Err(error.error.into()),
        }
    }
}

async fn resolve_managed_audio_reference(
    audio_root: &Path,
    requested: &str,
) -> Result<PathBuf, Status> {
    let audio_root = audio_root.to_path_buf();
    let requested = requested.to_string();
    tokio::task::spawn_blocking(move || {
        resolve_managed_audio_reference_blocking(&audio_root, &requested)
    })
    .await
    .map_err(|error| Status::internal(format!("joining direct response validator: {error}")))?
    .map_err(|error| Status::invalid_argument(error.to_string()))
}

fn resolve_managed_audio_reference_blocking(
    audio_root: &Path,
    requested: &str,
) -> anyhow::Result<PathBuf> {
    let requested = requested.trim();
    if requested.is_empty() || requested.contains('\\') {
        anyhow::bail!("direct response audio_path must identify a managed WAV file");
    }
    let requested_path = Path::new(requested);
    if requested_path
        .components()
        .any(|component| matches!(component, std::path::Component::ParentDir))
    {
        anyhow::bail!("direct response audio_path must not contain '..'");
    }

    let root = absolute_path(audio_root)?;
    ensure_existing_non_symlink_directory(&root)?;
    let root_canonical = std::fs::canonicalize(&root)?;
    let cwd = std::env::current_dir()?;
    let direct_absolute = if requested_path.is_absolute() {
        requested_path.to_path_buf()
    } else {
        cwd.join(requested_path)
    };
    let candidate =
        if direct_absolute.starts_with(&root) || direct_absolute.starts_with(&root_canonical) {
            direct_absolute
        } else {
            if requested_path.is_absolute() {
                anyhow::bail!(
                    "direct response audio_path is outside the managed root: {}",
                    requested_path.display()
                );
            }
            root.join(requested_path)
        };

    let walk_root = if candidate.starts_with(&root) {
        &root
    } else if candidate.starts_with(&root_canonical) {
        &root_canonical
    } else {
        anyhow::bail!(
            "direct response audio_path is outside the managed root: {}",
            candidate.display()
        );
    };
    let relative = candidate
        .strip_prefix(walk_root)
        .map_err(|_| anyhow::anyhow!("direct response audio_path escapes the managed root"))?;
    let mut current = walk_root.clone();
    for component in relative.components() {
        match component {
            std::path::Component::CurDir => continue,
            std::path::Component::Normal(part) => current.push(part),
            _ => anyhow::bail!("direct response audio_path contains an invalid path component"),
        }
        let metadata = std::fs::symlink_metadata(&current)?;
        if metadata.file_type().is_symlink() {
            anyhow::bail!(
                "direct response audio_path must not contain symlinks: {}",
                current.display()
            );
        }
    }

    let metadata = std::fs::symlink_metadata(&candidate)?;
    if metadata.file_type().is_symlink() || !metadata.file_type().is_file() {
        anyhow::bail!(
            "direct response audio_path must be a regular, non-symlink file: {}",
            candidate.display()
        );
    }
    let is_wav = candidate
        .extension()
        .and_then(OsStr::to_str)
        .is_some_and(|extension| extension.eq_ignore_ascii_case("wav"));
    if !is_wav {
        anyhow::bail!("direct response audio_path must use a .wav extension");
    }

    let candidate_canonical = std::fs::canonicalize(&candidate)?;
    if !candidate_canonical.starts_with(&root_canonical) {
        anyhow::bail!("direct response audio_path escapes the managed root");
    }
    read_pcm16_wav_blocking(&candidate_canonical)?;
    Ok(candidate_canonical)
}

fn absolute_path(path: &Path) -> anyhow::Result<PathBuf> {
    if path.is_absolute() {
        Ok(path.to_path_buf())
    } else {
        Ok(std::env::current_dir()?.join(path))
    }
}

fn ensure_non_symlink_directory(path: &Path, recursive: bool) -> anyhow::Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) => {
            if metadata.file_type().is_symlink() || !metadata.file_type().is_dir() {
                anyhow::bail!(
                    "managed direct response path must be a non-symlink directory: {}",
                    path.display()
                );
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            if recursive {
                std::fs::create_dir_all(path)?;
            } else {
                std::fs::create_dir(path)?;
            }
            let metadata = std::fs::symlink_metadata(path)?;
            if metadata.file_type().is_symlink() || !metadata.file_type().is_dir() {
                anyhow::bail!(
                    "managed direct response path must be a non-symlink directory: {}",
                    path.display()
                );
            }
        }
        Err(error) => return Err(error.into()),
    }
    Ok(())
}

fn ensure_existing_non_symlink_directory(path: &Path) -> anyhow::Result<()> {
    let metadata = std::fs::symlink_metadata(path)?;
    if metadata.file_type().is_symlink() || !metadata.file_type().is_dir() {
        anyhow::bail!(
            "managed direct response path must be an existing non-symlink directory: {}",
            path.display()
        );
    }
    Ok(())
}

async fn cleanup_created_files(paths: &[PathBuf]) {
    for path in paths {
        if let Err(error) = tokio::fs::remove_file(path).await
            && error.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(
                path = %path.display(),
                error = %error,
                "failed to clean up direct response audio after rejected update"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tonic::Code;

    fn test_wav(samples: &[i16], sample_rate: u32, channels: u16) -> Vec<u8> {
        let data_len = samples.len() * 2;
        let block_align = channels * 2;
        let mut wav = Vec::with_capacity(44 + data_len);
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + data_len as u32).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&channels.to_le_bytes());
        wav.extend_from_slice(&sample_rate.to_le_bytes());
        wav.extend_from_slice(&(sample_rate * u32::from(block_align)).to_le_bytes());
        wav.extend_from_slice(&block_align.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&(data_len as u32).to_le_bytes());
        for sample in samples {
            wav.extend_from_slice(&sample.to_le_bytes());
        }
        wav
    }

    fn upload_rule(slug: &str, audio_path: &str, audio_data: Vec<u8>) -> DirectResponseRule {
        DirectResponseRule {
            id: 0,
            slug: slug.to_string(),
            keywords: vec!["hello".to_string()],
            audio_path: String::new(),
            action: String::new(),
            enabled: true,
            audio_variants: vec![DirectResponseAudioVariant {
                audio_path: audio_path.to_string(),
                weight: 1.0,
                audio_data,
            }],
        }
    }

    #[tokio::test]
    async fn uploaded_audio_ignores_client_target_and_uses_managed_uuid_path() {
        let dir = tempfile::tempdir().unwrap();
        let audio_root = dir.path().join("managed");
        let outside = dir.path().join("outside.wav");
        let prepared = proto_to_record(
            upload_rule(
                "hello",
                outside.to_str().unwrap(),
                test_wav(&[1, -2], 16_000, 1),
            ),
            &audio_root,
        )
        .await
        .unwrap();

        assert!(!outside.exists());
        assert_eq!(prepared.created_files.len(), 1);
        let uploaded = &prepared.created_files[0];
        assert!(uploaded.starts_with(std::fs::canonicalize(audio_root.join("hello")).unwrap()));
        assert_eq!(uploaded.extension().and_then(OsStr::to_str), Some("wav"));
        let stem = uploaded.file_stem().and_then(OsStr::to_str).unwrap();
        Uuid::parse_str(stem).unwrap();
        read_pcm16_wav_blocking(uploaded).unwrap();

        let referenced = proto_to_record(
            upload_rule("hello", uploaded.to_str().unwrap(), Vec::new()),
            &audio_root,
        )
        .await
        .unwrap();
        assert!(referenced.created_files.is_empty());
        assert_eq!(
            referenced.record.audio_variants[0].audio_path,
            uploaded.display().to_string()
        );
    }

    #[tokio::test]
    async fn managed_audio_reference_rejects_traversal_and_outside_absolute_paths() {
        let dir = tempfile::tempdir().unwrap();
        let audio_root = dir.path().join("managed");
        std::fs::create_dir(&audio_root).unwrap();
        let outside = dir.path().join("outside.wav");
        std::fs::write(&outside, test_wav(&[1], 16_000, 1)).unwrap();

        for requested in ["../outside.wav", outside.to_str().unwrap()] {
            let error = proto_to_record(upload_rule("hello", requested, Vec::new()), &audio_root)
                .await
                .err()
                .unwrap();
            assert_eq!(error.code(), Code::InvalidArgument);
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn managed_audio_rejects_symlink_parent_and_reference() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().unwrap();
        let audio_root = dir.path().join("managed");
        let outside_dir = dir.path().join("outside");
        std::fs::create_dir(&audio_root).unwrap();
        std::fs::create_dir(&outside_dir).unwrap();
        let outside_wav = outside_dir.join("outside.wav");
        std::fs::write(&outside_wav, test_wav(&[1], 16_000, 1)).unwrap();
        symlink(&outside_dir, audio_root.join("linked")).unwrap();

        let reference_error = proto_to_record(
            upload_rule("hello", "linked/outside.wav", Vec::new()),
            &audio_root,
        )
        .await
        .err()
        .unwrap();
        assert_eq!(reference_error.code(), Code::InvalidArgument);

        symlink(&outside_dir, audio_root.join("upload")).unwrap();
        let upload_error = proto_to_record(
            upload_rule("upload", "ignored.wav", test_wav(&[1], 16_000, 1)),
            &audio_root,
        )
        .await
        .err()
        .unwrap();
        assert_eq!(upload_error.code(), Code::Internal);
        assert_eq!(std::fs::read_dir(&outside_dir).unwrap().count(), 1);
    }

    #[tokio::test]
    async fn direct_response_rejects_invalid_format_size_weight_and_variant_count() {
        let dir = tempfile::tempdir().unwrap();
        let audio_root = dir.path().join("managed");

        let invalid = proto_to_record(
            upload_rule("invalid", "ignored.wav", b"not a wav".to_vec()),
            &audio_root,
        )
        .await
        .err()
        .unwrap();
        assert_eq!(invalid.code(), Code::InvalidArgument);

        let oversized = proto_to_record(
            upload_rule(
                "large",
                "ignored.wav",
                vec![0; MAX_DIRECT_RESPONSE_WAV_BYTES + 1],
            ),
            &audio_root,
        )
        .await
        .err()
        .unwrap();
        assert_eq!(oversized.code(), Code::ResourceExhausted);

        let mut invalid_weight = upload_rule("weight", "ignored.wav", test_wav(&[1], 16_000, 1));
        invalid_weight.audio_variants[0].weight = f32::NAN;
        let weight_error = proto_to_record(invalid_weight, &audio_root)
            .await
            .err()
            .unwrap();
        assert_eq!(weight_error.code(), Code::InvalidArgument);

        let mut too_many = upload_rule("variants", "unused.wav", Vec::new());
        too_many.audio_variants = (0..=MAX_DIRECT_RESPONSE_VARIANTS)
            .map(|index| DirectResponseAudioVariant {
                audio_path: format!("{index}.wav"),
                weight: 1.0,
                audio_data: Vec::new(),
            })
            .collect();
        let variants_error = proto_to_record(too_many, &audio_root).await.err().unwrap();
        assert_eq!(variants_error.code(), Code::InvalidArgument);
    }

    #[tokio::test]
    async fn database_failure_removes_newly_uploaded_audio() {
        let dir = tempfile::tempdir().unwrap();
        let audio_root = dir.path().join("managed");
        let store = EmbeddedStore::open(dir.path().join("state.sqlite3"))
            .await
            .unwrap();
        store
            .upsert_direct_response(&DirectResponseRuleRecord {
                id: 0,
                slug: "duplicate".to_string(),
                keywords: vec!["existing".to_string()],
                audio_variants: Vec::new(),
                action: Some("existing".to_string()),
                enabled: true,
            })
            .await
            .unwrap();

        let prepared = proto_to_record(
            upload_rule("duplicate", "ignored.wav", test_wav(&[1], 16_000, 1)),
            &audio_root,
        )
        .await
        .unwrap();
        let uploaded = prepared.created_files[0].clone();
        assert!(uploaded.is_file());

        let error = persist_prepared_direct_response(&store, prepared)
            .await
            .unwrap_err();
        assert_eq!(error.code(), Code::Internal);
        assert!(!uploaded.exists());
        assert_eq!(
            std::fs::read_dir(uploaded.parent().unwrap())
                .unwrap()
                .count(),
            0
        );
    }
}
