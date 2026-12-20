//! Built-in campaigns use a local mission catalogue. No scenario bytes or
//! localized text are sent by the host. Both peers verify the same map.
use super::*;
use crate::skirmish_launch::{AiDifficulty, CoopOptions};

pub(super) const LIMIT: u8 = 5;
const ROLE_IDS: [&str; 5] = ["RTS", "FPS1", "FPS2", "FPS3", "FPS4"];

pub(super) struct Brief {
    pub title: String,
    pub objective: String,
}

impl CampaignRoom {
    pub(crate) fn is_stock(&self) -> bool {
        self.series.starts_with("RS5D_")
    }

    pub(crate) fn stock_has_pilots(&self) -> bool {
        self.is_stock()
            && self
                .playing_sources
                .iter()
                .any(|p| p.role.starts_with("FPS"))
    }

    pub(crate) fn seat_player(&self, seat: usize) -> Option<&str> {
        let role = ROLE_IDS.get(seat)?;
        self.playing_sources
            .iter()
            .find(|p| p.role == *role)
            .map(|p| p.player.as_str())
    }

    pub(crate) fn pilot_count(&self) -> u8 {
        self.playing_sources
            .iter()
            .filter(|p| p.role != "RTS")
            .count() as u8
    }

    pub(crate) fn operator_level(&self) -> AiDifficulty {
        self.operator_ai.unwrap_or(AiDifficulty::Normal)
    }

    /// The packet's source identifies the player. Its operation identifies
    /// an empty child seat or a change to the shared operator.
    pub(super) fn change_seat(&mut self, name: &str, request: u8, host: bool) -> Result<()> {
        use crate::ui::multiplayer_setup::MISSION_PILOT;
        ensure!(
            self.is_stock() && self.source(name).is_some(),
            "unknown mission player"
        );
        match request {
            253 => return assign(self, name, true, host),
            254 => return assign(self, name, false, host),
            240..=243 => {
                let slot = usize::from(request - MISSION_PILOT) + 1;
                ensure!(self.seat_player(slot).is_none(), "FPS 席位已被占用");
                let seat = self
                    .playing_sources
                    .iter_mut()
                    .find(|s| s.player.eq_ignore_ascii_case(name))
                    .context("unknown participant")?;
                seat.role = ROLE_IDS[slot].into();
            }
            244..=246 => {
                if let Some(controller) = self.seat_player(0).map(str::to_owned) {
                    ensure!(
                        host || controller.eq_ignore_ascii_case(name),
                        "运营席已有玩家"
                    );
                    assign(self, &controller, false, host)?;
                }
                self.operator_ai = Some(match request {
                    244 => AiDifficulty::Easy,
                    245 => AiDifficulty::Normal,
                    _ => AiDifficulty::Hard,
                });
            }
            _ => anyhow::bail!("invalid mission seat command"),
        }
        self.validate()
    }

    pub(crate) fn computer_commands(&self) -> bool {
        self.is_stock() && self.playing_sources.iter().all(|p| p.role != "RTS")
    }

    pub(crate) fn stock_fps(&self) -> CoopOptions {
        self.fps.unwrap_or_default()
    }

    pub(super) fn check_stock(&self) -> Result<()> {
        ensure!(
            self.is_stock() || self.operator_ai.is_none(),
            "unexpected stock commander"
        );
        if let Some(fps) = self.fps {
            ensure!(
                self.is_stock()
                    && fps.ai_rows == 0
                    && fps.operator_rows == 0
                    && fps
                        .crew_leaders
                        .iter()
                        .chain(&fps.ai_levels)
                        .all(|&v| v == 0),
                "campaign seat authority belongs to the mission roster"
            );
            fps.validate().map_err(anyhow::Error::msg)?;
        }
        if !self.is_stock() {
            return Ok(());
        }
        let mut roles = BTreeSet::new();
        ensure!(
            self.player_limit == LIMIT
                && self.playing_sources.len() <= 5
                && self.carry_over == StageCarryOver::default()
                && self
                    .playing_sources
                    .iter()
                    .all(|p| ROLE_IDS.contains(&p.role.as_str()) && roles.insert(&p.role)),
            "invalid single-side campaign roles"
        );
        Ok(())
    }

    pub(super) fn launch_crew(
        &self,
        authored: AuthoredCampaignStart,
    ) -> Result<AuthoredCampaignStart> {
        let pilots: Vec<_> = self
            .playing_sources
            .iter()
            .map(|p| p.role != "RTS")
            .collect();
        let ai = self.computer_commands().then(|| self.operator_level());
        authored.with_stock_crew(pilots, ai, self.stock_fps())
    }
}

pub(super) fn mission_id(name: &str, prefix: &str) -> bool {
    name.len() >= 5
        && name.starts_with(prefix)
        && name.as_bytes()[3..5].iter().all(u8::is_ascii_digit)
        && name.bytes().all(|b| b.is_ascii_alphanumeric())
}

fn make_series(id: &str, names: &[String]) -> Result<CampaignManifest> {
    // Only stable ASCII identifiers enter the digest. Role houses are bound
    // to the verified Basic.Player of the selected map at preparation time.
    let mut text = format!("[Campaign]\nTitle={id}\n");
    for name in names {
        ensure!(
            name.bytes().all(|b| b.is_ascii_alphanumeric()),
            "invalid mission id"
        );
        text.push_str(&format!(
            "[Stage {name}]\nMap={name}.MAP\nMinPlayers=1\nMaxPlayers=5\n[Roles {name}]\n"
        ));
        for role in ROLE_IDS {
            text.push_str(&format!("{role}=Player\n"));
        }
    }
    Ok(CampaignManifest::read("campaign.ini", text.as_bytes())?)
}

pub(super) fn discover(state: &AppState) -> Vec<CampaignSeries> {
    let Some(assets) = state.process_assets.manager() else {
        return vec![];
    };
    let Ok(missions) =
        crate::rules::retail_sources::select_ini(assets, assets.ini_roots().mission())
    else {
        return vec![];
    };
    let edition = if crate::util::ra2_launch::enabled() {
        "RA2"
    } else {
        "YR"
    };
    let mut catalog = Vec::new();
    for (prefix, side) in [("ALL", "盟军"), ("SOV", "苏军"), ("TRN", "训练营")] {
        let mut names = missions
            .ini
            .section_names()
            .into_iter()
            .filter_map(|s| {
                let file = s.to_ascii_uppercase();
                let stem = file.strip_suffix(".MAP")?;
                mission_id(stem, prefix).then(|| stem.to_owned())
            })
            .collect::<Vec<_>>();
        names.sort();
        names.dedup();
        if names.is_empty() {
            continue;
        }
        let id = format!("RS5D_{edition}_{prefix}");
        let Ok(manifest) = make_series(&id, &names) else {
            continue;
        };
        let briefs = names
            .iter()
            .map(|stem| {
                let read = |field: &str| {
                    let key = missions
                        .ini
                        .section(&format!("{stem}.MAP"))
                        .map(|s| s.read_string(field, "", 128))
                        .unwrap_or_default();
                    if key.is_empty() {
                        return String::new();
                    }
                    let v = state.csf_label(&key, "");
                    if v == key || v.starts_with("MISSING:") {
                        String::new()
                    } else {
                        v
                    }
                };
                let mut title = read("UIName");
                for prefix in [
                    "軍事行動:",
                    "軍事行動：",
                    "军事行动:",
                    "军事行动：",
                    "Operation:",
                ] {
                    if let Some(short) = title.strip_prefix(prefix) {
                        title = short.trim().to_owned();
                        break;
                    }
                }
                if title.is_empty() {
                    title = stem.to_owned()
                }
                let mut objective = read("LSLoadBriefing");
                if objective.is_empty() {
                    objective = read("Briefing")
                }
                if objective.is_empty() {
                    objective = read("LSLoadMessage")
                }
                if objective.is_empty() {
                    objective = "任务目标以关卡内简报为准".into()
                }
                Brief {
                    title: format!("{}  {}", &stem[3..5], title),
                    objective: objective
                        .replace(['\r', '\n', '@'], " ")
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" "),
                }
            })
            .collect();
        let caption = format!(
            "{} · {side}",
            if edition == "RA2" {
                "原版"
            } else {
                "尤里的复仇"
            }
        );
        catalog.push(CampaignSeries {
            id,
            manifest,
            stock: Some((caption, briefs)),
        });
    }
    catalog
}

pub(super) fn manifest(state: &AppState, series: &str) -> Result<CampaignManifest> {
    if let Some(entry) = state
        .frontend
        .network_setup_protocol
        .as_ref()
        .and_then(|p| {
            p.campaign_catalog
                .iter()
                .find(|c| c.stock.is_some() && c.id == series)
        })
    {
        return Ok(entry.manifest.clone());
    }
    discover(state)
        .into_iter()
        .find(|c| c.id == series)
        .map(|c| c.manifest)
        .context("mission not found in this game's campaign catalogue")
}

pub(super) fn map(state: &AppState, stage: &CampaignStage) -> Result<CampaignMap> {
    let root = &state
        .platform
        .game_config
        .as_ref()
        .context("no campaign config")?
        .paths
        .ra2_dir;
    let assets = state
        .process_assets
        .manager()
        .context("no campaign assets")?;
    let loaded = crate::map::source::load_network_map_ini(root, &stage.map, assets)?;
    crate::map::source::validate_network_map_content(&loaded.ini, false)?;
    let roster = crate::map::houses::parse_house_roster(&loaded.ini, &[], None);
    ensure!(!roster.houses.is_empty(), "campaign mission has no houses");
    let effective_digest =
        crate::map::source::effective_network_map_digest(&loaded.ini, false, false);
    Ok(CampaignMap {
        name: stage.map.clone(),
        loaded,
        roster,
        effective_digest,
    })
}

pub(super) fn bind_player(stage: &mut CampaignStage, map: &CampaignMap) -> Result<()> {
    let requested = map
        .loaded
        .ini
        .section("Basic")
        .map(|s| s.read_string("Player", "", 20))
        .unwrap_or_default();
    let house = map
        .roster
        .houses
        .iter()
        .find(|h| h.name.eq_ignore_ascii_case(&requested))
        .or_else(|| map.roster.houses.first())
        .context("no player house")?;
    for role in &mut stage.roles {
        role.house.clone_from(&house.name)
    }
    Ok(())
}

pub(super) fn brief<'a>(state: &'a AppState, room: &CampaignRoom) -> Option<&'a Brief> {
    let series = selected_series(
        &state
            .frontend
            .network_setup_protocol
            .as_ref()?
            .campaign_catalog,
        room,
    )?;
    series
        .stock
        .as_ref()?
        .1
        .get(series.manifest.stage_index(&room.stage)?)
}

pub(super) fn assign(
    room: &mut CampaignRoom,
    name: &str,
    want_rts: bool,
    host: bool,
) -> Result<()> {
    let i = room
        .playing_sources
        .iter()
        .position(|p| p.player.eq_ignore_ascii_case(name))
        .context("unknown crew member")?;
    let current = room.playing_sources.iter().position(|p| p.role == "RTS");
    if want_rts {
        if let Some(j) = current {
            ensure!(host || i == j, "运营席已有玩家");
            let prior = room.playing_sources[i].role.clone();
            room.playing_sources[j].role = prior;
        }
        room.playing_sources[i].role = "RTS".into();
    } else if current == Some(i) {
        let free = ROLE_IDS[1..]
            .iter()
            .find(|id| !room.playing_sources.iter().any(|p| p.role == **id))
            .context("四个 FPS 席已满")?;
        room.playing_sources[i].role = (*free).to_owned();
    }
    room.validate()
}

#[cfg(all(test, tests_app))]
mod tests {
    use super::*;

    #[test]
    fn single_side_missions_keep_seat_ownership_and_reject_a_fifth_pilot() {
        let m = make_series("RS5D_YR_ALL", &["ALL01UMD".into(), "ALL02UMD".into()]).unwrap();
        assert_eq!(stage_player_limit(&m.stages[1]), 5);
        assert_eq!(m.stages[0].roles[0].name, "RTS");
        let mut r = CampaignRoom {
            series: "RS5D_YR_ALL".into(),
            stage: "ALL01UMD".into(),
            manifest_sha256: m.digest,
            map_sha256: "1".repeat(64),
            effective_map_digest: "2".repeat(64),
            player_limit: 5,
            fps: None,
            operator_ai: None,
            difficulty: 1,
            attempt: 1,
            carry_over: Default::default(),
            playing_sources: ROLE_IDS
                .iter()
                .enumerate()
                .map(|(i, role)| PlayingSource {
                    player: format!("p{i}"),
                    role: role.to_string(),
                })
                .collect(),
        };
        r.validate().unwrap();
        assert!(assign(&mut r, "p0", false, true).is_err());
        assert!(assign(&mut r, "p1", true, false).is_err());
        assign(&mut r, "p1", true, true).unwrap();
        assert_eq!(r.playing_sources[0].role, "FPS1");
        r.playing_sources.pop();
        assign(&mut r, "p1", false, false).unwrap();
        assert!(r.computer_commands());
        let profile = crate::test_fixture::json("tools/map_observation.command-bar.example.json");
        let launch: crate::skirmish_launch::SkirmishLaunchSession =
            serde_json::from_value(profile["launch"].clone()).unwrap();
        let seats: Vec<_> = (0..5)
            .map(|i| {
                let mut p = launch.local_player().clone();
                p.name = format!("p{i}");
                p.raw_slot_index = Some(i);
                p
            })
            .collect();
        r.fps = Some(CoopOptions {
            damage_percent: 180,
            armor_percent: 40,
            switch_seconds: 17,
            death_seconds: 33,
            range_percent: 225,
            rof_percent: 165,
            ..Default::default()
        });
        let wire = serde_json::to_vec(&r).unwrap();
        let loaded: CampaignRoom = serde_json::from_slice(&wire).unwrap();
        assert_eq!(loaded.stock_fps(), r.stock_fps());
        let mut joined = loaded.with_roster(seats[..1].iter(), &m.stages[0]);
        for n in 2..=5 {
            joined = joined.with_roster(seats[..n].iter(), &m.stages[0]);
            joined.validate().unwrap();
            assert_eq!(joined.computer_commands(), n <= 4);
            assert_eq!(joined.stock_fps().damage_percent, 180);
        }
        assert_eq!(joined.playing_sources[4].role, "RTS");
        joined.fps.as_mut().unwrap().ai_rows = 1;
        assert!(joined.validate().is_err());
        assign(&mut r, "p3", true, false).unwrap();
        assert_eq!(r.playing_sources[3].role, "RTS");
        assert!(r.change_seat("p0", 246, false).is_err());
        r.change_seat("p3", 246, false).unwrap();
        assert!(r.computer_commands());
        assert_eq!(r.operator_level(), AiDifficulty::Hard);
        r.change_seat("p0", 244, false).unwrap();
        assert_eq!(r.operator_level(), AiDifficulty::Easy);
        r.change_seat("p2", 253, false).unwrap();
        let vacant = (1..5).find(|&s| r.seat_player(s).is_none()).unwrap();
        r.change_seat("p2", 239 + vacant as u8, false).unwrap();
        assert_eq!(r.seat_player(vacant), Some("p2"));
        assert!(r.change_seat("p1", 239 + vacant as u8, false).is_err());
    }
}
