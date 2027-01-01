//! Experimental and audited conversions between player-save layouts.

use std::cell::Cell;

use super::{
    GameSnapshot, GameSnapshotHeader, GameSnapshotPreamble, SNAPSHOT_ENVELOPE_VERSION,
    SNAPSHOT_PRODUCT_MAGIC, SnapshotError, save_codec, snapshot_layout,
};

const MIGRATION_ENVELOPE_VERSION: u32 = 2;
const V0_3_9: u32 = 0xFD30_A463;
const LAYOUT_HASH_TOP_BIT: u32 = 0x8000_0000;

thread_local! {
    /// When set, `ScenarioSession::dynamic_house_sources`,
    /// `ControlAuthority::primary_scope_overrides`, and
    /// `LocalViewIdentity::pending_mid_join_source` (the 3 fields added in
    /// 1.0.4 mid-join after the 1.0.0–1.0.3 / `0xB8F43540` layout) default
    /// without reading bytes from the positional bincode stream.
    static OMIT_MID_JOIN_SESSION_FIELDS: Cell<bool> = const { Cell::new(false) };
}

struct OmitMidJoinFieldsGuard(bool);

impl Drop for OmitMidJoinFieldsGuard {
    fn drop(&mut self) {
        OMIT_MID_JOIN_SESSION_FIELDS.with(|flag| flag.set(self.0));
    }
}

fn with_omit_mid_join_session_fields<R>(f: impl FnOnce() -> R) -> R {
    let prev = OMIT_MID_JOIN_SESSION_FIELDS.with(|flag| flag.replace(true));
    let _guard = OmitMidJoinFieldsGuard(prev);
    f()
}

/// Deserializer hook for the 3 mid-join session fields added after layout
/// `0xB8F43540`. Does not affect `Serialize`, so `traced_snapshot_layout()`
/// remains byte-identical for current builds.
pub(crate) fn deserialize_omitting_mid_join_field<'de, T, D>(
    deserializer: D,
) -> Result<T, D::Error>
where
    T: Default + serde::Deserialize<'de>,
    D: serde::Deserializer<'de>,
{
    if OMIT_MID_JOIN_SESSION_FIELDS.with(Cell::get) {
        Ok(T::default())
    } else {
        T::deserialize(deserializer)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum MigrationError {
    #[error("this build's envelope version {0} does not support save migration")]
    UnsupportedTarget(u32),
    #[error("the save uses legacy layout {0:#010x}; experimental conversion requires a layout-hashed v2 save")]
    UnsupportedSource(u32),
    #[error("the save is already in the current build's layout")]
    AlreadyCurrent,
    #[error("unexpected bytes after the saved world")]
    TrailingBytes,
    #[error("entity {0} was saved in a map tunnel; finish transit in the previous version and save again")]
    TunnelTransit(u64),
    #[error(transparent)]
    HeaderOrState(#[from] SnapshotError),
    #[error(transparent)]
    Decode(#[from] save_codec::Error),
}

/// Whether the header names an eligible older/other-version layout-hashed save
/// for experimental one-click conversion to the current build. Eligibility only
/// inspects metadata; `migrate()` still validates the full decoded world.
pub fn supports(header: &GameSnapshotHeader) -> bool {
    header.product_magic == SNAPSHOT_PRODUCT_MAGIC
        && header.envelope_version == MIGRATION_ENVELOPE_VERSION
        && SNAPSHOT_ENVELOPE_VERSION == MIGRATION_ENVELOPE_VERSION
        && (header.layout & LAYOUT_HASH_TOP_BIT) != 0
        && header.layout != snapshot_layout()
        && header.compatibility().matches_build()
}

fn decode_snapshot_for_migration(bytes: &[u8]) -> Result<(GameSnapshot, bool), MigrationError> {
    // 1. Try current binary layout first (layout hash changed without field shift).
    let primary = save_codec::deserialize_with_remainder::<GameSnapshot>(bytes);
    if let Ok((snapshot, remainder)) = primary {
        if remainder.is_empty() {
            return Ok((snapshot, false));
        }
        // Trailing bytes can happen if a legacy layout happens to decode a
        // shorter prefix before mismatching; fall through to schema adapter.
        if let Ok((legacy_snapshot, legacy_rem)) = with_omit_mid_join_session_fields(|| {
            save_codec::deserialize_with_remainder::<GameSnapshot>(bytes)
        }) && legacy_rem.is_empty()
        {
            return Ok((legacy_snapshot, true));
        }
        return Err(MigrationError::TrailingBytes);
    }

    // 2. Try pre-1.0.4 (0xB8F43540 / campaign opening saves) schema adapter
    //    omitting the 3 mid-join fields added to ScenarioSession/ControlAuthority.
    match with_omit_mid_join_session_fields(|| {
        save_codec::deserialize_with_remainder::<GameSnapshot>(bytes)
    }) {
        Ok((snapshot, remainder)) if remainder.is_empty() => Ok((snapshot, true)),
        Ok(_) => Err(MigrationError::TrailingBytes),
        Err(_) => Err(MigrationError::Decode(primary.err().unwrap())),
    }
}

/// Experimentally convert a lower/other-version player save to the current
/// build's `snapshot_layout()` in memory.
///
/// Decodes and validates the full `GameSnapshot` (using both the current layout
/// and the pre-1.0.4 `0xB8F43540` schema adapter when needed) before modifying
/// `bytes`. If conversion fails, `bytes` is left untouched.
pub fn migrate(bytes: &mut Vec<u8>) -> Result<(), MigrationError> {
    if SNAPSHOT_ENVELOPE_VERSION != MIGRATION_ENVELOPE_VERSION {
        return Err(MigrationError::UnsupportedTarget(SNAPSHOT_ENVELOPE_VERSION));
    }
    let target = snapshot_layout();

    let preamble = GameSnapshot::read_preamble(bytes)?;
    GameSnapshot::validate_version(preamble.envelope_version)?;
    if preamble.layout == target {
        return Err(MigrationError::AlreadyCurrent);
    }
    if (preamble.layout & LAYOUT_HASH_TOP_BIT) == 0 {
        return Err(MigrationError::UnsupportedSource(preamble.layout));
    }
    GameSnapshot::read_compatible_header(bytes)?;

    let (mut snapshot, reserialize_required) = decode_snapshot_for_migration(bytes)?;
    GameSnapshot::validate_admitted(&mut snapshot)?;
    snapshot.require_player_resources()?;
    if preamble.layout == V0_3_9
        && let Some((id, _)) = snapshot
            .sim
            .substrate
            .entities
            .iter_sorted()
            .find(|(_, entity)| entity.low_bridge_tube_state.is_some())
    {
        return Err(MigrationError::TunnelTransit(id));
    }

    if reserialize_required {
        snapshot.layout = target;
        let encoded = save_codec::serialize(&snapshot)?;
        *bytes = encoded;
    } else {
        let target_preamble = save_codec::serialize(&GameSnapshotPreamble {
            layout: target,
            ..preamble
        })?;
        let output = bytes
            .get_mut(..target_preamble.len())
            .ok_or(save_codec::Error::UnexpectedEnd)?;
        output.copy_from_slice(&target_preamble);
    }
    Ok(())
}

#[cfg(all(test, tests_sim_p_s))]
mod tests {
    use super::*;
    use crate::sim::world::Simulation;

    #[test]
    fn migration_leaves_unsupported_and_invalid_snapshots_byte_exact() {
        // Legacy pre-hash counter layout (top bit unset) must be refused cleanly.
        let legacy_layout = 42_u32;
        let mut bytes = save_codec::serialize(&GameSnapshotPreamble {
            product_magic: SNAPSHOT_PRODUCT_MAGIC,
            envelope_version: SNAPSHOT_ENVELOPE_VERSION,
            layout: legacy_layout,
        })
        .unwrap();
        let original = bytes.clone();
        let error = migrate(&mut bytes).unwrap_err();
        assert_eq!(bytes, original);
        assert!(
            matches!(error, MigrationError::UnsupportedSource(layout) if layout == legacy_layout)
        );

        // Any other layout-hashed v2 save is eligible for experimental conversion,
        // but still fails cleanly without mutation if resources are missing or trailing bytes exist.
        let other_layout = snapshot_layout() ^ 1;
        let mut bytes = GameSnapshot::save_validated(&Simulation::new(), 0, 0, "migration", 0);
        let old_preamble = save_codec::serialize(&GameSnapshotPreamble {
            product_magic: SNAPSHOT_PRODUCT_MAGIC,
            envelope_version: SNAPSHOT_ENVELOPE_VERSION,
            layout: other_layout,
        })
        .unwrap();
        bytes[..old_preamble.len()].copy_from_slice(&old_preamble);
        let before = bytes.clone();
        assert!(supports(&GameSnapshot::read_metadata(&before).unwrap()));
        assert!(matches!(
            migrate(&mut bytes),
            Err(MigrationError::HeaderOrState(
                SnapshotError::MissingScenarioResources
            ))
        ));
        assert_eq!(bytes, before);

        bytes.push(0);
        let before = bytes.clone();
        assert!(matches!(
            migrate(&mut bytes),
            Err(MigrationError::TrailingBytes)
        ));
        assert_eq!(bytes, before);
    }

    #[test]
    fn migration_converts_local_opening_campaign_saves_if_present() {
        let saves_dir = [
            std::path::Path::new("target/fast/saves"),
            std::path::Path::new("../target/fast/saves"),
        ]
        .into_iter()
        .find(|p| p.is_dir());
        let Some(saves_dir) = saves_dir else {
            return;
        };
        let mut checked = 0usize;
        for entry in std::fs::read_dir(saves_dir).unwrap().flatten() {
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if !name.starts_with("Opening_") || !name.ends_with(".sav") {
                continue;
            }
            let mut bytes = std::fs::read(&path).unwrap();
            let header = GameSnapshot::read_metadata(&bytes).unwrap();
            if header.layout == snapshot_layout() {
                continue;
            }
            assert!(
                supports(&header),
                "expected {name} (layout {:#010x}) to be supported",
                header.layout
            );
            migrate(&mut bytes)
                .unwrap_or_else(|err| panic!("failed to migrate {name}: {err}"));
            let converted_header = GameSnapshot::read_metadata(&bytes).unwrap();
            assert_eq!(converted_header.layout, snapshot_layout(), "{name}");
            let mut reloaded = GameSnapshot::deserialize_admitted(&bytes)
                .unwrap_or_else(|err| panic!("converted {name} failed reload: {err}"));
            reloaded
                .require_player_resources()
                .unwrap_or_else(|err| panic!("converted {name} missing resources: {err}"));
            let theater = reloaded.session().theater().to_owned();
            if let Some(saved) = reloaded.scenario_resources_mut() {
                saved
                    .processed_rules_mut()
                    .convert_ares_mode_experimental(true)
                    .unwrap_or_else(|err| panic!("{name} failed stock->Ares conversion: {err}"));
                let _rules = crate::rules::ruleset::RuleSet::from_processed_rules(
                    saved.processed_rules(),
                )
                .unwrap_or_else(|err| panic!("{name} failed Ares RuleSet projection: {err}"));
                saved
                    .restore_object_image_loads(&theater)
                    .unwrap_or_else(|err| panic!("{name} failed Ares image load restore: {err}"));
                let _rules2 = crate::rules::ruleset::RuleSet::from_processed_rules(
                    saved.processed_rules(),
                )
                .unwrap_or_else(|err| {
                    panic!("{name} failed post-image-load Ares RuleSet projection: {err}")
                });
                saved
                    .processed_rules_mut()
                    .convert_ares_mode_experimental(false)
                    .unwrap_or_else(|err| panic!("{name} failed Ares->stock conversion: {err}"));
                let _rules3 = crate::rules::ruleset::RuleSet::from_processed_rules(
                    saved.processed_rules(),
                )
                .unwrap_or_else(|err| panic!("{name} failed stock RuleSet projection: {err}"));
            }
            checked += 1;
        }
        eprintln!("verified real migration of {checked} Opening_*.sav campaign saves");
        assert!(
            checked > 0,
            "expected Opening_*.sav files in target/fast/saves to be migrated"
        );
    }
}
