use super::SaveRepository;
use crate::app::loading::init_helpers;
use crate::assets::asset_manager::AssetManager;
use crate::map::theater;
use crate::rules::process_owner::NativeRulesProcessOwner;
use crate::sim::snapshot::migration::{self, MigrationError};
use crate::sim::snapshot::{GameSnapshot, GameSnapshotHeader, SnapshotError};
use crate::util::file_system;
use crate::util::time::SystemTime;
use std::io;
use std::path::{Path, PathBuf};

#[derive(Debug, thiserror::Error)]
pub(crate) enum SaveMigrationError {
    #[error("could not read the original save: {0}")]
    Read(#[source] io::Error),
    #[error("this save is outside the repository or has an unsupported layout")]
    Unsupported,
    #[error("could not read the original header: {0}")]
    Header(#[from] SnapshotError),
    #[error("could not write the original save backup: {0}")]
    Backup(#[source] io::Error),
    #[error(transparent)]
    Convert(#[from] MigrationError),
    #[error("could not write the converted save: {0}")]
    Write(#[source] io::Error),
}

impl SaveMigrationError {
    pub(crate) fn message_key(&self) -> &'static str {
        match self {
            Self::Read(_) => "VERA:SaveConversionReadFailed",
            Self::Backup(_) => "VERA:SaveConversionBackupFailed",
            Self::Convert(MigrationError::TunnelTransit(_)) => "VERA:SaveConversionTunnel",
            Self::Write(_) => "VERA:SaveConversionWriteFailed",
            Self::Unsupported | Self::Header(_) | Self::Convert(_) => "VERA:SaveConversionFailed",
        }
    }
}

/// Experimental conversion re-anchoring: older saves (or saves made with a different
/// mod / ARTMD.ini) carry `fixed_art_hash` and `rules_hash` from when they were saved.
/// Rebind both to the current process's active `rules_owner` and `assets` while keeping
/// the save's own embedded `ProcessedRulesLayers`, so `resource_load.rs` can admit it.
fn reanchor_converted_resources(
    bytes: &mut Vec<u8>,
    rules_owner: &NativeRulesProcessOwner,
    assets: &mut AssetManager,
) -> Result<(), SaveMigrationError> {
    let mut snapshot = GameSnapshot::load_with_resources(bytes)?;
    let current_art_hash = rules_owner.fixed_art().content_hash();
    let target_ares = rules_owner.reads_ares_way();
    let theater_name = snapshot.session().theater().to_owned();
    let mut changed = false;

    if let Some(saved) = snapshot.scenario_resources_mut() {
        match saved
            .processed_rules_mut()
            .convert_ares_mode_experimental(target_ares)
        {
            Ok(true) => {
                log::warn!(
                    "Experimental save conversion: aligned saved Rules Ares mode -> ships_ares={target_ares}"
                );
                changed = true;
            }
            Ok(false) => {}
            Err(err) => {
                log::warn!(
                    "Experimental save conversion: Ares mode alignment failed (ships_ares={target_ares}): {err}"
                );
            }
        }
        if saved.fixed_art_hash() != current_art_hash {
            log::warn!(
                "Experimental save conversion: re-anchored fixed_art_hash {:#018x} -> {:#018x}",
                saved.fixed_art_hash(),
                current_art_hash,
            );
            saved.set_fixed_art_hash(current_art_hash);
            changed = true;
        }
    }

    let expected_rules_hash: Result<Option<u64>, ()> = assets.prepare_saved_load(|assets| {
        let Some(theater) = theater::load_theater(assets, &theater_name) else {
            log::warn!("Experimental save conversion: could not load theater {theater_name}");
            return Ok(None);
        };
        let Some(saved) = snapshot.scenario_resources_mut() else {
            return Ok(None);
        };
        let mut rules = match rules_owner.project_saved_scenario_rules(saved.processed_rules()) {
            Ok(rules) => rules,
            Err(err) => {
                log::warn!(
                    "Experimental save conversion: project_saved_scenario_rules failed: {err}"
                );
                return Ok(None);
            }
        };
        init_helpers::bind_rules_art_metadata(
            &mut rules,
            rules_owner.fixed_art(),
            assets,
            theater.extension,
            &theater_name,
        );
        if let Err(err) = init_helpers::bind_rules_asset_closure(
            &mut rules,
            saved.scheduler_anim_roots(),
            &[],
            assets,
            theater.extension,
            &theater_name,
            crate::rules::terrain_asset_catalog::TerrainAssetLoadPhase::Saved,
        ) {
            log::warn!(
                "Experimental save conversion asset closure warning for {theater_name}: {err}"
            );
        }
        Ok(Some(rules.simulation_config_hash()))
    });

    if let Ok(Some(expected)) = expected_rules_hash
        && snapshot.rules_hash != expected
    {
        log::warn!(
            "Experimental save conversion: re-anchored rules_hash {:#018x} -> {:#018x}",
            snapshot.rules_hash,
            expected,
        );
        snapshot.rules_hash = expected;
        changed = true;
    }
    if changed {
        *bytes = snapshot
            .reserialize()
            .map_err(|err| SaveMigrationError::Convert(MigrationError::Decode(err)))?;
    }
    Ok(())
}

impl SaveRepository {
    pub(crate) fn can_migrate(header: &GameSnapshotHeader) -> bool {
        // The browser host's memory write does not confirm IndexedDB persistence.
        !cfg!(all(
            feature = "wasm",
            target_arch = "wasm32",
            target_os = "unknown"
        )) && migration::supports(header)
    }

    #[allow(dead_code)]
    pub(super) fn migrate_for_load(&self, source: &Path) -> Result<PathBuf, SaveMigrationError> {
        self.migrate_for_load_inner(source, None)
    }

    pub(super) fn migrate_for_load_with_runtime(
        &self,
        source: &Path,
        rules_owner: &NativeRulesProcessOwner,
        assets: &mut AssetManager,
    ) -> Result<PathBuf, SaveMigrationError> {
        self.migrate_for_load_inner(source, Some((rules_owner, assets)))
    }

    fn migrate_for_load_inner(
        &self,
        source: &Path,
        runtime: Option<(&NativeRulesProcessOwner, &mut AssetManager)>,
    ) -> Result<PathBuf, SaveMigrationError> {
        if !self.writable_slot(source) && !self.previous_slot(source) {
            return Err(SaveMigrationError::Unsupported);
        }
        let mut bytes = self.read(source).map_err(SaveMigrationError::Read)?;
        if !Self::can_migrate(&GameSnapshot::read_metadata(&bytes)?) {
            return Err(SaveMigrationError::Unsupported);
        }

        // Convert & validate in memory first so failed experimental conversions
        // never leave redundant backup files behind and never touch the source save.
        let original_bytes = bytes.clone();
        migration::migrate(&mut bytes)?;
        if let Some((rules_owner, assets)) = runtime {
            reanchor_converted_resources(&mut bytes, rules_owner, assets)?;
        }

        let id = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let name = format!("migrated-{}-{id}.sav", std::process::id());
        let backups = self.directory.join("backups");
        file_system::create_dir_all(&backups).map_err(SaveMigrationError::Backup)?;
        let backup = backups.join(&name);
        file_system::write_new(&backup, &original_bytes).map_err(SaveMigrationError::Backup)?;

        let destination = self.directory.join(name);
        file_system::write_new(&destination, &bytes).map_err(SaveMigrationError::Write)?;
        log::info!(
            "Converted save {} to {}; original backup: {}",
            source.display(),
            destination.display(),
            backup.display(),
        );
        Ok(destination)
    }
}
