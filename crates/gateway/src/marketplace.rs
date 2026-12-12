//! Versioned official plugin catalog: the in-repository marketplace data plus the
//! shared query/verification logic consumed by Gateway admin, CLI, and future TUI/Web.
//!
//! The catalog ships embedded (`official-catalog.json`, `schema_version: 1`) and lists
//! only plugins that also exist as built-in presets. This first slice is local-only:
//! entries describe source-built binaries, every shipped entry is `unverified`, and no
//! download URL or signature exists. Online installation stays disabled until signed
//! catalog metadata, artifact authenticity, and per-plugin credential confinement land
//! (see `openspec/changes/official-marketplace-local-catalog/design.md`).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use monoharness_protocol::ProtocolVersion;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::attachments::sha256_hex;
use crate::config::PluginKind;
use crate::plugin_presets::{PluginTier, find_plugin_preset};

/// Catalog schema version supported by this build.
pub const OFFICIAL_CATALOG_SCHEMA_VERSION: u32 = 1;

/// Embedded official catalog JSON (reviewed together with this module).
pub const OFFICIAL_CATALOG_JSON: &str = include_str!("official-catalog.json");

/// Versioned official catalog document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OfficialCatalog {
    pub schema_version: u32,
    pub catalog_version: String,
    pub default_locale: String,
    pub publisher: String,
    pub entries: Vec<OfficialCatalogEntry>,
}

/// One official catalog entry. IDs match built-in preset IDs unchanged.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OfficialCatalogEntry {
    pub id: String,
    pub display_name: String,
    pub description: String,
    pub publisher: String,
    pub version: String,
    pub platform: String,
    pub kind: PluginKind,
    pub tier: PluginTier,
    pub binary: String,
    /// Capability ids from the source manifest technical metadata.
    #[serde(default)]
    pub capabilities: Vec<String>,
    pub waist2_compatibility: Waist2Compatibility,
    pub requested_access: RequestedAccess,
    pub localized_copy: BTreeMap<String, LocalizedCopy>,
    pub artifact: ArtifactMetadata,
}

/// Inclusive Waist-2 protocol range an entry supports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Waist2Compatibility {
    pub min_major: u16,
    pub min_minor: u16,
    pub max_major: u16,
    pub max_minor: u16,
}

impl Waist2Compatibility {
    /// True when `supported` lies inside this inclusive range. Ranges are
    /// single-major by validation, matching the protocol compatibility rule.
    #[must_use]
    pub fn is_compatible_with(&self, supported: ProtocolVersion) -> bool {
        self.is_well_formed()
            && (self.min_major, self.min_minor) <= (supported.major, supported.minor)
            && (supported.major, supported.minor) <= (self.max_major, self.max_minor)
    }

    fn is_well_formed(&self) -> bool {
        (self.min_major, self.min_minor) <= (self.max_major, self.max_minor)
            && self.min_major == self.max_major
    }
}

/// Access an entry asks the operator/Gateway for. Secret *names* only, never values.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RequestedAccess {
    pub secrets: Vec<String>,
    pub pairing_required: bool,
    pub network_access: bool,
}

/// Beginner-friendly public copy for one locale, ingested from the extraction
/// manifests by `scripts/generate-official-catalog.py`: the catalog embeds the
/// generated snapshot, so runtime needs no sibling repositories. Titles are
/// brand names only (for example `Telegram`, `WhatsApp`), never repository
/// names such as `Mono-Telegram`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LocalizedCopy {
    pub display_name: String,
    pub summary: String,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub setup_guidance: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permissions: Option<String>,
    /// Capability id to beginner-friendly label for this locale.
    #[serde(default)]
    pub labels: BTreeMap<String, String>,
}

fn normalize_locale(tag: &str) -> String {
    let lowered = tag.trim().to_ascii_lowercase().replace('_', "-");
    lowered.split('-').next().unwrap_or_default().to_owned()
}

fn has_forbidden_title_prefix(name: &str) -> bool {
    name.starts_with("Mono-") || name.starts_with("Mono ")
}

/// Artifact availability for an entry. This slice ships `local_build` only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArtifactKind {
    LocalBuild,
    Downloadable,
}

/// Verification state of an entry artifact. `Unverified` is the shipped state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerificationStatus {
    Unverified,
    Sha256Verified,
}

/// Artifact verification metadata. Nulls mean "no such artifact claim exists".
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArtifactMetadata {
    pub kind: ArtifactKind,
    pub download_url: Option<String>,
    pub sha256: Option<String>,
    pub signature: Option<String>,
    pub verification_status: VerificationStatus,
}

/// Errors from catalog parsing, validation, and lookup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MarketplaceError {
    Parse(String),
    UnsupportedSchemaVersion(u32),
    Validation(String),
    UnknownPlugin(String),
}

impl fmt::Display for MarketplaceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Parse(detail) => write!(f, "invalid official catalog JSON: {detail}"),
            Self::UnsupportedSchemaVersion(v) => {
                write!(f, "unsupported official catalog schema_version {v}")
            }
            Self::Validation(detail) => write!(f, "invalid official catalog: {detail}"),
            Self::UnknownPlugin(id) => write!(f, "unknown official catalog entry '{id}'"),
        }
    }
}

impl std::error::Error for MarketplaceError {}

fn is_valid_sha256_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b) || (b'A'..=b'F').contains(&b))
}

impl OfficialCatalogEntry {
    /// Computed, fail-closed online-install approval. Never trusts a serialized
    /// flag: requires verified status and a well-formed SHA-256 digest.
    #[must_use]
    pub fn is_approved_for_online_install(&self) -> bool {
        self.artifact.verification_status == VerificationStatus::Sha256Verified
            && self
                .artifact
                .sha256
                .as_deref()
                .is_some_and(is_valid_sha256_hex)
    }

    /// Verifies fixture/artifact bytes against this entry digest. Unverified
    /// entries and malformed digests always fail; no signature check is claimed.
    #[must_use]
    pub fn verify_artifact_sha256(&self, bytes: &[u8]) -> bool {
        if !self.is_approved_for_online_install() {
            return false;
        }
        let expected = self.artifact.sha256.as_deref().unwrap_or_default();
        sha256_hex(bytes).eq_ignore_ascii_case(expected)
    }

    /// Resolves beginner-friendly copy. Absent preference uses the catalog
    /// default locale. An explicit locale tries its primary subtag, then `en`,
    /// then canonical preset copy. Technical metadata stays separate.
    #[must_use]
    pub fn copy_for_locale(&self, locale: Option<&str>, default_locale: &str) -> LocalizedCopy {
        let mut candidates: Vec<String> = Vec::new();
        match locale {
            Some(tag) => candidates.push(normalize_locale(tag)),
            None => candidates.push(normalize_locale(default_locale)),
        }
        candidates.push("en".to_owned());
        for candidate in &candidates {
            if let Some(copy) = self.localized_copy.get(candidate) {
                return copy.clone();
            }
        }
        LocalizedCopy {
            display_name: self.display_name.clone(),
            summary: self.description.clone(),
            description: self.description.clone(),
            setup_guidance: None,
            permissions: None,
            labels: BTreeMap::new(),
        }
    }

    /// Serializes the entry enriched with the computed approval flag for query
    /// surfaces (Gateway admin JSON, CLI `--json`).
    #[must_use]
    pub fn to_query_value(&self) -> Value {
        let mut value = serde_json::to_value(self).unwrap_or(Value::Null);
        if let Value::Object(map) = &mut value {
            map.insert(
                "approved_for_online_install".to_owned(),
                Value::Bool(self.is_approved_for_online_install()),
            );
        }
        value
    }
}

impl OfficialCatalog {
    /// Parses catalog JSON with strict (deny-unknown-fields) typing.
    pub fn parse(json_text: &str) -> Result<Self, MarketplaceError> {
        serde_json::from_str(json_text).map_err(|e| MarketplaceError::Parse(e.to_string()))
    }

    /// Structural validation: supported schema, unique non-empty ids, required
    /// metadata present, well-formed Waist-2 ranges, and no verified claim
    /// without a well-formed digest.
    pub fn validate(&self) -> Result<(), MarketplaceError> {
        if self.schema_version != OFFICIAL_CATALOG_SCHEMA_VERSION {
            return Err(MarketplaceError::UnsupportedSchemaVersion(
                self.schema_version,
            ));
        }
        if self.catalog_version.trim().is_empty()
            || self.default_locale.trim().is_empty()
            || self.publisher.trim().is_empty()
        {
            return Err(MarketplaceError::Validation(
                "catalog_version and publisher must not be empty".to_owned(),
            ));
        }
        if self.entries.is_empty() {
            return Err(MarketplaceError::Validation(
                "catalog must contain at least one entry".to_owned(),
            ));
        }
        let mut seen = BTreeSet::new();
        for entry in &self.entries {
            if entry.id.trim().is_empty()
                || entry.publisher.trim().is_empty()
                || entry.version.trim().is_empty()
                || entry.platform.trim().is_empty()
                || entry.binary.trim().is_empty()
            {
                return Err(MarketplaceError::Validation(format!(
                    "entry '{}' has empty required metadata",
                    entry.id
                )));
            }
            if has_forbidden_title_prefix(&entry.display_name) {
                return Err(MarketplaceError::Validation(format!(
                    "entry '{}' title must be a brand name without the Mono prefix",
                    entry.id
                )));
            }
            let mut seen_capabilities = BTreeSet::new();
            for capability in &entry.capabilities {
                if capability.trim().is_empty() || !seen_capabilities.insert(capability.clone()) {
                    return Err(MarketplaceError::Validation(format!(
                        "entry '{}' has an empty or duplicate capability id",
                        entry.id
                    )));
                }
            }
            for (locale, copy) in &entry.localized_copy {
                if locale.trim().is_empty()
                    || copy.display_name.trim().is_empty()
                    || copy.summary.trim().is_empty()
                    || copy.description.trim().is_empty()
                    || has_forbidden_title_prefix(&copy.display_name)
                {
                    return Err(MarketplaceError::Validation(format!(
                        "entry '{}' locale '{}' has invalid public copy",
                        entry.id, locale
                    )));
                }
            }
            if !seen.insert(entry.id.clone()) {
                return Err(MarketplaceError::Validation(format!(
                    "duplicate catalog entry id '{}'",
                    entry.id
                )));
            }
            if !entry.waist2_compatibility.is_well_formed() {
                return Err(MarketplaceError::Validation(format!(
                    "entry '{}' has an invalid waist2_compatibility range",
                    entry.id
                )));
            }
            if entry.artifact.verification_status == VerificationStatus::Sha256Verified
                && !entry
                    .artifact
                    .sha256
                    .as_deref()
                    .is_some_and(is_valid_sha256_hex)
            {
                return Err(MarketplaceError::Validation(format!(
                    "entry '{}' claims sha256 verification without a valid sha256 digest",
                    entry.id
                )));
            }
            if entry
                .artifact
                .sha256
                .as_deref()
                .is_some_and(|digest| !digest.is_empty() && !is_valid_sha256_hex(digest))
            {
                return Err(MarketplaceError::Validation(format!(
                    "entry '{}' carries a malformed sha256 digest",
                    entry.id
                )));
            }
        }
        Ok(())
    }

    /// Cross-validation against the built-in preset registry: ids must exist
    /// and descriptive/access fields must match the preset exactly.
    pub fn validate_against_presets(&self) -> Result<(), MarketplaceError> {
        for entry in &self.entries {
            let preset = find_plugin_preset(&entry.id).ok_or_else(|| {
                MarketplaceError::Validation(format!(
                    "catalog entry '{}' has no matching built-in plugin preset",
                    entry.id
                ))
            })?;
            let mismatch = entry.display_name != preset.display_name
                || entry.description != preset.description
                || entry.kind != preset.kind
                || entry.tier != preset.tier
                || entry.binary != preset.binary
                || entry.requested_access.secrets != preset.secret_hints
                || entry.requested_access.pairing_required != preset.needs_pairing;
            if mismatch {
                return Err(MarketplaceError::Validation(format!(
                    "catalog entry '{}' metadata does not match plugin preset '{}'",
                    entry.id, preset.id
                )));
            }
        }
        Ok(())
    }

    /// Full validation applied to the shipped catalog.
    pub fn validate_shipped(&self) -> Result<(), MarketplaceError> {
        self.validate()?;
        self.validate_against_presets()
    }

    /// Looks up one entry by canonical id.
    #[must_use]
    pub fn find_entry(&self, id: &str) -> Option<&OfficialCatalogEntry> {
        self.entries.iter().find(|entry| entry.id == id)
    }

    /// Query JSON for `marketplace.catalog`: catalog fields plus enriched entries.
    #[must_use]
    pub fn to_query_value(&self) -> Value {
        json!({
            "schema_version": self.schema_version,
            "catalog_version": self.catalog_version,
            "publisher": self.publisher,
            "entries": self.entries.iter().map(OfficialCatalogEntry::to_query_value).collect::<Vec<_>>(),
        })
    }

    /// Query JSON for `marketplace.info`.
    pub fn info_query_value(&self, id: &str) -> Result<Value, MarketplaceError> {
        let entry = self
            .find_entry(id)
            .ok_or_else(|| MarketplaceError::UnknownPlugin(id.to_owned()))?;
        Ok(json!({
            "schema_version": self.schema_version,
            "catalog_version": self.catalog_version,
            "publisher": self.publisher,
            "entry": entry.to_query_value(),
        }))
    }
}

impl OfficialCatalog {
    /// `marketplace.info` with an optional locale: always adds `resolved_copy`.
    /// Absent locale uses the catalog default; an explicit locale tries its
    /// primary subtag, then `en`, then canonical preset copy.
    pub fn info_query_value_for_locale(
        &self,
        id: &str,
        locale: Option<&str>,
    ) -> Result<Value, MarketplaceError> {
        let mut value = self.info_query_value(id)?;
        let entry = self
            .find_entry(id)
            .ok_or_else(|| MarketplaceError::UnknownPlugin(id.to_owned()))?;
        let copy = entry.copy_for_locale(locale, &self.default_locale);
        if let Value::Object(map) = &mut value {
            map.insert(
                "resolved_copy".to_owned(),
                serde_json::to_value(copy).unwrap_or(Value::Null),
            );
        }
        Ok(value)
    }
}

/// Parses and fully validates the embedded shipped catalog.
pub fn official_catalog() -> Result<OfficialCatalog, MarketplaceError> {
    let catalog = OfficialCatalog::parse(OFFICIAL_CATALOG_JSON)?;
    catalog.validate_shipped()?;
    Ok(catalog)
}

#[cfg(test)]
mod tests {
    use super::*;
    use monoharness_protocol::CURRENT_PROTOCOL_VERSION;

    fn shipped() -> OfficialCatalog {
        official_catalog().expect("shipped catalog parses and validates")
    }

    #[test]
    fn shipped_catalog_lists_telegram_and_whatsapp_with_unchanged_ids() {
        let catalog = shipped();
        assert_eq!(catalog.schema_version, OFFICIAL_CATALOG_SCHEMA_VERSION);
        assert!(!catalog.catalog_version.is_empty());
        assert_eq!(catalog.publisher, "MonoHarness");
        let ids: Vec<&str> = catalog.entries.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, vec!["telegram", "whatsapp"]);

        let telegram = catalog.find_entry("telegram").expect("telegram entry");
        assert_eq!(telegram.publisher, "MonoHarness");
        assert_eq!(telegram.version, "0.1.0");
        assert_eq!(telegram.binary, "body-telegram");
        assert_eq!(telegram.kind, PluginKind::Adapter);
        assert_eq!(telegram.tier, PluginTier::Production);
        assert_eq!(
            telegram.requested_access.secrets,
            vec!["TELEGRAM_BOT_TOKEN".to_owned()]
        );
        assert!(!telegram.requested_access.pairing_required);
        assert!(telegram.requested_access.network_access);

        let whatsapp = catalog.find_entry("whatsapp").expect("whatsapp entry");
        assert_eq!(whatsapp.binary, "body-whatsapp");
        assert!(whatsapp.requested_access.secrets.is_empty());
        assert!(whatsapp.requested_access.pairing_required);
        assert!(whatsapp.requested_access.network_access);
    }

    #[test]
    fn shipped_entries_are_unverified_and_never_approved_online() {
        let catalog = shipped();
        for entry in &catalog.entries {
            assert_eq!(entry.artifact.kind, ArtifactKind::LocalBuild);
            assert_eq!(entry.artifact.download_url, None);
            assert_eq!(entry.artifact.sha256, None);
            assert_eq!(entry.artifact.signature, None);
            assert_eq!(
                entry.artifact.verification_status,
                VerificationStatus::Unverified
            );
            assert!(!entry.is_approved_for_online_install());
            assert!(!entry.verify_artifact_sha256(b"fixture-bytes"));
            assert_eq!(entry.to_query_value()["approved_for_online_install"], false);
        }
    }

    #[test]
    fn shipped_ranges_cover_current_protocol_version() {
        let catalog = shipped();
        for entry in &catalog.entries {
            assert!(
                entry
                    .waist2_compatibility
                    .is_compatible_with(CURRENT_PROTOCOL_VERSION),
                "'{}' must declare compatibility with current protocol {}",
                entry.id,
                CURRENT_PROTOCOL_VERSION
            );
        }
        let range = Waist2Compatibility {
            min_major: 1,
            min_minor: 0,
            max_major: 1,
            max_minor: 0,
        };
        assert!(range.is_compatible_with(ProtocolVersion::new(1, 0)));
        assert!(!range.is_compatible_with(ProtocolVersion::new(2, 0)));
        assert!(!range.is_compatible_with(ProtocolVersion::new(1, 1)));
    }

    #[test]
    fn fixture_entry_verifies_only_matching_bytes() {
        let bytes = b"offline-fixture-package-bytes";
        let digest = sha256_hex(bytes);
        let mut entry = shipped().find_entry("telegram").unwrap().clone();
        entry.artifact.kind = ArtifactKind::Downloadable;
        entry.artifact.verification_status = VerificationStatus::Sha256Verified;
        entry.artifact.sha256 = Some(digest);
        assert!(entry.is_approved_for_online_install());
        assert!(entry.verify_artifact_sha256(bytes));
        assert!(!entry.verify_artifact_sha256(b"tampered-bytes"));
    }

    #[test]
    fn validation_rejects_unsupported_schema_duplicates_and_bad_ranges() {
        let mut catalog = shipped();
        catalog.schema_version = 99;
        assert_eq!(
            catalog.validate(),
            Err(MarketplaceError::UnsupportedSchemaVersion(99))
        );

        let mut catalog = shipped();
        let duplicate = catalog.entries[0].clone();
        catalog.entries.push(duplicate);
        assert!(matches!(
            catalog.validate(),
            Err(MarketplaceError::Validation(_))
        ));

        let mut catalog = shipped();
        catalog.entries[0].waist2_compatibility.min_minor = 7;
        assert!(matches!(
            catalog.validate(),
            Err(MarketplaceError::Validation(_))
        ));
    }

    #[test]
    fn validation_rejects_verified_claims_without_valid_digest() {
        let mut catalog = shipped();
        catalog.entries[0].artifact.verification_status = VerificationStatus::Sha256Verified;
        assert!(matches!(
            catalog.validate(),
            Err(MarketplaceError::Validation(_))
        ));
        assert!(!catalog.entries[0].is_approved_for_online_install());

        let mut catalog = shipped();
        catalog.entries[0].artifact.sha256 = Some("not-hex".to_owned());
        assert!(matches!(
            catalog.validate(),
            Err(MarketplaceError::Validation(_))
        ));
        assert!(!catalog.entries[0].is_approved_for_online_install());
    }

    #[test]
    fn preset_cross_validation_rejects_drift_and_unknown_ids() {
        let mut catalog = shipped();
        catalog.entries[0].binary = "body-other".to_owned();
        assert!(matches!(
            catalog.validate_against_presets(),
            Err(MarketplaceError::Validation(_))
        ));

        let mut catalog = shipped();
        catalog.entries[0].id = "does-not-exist".to_owned();
        assert!(matches!(
            catalog.validate_against_presets(),
            Err(MarketplaceError::Validation(_))
        ));
    }

    #[test]
    fn query_values_enrich_entries_and_reject_unknown_info() {
        let catalog = shipped();
        let value = catalog.to_query_value();
        assert_eq!(value["schema_version"], OFFICIAL_CATALOG_SCHEMA_VERSION);
        assert_eq!(value["entries"][0]["id"], "telegram");
        assert_eq!(value["entries"][0]["approved_for_online_install"], false);

        let info = catalog.info_query_value("whatsapp").expect("whatsapp info");
        assert_eq!(info["entry"]["id"], "whatsapp");
        assert_eq!(info["entry"]["requested_access"]["pairing_required"], true);
        assert_eq!(
            catalog.info_query_value("does-not-exist"),
            Err(MarketplaceError::UnknownPlugin("does-not-exist".to_owned()))
        );
    }

    #[test]
    fn shipped_localized_copy_matches_extraction_manifests() {
        let catalog = shipped();
        assert_eq!(catalog.default_locale, "id");
        assert_eq!(catalog.catalog_version, "1.1.0");

        let telegram = catalog.find_entry("telegram").expect("telegram entry");
        let id_copy = &telegram.localized_copy["id"];
        assert_eq!(id_copy.display_name, "Telegram");
        assert_eq!(
            id_copy.summary,
            "Ngobrol dengan agen Anda di chat pribadi dan grup Telegram."
        );
        assert_eq!(id_copy.labels["chat.speak"], "Kirim Pesan");
        let en_copy = &telegram.localized_copy["en"];
        assert_eq!(en_copy.display_name, "Telegram");
        assert_eq!(
            en_copy.summary,
            "Talk with your agent in Telegram private chats and groups."
        );
        assert_eq!(en_copy.labels["chat.speak"], "Send Messages");
        assert!(
            telegram
                .capabilities
                .iter()
                .any(|capability| capability == "chat.send_buttons"),
            "telegram capabilities must come from its manifest technical metadata"
        );

        let whatsapp = catalog.find_entry("whatsapp").expect("whatsapp entry");
        assert_eq!(whatsapp.localized_copy["id"].display_name, "WhatsApp");
        assert_eq!(
            whatsapp.localized_copy["id"].summary,
            "Ngobrol dengan agen Anda dari WhatsApp di ponsel yang sudah Anda bawa."
        );
        assert_eq!(
            whatsapp.localized_copy["en"].summary,
            "Talk with your agent from WhatsApp on the phone you already carry."
        );
    }

    #[test]
    fn copy_resolution_absent_uses_default_explicit_unsupported_uses_en() {
        let catalog = shipped();
        let whatsapp = catalog.find_entry("whatsapp").expect("whatsapp entry");
        let id_summary = "Ngobrol dengan agen Anda dari WhatsApp di ponsel yang sudah Anda bawa.";
        let en_summary = "Talk with your agent from WhatsApp on the phone you already carry.";

        assert_eq!(whatsapp.copy_for_locale(None, "id").summary, id_summary);
        assert_eq!(
            whatsapp.copy_for_locale(Some("id"), "id").summary,
            id_summary
        );

        let en = whatsapp.copy_for_locale(Some("en-US"), "id");
        assert_eq!(en.display_name, "WhatsApp");
        assert_eq!(en.summary, en_summary);

        // Explicit but unsupported locale falls back to en, not the default.
        assert_eq!(
            whatsapp.copy_for_locale(Some("fr"), "id").summary,
            en_summary
        );

        let mut bare = whatsapp.clone();
        bare.localized_copy.clear();
        let preset = bare.copy_for_locale(Some("de"), "id");
        assert_eq!(preset.display_name, bare.display_name);
        assert_eq!(preset.summary, bare.description);
    }

    #[test]
    fn validation_rejects_mono_prefixed_titles_and_empty_public_copy() {
        let mut catalog = shipped();
        catalog.entries[0]
            .localized_copy
            .get_mut("id")
            .expect("id copy")
            .display_name = "Mono-Telegram".to_owned();
        assert!(matches!(
            catalog.validate(),
            Err(MarketplaceError::Validation(_))
        ));

        let mut catalog = shipped();
        catalog.entries[1]
            .localized_copy
            .get_mut("en")
            .expect("en copy")
            .summary = String::new();
        assert!(matches!(
            catalog.validate(),
            Err(MarketplaceError::Validation(_))
        ));

        let mut catalog = shipped();
        let duplicate = catalog.entries[0].capabilities[0].clone();
        catalog.entries[0].capabilities.push(duplicate);
        assert!(matches!(
            catalog.validate(),
            Err(MarketplaceError::Validation(_))
        ));
    }

    #[test]
    fn info_query_with_locale_adds_resolved_copy() {
        let catalog = shipped();
        let info = catalog
            .info_query_value_for_locale("whatsapp", Some("en"))
            .expect("whatsapp en info");
        assert_eq!(info["resolved_copy"]["display_name"], "WhatsApp");
        assert_eq!(
            info["resolved_copy"]["summary"],
            "Talk with your agent from WhatsApp on the phone you already carry."
        );
        assert_eq!(
            info["resolved_copy"]["labels"]["chat.speak"],
            "Send Messages"
        );

        // Absent locale resolves through the catalog default (id).
        let without = catalog
            .info_query_value_for_locale("whatsapp", None)
            .expect("whatsapp info");
        assert_eq!(
            without["resolved_copy"]["summary"],
            "Ngobrol dengan agen Anda dari WhatsApp di ponsel yang sudah Anda bawa."
        );
    }

    #[test]
    fn parse_rejects_unknown_fields() {
        let mut value: Value = serde_json::from_str(OFFICIAL_CATALOG_JSON).unwrap();
        value["entries"][0]["invented_field"] = json!(true);
        let text = value.to_string();
        assert!(matches!(
            OfficialCatalog::parse(&text),
            Err(MarketplaceError::Parse(_))
        ));
    }
}
