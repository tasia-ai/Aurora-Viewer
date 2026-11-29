use crate::{
    ExtensionManager, ExtensionState, ExtensionSummary, ManagerError, OwnerPin, PublisherKeyFile, StagedExtension, TrustedPublisher,
    parse_public_key_file, public_key_file,
};
use aurora_extension_api::{
    API_VERSION, ExtensionAction, ExtensionEvent, ExtensionRequest, ExtensionStorageEntry, MAX_STORAGE_ENTRIES, Permission,
};
use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashSet},
    error::Error,
    fmt,
    fs::{self, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

const REGISTRY_VERSION: u32 = 2;
const REGISTRY_VERSION_V1: u32 = 1;
const MAX_REGISTRY_BYTES: u64 = 1024 * 1024;
const MAX_INSTALLED_EXTENSIONS: usize = 32;
const TRUST_REGISTRY_VERSION: u32 = 2;
const TRUST_REGISTRY_VERSION_V1: u32 = 1;
const MAX_TRUST_REGISTRY_BYTES: u64 = 256 * 1024;
const MAX_TRUSTED_PUBLISHERS: usize = 256;
const MAX_PUBLISHER_LABEL_BYTES: usize = 128;
const MAX_OWNER_PINS: usize = 256;
const TRUST_REGISTRY_FILE: &str = "trusted_publishers.json";
const BLOCKLIST_FILE: &str = "blocklist.json";
const BLOCKLIST_VERSION: u32 = 1;
const MAX_BLOCKLIST_BYTES: u64 = 256 * 1024;
const MAX_BLOCKLIST_ENTRIES: usize = 512;
const MAX_BLOCKLIST_REASON_BYTES: usize = 256;
const EXTENSION_STORAGE_VERSION: u32 = 1;
const MAX_EXTENSION_STORAGE_BYTES: u64 = 8 * 1024;
const EXTENSION_STORAGE_DIR: &str = "extension_data";
static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// Failure while loading or durably updating the per-user extension registry.
#[derive(Debug)]
pub enum PersistentManagerError {
    /// Package validation or lifecycle failure.
    Manager(ManagerError),
    /// Registry or package storage failed or contained invalid data.
    Storage(String),
}

impl fmt::Display for PersistentManagerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Manager(error) => write!(f, "{error}"),
            Self::Storage(error) => write!(f, "extension storage error: {error}"),
        }
    }
}
impl Error for PersistentManagerError {}
impl PersistentManagerError {
    /// Return a security-block reason from the package validator, if this error represents one.
    pub fn blocked_reason(&self) -> Option<&str> {
        match self {
            Self::Manager(ManagerError::Package(error)) => error.blocked_reason(),
            Self::Manager(_) | Self::Storage(_) => None,
        }
    }
}
impl From<ManagerError> for PersistentManagerError {
    fn from(error: ManagerError) -> Self {
        Self::Manager(error)
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Registry {
    schema_version: u32,
    safe_mode: bool,
    extensions: Vec<RegistryEntry>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RegistryEntry {
    id: String,
    archive_sha256: String,
    content_sha256: String,
    permissions: Vec<String>,
    state: StoredState,
    /// Phase 1 installed packages were explicitly accepted after their unverified publisher claim was shown.
    #[serde(default = "legacy_unverified_acknowledged")]
    unverified_acknowledged: bool,
    #[serde(default)]
    accepted_rotation_from: Option<String>,
    #[serde(default)]
    owner_pin_key_id: Option<String>,
}

fn legacy_unverified_acknowledged() -> bool {
    true
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct TrustRegistry {
    schema_version: u32,
    publishers: Vec<TrustedPublisherEntry>,
    #[serde(default)]
    owner_pins: Vec<OwnerPinEntry>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct TrustRegistryV1 {
    schema_version: u32,
    publishers: Vec<TrustedPublisherEntry>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ExtensionStorageFile {
    schema_version: u32,
    entries: Vec<ExtensionStorageEntry>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct TrustedPublisherEntry {
    key_id: String,
    public_key: String,
    label: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct OwnerPinEntry {
    extension_id: String,
    key_id: String,
    label: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct BlocklistEntry {
    #[serde(default)]
    pub extension_id: Option<String>,
    #[serde(default)]
    pub key_id: Option<String>,
    #[serde(default)]
    pub content_sha256: Option<String>,
    #[serde(default)]
    pub archive_sha256: Option<String>,
    pub reason: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct BlocklistFile {
    schema_version: u32,
    #[serde(default)]
    entries: Vec<BlocklistEntry>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum StoredState {
    Disabled,
    Enabled,
    Quarantined,
}

/// Persistent package/grant manager. Packages are immutable content-addressed files;
/// registry updates are written atomically and contain no guest code.
pub struct PersistentExtensionManager {
    root: PathBuf,
    supported_api: Version,
    manager: ExtensionManager,
    archive_hashes: BTreeMap<String, String>,
    registry: Registry,
    trusted_publishers: Vec<TrustedPublisher>,
    owner_pins: Vec<OwnerPin>,
    blocklist: Vec<BlocklistEntry>,
    #[cfg(test)]
    registry_save_fail_after: std::cell::Cell<Option<usize>>,
    #[cfg(test)]
    trust_registry_save_fail_after: std::cell::Cell<Option<usize>>,
}

impl PersistentExtensionManager {
    /// Open or create an extension store under a per-user data directory.
    pub fn open(root: impl Into<PathBuf>, supported_api: Version) -> Result<Self, PersistentManagerError> {
        let root = root.into();
        fs::create_dir_all(root.join("packages")).map_err(storage_error)?;
        let (trusted_publishers, owner_pins, trust_migrated) = load_trusted_publishers(&root)?;
        let blocklist = load_blocklist(&root)?;
        let registry_path = root.join("registry.json");
        let (mut registry, registry_migrated) = if registry_path.exists() {
            let metadata = fs::metadata(&registry_path).map_err(storage_error)?;
            if metadata.len() > MAX_REGISTRY_BYTES {
                return Err(storage("registry exceeds size limit"));
            }
            let bytes = fs::read(&registry_path).map_err(storage_error)?;
            let (mut registry, migrated) = load_registry(&bytes)?;
            if migrated {
                registry.schema_version = REGISTRY_VERSION;
            }
            (registry, migrated)
        } else {
            (
                Registry {
                    schema_version: REGISTRY_VERSION,
                    safe_mode: false,
                    extensions: Vec::new(),
                },
                false,
            )
        };
        if registry.extensions.len() > MAX_INSTALLED_EXTENSIONS {
            return Err(storage("registry version or extension count is unsupported"));
        }

        let mut manager = ExtensionManager::new(supported_api.clone());
        manager.set_trusted_publishers(&trusted_publishers);
        manager.set_owner_pins(&owner_pins);
        let mut archive_hashes = BTreeMap::new();
        let mut ids = HashSet::new();
        let mut disabled_for_missing_acknowledgement = false;
        for index in 0..registry.extensions.len() {
            let entry = registry.extensions[index].clone();
            if !valid_extension_id(&entry.id)
                || !valid_digest(&entry.archive_sha256)
                || !valid_digest(&entry.content_sha256)
                || !ids.insert(entry.id.clone())
            {
                return Err(storage("registry contains an invalid or duplicate extension record"));
            }
            let path = package_path(&root, &entry.id, &entry.archive_sha256);
            let metadata = fs::metadata(&path).map_err(storage_error)?;
            if metadata.len() > crate::MAX_PACKAGE_BYTES as u64 {
                return Err(storage("stored package exceeds size limit"));
            }
            let mut bytes = Vec::with_capacity(metadata.len() as usize);
            fs::File::open(&path)
                .and_then(|mut file| file.read_to_end(&mut bytes))
                .map_err(storage_error)?;
            if digest_hex(&bytes) != entry.archive_sha256 {
                return Err(storage("stored package hash does not match registry"));
            }
            let staged = manager.stage_install(&bytes)?;
            if staged.review().manifest.id != entry.id || digest_hex(&staged.review().content_sha256) != entry.content_sha256 {
                return Err(storage("stored package identity does not match registry"));
            }
            let grants = parse_permissions(&entry.permissions)?;
            let review = staged.review().clone();
            let blocked_reason = blocklist_reason(
                &blocklist,
                Some(&review.manifest.id),
                staged.package().signature.as_ref().map(|signature| signature.key_id.as_str()),
                Some(&review.content_sha256),
                Some(entry.archive_sha256.as_str()),
            );
            manager.install_with_ack(staged, &grants, false, entry.unverified_acknowledged, true)?;
            let mut target_state = entry.state;
            if blocked_reason.is_some() && matches!(target_state, StoredState::Enabled) {
                target_state = StoredState::Disabled;
                registry.extensions[index].state = StoredState::Disabled;
            }
            match target_state {
                StoredState::Disabled => {}
                StoredState::Enabled => match manager.enable_with_ack(&entry.id, &grants, entry.unverified_acknowledged) {
                    Ok(()) => {}
                    Err(ManagerError::UnverifiedAcknowledgementRequired) => {
                        registry.extensions[index].state = StoredState::Disabled;
                        disabled_for_missing_acknowledgement = true;
                    }
                    Err(error) => return Err(error.into()),
                },
                StoredState::Quarantined => manager.restore_quarantine(&entry.id)?,
            }
            archive_hashes.insert(entry.id.clone(), entry.archive_sha256.clone());
        }
        manager.set_safe_mode(registry.safe_mode);
        let store = Self {
            root,
            supported_api,
            manager,
            archive_hashes,
            registry,
            trusted_publishers,
            owner_pins,
            blocklist,
            #[cfg(test)]
            registry_save_fail_after: std::cell::Cell::new(None),
            #[cfg(test)]
            trust_registry_save_fail_after: std::cell::Cell::new(None),
        };
        if registry_migrated || disabled_for_missing_acknowledgement {
            store.save_registry()?;
        }
        if trust_migrated {
            store.save_trusted_publishers()?;
        }
        Ok(store)
    }

    /// Return safe metadata for locally trusted publisher keys.
    pub fn trusted_publishers(&self) -> &[TrustedPublisher] {
        &self.trusted_publishers
    }

    /// Return local owner pins. Pins bind extension IDs to trusted signing keys.
    pub fn owner_pins(&self) -> &[OwnerPin] {
        &self.owner_pins
    }

    /// Return the explicit local blocklist.
    pub fn blocklist(&self) -> &[BlocklistEntry] {
        &self.blocklist
    }

    /// Replace the local blocklist after validation and persist it atomically.
    /// Blocked installed extensions are disabled on the next lifecycle check.
    pub fn set_blocklist(&mut self, entries: Vec<BlocklistEntry>) -> Result<(), PersistentManagerError> {
        let validated = validate_blocklist(entries)?;
        let previous = self.blocklist.clone();
        let previous_registry = self.registry.clone();
        self.blocklist = validated;
        if let Err(error) = self.save_blocklist() {
            self.blocklist = previous;
            return Err(error);
        }
        for entry in &mut self.registry.extensions {
            let summary = self.manager.summary(&entry.id)?;
            let blocked = blocklist_reason(
                &self.blocklist,
                Some(&entry.id),
                summary.signature_key_id.as_deref(),
                Some(&summary.content_sha256),
                self.archive_hashes.get(&entry.id).map(String::as_str),
            )
            .is_some();
            if blocked && matches!(entry.state, StoredState::Enabled) {
                entry.state = StoredState::Disabled;
                let _ = self.manager.disable(&entry.id);
            }
        }
        if let Err(error) = self.save_registry() {
            self.blocklist = previous;
            self.registry = previous_registry;
            let _ = self.save_blocklist();
            let _ = self.reload_manager();
            return Err(error);
        }
        Ok(())
    }

    /// Return the local blocklist reason for an installed extension, if any.
    pub fn blocklist_reason_for(&self, id: &str) -> Result<Option<String>, PersistentManagerError> {
        let summary = self.manager.summary(id)?;
        Ok(blocklist_reason(
            &self.blocklist,
            Some(id),
            summary.signature_key_id.as_deref(),
            Some(&summary.content_sha256),
            self.archive_hashes.get(id).map(String::as_str),
        ))
    }

    /// Add or update a publisher key only after the caller has shown its fingerprint for user consent.
    pub fn trust_publisher(&mut self, key_file_bytes: &[u8], label: &str) -> Result<TrustedPublisher, PersistentManagerError> {
        if label.trim().is_empty() || label.len() > MAX_PUBLISHER_LABEL_BYTES || label.chars().any(char::is_control) {
            return Err(storage("publisher label is invalid"));
        }
        let verified = parse_public_key_file(key_file_bytes).map_err(|error| storage(&error.to_string()))?;
        let publisher = TrustedPublisher {
            key_id: verified.key_id,
            public_key: verified.public_key,
            label: label.trim().to_owned(),
        };
        let previous_trusted = self.trusted_publishers.clone();
        let previous_pins = self.owner_pins.clone();
        if let Some(existing) = self.trusted_publishers.iter_mut().find(|entry| entry.key_id == publisher.key_id) {
            if existing.public_key != publisher.public_key {
                return Err(storage("publisher fingerprint collision"));
            }
            existing.label = publisher.label.clone();
        } else {
            if self.trusted_publishers.len() >= MAX_TRUSTED_PUBLISHERS {
                return Err(storage("trusted publisher limit reached"));
            }
            self.trusted_publishers.push(publisher.clone());
            self.trusted_publishers.sort_by(|a, b| a.key_id.cmp(&b.key_id));
        }
        if let Err(error) = self.save_trusted_publishers() {
            self.trusted_publishers = previous_trusted;
            self.owner_pins = previous_pins;
            return Err(error);
        }
        self.manager.set_trusted_publishers(&self.trusted_publishers);
        self.manager.set_owner_pins(&self.owner_pins);
        Ok(publisher)
    }

    /// Explicitly revoke one key, disabling its packages and clearing old unverified acknowledgements.
    pub fn untrust_publisher(&mut self, key_id: &str) -> Result<(), PersistentManagerError> {
        let previous_trusted = self.trusted_publishers.clone();
        let previous_pins = self.owner_pins.clone();
        let previous_registry = self.registry.clone();
        let old_len = self.trusted_publishers.len();
        self.trusted_publishers.retain(|publisher| publisher.key_id != key_id);
        self.owner_pins.retain(|pin| pin.key_id != key_id);
        if self.trusted_publishers.len() == old_len {
            return Err(storage("publisher key is not trusted"));
        }
        if let Err(error) = self.save_trusted_publishers() {
            self.trusted_publishers = previous_trusted;
            self.owner_pins = previous_pins;
            return Err(error);
        }
        self.manager.set_trusted_publishers(&self.trusted_publishers);
        self.manager.set_owner_pins(&self.owner_pins);
        self.manager.revoke_publisher(key_id);
        for entry in &mut self.registry.extensions {
            let summary = self.manager.summary(&entry.id)?;
            entry.state = state_from_summary(&summary);
            entry.unverified_acknowledged = summary.unverified_acknowledged;
        }
        if let Err(error) = self.save_registry() {
            self.trusted_publishers = previous_trusted;
            self.owner_pins = previous_pins;
            self.registry = previous_registry;
            let _ = self.save_trusted_publishers();
            let _ = self.reload_manager();
            return Err(error);
        }
        Ok(())
    }

    /// Pin an extension ID to a trusted key. Pins do not relax trust or verification.
    pub fn pin_owner(&mut self, extension_id: &str, key_id: &str, label: &str) -> Result<OwnerPin, PersistentManagerError> {
        if !valid_extension_id(extension_id) {
            return Err(storage("owner pin extension id is invalid"));
        }
        if !crate::signature::valid_key_id(key_id) {
            return Err(storage("owner pin key id is invalid"));
        }
        if label.trim().is_empty() || label.len() > MAX_PUBLISHER_LABEL_BYTES || label.chars().any(char::is_control) {
            return Err(storage("owner pin label is invalid"));
        }
        if !self.trusted_publishers.iter().any(|publisher| publisher.key_id == key_id) {
            return Err(storage("owner pin key is not trusted"));
        }
        let pin = OwnerPin {
            extension_id: extension_id.to_owned(),
            key_id: key_id.to_owned(),
            label: label.trim().to_owned(),
        };
        let previous_pins = self.owner_pins.clone();
        let previous_registry = self.registry.clone();
        if let Some(existing) = self.owner_pins.iter_mut().find(|existing| existing.extension_id == extension_id) {
            *existing = pin.clone();
        } else {
            if self.owner_pins.len() >= MAX_OWNER_PINS {
                return Err(storage("owner pin limit reached"));
            }
            self.owner_pins.push(pin.clone());
            self.owner_pins.sort_by(|a, b| a.extension_id.cmp(&b.extension_id));
        }
        if let Err(error) = self.save_trusted_publishers() {
            self.owner_pins = previous_pins;
            return Err(error);
        }
        self.manager.set_owner_pins(&self.owner_pins);
        for entry in &mut self.registry.extensions {
            let summary = self.manager.summary(&entry.id)?;
            entry.state = state_from_summary(&summary);
        }
        if let Err(error) = self.save_registry() {
            self.owner_pins = previous_pins;
            self.registry = previous_registry;
            let _ = self.save_trusted_publishers();
            let _ = self.reload_manager();
            return Err(error);
        }
        Ok(pin)
    }

    /// Remove an owner pin. This does not grant trust or enable extensions.
    pub fn unpin_owner(&mut self, extension_id: &str) -> Result<(), PersistentManagerError> {
        let previous_pins = self.owner_pins.clone();
        let previous_registry = self.registry.clone();
        let old_len = self.owner_pins.len();
        self.owner_pins.retain(|pin| pin.extension_id != extension_id);
        if self.owner_pins.len() == old_len {
            return Err(storage("owner pin is not set"));
        }
        if let Err(error) = self.save_trusted_publishers() {
            self.owner_pins = previous_pins;
            return Err(error);
        }
        self.manager.set_owner_pins(&self.owner_pins);
        for entry in &mut self.registry.extensions {
            let summary = self.manager.summary(&entry.id)?;
            entry.state = state_from_summary(&summary);
        }
        if let Err(error) = self.save_registry() {
            self.owner_pins = previous_pins;
            self.registry = previous_registry;
            let _ = self.save_trusted_publishers();
            let _ = self.reload_manager();
            return Err(error);
        }
        Ok(())
    }

    /// Validate and stage a package without installing it or granting permissions.
    pub fn stage_install(&self, bytes: &[u8]) -> Result<StagedExtension, PersistentManagerError> {
        if self.registry.extensions.len() >= MAX_INSTALLED_EXTENSIONS {
            return Err(storage("installed extension limit reached"));
        }
        Ok(self.manager.stage_install(bytes)?)
    }

    /// Commit a reviewed package only after the displayed trust and permissions are acknowledged.
    pub fn install(
        &mut self,
        staged: StagedExtension,
        package_bytes: &[u8],
        approved_permissions: &[Permission],
        enable: bool,
    ) -> Result<ExtensionSummary, PersistentManagerError> {
        self.install_with_ack(staged, package_bytes, approved_permissions, enable, false, false)
    }

    /// Commit a reviewed package with explicit unverified-publisher and key-change acknowledgement.
    pub fn install_with_ack(
        &mut self,
        staged: StagedExtension,
        package_bytes: &[u8],
        approved_permissions: &[Permission],
        enable: bool,
        acknowledge_unverified: bool,
        acknowledge_publisher_change: bool,
    ) -> Result<ExtensionSummary, PersistentManagerError> {
        let verified = self.manager.stage_install(package_bytes)?;
        if verified.review() != staged.review() {
            return Err(storage("staged package does not match install bytes"));
        }
        if matches!(
            &staged.review().publisher_trust,
            crate::PublisherTrustStatus::UnverifiedPlugin { .. }
        ) && !acknowledge_unverified
        {
            return Err(ManagerError::UnverifiedAcknowledgementRequired.into());
        }
        if staged.review().publisher_identity_changed && !acknowledge_publisher_change {
            return Err(ManagerError::PublisherIdentityChanged.into());
        }
        let review = staged.review().clone();
        let id = review.manifest.id.clone();
        let archive_hash = digest_hex(package_bytes);
        if blocklist_reason(
            &self.blocklist,
            Some(&id),
            staged.package().signature.as_ref().map(|signature| signature.key_id.as_str()),
            Some(&review.content_sha256),
            Some(&archive_hash),
        )
        .is_some()
        {
            return Err(ManagerError::Blocked.into());
        }
        let path = package_path(&self.root, &id, &archive_hash);
        write_immutable(&path, package_bytes)?;
        let summary = match self.manager.install_with_ack(
            staged,
            approved_permissions,
            enable,
            acknowledge_unverified,
            acknowledge_publisher_change,
        ) {
            Ok(summary) => summary,
            Err(error) => {
                remove_if_unreferenced(&path);
                return Err(error.into());
            }
        };
        self.archive_hashes.insert(id.clone(), archive_hash.clone());
        self.registry.extensions.push(entry_from_summary(&summary, archive_hash));
        if let Err(error) = self.save_registry() {
            let _ = self.manager.uninstall(&id);
            self.archive_hashes.remove(&id);
            self.registry.extensions.retain(|entry| entry.id != id);
            remove_if_unreferenced(&path);
            return Err(error);
        }
        Ok(summary)
    }

    /// Validate an update for an installed ID without changing packages or grants.
    pub fn stage_update(&self, id: &str, bytes: &[u8]) -> Result<StagedExtension, PersistentManagerError> {
        Ok(self.manager.stage_update(id, bytes)?)
    }

    /// Commit a newer package only after explicitly reviewing permission and publisher changes.
    pub fn update(
        &mut self,
        id: &str,
        staged: StagedExtension,
        package_bytes: &[u8],
        approved_permissions: &[Permission],
        enable: bool,
    ) -> Result<ExtensionSummary, PersistentManagerError> {
        self.update_with_ack(id, staged, package_bytes, approved_permissions, enable, false, false)
    }

    /// Commit an update after explicit acknowledgement of unverified or changed publisher identity.
    pub fn update_with_ack(
        &mut self,
        id: &str,
        staged: StagedExtension,
        package_bytes: &[u8],
        approved_permissions: &[Permission],
        enable: bool,
        acknowledge_unverified: bool,
        acknowledge_publisher_change: bool,
    ) -> Result<ExtensionSummary, PersistentManagerError> {
        let verified = self.manager.stage_update(id, package_bytes)?;
        if verified.review() != staged.review() {
            return Err(storage("staged update does not match install bytes"));
        }
        if matches!(
            &staged.review().publisher_trust,
            crate::PublisherTrustStatus::UnverifiedPlugin { .. }
        ) && !acknowledge_unverified
        {
            return Err(ManagerError::UnverifiedAcknowledgementRequired.into());
        }
        if staged.review().publisher_identity_changed && !acknowledge_publisher_change {
            return Err(ManagerError::PublisherIdentityChanged.into());
        }
        let review = staged.review().clone();
        let archive_hash = digest_hex(package_bytes);
        if blocklist_reason(
            &self.blocklist,
            Some(id),
            staged.package().signature.as_ref().map(|signature| signature.key_id.as_str()),
            Some(&review.content_sha256),
            Some(&archive_hash),
        )
        .is_some()
        {
            return Err(ManagerError::Blocked.into());
        }
        let requested: HashSet<_> = review.requested_permissions.iter().copied().collect();
        let approved: HashSet<_> = approved_permissions.iter().copied().collect();
        if approved.len() != approved_permissions.len() || !approved.is_subset(&requested) {
            return Err(ManagerError::InvalidPermissionSet.into());
        }
        if enable && approved != requested {
            return Err(ManagerError::MissingPermissions.into());
        }
        if enable && self.registry.safe_mode {
            return Err(ManagerError::SafeMode.into());
        }

        let entry_index = self
            .registry
            .extensions
            .iter()
            .position(|entry| entry.id == id)
            .ok_or(ManagerError::NotInstalled)?;
        let old_entry = self.registry.extensions[entry_index].clone();
        let old_hash = self
            .archive_hashes
            .get(id)
            .cloned()
            .ok_or_else(|| storage("package hash is missing"))?;
        let new_package_path = package_path(&self.root, id, &archive_hash);
        write_immutable(&new_package_path, package_bytes)?;

        let mut permissions: Vec<_> = approved_permissions
            .iter()
            .map(|permission| permission.manifest_key().to_owned())
            .collect();
        permissions.sort();
        self.registry.extensions[entry_index] = RegistryEntry {
            id: id.to_owned(),
            archive_sha256: archive_hash.clone(),
            content_sha256: digest_hex(&review.content_sha256),
            permissions,
            state: if enable { StoredState::Enabled } else { StoredState::Disabled },
            unverified_acknowledged: acknowledge_unverified,
            accepted_rotation_from: review
                .rotation
                .as_ref()
                .map(|rotation| rotation.previous_key_id.clone())
                .or_else(|| old_entry.accepted_rotation_from.clone()),
            owner_pin_key_id: review
                .owner_pin
                .as_ref()
                .map(|pin| pin.key_id.clone())
                .or_else(|| old_entry.owner_pin_key_id.clone()),
        };
        self.archive_hashes.insert(id.to_owned(), archive_hash);
        if let Err(error) = self.save_registry() {
            self.registry.extensions[entry_index] = old_entry;
            self.archive_hashes.insert(id.to_owned(), old_hash);
            remove_if_unreferenced(&new_package_path);
            return Err(error);
        }

        match self.manager.apply_update_with_ack(
            staged,
            approved_permissions,
            enable,
            acknowledge_unverified,
            acknowledge_publisher_change,
        ) {
            Ok(summary) => {
                let _ = fs::remove_file(package_path(&self.root, id, &old_hash));
                Ok(summary)
            }
            Err(error) => {
                self.registry.extensions[entry_index] = old_entry;
                self.archive_hashes.insert(id.to_owned(), old_hash.clone());
                if let Err(rollback_error) = self.save_registry() {
                    return match self.reload_manager() {
                        Ok(()) => {
                            remove_if_unreferenced(&package_path(&self.root, id, &old_hash));
                            Err(rollback_error)
                        }
                        Err(reload_error) => Err(storage(&format!(
                            "update rollback failed ({rollback_error}); reopening persisted state also failed ({reload_error})"
                        ))),
                    };
                }
                self.reload_manager()?;
                remove_if_unreferenced(&new_package_path);
                Err(error.into())
            }
        }
    }

    /// Enable only after explicit permission grants and, when needed, publisher acknowledgement.
    pub fn enable(&mut self, id: &str, approved: &[Permission]) -> Result<(), PersistentManagerError> {
        self.enable_with_ack(id, approved, false)
    }

    /// Enable an unverified plugin only after an explicit user acknowledgement.
    pub fn enable_with_ack(
        &mut self,
        id: &str,
        approved: &[Permission],
        acknowledge_unverified: bool,
    ) -> Result<(), PersistentManagerError> {
        let summary = self.manager.summary(id)?;
        let approved_set: HashSet<_> = approved.iter().copied().collect();
        let requested: HashSet<_> = summary.requested_permissions.iter().copied().collect();
        if summary.state == ExtensionState::Quarantined {
            return Err(ManagerError::Quarantined.into());
        }
        if approved_set.len() != approved.len() || approved_set != requested {
            return Err(ManagerError::MissingPermissions.into());
        }
        if self.registry.safe_mode {
            return Err(ManagerError::SafeMode.into());
        }
        let entry_hash = self.archive_hashes.get(id).cloned();
        if blocklist_reason(
            &self.blocklist,
            Some(id),
            summary.signature_key_id.as_deref(),
            Some(&summary.content_sha256),
            entry_hash.as_deref(),
        )
        .is_some()
        {
            return Err(ManagerError::Blocked.into());
        }
        let old_entry = self.entry_mut(id)?.clone();
        let entry = self.entry_mut(id)?;
        entry.permissions = approved.iter().map(|permission| permission.manifest_key().to_owned()).collect();
        entry.permissions.sort();
        entry.state = StoredState::Enabled;
        entry.unverified_acknowledged |= acknowledge_unverified;
        if let Err(error) = self.save_registry() {
            *self.entry_mut(id)? = old_entry;
            return Err(error);
        }
        if let Err(error) = self.manager.enable_with_ack(id, approved, acknowledge_unverified) {
            *self.entry_mut(id)? = old_entry;
            self.save_registry()?;
            return Err(error.into());
        }
        Ok(())
    }

    /// Disable an extension while retaining its grants.
    pub fn disable(&mut self, id: &str) -> Result<(), PersistentManagerError> {
        let summary = self.manager.summary(id)?;
        let old_entry = self.entry_mut(id)?.clone();
        self.entry_mut(id)?.state = if summary.state == ExtensionState::Quarantined {
            StoredState::Quarantined
        } else {
            StoredState::Disabled
        };
        if let Err(error) = self.save_registry() {
            *self.entry_mut(id)? = old_entry;
            return Err(error);
        }
        self.manager.disable(id)?;
        Ok(())
    }

    /// Revoke a granted capability; any revocation disables the extension.
    pub fn revoke_permission(&mut self, id: &str, permission: Permission) -> Result<(), PersistentManagerError> {
        let summary = self.manager.summary(id)?;
        if !summary.granted_permissions.contains(&permission) {
            return Err(ManagerError::PermissionNotGranted.into());
        }
        let old_entry = self.entry_mut(id)?.clone();
        let entry = self.entry_mut(id)?;
        entry
            .permissions
            .retain(|key| Permission::from_manifest_key(key) != Some(permission));
        entry.state = StoredState::Disabled;
        if let Err(error) = self.save_registry() {
            *self.entry_mut(id)? = old_entry;
            return Err(error);
        }
        self.manager.revoke_permission(id, permission)?;
        Ok(())
    }

    /// Uninstall by removing registry access first; orphan cleanup is best-effort.
    pub fn uninstall(&mut self, id: &str) -> Result<(), PersistentManagerError> {
        self.manager.summary(id)?;
        let hash = self
            .archive_hashes
            .get(id)
            .cloned()
            .ok_or_else(|| storage("package hash is missing"))?;
        let old_registry = self.registry.clone();
        self.registry.extensions.retain(|entry| entry.id != id);
        self.archive_hashes.remove(id);
        if let Err(error) = self.save_registry() {
            self.registry = old_registry;
            self.archive_hashes.insert(id.to_owned(), hash);
            return Err(error);
        }
        self.manager.uninstall(id)?;
        let _ = fs::remove_file(package_path(&self.root, id, &hash));
        match fs::remove_file(extension_storage_path(&self.root, id)) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(storage_error(error)),
        }
        Ok(())
    }

    /// Persist safe mode before applying it to the in-memory manager.
    pub fn set_safe_mode(&mut self, enabled: bool) -> Result<(), PersistentManagerError> {
        let previous = self.registry.safe_mode;
        self.registry.safe_mode = enabled;
        if let Err(error) = self.save_registry() {
            self.registry.safe_mode = previous;
            return Err(error);
        }
        self.manager.set_safe_mode(enabled);
        Ok(())
    }

    /// Return this extension's persisted values only when its explicit storage grant is active.
    pub fn storage_snapshot(&self, id: &str) -> Result<Option<Vec<ExtensionStorageEntry>>, PersistentManagerError> {
        let summary = self.manager.summary(id)?;
        if !summary.granted_permissions.contains(&Permission::ExtensionStorage) {
            return Ok(None);
        }
        self.read_extension_storage(id).map(Some)
    }

    /// Dispatch one event and persist quarantine after a guest trap or capability violation.
    pub fn dispatch(
        &mut self,
        id: &str,
        request: &aurora_extension_api::ExtensionRequest,
    ) -> Result<Vec<aurora_extension_api::ExtensionAction>, PersistentManagerError> {
        let summary = self.manager.summary(id)?;
        let entry_hash = self.archive_hashes.get(id).cloned();
        if let Some(_reason) = blocklist_reason(
            &self.blocklist,
            Some(id),
            summary.signature_key_id.as_deref(),
            Some(&summary.content_sha256),
            entry_hash.as_deref(),
        ) {
            if summary.state == ExtensionState::Enabled {
                let old_entry = self.entry_mut(id)?.clone();
                self.entry_mut(id)?.state = StoredState::Disabled;
                if self.save_registry().is_ok() {
                    let _ = self.manager.disable(id);
                } else {
                    *self.entry_mut(id)? = old_entry;
                }
            }
            return Err(ManagerError::Blocked.into());
        }
        let result = self.manager.dispatch(id, request);
        if matches!(
            result.as_ref(),
            Err(ManagerError::RuntimeFailure | ManagerError::CapabilityViolation)
        ) {
            let summary = self.manager.summary(id)?;
            self.entry_mut(id)?.state = StoredState::Quarantined;
            self.save_registry()?;
            debug_assert_eq!(state_from_summary(&summary), StoredState::Quarantined);
        }
        let mut actions = result?;
        if actions.iter().any(|action| matches!(action, ExtensionAction::SetStorage { .. })) {
            let current = self.read_extension_storage(id)?;
            let mut values: BTreeMap<_, _> = current.into_iter().map(|entry| (entry.key, entry.value)).collect();
            for action in &actions {
                if let ExtensionAction::SetStorage { key, value } = action {
                    if let Some(value) = value {
                        values.insert(key.clone(), value.clone());
                    } else {
                        values.remove(key);
                    }
                }
            }
            self.write_extension_storage(
                id,
                values
                    .into_iter()
                    .map(|(key, value)| ExtensionStorageEntry { key, value })
                    .collect(),
            )?;
            actions.retain(|action| !matches!(action, ExtensionAction::SetStorage { .. }));
        }
        Ok(actions)
    }

    /// Clear quarantine after user review; the extension remains disabled.
    pub fn clear_quarantine(&mut self, id: &str) -> Result<(), PersistentManagerError> {
        let summary = self.manager.summary(id)?;
        let entry_hash = self.archive_hashes.get(id).cloned();
        if blocklist_reason(
            &self.blocklist,
            Some(id),
            summary.signature_key_id.as_deref(),
            Some(&summary.content_sha256),
            entry_hash.as_deref(),
        )
        .is_some()
        {
            return Err(ManagerError::Blocked.into());
        }
        if summary.state == ExtensionState::Quarantined {
            let old_entry = self.entry_mut(id)?.clone();
            self.entry_mut(id)?.state = StoredState::Disabled;
            if let Err(error) = self.save_registry() {
                *self.entry_mut(id)? = old_entry;
                return Err(error);
            }
        }
        self.manager.clear_quarantine(id)?;
        Ok(())
    }

    /// Whether extension execution is globally disabled.
    pub fn safe_mode(&self) -> bool {
        self.registry.safe_mode
    }

    #[cfg(test)]
    pub(crate) fn inject_registry_save_failure_after(&self, successful_saves: usize) {
        self.registry_save_fail_after.set(Some(successful_saves));
    }

    #[cfg(test)]
    pub(crate) fn inject_trust_registry_save_failure_after(&self, successful_saves: usize) {
        self.trust_registry_save_fail_after.set(Some(successful_saves));
    }

    #[cfg(test)]
    pub(crate) fn set_manager_safe_mode_for_test(&mut self, enabled: bool) {
        self.manager.set_safe_mode(enabled);
    }

    /// Safe metadata for installed extensions.
    pub fn list(&self) -> Vec<ExtensionSummary> {
        self.manager.list()
    }

    fn reload_manager(&mut self) -> Result<(), PersistentManagerError> {
        let reopened = Self::open(self.root.clone(), self.supported_api.clone())?;
        self.manager = reopened.manager;
        self.archive_hashes = reopened.archive_hashes;
        self.registry = reopened.registry;
        self.trusted_publishers = reopened.trusted_publishers;
        Ok(())
    }

    fn entry_mut(&mut self, id: &str) -> Result<&mut RegistryEntry, PersistentManagerError> {
        self.registry
            .extensions
            .iter_mut()
            .find(|entry| entry.id == id)
            .ok_or_else(|| storage("extension is not in the registry"))
    }

    fn read_extension_storage(&self, id: &str) -> Result<Vec<ExtensionStorageEntry>, PersistentManagerError> {
        let path = extension_storage_path(&self.root, id);
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(storage_error(error)),
        };
        if !metadata.file_type().is_file() || metadata.file_type().is_symlink() || metadata.len() > MAX_EXTENSION_STORAGE_BYTES {
            return Err(storage("extension storage file is invalid or exceeds its size limit"));
        }
        let file: ExtensionStorageFile =
            serde_json::from_slice(&fs::read(path).map_err(storage_error)?).map_err(|_| storage("extension storage file is malformed"))?;
        if file.schema_version != EXTENSION_STORAGE_VERSION || file.entries.len() > MAX_STORAGE_ENTRIES {
            return Err(storage("extension storage schema or entry count is unsupported"));
        }
        let request = ExtensionRequest {
            api_version: API_VERSION,
            request_id: 0,
            event: ExtensionEvent::Shutdown,
            storage: Some(file.entries.clone()),
        };
        request.validate().map_err(|_| storage("extension storage entries are invalid"))?;
        Ok(file.entries)
    }

    fn write_extension_storage(&self, id: &str, entries: Vec<ExtensionStorageEntry>) -> Result<(), PersistentManagerError> {
        let path = extension_storage_path(&self.root, id);
        if entries.is_empty() {
            return match fs::remove_file(path) {
                Ok(()) => Ok(()),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(error) => Err(storage_error(error)),
            };
        }
        let request = ExtensionRequest {
            api_version: API_VERSION,
            request_id: 0,
            event: ExtensionEvent::Shutdown,
            storage: Some(entries.clone()),
        };
        request
            .validate()
            .map_err(|_| storage("extension storage entries exceed their limits"))?;
        let file = ExtensionStorageFile {
            schema_version: EXTENSION_STORAGE_VERSION,
            entries,
        };
        let mut bytes = serde_json::to_vec_pretty(&file).map_err(|_| storage("could not serialize extension storage"))?;
        bytes.push(b'\n');
        if bytes.len() as u64 > MAX_EXTENSION_STORAGE_BYTES {
            return Err(storage("extension storage quota exceeded"));
        }
        fs::create_dir_all(self.root.join(EXTENSION_STORAGE_DIR)).map_err(storage_error)?;
        atomic_write(&path, &bytes)
    }

    fn save_registry(&self) -> Result<(), PersistentManagerError> {
        #[cfg(test)]
        if let Some(remaining) = self.registry_save_fail_after.get() {
            if remaining == 0 {
                self.registry_save_fail_after.set(None);
                return Err(storage("injected registry save failure"));
            }
            self.registry_save_fail_after.set(Some(remaining - 1));
        }
        let mut bytes = serde_json::to_vec_pretty(&self.registry).map_err(|_| storage("could not serialize registry"))?;
        bytes.push(b'\n');
        atomic_write(&self.root.join("registry.json"), &bytes)
    }

    fn save_trusted_publishers(&self) -> Result<(), PersistentManagerError> {
        #[cfg(test)]
        if let Some(remaining) = self.trust_registry_save_fail_after.get() {
            if remaining == 0 {
                self.trust_registry_save_fail_after.set(None);
                return Err(storage("injected trust registry save failure"));
            }
            self.trust_registry_save_fail_after.set(Some(remaining - 1));
        }
        let registry = TrustRegistry {
            schema_version: TRUST_REGISTRY_VERSION,
            publishers: self
                .trusted_publishers
                .iter()
                .map(|publisher| {
                    let key_file = public_key_file(&publisher.public_key);
                    TrustedPublisherEntry {
                        key_id: key_file.key_id,
                        public_key: key_file.public_key,
                        label: publisher.label.clone(),
                    }
                })
                .collect(),
            owner_pins: self
                .owner_pins
                .iter()
                .map(|pin| OwnerPinEntry {
                    extension_id: pin.extension_id.clone(),
                    key_id: pin.key_id.clone(),
                    label: pin.label.clone(),
                })
                .collect(),
        };
        let mut bytes = serde_json::to_vec_pretty(&registry).map_err(|_| storage("could not serialize trusted publishers"))?;
        bytes.push(b'\n');
        if bytes.len() as u64 > MAX_TRUST_REGISTRY_BYTES {
            return Err(storage("trusted publisher registry exceeds size limit"));
        }
        atomic_write(&self.root.join(TRUST_REGISTRY_FILE), &bytes)
    }
}

fn load_registry(bytes: &[u8]) -> Result<(Registry, bool), PersistentManagerError> {
    if let Ok(registry) = serde_json::from_slice::<Registry>(bytes) {
        if registry.schema_version == REGISTRY_VERSION {
            return Ok((registry, false));
        }
        if registry.schema_version == REGISTRY_VERSION_V1 {
            return Ok((registry, true));
        }
        return Err(storage("registry version or extension count is unsupported"));
    }
    if let Ok(registry) = serde_json::from_slice::<RegistryV1>(bytes) {
        if registry.schema_version != REGISTRY_VERSION_V1 {
            return Err(storage("registry version or extension count is unsupported"));
        }
        return Ok((
            Registry {
                schema_version: REGISTRY_VERSION,
                safe_mode: registry.safe_mode,
                extensions: registry.extensions,
            },
            true,
        ));
    }
    Err(storage("registry is malformed"))
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RegistryV1 {
    schema_version: u32,
    safe_mode: bool,
    extensions: Vec<RegistryEntry>,
}

fn load_trusted_publishers(root: &Path) -> Result<(Vec<TrustedPublisher>, Vec<OwnerPin>, bool), PersistentManagerError> {
    let path = root.join(TRUST_REGISTRY_FILE);
    if !path.exists() {
        return Ok((Vec::new(), Vec::new(), false));
    }
    let metadata = fs::metadata(&path).map_err(storage_error)?;
    if metadata.len() > MAX_TRUST_REGISTRY_BYTES {
        return Err(storage("trusted publisher registry exceeds size limit"));
    }
    let bytes = fs::read(path).map_err(storage_error)?;
    let (registry, migrated) = if let Ok(registry) = serde_json::from_slice::<TrustRegistry>(&bytes) {
        let migrated = registry.schema_version == TRUST_REGISTRY_VERSION_V1;
        if registry.schema_version != TRUST_REGISTRY_VERSION && registry.schema_version != TRUST_REGISTRY_VERSION_V1 {
            return Err(storage("trusted publisher registry version or count is unsupported"));
        }
        (registry, migrated)
    } else if let Ok(v1) = serde_json::from_slice::<TrustRegistryV1>(&bytes) {
        if v1.schema_version != TRUST_REGISTRY_VERSION_V1 {
            return Err(storage("trusted publisher registry version or count is unsupported"));
        }
        (
            TrustRegistry {
                schema_version: TRUST_REGISTRY_VERSION,
                publishers: v1.publishers,
                owner_pins: Vec::new(),
            },
            true,
        )
    } else {
        return Err(storage("trusted publisher registry is malformed"));
    };
    if registry.publishers.len() > MAX_TRUSTED_PUBLISHERS || registry.owner_pins.len() > MAX_OWNER_PINS {
        return Err(storage("trusted publisher registry version or count is unsupported"));
    }
    let mut publishers = BTreeMap::new();
    for entry in registry.publishers {
        if entry.label.trim().is_empty() || entry.label.len() > MAX_PUBLISHER_LABEL_BYTES || entry.label.chars().any(char::is_control) {
            return Err(storage("trusted publisher registry contains an invalid label"));
        }
        let key_file = PublisherKeyFile {
            schema_version: 1,
            algorithm: "ed25519".into(),
            key_id: entry.key_id,
            public_key: entry.public_key,
        };
        let key_bytes = serde_json::to_vec(&key_file).map_err(|_| storage("could not validate trusted publisher key"))?;
        let verified = parse_public_key_file(&key_bytes).map_err(|_| storage("trusted publisher fingerprint does not match its key"))?;
        let publisher = TrustedPublisher {
            key_id: verified.key_id.clone(),
            public_key: verified.public_key,
            label: entry.label,
        };
        if publishers.insert(publisher.key_id.clone(), publisher).is_some() {
            return Err(storage("trusted publisher registry contains duplicate keys"));
        }
    }
    let mut owner_pins = BTreeMap::new();
    for entry in registry.owner_pins {
        if !valid_extension_id(&entry.extension_id)
            || !crate::signature::valid_key_id(&entry.key_id)
            || entry.label.trim().is_empty()
            || entry.label.len() > MAX_PUBLISHER_LABEL_BYTES
            || entry.label.chars().any(char::is_control)
        {
            return Err(storage("trusted publisher registry contains an invalid owner pin"));
        }
        if !publishers.contains_key(&entry.key_id) {
            return Err(storage("trusted publisher registry contains an owner pin for an unknown key"));
        }
        let pin = OwnerPin {
            extension_id: entry.extension_id.clone(),
            key_id: entry.key_id,
            label: entry.label,
        };
        if owner_pins.insert(pin.extension_id.clone(), pin).is_some() {
            return Err(storage("trusted publisher registry contains duplicate owner pins"));
        }
    }
    Ok((publishers.into_values().collect(), owner_pins.into_values().collect(), migrated))
}

fn load_blocklist(root: &Path) -> Result<Vec<BlocklistEntry>, PersistentManagerError> {
    let path = root.join(BLOCKLIST_FILE);
    if !path.exists() {
        return Ok(Vec::new());
    }
    let metadata = fs::metadata(&path).map_err(storage_error)?;
    if metadata.len() > MAX_BLOCKLIST_BYTES {
        return Err(storage("blocklist exceeds size limit"));
    }
    let bytes = fs::read(path).map_err(storage_error)?;
    let file: BlocklistFile = serde_json::from_slice(&bytes).map_err(|_| storage("blocklist is malformed"))?;
    if file.schema_version != BLOCKLIST_VERSION {
        return Err(storage("blocklist version or entry count is unsupported"));
    }
    validate_blocklist(file.entries)
}

fn validate_blocklist(entries: Vec<BlocklistEntry>) -> Result<Vec<BlocklistEntry>, PersistentManagerError> {
    if entries.len() > MAX_BLOCKLIST_ENTRIES {
        return Err(storage("blocklist version or entry count is unsupported"));
    }
    let mut out = Vec::with_capacity(entries.len());
    for mut entry in entries {
        entry.reason = entry.reason.trim().to_owned();
        if entry.reason.is_empty() || entry.reason.len() > MAX_BLOCKLIST_REASON_BYTES || entry.reason.chars().any(char::is_control) {
            return Err(storage("blocklist contains an invalid reason"));
        }
        let has_selector =
            entry.extension_id.is_some() || entry.key_id.is_some() || entry.content_sha256.is_some() || entry.archive_sha256.is_some();
        if !has_selector {
            return Err(storage("blocklist entry has no selector"));
        }
        if let Some(id) = &entry.extension_id
            && !valid_extension_id(id)
        {
            return Err(storage("blocklist contains an invalid extension id"));
        }
        if let Some(key_id) = &entry.key_id
            && !crate::signature::valid_key_id(key_id)
        {
            return Err(storage("blocklist contains an invalid key id"));
        }
        if let Some(hash) = &entry.content_sha256
            && !valid_digest(hash)
        {
            return Err(storage("blocklist contains an invalid content hash"));
        }
        if let Some(hash) = &entry.archive_sha256
            && !valid_digest(hash)
        {
            return Err(storage("blocklist contains an invalid archive hash"));
        }
        out.push(entry);
    }
    Ok(out)
}

impl PersistentExtensionManager {
    fn save_blocklist(&self) -> Result<(), PersistentManagerError> {
        let file = BlocklistFile {
            schema_version: BLOCKLIST_VERSION,
            entries: self.blocklist.clone(),
        };
        let mut bytes = serde_json::to_vec_pretty(&file).map_err(|_| storage("could not serialize blocklist"))?;
        bytes.push(b'\n');
        if bytes.len() as u64 > MAX_BLOCKLIST_BYTES {
            return Err(storage("blocklist exceeds size limit"));
        }
        atomic_write(&self.root.join(BLOCKLIST_FILE), &bytes)
    }
}

fn blocklist_reason(
    blocklist: &[BlocklistEntry],
    extension_id: Option<&str>,
    key_id: Option<&str>,
    content_sha256: Option<&[u8; 32]>,
    archive_hash: Option<&str>,
) -> Option<String> {
    let content = content_sha256.map(|bytes| digest_hex(bytes));
    blocklist.iter().find_map(|entry| {
        let matches = entry.extension_id.as_deref().is_none_or(|value| Some(value) == extension_id)
            && entry.key_id.as_deref().is_none_or(|value| Some(value) == key_id)
            && entry
                .content_sha256
                .as_deref()
                .is_none_or(|value| content.as_deref() == Some(value))
            && entry.archive_sha256.as_deref().is_none_or(|value| Some(value) == archive_hash);
        matches.then(|| entry.reason.clone())
    })
}

fn entry_from_summary(summary: &ExtensionSummary, archive_sha256: String) -> RegistryEntry {
    let mut permissions: Vec<_> = summary
        .granted_permissions
        .iter()
        .map(|permission| permission.manifest_key().to_owned())
        .collect();
    permissions.sort();
    RegistryEntry {
        id: summary.manifest.id.clone(),
        archive_sha256,
        content_sha256: digest_hex(&summary.content_sha256),
        permissions,
        state: state_from_summary(summary),
        unverified_acknowledged: summary.unverified_acknowledged,
        accepted_rotation_from: None,
        owner_pin_key_id: None,
    }
}

fn state_from_summary(summary: &ExtensionSummary) -> StoredState {
    match summary.state {
        ExtensionState::Disabled => StoredState::Disabled,
        ExtensionState::Enabled => StoredState::Enabled,
        ExtensionState::Quarantined => StoredState::Quarantined,
    }
}

fn parse_permissions(keys: &[String]) -> Result<Vec<Permission>, PersistentManagerError> {
    let mut seen = HashSet::new();
    keys.iter()
        .map(|key| {
            let permission = Permission::from_manifest_key(key).ok_or_else(|| storage("registry contains an unknown permission"))?;
            if !seen.insert(permission) {
                return Err(storage("registry contains a duplicate permission"));
            }
            Ok(permission)
        })
        .collect()
}

fn valid_extension_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id.is_ascii()
        && id.split('.').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
                && part.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
                && part.as_bytes().last().is_some_and(u8::is_ascii_alphanumeric)
        })
}

fn valid_digest(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
}
fn digest_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|byte| format!("{byte:02x}")).collect()
}
fn package_path(root: &Path, id: &str, digest: &str) -> PathBuf {
    root.join("packages").join(format!("{id}-{digest}.ext"))
}

fn extension_storage_path(root: &Path, id: &str) -> PathBuf {
    root.join(EXTENSION_STORAGE_DIR).join(format!("{id}.json"))
}

fn write_immutable(path: &Path, bytes: &[u8]) -> Result<(), PersistentManagerError> {
    if path.exists() {
        let existing = fs::read(path).map_err(storage_error)?;
        return if existing == bytes {
            Ok(())
        } else {
            Err(storage("immutable package path contains different bytes"))
        };
    }
    atomic_write(path, bytes)
}

fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), PersistentManagerError> {
    let parent = path.parent().ok_or_else(|| storage("invalid storage path"))?;
    fs::create_dir_all(parent).map_err(storage_error)?;
    let sequence = TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let temp = path.with_extension(format!("tmp-{}-{sequence}", std::process::id()));
    let result = (|| {
        let mut file = OpenOptions::new().write(true).create_new(true).open(&temp).map_err(storage_error)?;
        file.write_all(bytes).map_err(storage_error)?;
        file.sync_all().map_err(storage_error)?;
        fs::rename(&temp, path).map_err(storage_error)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

fn remove_if_unreferenced(path: &Path) {
    let _ = fs::remove_file(path);
}
fn storage(message: &str) -> PersistentManagerError {
    PersistentManagerError::Storage(message.to_owned())
}
fn storage_error(error: std::io::Error) -> PersistentManagerError {
    PersistentManagerError::Storage(error.to_string())
}

#[cfg(test)]
mod extension_storage_tests {
    use super::*;

    #[test]
    fn storage_quota_rejection_preserves_previous_values() {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock")
            .as_nanos();
        let root = std::env::temp_dir().join(format!("aurora-extension-storage-quota-{}-{stamp}", std::process::id()));
        let store = PersistentExtensionManager::open(&root, Version::new(1, 0, 0)).expect("open store");
        let id = "dev.example.fixture";
        let original = vec![ExtensionStorageEntry {
            key: "saved".into(),
            value: "keep".into(),
        }];
        store.write_extension_storage(id, original.clone()).expect("write initial values");

        let oversized: Vec<_> = (0..9)
            .map(|index| ExtensionStorageEntry {
                key: format!("value-{index}"),
                value: "x".repeat(aurora_extension_api::MAX_STORAGE_VALUE_BYTES),
            })
            .collect();
        assert!(matches!(
            store.write_extension_storage(id, oversized),
            Err(PersistentManagerError::Storage(message)) if message == "extension storage quota exceeded"
        ));
        assert_eq!(store.read_extension_storage(id).expect("original values remain"), original);
        std::fs::remove_dir_all(root).expect("remove isolated test store");
    }

    #[test]
    fn corrupt_extension_storage_is_rejected_without_rewriting_it() {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock")
            .as_nanos();
        let root = std::env::temp_dir().join(format!("aurora-extension-storage-corrupt-{}-{stamp}", std::process::id()));
        let store = PersistentExtensionManager::open(&root, Version::new(1, 0, 0)).expect("open store");
        let id = "dev.example.fixture";
        let path = extension_storage_path(&root, id);
        std::fs::create_dir_all(path.parent().expect("storage directory")).expect("create storage directory");

        let cases = [
            b"not json".to_vec(),
            serde_json::to_vec(&serde_json::json!({
                "schema_version": EXTENSION_STORAGE_VERSION + 1,
                "entries": []
            }))
            .expect("unsupported schema"),
            serde_json::to_vec(&serde_json::json!({
                "schema_version": EXTENSION_STORAGE_VERSION,
                "entries": [
                    {"key": "duplicate", "value": "first"},
                    {"key": "duplicate", "value": "second"}
                ]
            }))
            .expect("duplicate keys"),
            serde_json::to_vec(&serde_json::json!({
                "schema_version": EXTENSION_STORAGE_VERSION,
                "entries": [{"key": "Bad Key", "value": "value"}]
            }))
            .expect("invalid key"),
            serde_json::to_vec(&serde_json::json!({
                "schema_version": EXTENSION_STORAGE_VERSION,
                "entries": [{"key": "valid", "value": "bad\nvalue"}]
            }))
            .expect("invalid value"),
            serde_json::to_vec(&serde_json::json!({
                "schema_version": EXTENSION_STORAGE_VERSION,
                "entries": (0..=aurora_extension_api::MAX_STORAGE_ENTRIES)
                    .map(|index| serde_json::json!({"key": format!("key-{index}"), "value": "v"}))
                    .collect::<Vec<_>>()
            }))
            .expect("excess entries"),
        ];

        for bytes in cases {
            std::fs::write(&path, &bytes).expect("write corrupt storage fixture");
            assert!(store.read_extension_storage(id).is_err());
            assert_eq!(std::fs::read(&path).expect("read original corrupt bytes"), bytes);
        }

        let oversized = vec![b' '; (MAX_EXTENSION_STORAGE_BYTES + 1) as usize];
        std::fs::write(&path, &oversized).expect("write oversized storage fixture");
        assert!(store.read_extension_storage(id).is_err());
        assert_eq!(std::fs::read(&path).expect("read original oversized bytes"), oversized);
        std::fs::remove_dir_all(root).expect("remove isolated test store");
    }
}

#[cfg(test)]
mod trust_hardening_tests {
    use super::*;
    use crate::signature::{SIGNATURE_MEMBER, generate_pkcs8, public_key_file, public_key_from_pkcs8, sign_manifest};
    use std::io::{Cursor, Write};
    use zip::{ZipWriter, write::SimpleFileOptions};

    fn temp_root(label: &str) -> PathBuf {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        std::env::temp_dir().join(format!("aurora-{label}-{}-{stamp}", std::process::id()))
    }

    fn archive(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        let options = SimpleFileOptions::default();
        for (name, bytes) in entries {
            writer.start_file(*name, options).expect("entry");
            writer.write_all(bytes).expect("bytes");
        }
        writer.finish().expect("archive").into_inner()
    }

    fn manifest(version: &str) -> String {
        format!(
            r#"{{"manifest_version":1,"id":"dev.example.fixture","name":"Fixture","version":"{version}","api":">=1.0.0, <2.0.0","entry":"module.wasm","permissions":[],"network_domains":[],"publisher":"Test"}}"#
        )
    }

    fn manifest_v2(version: &str, rotation: Option<(&str, &str)>) -> String {
        let rotation = rotation
            .map(|(prev, key)| format!(r#","rotation":{{"previous_key_id":"{prev}","key_id":"{key}"}}"#))
            .unwrap_or_default();
        format!(
            r#"{{"manifest_version":2,"id":"dev.example.fixture","name":"Fixture","version":"{version}","api":">=1.0.0, <2.0.0","entry":"module.wasm","permissions":[],"network_domains":[],"publisher":"Test","owner_id":"owner.dev.example"{rotation}}}"#
        )
    }

    fn wasm_module() -> Vec<u8> {
        crate::tests::copy_module()
    }

    fn unsigned_package(version: &str) -> Vec<u8> {
        archive(&[("manifest.json", manifest(version).as_bytes()), ("module.wasm", &wasm_module())])
    }

    fn signed_package(version: &str, pkcs8: &[u8]) -> Vec<u8> {
        let manifest_json = manifest(version);
        signed_package_with_manifest(&manifest_json, pkcs8)
    }

    fn signed_package_with_manifest(manifest_json: &str, pkcs8: &[u8]) -> Vec<u8> {
        let wasm = wasm_module();
        let unsigned = archive(&[("manifest.json", manifest_json.as_bytes()), ("module.wasm", &wasm)]);
        let pkg = crate::validate(&unsigned, &Version::new(1, 0, 0)).expect("unsigned package");
        let envelope = sign_manifest(&pkg.manifest, &pkg.content_sha256, pkcs8).expect("sign");
        let sig = crate::signature::encode_envelope(&envelope).expect("encode");
        archive(&[
            ("manifest.json", manifest_json.as_bytes()),
            ("module.wasm", &wasm),
            (SIGNATURE_MEMBER, &sig),
        ])
    }

    #[test]
    fn migrates_v1_registry_and_trust_to_v2() {
        let root = temp_root("ext-migrate-v1-v2");
        fs::create_dir_all(root.join("packages")).expect("packages");
        let bytes = unsigned_package("0.1.0");
        let hash = digest_hex(&bytes);
        let package_path = root.join("packages").join(format!("dev.example.fixture-{hash}.ext"));
        fs::write(&package_path, &bytes).expect("package");
        let registry_v1 = serde_json::json!({
            "schema_version": 1,
            "safe_mode": false,
            "extensions": [{
                "id": "dev.example.fixture",
                "archive_sha256": hash,
                "content_sha256": digest_hex(&crate::validate(&bytes, &Version::new(1,0,0)).expect("pkg").content_sha256),
                "permissions": [],
                "state": "disabled",
                "unverified_acknowledged": true
            }]
        });
        fs::write(root.join("registry.json"), serde_json::to_vec_pretty(&registry_v1).expect("json")).expect("write");
        let trust_v1 = serde_json::json!({
            "schema_version": 1,
            "publishers": []
        });
        fs::write(
            root.join("trusted_publishers.json"),
            serde_json::to_vec_pretty(&trust_v1).expect("json"),
        )
        .expect("write trust");

        let store = PersistentExtensionManager::open(&root, Version::new(1, 0, 0)).expect("open migrated store");
        assert_eq!(store.list().len(), 1);
        let reg: serde_json::Value = serde_json::from_slice(&fs::read(root.join("registry.json")).expect("read")).expect("parse");
        assert_eq!(reg["schema_version"], 2);
        let trust: serde_json::Value =
            serde_json::from_slice(&fs::read(root.join("trusted_publishers.json")).expect("read")).expect("parse");
        assert_eq!(trust["schema_version"], 2);
        assert!(trust["owner_pins"].is_array());
        fs::remove_dir_all(root).expect("cleanup");
    }

    #[test]
    fn malformed_blocklist_fails_closed() {
        let root = temp_root("ext-blocklist-malformed");
        fs::create_dir_all(&root).expect("root");
        fs::write(root.join(BLOCKLIST_FILE), b"{not json").expect("write");
        let err = match PersistentExtensionManager::open(&root, Version::new(1, 0, 0)) {
            Ok(_) => panic!("must fail closed"),
            Err(err) => err,
        };
        assert!(matches!(err, PersistentManagerError::Storage(_)));
        fs::remove_dir_all(root).expect("cleanup");
    }

    #[test]
    fn blocklist_blocks_install_update_enable_and_open() {
        let root = temp_root("ext-blocklist-flow");
        let pkcs8 = generate_pkcs8().expect("key");
        let signer = public_key_from_pkcs8(&pkcs8).expect("signer");
        let bytes = signed_package("0.1.0", &pkcs8);
        let mut store = PersistentExtensionManager::open(&root, Version::new(1, 0, 0)).expect("open");
        let key_file = serde_json::to_vec(&public_key_file(&signer.public_key)).expect("key file");
        store.trust_publisher(&key_file, "Fixture").expect("trust");
        store
            .set_blocklist(vec![BlocklistEntry {
                extension_id: Some("dev.example.fixture".into()),
                key_id: None,
                content_sha256: None,
                archive_sha256: None,
                reason: "local test".into(),
            }])
            .expect("set blocklist");
        let staged = store.stage_install(&bytes).expect("stage");
        let err = store
            .install_with_ack(staged, &bytes, &[], true, false, false)
            .expect_err("blocked install");
        assert!(matches!(err, PersistentManagerError::Manager(ManagerError::Blocked)));

        // Install allowed after unblock, then block by key and ensure enable/open fail/disable.
        store.set_blocklist(vec![]).expect("clear");
        let staged = store.stage_install(&bytes).expect("stage");
        store.install_with_ack(staged, &bytes, &[], false, false, false).expect("install");
        store
            .set_blocklist(vec![BlocklistEntry {
                extension_id: None,
                key_id: Some(signer.key_id.clone()),
                content_sha256: None,
                archive_sha256: None,
                reason: "key blocked".into(),
            }])
            .expect("block key");
        let err = store.enable("dev.example.fixture", &[]).expect_err("enable blocked");
        assert!(matches!(err, PersistentManagerError::Manager(ManagerError::Blocked)));
        drop(store);
        let reopened = PersistentExtensionManager::open(&root, Version::new(1, 0, 0)).expect("reopen");
        assert_eq!(reopened.list()[0].state, ExtensionState::Disabled);
        fs::remove_dir_all(root).expect("cleanup");
    }

    #[test]
    fn owner_pin_requires_pinned_key_and_rolls_back_on_registry_save_failure() {
        let root = temp_root("ext-owner-pin");
        let pkcs8_a = generate_pkcs8().expect("key a");
        let pkcs8_b = generate_pkcs8().expect("key b");
        let signer_a = public_key_from_pkcs8(&pkcs8_a).expect("signer a");
        let signer_b = public_key_from_pkcs8(&pkcs8_b).expect("signer b");
        let _bytes_a = signed_package("0.1.0", &pkcs8_a);
        let bytes_b = signed_package("0.1.1", &pkcs8_b);
        let mut store = PersistentExtensionManager::open(&root, Version::new(1, 0, 0)).expect("open");
        for (signer, label) in [(&signer_a, "A"), (&signer_b, "B")] {
            let key_file = serde_json::to_vec(&public_key_file(&signer.public_key)).expect("key");
            store.trust_publisher(&key_file, label).expect("trust");
        }
        store.pin_owner("dev.example.fixture", &signer_a.key_id, "Owner A").expect("pin");
        let err = match store.stage_install(&bytes_b) {
            Ok(staged) => store
                .install_with_ack(staged, &bytes_b, &[], true, false, false)
                .expect_err("pin mismatch"),
            Err(err) => err,
        };
        assert!(matches!(err, PersistentManagerError::Manager(ManagerError::OwnerPinMismatch)));

        // Rollback pin mutation when registry save fails after trust save.
        store.inject_registry_save_failure_after(0);
        let err = store
            .pin_owner("dev.example.fixture", &signer_b.key_id, "Owner B")
            .expect_err("save failure");
        assert!(matches!(err, PersistentManagerError::Storage(_)));
        assert_eq!(store.owner_pins()[0].key_id, signer_a.key_id);
        fs::remove_dir_all(root).expect("cleanup");
    }

    #[test]
    fn trust_registry_save_failure_rolls_back_and_uses_test_hook() {
        let root = temp_root("ext-trust-rollback");
        let pkcs8 = generate_pkcs8().expect("key");
        let signer = public_key_from_pkcs8(&pkcs8).expect("signer");
        let mut store = PersistentExtensionManager::open(&root, Version::new(1, 0, 0)).expect("open");
        store.inject_trust_registry_save_failure_after(0);
        let key_file = serde_json::to_vec(&public_key_file(&signer.public_key)).expect("key");
        let err = store.trust_publisher(&key_file, "Fixture").expect_err("injected failure");
        assert!(matches!(err, PersistentManagerError::Storage(_)));
        assert!(store.trusted_publishers().is_empty());
        fs::remove_dir_all(root).expect("cleanup");
    }

    #[test]
    fn manifest_v2_rotation_is_reviewed_without_silent_trust_transfer() {
        let root = temp_root("ext-rotation");
        let pkcs8_a = generate_pkcs8().expect("key a");
        let pkcs8_b = generate_pkcs8().expect("key b");
        let signer_a = public_key_from_pkcs8(&pkcs8_a).expect("signer a");
        let signer_b = public_key_from_pkcs8(&pkcs8_b).expect("signer b");
        let manifest_a = manifest_v2("0.1.0", None);
        let bytes_a = signed_package_with_manifest(&manifest_a, &pkcs8_a);
        let manifest_b = manifest_v2("0.2.0", Some((&signer_a.key_id, &signer_b.key_id)));
        let bytes_b = signed_package_with_manifest(&manifest_b, &pkcs8_b);

        let mut store = PersistentExtensionManager::open(&root, Version::new(1, 0, 0)).expect("open");
        let key_file_a = serde_json::to_vec(&public_key_file(&signer_a.public_key)).expect("key a");
        store.trust_publisher(&key_file_a, "A").expect("trust a");
        let staged = store.stage_install(&bytes_a).expect("stage a");
        store
            .install_with_ack(staged, &bytes_a, &[], true, false, false)
            .expect("install a");

        let staged = store.stage_update("dev.example.fixture", &bytes_b).expect("stage b");
        assert!(staged.review().publisher_identity_changed);
        let rotation = staged.review().rotation.as_ref().expect("rotation");
        assert_eq!(rotation.previous_key_id, signer_a.key_id);
        assert_eq!(rotation.key_id, signer_b.key_id);
        assert!(rotation.previous_key_trusted);
        let err = store
            .update_with_ack("dev.example.fixture", staged, &bytes_b, &[], true, false, false)
            .expect_err("ack required");
        assert!(
            matches!(
                err,
                PersistentManagerError::Manager(ManagerError::PublisherIdentityChanged)
                    | PersistentManagerError::Manager(ManagerError::UnverifiedAcknowledgementRequired)
            ),
            "unexpected error: {err:?}"
        );

        let staged = store.stage_update("dev.example.fixture", &bytes_b).expect("stage b");
        store
            .update_with_ack("dev.example.fixture", staged, &bytes_b, &[], true, true, true)
            .expect("explicit ack");
        assert!(
            matches!(
                store.list()[0].publisher_trust,
                crate::PublisherTrustStatus::UnverifiedPlugin { .. }
            ),
            "no silent trust transfer"
        );
        fs::remove_dir_all(root).expect("cleanup");
    }
}
