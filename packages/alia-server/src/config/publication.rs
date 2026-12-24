//! One recoverable publication of a server base file and its existing fragment layout.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{DeploymentConfig, ServerConfig};
use crate::deployment::{GraphDraft, GraphPublication, PublishError};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileSnapshot {
    digest: String,
    length: u64,
    device: Option<u64>,
    inode: Option<u64>,
    mode: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FragmentFile {
    relative: PathBuf,
    snapshot: FileSnapshot,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Fragments {
    present: bool,
    directories: Vec<PathBuf>,
    files: Vec<FragmentFile>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Descriptor {
    version: u32,
    target: String,
    candidate: String,
    request_digest: String,
    replace: bool,
    original: Option<FileSnapshot>,
    prepared: FileSnapshot,
    fragments: Fragments,
}

/// Publication may already be visible. Only retry this recorded operation.
#[derive(Clone, Debug)]
pub(crate) struct PendingPublication {
    pub target: PathBuf,
    destination: PathBuf,
    descriptor: Descriptor,
    reason: String,
}

impl std::fmt::Display for PendingPublication {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "configuration publication requires recovery for {}: {}; files are retained and durability is unknown (unconfirmed)",
            self.target.display(),
            self.reason
        )
    }
}
impl std::error::Error for PendingPublication {}

impl PendingPublication {
    pub(crate) fn matches_request(
        &self,
        target: &Path,
        content: &str,
        replace: bool,
        fragments: Option<&[(&str, &str)]>,
    ) -> bool {
        destination(target).is_ok_and(|path| path == self.destination)
            && request_digest(content, replace, fragments) == self.descriptor.request_digest
    }

    pub(crate) fn retry(&self) -> Result<PathBuf> {
        let _guard = writer_lock(&self.destination).map_err(|error| self.with_error(error))?;
        self.retry_locked()
    }

    fn retry_locked(&self) -> Result<PathBuf> {
        complete(&self.destination, &self.descriptor, false)
            .map_err(|error| self.with_error(error))?;
        Ok(self.target.clone())
    }

    fn with_error(&self, error: anyhow::Error) -> anyhow::Error {
        Self {
            reason: format!("{error:#}"),
            ..self.clone()
        }
        .into()
    }
}

pub(crate) fn has_pending(target: &Path) -> bool {
    let Ok(destination) = destination(target) else {
        return true;
    };
    match fs::symlink_metadata(marker_path(&destination)) {
        Ok(_) => true,
        Err(error) => error.kind() != std::io::ErrorKind::NotFound,
    }
}

/// Ordinary loads do no synchronization. Only a recorded intent invokes recovery.
pub(crate) fn recover(target: &Path) -> Result<()> {
    let destination = destination(target)?;
    let marker = marker_path(&destination);
    if !entry_exists(&marker)? {
        return Ok(());
    }
    let _guard = writer_lock(&destination)?;
    recover_locked(&destination)
}

fn recover_locked(destination: &Path) -> Result<()> {
    if !entry_exists(&marker_path(destination))? {
        return Ok(());
    }
    let descriptor = read_descriptor(destination)?;
    let pending = PendingPublication {
        target: destination.to_path_buf(),
        destination: destination.to_path_buf(),
        descriptor,
        reason: String::new(),
    };
    pending.retry_locked().map(|_| ())
}

// The base inode changes on rename. Its parent is stable across publication,
// retries, recovery and symlink aliases. Use the same lock for all four.
fn writer_lock(destination: &Path) -> Result<File> {
    let directory = File::open(parent(destination))?;
    directory
        .lock()
        .context("locking the configuration directory")?;
    Ok(directory)
}

/// Publish a complete successor of the expected durable version. A retry of
/// identical content is idempotent, even if the caller lost the first reply.
pub fn commit_deployment(path: &Path, expected: u64, candidate: &DeploymentConfig) -> Result<()> {
    ensure!(
        candidate.publication.is_none(),
        "graphs require a preview and deployment manager"
    );
    commit_version(path, expected, candidate, None)
}

pub(crate) fn commit_bound(
    path: &Path,
    expected: u64,
    candidate: &DeploymentConfig,
    current: &DeploymentConfig,
    draft: Option<&GraphDraft>,
) -> Result<()> {
    commit_version(path, expected, candidate, Some((current, draft)))
}

fn commit_version(
    path: &Path,
    expected: u64,
    candidate: &DeploymentConfig,
    basis: Option<(&DeploymentConfig, Option<&GraphDraft>)>,
) -> Result<()> {
    candidate.validate()?;
    ensure!(
        expected.checked_add(1) == Some(candidate.version),
        "deployment.version must increment by one"
    );
    let target = destination(path)?;
    let _guard = writer_lock(&target)?;
    recover_locked(&target)?;

    let original = fs::read_to_string(&target)?;
    let current = ServerConfig::load_candidate(&target, &original)?;
    // Graph publications require exactly one winner, even for identical
    // previews submitted to two independent processes. Only P0 supports retries.
    if current.deployment == *candidate && !matches!(basis, Some((_, Some(_)))) {
        return Ok(());
    }
    if let Some((active, draft)) = basis {
        if active != &current.deployment {
            return Err(PublishError::Conflict.into());
        }
        if let Some(draft) = draft {
            check_draft_locked(&target, active, draft)?;
        }
    } else {
        ensure!(
            current.deployment.publication.is_none(),
            "published graphs require the deployment manager"
        );
    }
    ensure!(
        current.deployment.version == expected,
        "deployment.version conflict: expected {expected}, found {}",
        current.deployment.version
    );
    let mut document = original.parse::<toml_edit::DocumentMut>()?;
    let deployment = toml::to_string(candidate)?.parse::<toml_edit::DocumentMut>()?;
    document["deployment"] = toml_edit::Item::Table(deployment.into_table());
    let next = document.to_string();
    ensure!(
        ServerConfig::load_candidate(&target, &next)?.deployment == *candidate,
        "deployment cannot round-trip through the base file"
    );
    save_locked(&target, &next, true, None).map(|_| ())
}

// The draft has no runtime authority. Atomic rename protects an incomplete
// edit without rewriting the deployment or advancing its generation. A
// publication consumes it by advancing the revision in the *same* base-file
// record as the plan. An interrupted publish therefore has only two states.
fn draft_file(target: &Path) -> Result<PathBuf> {
    Ok(parent(target).join(format!(".{}.graph-draft.json", filename(target)?)))
}

fn read_draft(target: &Path) -> Result<Option<GraphDraft>> {
    let path = draft_file(target)?;
    if !entry_exists(&path)? {
        return Ok(None);
    }
    let metadata = fs::symlink_metadata(&path)?;
    ensure!(
        metadata.is_file() && metadata.len() <= 1024 * 1024,
        "invalid graph draft file"
    );
    let draft: GraphDraft = serde_json::from_slice(&fs::read(path)?)?;
    ensure!(
        crate::graph::validate_draft(&draft.graph, &draft.layout).is_ok(),
        "invalid graph draft"
    );
    Ok(Some(draft))
}

pub(crate) fn graph_draft(path: &Path, graphs: &GraphPublication) -> Result<GraphDraft> {
    if path.as_os_str().is_empty() {
        return Ok(graphs.draft());
    }
    Ok(read_draft(&destination(path)?)?
        .filter(|d| d.revision > graphs.revision)
        .unwrap_or_else(|| graphs.draft()))
}

fn check_draft_locked(
    target: &Path,
    active: &DeploymentConfig,
    expected: &GraphDraft,
) -> Result<()> {
    let consumed = active.publication.as_ref().map_or(0, |p| p.revision);
    let stored = read_draft(target)?.filter(|d| d.revision > consumed);
    if stored
        .as_ref()
        .map_or(expected.revision != consumed, |d| d != expected)
    {
        return Err(PublishError::Conflict.into());
    }
    Ok(())
}

pub(crate) fn save_graph_draft(
    path: &Path,
    active: &DeploymentConfig,
    draft: &GraphDraft,
    next: &GraphDraft,
) -> Result<()> {
    ensure!(
        draft.revision.checked_add(1) == Some(next.revision) && next.revision < i64::MAX as u64,
        "graph draft revision out of bounds"
    );
    let target = destination(path)?;
    let _guard = writer_lock(&target)?;
    recover_locked(&target)?;
    let current = ServerConfig::load_candidate(&target, &fs::read_to_string(&target)?)?;
    if &current.deployment != active {
        return Err(PublishError::Conflict.into());
    }
    check_draft_locked(&target, active, draft)?;
    let mut file = tempfile::NamedTempFile::new_in(parent(&target))?;
    serde_json::to_writer(&mut file, next)?;
    file.as_file().sync_all()?;
    file.persist(draft_file(&target)?)?;
    sync_ancestors(&target)
}

pub(crate) fn save(
    target: &Path,
    content: &str,
    replace: bool,
    fragments: Option<&[(&str, &str)]>,
) -> Result<PathBuf> {
    let initial_destination = destination(target)?;
    // A malformed first-install request must not create directories. Check
    // transport features and credentials before creating a recoverable intent.
    let was_pending = has_pending(&initial_destination);
    if !was_pending {
        let config = validate_input(&initial_destination, content, fragments)?;
        crate::deployment::preflight(&config)?;
    }
    if !parent(&initial_destination).exists() {
        fs::create_dir_all(parent(&initial_destination))?;
    }
    let _guard = writer_lock(&initial_destination)?;
    if was_pending && !has_pending(&initial_destination) {
        anyhow::bail!("pending configuration was recovered concurrently, recheck the target");
    }
    // Local setup can never replace a deployed model outside the version gate.
    if replace && initial_destination.exists() && !has_pending(&initial_destination) {
        let proposed = ServerConfig::load_candidate(&initial_destination, content)?;
        let current = ServerConfig::load_candidate(
            &initial_destination,
            &fs::read_to_string(&initial_destination)?,
        )?;
        ensure!(
            current.deployment == proposed.deployment,
            "deployment already exists, use an authorized deployment update"
        );
    }
    save_locked(target, content, replace, fragments)
}

fn save_locked(
    target: &Path,
    content: &str,
    replace: bool,
    fragments: Option<&[(&str, &str)]>,
) -> Result<PathBuf> {
    let initial_destination = destination(target)?;
    if entry_exists(&marker_path(&initial_destination))? {
        let descriptor = read_descriptor(&initial_destination)?;
        let pending = PendingPublication {
            target: target.to_path_buf(),
            destination: initial_destination,
            descriptor,
            reason: String::new(),
        };
        if !pending.matches_request(target, content, replace, fragments) {
            return Err(pending.with_error(anyhow::anyhow!(
                "a different configuration publication is pending recovery"
            )));
        }
        return pending.retry_locked();
    }
    ensure!(
        replace || !entry_exists(&initial_destination)?,
        "configuration already exists: {}",
        target.display()
    );
    let fragment_dir = initial_destination.with_extension("d");
    if fragments.is_some() {
        ensure!(
            !replace,
            "example fragments require first-install publication"
        );
        ensure!(
            !entry_exists(&fragment_dir)?,
            "configuration fragments already exist: {}",
            fragment_dir.display()
        );
    }
    validate_input(&initial_destination, content, fragments)?;

    let destination = destination(target)?;
    let fragment_dir = destination.with_extension("d");
    let candidate = parent(&destination).join(format!(".alia-setup-{}.tmp", uuid::Uuid::new_v4()));
    let mut owns_fragments = false;
    let preparation = (|| {
        if let Some(fragments) = fragments {
            fs::create_dir(&fragment_dir).context("create new configuration fragment tree")?;
            owns_fragments = true;
            for (name, value) in fragments {
                let path = fragment_dir.join(name);
                fs::create_dir_all(parent(&path))?;
                let mut file = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&path)?;
                file.write_all(value.as_bytes())?;
                sync_file(&destination, &path, &file)?;
            }
        }
        let mut file = private_file(&candidate)?;
        file.write_all(content.as_bytes())?;
        sync_file(&destination, &candidate, &file)?;
        let prepared = snapshot(&candidate)?.context("configuration candidate disappeared")?;
        let manifest = fragment_snapshot(&destination)?;
        sync_fragments(&destination, &manifest)?;
        sync_ancestors(&destination)?;
        // Validate the actual layout as well as the in-memory CLI template.
        ServerConfig::load_candidate(&destination, content)?;
        Ok(Descriptor {
            version: 1,
            target: filename(&destination)?.to_string(),
            candidate: filename(&candidate)?.to_string(),
            request_digest: request_digest(content, replace, fragments),
            replace,
            original: snapshot(&destination)?,
            prepared,
            fragments: manifest,
        })
    })();
    let descriptor = match preparation {
        Ok(descriptor) => descriptor,
        Err(error) => {
            cleanup_preparation(&candidate, owns_fragments.then_some(fragment_dir.as_path()));
            return Err(error);
        }
    };
    let pending = PendingPublication {
        target: target.to_path_buf(),
        destination: destination.clone(),
        descriptor: descriptor.clone(),
        reason: String::new(),
    };
    let marker = marker_path(&destination);
    let marker_temporary = intent_temporary(&destination, &descriptor);
    let mut marker_published = false;
    let install = (|| -> Result<()> {
        let mut file = private_file(&marker_temporary)?;
        file.write_all(&serde_json::to_vec(&descriptor)?)?;
        sync_file(&destination, &marker_temporary, &file)?;
        fs::hard_link(&marker_temporary, &marker)
            .context("exclusively publish configuration recovery record")?;
        marker_published = true;
        fs::remove_file(&marker_temporary)?;
        sync_ancestors(&destination)?;
        checkpoint(&destination, Stage::MarkerDurable, &marker)?;
        Ok(())
    })();
    if let Err(error) = install {
        let _ = fs::remove_file(&marker_temporary);
        if marker_published {
            return Err(pending.with_error(error));
        }
        cleanup_preparation(&candidate, owns_fragments.then_some(fragment_dir.as_path()));
        return Err(error);
    }
    complete(&destination, &descriptor, true).map_err(|error| pending.with_error(error))?;
    Ok(target.to_path_buf())
}

fn validate_input(
    destination: &Path,
    content: &str,
    fragments: Option<&[(&str, &str)]>,
) -> Result<ServerConfig> {
    if let Some(fragments) = fragments {
        let mut value = super::parse_toml(content)?;
        let mut fragments = fragments.to_vec();
        fragments.sort_by_key(|(name, _)| *name);
        for (name, content) in fragments {
            ensure!(
                safe_relative(Path::new(name)),
                "invalid example fragment path"
            );
            let fragment: toml::Value = super::parse_toml(content)?;
            ensure!(
                fragment.get("deployment").is_none(),
                "deployment cannot be set in fragment {name}"
            );
            super::merge_toml_values(&mut value, fragment);
        }
        ServerConfig::from_merged_content(destination, &toml::to_string(&value)?)
    } else {
        ServerConfig::load_candidate(destination, content)
    }
}

fn complete(destination: &Path, descriptor: &Descriptor, prepared: bool) -> Result<()> {
    validate_descriptor(destination, descriptor)?;
    let marker = marker_path(destination);
    let marker_exists = entry_exists(&marker)?;
    if marker_exists {
        ensure!(
            &read_descriptor(destination)? == descriptor,
            "configuration recovery record changed"
        );
    }
    ensure!(
        fragment_snapshot(destination)? == descriptor.fragments,
        "configuration fragments changed; pending publication retained"
    );
    let current = snapshot(destination)?;
    let already_published = current.as_ref() == Some(&descriptor.prepared);
    let candidate = parent(destination).join(&descriptor.candidate);
    if !already_published {
        ensure!(
            marker_exists,
            "configuration recovery record is missing before publication"
        );
        ensure!(
            current == descriptor.original,
            "configuration target changed; pending publication retained"
        );
        ensure!(
            fs::symlink_metadata(&candidate)?.file_type().is_file(),
            "configuration candidate must remain a regular file"
        );
        ensure!(
            snapshot(&candidate)?.as_ref() == Some(&descriptor.prepared),
            "configuration candidate changed or disappeared; pending publication retained"
        );
    }
    let content_path = if already_published {
        destination
    } else {
        &candidate
    };
    let content = fs::read_to_string(content_path)?;
    ServerConfig::load_candidate(destination, &content)?;
    if !prepared {
        sync_file(destination, content_path, &File::open(content_path)?)?;
        sync_fragments(destination, &descriptor.fragments)?;
        if marker_exists {
            sync_file(destination, &marker, &File::open(&marker)?)?;
        }
        sync_ancestors(destination)?;
    }
    if !already_published {
        if descriptor.replace {
            fs::rename(&candidate, destination)?;
        } else {
            fs::hard_link(&candidate, destination)?;
        }
        checkpoint(destination, Stage::Published, destination)?;
    }
    ensure!(
        snapshot(destination)?.as_ref() == Some(&descriptor.prepared),
        "published configuration changed; recovery retained"
    );
    ensure!(
        fragment_snapshot(destination)? == descriptor.fragments,
        "configuration fragments changed during publication"
    );
    sync_file(destination, destination, &File::open(destination)?)?;
    sync_ancestors(destination)?;

    // No deletion until the base and its dependencies have confirmed durability.
    if entry_exists(&candidate)? {
        ensure!(
            snapshot(&candidate)?.as_ref() == Some(&descriptor.prepared),
            "configuration candidate changed; refusing cleanup"
        );
        fs::remove_file(&candidate)?;
    }
    let temporary = intent_temporary(destination, descriptor);
    if entry_exists(&temporary)? {
        ensure!(
            fs::symlink_metadata(&temporary)?.file_type().is_file()
                && fs::read(&temporary)? == serde_json::to_vec(descriptor)?,
            "configuration recovery temporary record changed; refusing cleanup"
        );
        fs::remove_file(&temporary)?;
    }
    if marker_exists {
        ensure!(
            &read_descriptor(destination)? == descriptor,
            "configuration recovery record changed before cleanup"
        );
        fs::remove_file(&marker)?;
        checkpoint(destination, Stage::MarkerRemoved, &marker)?;
    }
    sync_ancestors(destination)
}

fn read_descriptor(destination: &Path) -> Result<Descriptor> {
    let marker = marker_path(destination);
    ensure!(
        fs::symlink_metadata(&marker)?.file_type().is_file(),
        "configuration recovery record must be a regular file"
    );
    let bytes = fs::read(&marker).context("read configuration recovery record")?;
    let descriptor: Descriptor = serde_json::from_slice(&bytes)
        .context("invalid configuration recovery record; manual recovery required")?;
    validate_descriptor(destination, &descriptor)?;
    Ok(descriptor)
}

fn validate_descriptor(destination: &Path, descriptor: &Descriptor) -> Result<()> {
    ensure!(
        descriptor.version == 1 && descriptor.target == filename(destination)?,
        "configuration recovery target or version mismatch"
    );
    let candidate = descriptor
        .candidate
        .strip_prefix(".alia-setup-")
        .and_then(|name| name.strip_suffix(".tmp"));
    ensure!(
        candidate.is_some_and(|value| uuid::Uuid::parse_str(value).is_ok()),
        "invalid configuration recovery candidate name"
    );
    ensure!(
        Path::new(&descriptor.candidate)
            .file_name()
            .and_then(|name| name.to_str())
            == Some(&descriptor.candidate),
        "configuration recovery candidate is not adjacent"
    );
    let fragment_name = destination
        .with_extension("d")
        .file_name()
        .context("configuration fragment name")?
        .to_owned();
    for relative in descriptor
        .fragments
        .directories
        .iter()
        .chain(descriptor.fragments.files.iter().map(|file| &file.relative))
    {
        ensure!(
            safe_relative(relative)
                && relative.components().next() == Some(Component::Normal(&fragment_name)),
            "invalid configuration fragment recovery path"
        );
    }
    Ok(())
}

fn fragment_snapshot(destination: &Path) -> Result<Fragments> {
    let root = destination.with_extension("d");
    let mut directories = Vec::new();
    if root.exists() {
        collect_directories(
            &root,
            parent(destination),
            &mut directories,
            &mut std::collections::HashSet::new(),
        )?;
    }
    directories.sort();
    let files = super::config_fragments(destination)?
        .into_iter()
        .map(|path| {
            Ok(FragmentFile {
                relative: path.strip_prefix(parent(destination))?.to_path_buf(),
                snapshot: snapshot(&path)?.context("configuration fragment disappeared")?,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(Fragments {
        present: root.exists(),
        directories,
        files,
    })
}

fn collect_directories(
    path: &Path,
    root: &Path,
    directories: &mut Vec<PathBuf>,
    visited: &mut std::collections::HashSet<PathBuf>,
) -> Result<()> {
    let canonical = path.canonicalize()?;
    ensure!(
        visited.insert(canonical.clone()),
        "configuration fragment directory cycle"
    );
    directories.push(path.strip_prefix(root)?.to_path_buf());
    for entry in fs::read_dir(path)? {
        let path = entry?.path();
        if path.is_dir() {
            collect_directories(&path, root, directories, visited)?;
        }
    }
    visited.remove(&canonical);
    Ok(())
}

fn sync_fragments(destination: &Path, fragments: &Fragments) -> Result<()> {
    for fragment in &fragments.files {
        let path = parent(destination).join(&fragment.relative);
        sync_file(destination, &path, &File::open(&path)?)?;
    }
    let mut directories = fragments.directories.iter().collect::<Vec<_>>();
    directories.sort_by_key(|path| std::cmp::Reverse(path.components().count()));
    for directory in directories {
        sync_directory(destination, &parent(destination).join(directory))?;
    }
    Ok(())
}

fn sync_ancestors(destination: &Path) -> Result<()> {
    // An existing directory may be an unsynced remnant of an earlier failed save.
    for directory in parent(destination).ancestors() {
        sync_directory(destination, directory)?;
    }
    Ok(())
}

fn snapshot(path: &Path) -> Result<Option<FileSnapshot>> {
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let metadata = file.metadata()?;
    ensure!(
        metadata.is_file(),
        "configuration input must be a regular file: {}",
        path.display()
    );
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    #[cfg(unix)]
    let (device, inode, mode) = {
        use std::os::unix::fs::MetadataExt;
        (
            Some(metadata.dev()),
            Some(metadata.ino()),
            Some(metadata.mode()),
        )
    };
    #[cfg(not(unix))]
    let (device, inode, mode) = (None, None, None);
    Ok(Some(FileSnapshot {
        digest: digest(&bytes),
        length: bytes.len() as u64,
        device,
        inode,
        mode,
    }))
}

fn private_file(path: &Path) -> Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
        .open(path)
        .with_context(|| format!("create private configuration file {}", path.display()))
}

fn destination(path: &Path) -> Result<PathBuf> {
    if let Ok(canonical) = path.canonicalize() {
        return Ok(canonical);
    }
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    let mut missing = Vec::new();
    let mut existing = absolute.as_path();
    while !existing.exists() {
        missing.push(
            existing
                .file_name()
                .context("invalid configuration target")?
                .to_owned(),
        );
        existing = existing
            .parent()
            .context("configuration target has no ancestor")?;
    }
    let mut resolved = existing.canonicalize()?;
    for component in missing.into_iter().rev() {
        resolved.push(component);
    }
    Ok(resolved)
}

fn parent(path: &Path) -> &Path {
    path.parent().unwrap_or(Path::new("."))
}
fn filename(path: &Path) -> Result<&str> {
    path.file_name()
        .and_then(|name| name.to_str())
        .context("configuration filename must be valid UTF-8")
}
fn marker_path(destination: &Path) -> PathBuf {
    parent(destination).join(format!(
        ".{}.alia-pending.json",
        destination
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
    ))
}
fn intent_temporary(destination: &Path, descriptor: &Descriptor) -> PathBuf {
    parent(destination).join(
        descriptor
            .candidate
            .replacen(".alia-setup-", ".alia-intent-", 1),
    )
}
fn safe_relative(path: &Path) -> bool {
    !path.as_os_str().is_empty()
        && path
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
}
fn entry_exists(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}
fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
fn request_digest(content: &str, replace: bool, fragments: Option<&[(&str, &str)]>) -> String {
    digest(
        &serde_json::to_vec(&(1, content, replace, fragments))
            .expect("configuration request is serializable"),
    )
}
fn cleanup_preparation(candidate: &Path, fragments: Option<&Path>) {
    let _ = fs::remove_file(candidate);
    if let Some(fragments) = fragments {
        let _ = fs::remove_dir_all(fragments);
    }
}
fn sync_file(target: &Path, path: &Path, file: &File) -> Result<()> {
    checkpoint(target, Stage::FileSync, path)?;
    file.sync_all()
        .with_context(|| format!("sync configuration file {}", path.display()))
}
fn sync_directory(target: &Path, path: &Path) -> Result<()> {
    checkpoint(target, Stage::DirectorySync, path)?;
    File::open(path)?
        .sync_all()
        .with_context(|| format!("sync configuration directory {}", path.display()))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stage {
    FileSync,
    DirectorySync,
    MarkerDurable,
    Published,
    MarkerRemoved,
}
fn checkpoint(target: &Path, stage: Stage, path: &Path) -> Result<()> {
    #[cfg(test)]
    testing::checkpoint(target, stage, path)?;
    #[cfg(not(test))]
    let _ = (target, stage, path);
    Ok(())
}

#[cfg(test)]
pub(crate) mod testing;
#[cfg(test)]
mod tests;
