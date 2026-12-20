//! Deterministic squad planning for the local RTS delegation.
//!
//! The player-facing four orders (attack, defend, guard, rally) are not one
//! switch over every combat unit. [`assign_squads`] splits the owner's mobile
//! combat units into stable, deterministic squads from their positions and
//! stable ids, so home and mining-line guards keep their posts while the
//! mobile squads attack, rally, or answer a threat.
//!
//! Everything here is pure and rebuilt from the live roster each pass:
//! `PlayerRts` is local-only and never serialized or hashed, so a load or a
//! re-entrant pass must not depend on hidden allocation order. Sorting by
//! stable id and by integer cell distance keeps the result identical on every
//! platform.
//!
//! Roles, nearest first:
//! - [`SquadRole::HomeGuard`]: nearest the base/refinery assets; stays on its
//!   post.
//! - [`SquadRole::Patrol`]: the next ring, posting across base choke points
//!   and the mining line.
//! - [`SquadRole::Attack`]: mobile offence when an attack task is active.
//! - [`SquadRole::Reserve`]: the remaining mobile units, used by rally and by
//!   threat response.
//!
//! `home_count = ceil(n / 2)` keeps at least one unit at home for every army
//! of two or more, and a lone unit always guards. The mobile half is split
//! between attack and rally only when both tasks are active; in split mode
//! only the units nearest the rally focus detach, at most
//! [`RALLY_SQUAD_MAX`], and every other mobile unit keeps attacking.
//! Otherwise the mobile half follows the single active task.

use std::collections::{BTreeMap, BTreeSet};

/// Hard cap on how many mobile units a `RallyForce` detaches to follow the
/// player. The rest of the mobile half keeps attacking.
pub(super) const RALLY_SQUAD_MAX: usize = 6;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum SquadRole {
    HomeGuard,
    Patrol,
    Attack,
    Reserve,
}

/// How the mobile half of the roster is used this pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum MobileMode {
    AttackOnly,
    Split { reserve_cap: usize },
    ReserveOnly,
    /// Gather every eligible combat unit (no home-guard split), used by Campaign `RallyForce`.
    ReserveAll,
    Idle,
}

/// One combat-capable mobile unit, snapshotted for planning.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct UnitFacts {
    pub id: u64,
    pub rx: u16,
    pub ry: u16,
    pub anti_air: bool,
    pub ground: bool,
    pub can_attack_move: bool,
    pub damage: i32,
    pub health: i32,
    pub deployer: bool,
    pub deployed: bool,
    /// No moving NavCom, no attack target and no running attack-move: the
    /// same idle guard state the single-directive controller used to admit.
    pub idle_guard: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct SquadAssignment {
    pub role: SquadRole,
    pub post: Option<(u16, u16)>,
}

/// Chebyshev cell distance. Integer arithmetic only, so the plan is
/// deterministic across platforms.
pub(super) fn cell_distance(a: (u16, u16), b: (u16, u16)) -> u32 {
    u32::from(a.0.abs_diff(b.0)).max(u32::from(a.1.abs_diff(b.1)))
}

fn nearest(from: (u16, u16), points: &[(u16, u16)]) -> Option<(u16, u16)> {
    points
        .iter()
        .copied()
        .min_by_key(|&point| (cell_distance(from, point), point))
}

fn post_for(
    role: SquadRole,
    unit: &UnitFacts,
    anchor: (u16, u16),
    points: &[(u16, u16)],
    rank: usize,
) -> Option<(u16, u16)> {
    match role {
        SquadRole::HomeGuard => nearest((unit.rx, unit.ry), points).or(Some(anchor)),
        SquadRole::Patrol if !points.is_empty() => Some(points[rank % points.len()]),
        SquadRole::Patrol => nearest((unit.rx, unit.ry), points).or(Some(anchor)),
        SquadRole::Attack | SquadRole::Reserve => None,
    }
}

/// Assign every unit a role and a post.
///
/// `defensive` holds the base/refinery positions that home guards cover;
/// `patrol` holds the base choke points and mining-line positions. Both are
/// expected to be non-empty (callers pass the anchor as a fallback).
///
/// In [`MobileMode::Split`] only `reserve_cap` mobile units detach as
/// [`SquadRole::Reserve`], picked nearest `rally_focus` first (stable id
/// tie-break); every other mobile unit stays [`SquadRole::Attack`] so a rally
/// never freezes the whole army.
pub(super) fn assign_squads(
    units: &[UnitFacts],
    anchor: (u16, u16),
    defensive: &[(u16, u16)],
    patrol: &[(u16, u16)],
    mobile: MobileMode,
    rally_focus: Option<(u16, u16)>,
) -> BTreeMap<u64, SquadAssignment> {
    let mut assignments = BTreeMap::new();
    if units.is_empty() {
        return assignments;
    }
    if mobile == MobileMode::ReserveAll {
        for unit in units {
            assignments.insert(
                unit.id,
                SquadAssignment {
                    role: SquadRole::Reserve,
                    post: None,
                },
            );
        }
        return assignments;
    }

    let count = units.len();
    // At least one guard. Up to 8 units keep half home-side; larger armies
    // cap home+escort guards at 5 so 80%+ concentrates into decisive assault waves.
    let home_count = if count <= 8 {
        ((count + 1) / 2).max(1).min(count)
    } else {
        (4 + (count - 8) / 8).min(6).min(count)
    };
    let patrol_count = if home_count >= 2 { home_count / 2 } else { 0 };
    let home_guard_count = home_count - patrol_count;

    let mut nearest_asset: Vec<&UnitFacts> = units.iter().collect();
    let aa_total = units.iter().filter(|u| u.anti_air).count();
    nearest_asset.sort_by_key(|unit| {
        let position = (unit.rx, unit.ry);
        // Once an army scales past 10 units (assault-wave size), keep fragile
        // long-range siege (`SREF`, low HP + high alpha) strictly in Attack and
        // prefer infantry & light AA for HomeGuard/Patrol; above 14 units,
        // also keep up to 2 mainline tanks on home anti-raid patrol.
        let is_fragile_siege = unit.health <= 220 && unit.damage >= 80;
        let role_tier: i8 = if count > 10 && is_fragile_siege {
            2
        } else if count > 10 && !unit.deployer && (unit.damage >= 45 || unit.health > 220) {
            1
        } else {
            0
        };
        (
            role_tier,
            nearest(position, defensive).map_or(0, |point| cell_distance(position, point)),
            unit.id,
        )
    });

    // Home-side units sort by anchor so the closest become home guards and
    // mobile/fast defenders cover the outer patrol & harvester escort posts.
    if count > 8 && aa_total >= 2 {
        let mut aa_in_home = nearest_asset[..home_count]
            .iter()
            .filter(|u| u.anti_air)
            .count();
        for idx in home_count..nearest_asset.len() {
            if aa_in_home >= 2 {
                break;
            }
            if nearest_asset[idx].anti_air
                && let Some(pos) = nearest_asset[..home_count]
                    .iter()
                    .rposition(|u| !u.anti_air)
            {
                nearest_asset.swap(pos, idx);
                aa_in_home += 1;
            }
        }
    }
    let armor_backstop = nearest_asset
        .iter()
        .filter(|u| !(u.health <= 220 && u.damage >= 80) && (u.damage >= 45 || u.health > 220))
        .count();
    let siege_total = nearest_asset
        .iter()
        .filter(|u| u.health <= 220 && u.damage >= 80)
        .count();
    if count >= 12 && siege_total >= 2 && armor_backstop >= 1 {
        let desired_home_tanks = if armor_backstop >= 6 { 2 } else { 1 };
        let mut tanks_in_home = nearest_asset[..home_count]
            .iter()
            .filter(|u| !(u.health <= 220 && u.damage >= 80) && (u.damage >= 45 || u.health > 220))
            .count();
        for idx in home_count..nearest_asset.len() {
            if tanks_in_home >= desired_home_tanks {
                break;
            }
            let cand = nearest_asset[idx];
            let is_mainline = !(cand.health <= 220 && cand.damage >= 80)
                && (cand.damage >= 45 || cand.health > 220);
            if is_mainline
                && let Some(pos) = nearest_asset[..home_count].iter().rposition(|u| {
                    !u.anti_air
                        && !(!(u.health <= 220 && u.damage >= 80)
                            && (u.damage >= 45 || u.health > 220))
                })
            {
                nearest_asset.swap(pos, idx);
                tanks_in_home += 1;
            }
        }
    }
    let mut home: Vec<&UnitFacts> = nearest_asset[..home_count].to_vec();
    let has_outer_patrol = patrol.iter().any(|&p| cell_distance(anchor, p) >= 8);
    if has_outer_patrol && count >= 4 {
        home.sort_by_key(|unit| {
            let slow_infantry = !unit.can_attack_move || (unit.damage < 25 && !unit.deployer);
            (
                slow_infantry,
                cell_distance((unit.rx, unit.ry), anchor),
                unit.id,
            )
        });
        for (rank, unit) in home.iter().enumerate() {
            let role = if rank < patrol_count {
                SquadRole::Patrol
            } else {
                SquadRole::HomeGuard
            };
            let patrol_rank = rank;
            let post = post_for(role, unit, anchor, patrol, patrol_rank);
            assignments.insert(unit.id, SquadAssignment { role, post });
        }
    } else {
        home.sort_by_key(|unit| (cell_distance((unit.rx, unit.ry), anchor), unit.id));
        for (rank, unit) in home.iter().enumerate() {
            let role = if rank < home_guard_count {
                SquadRole::HomeGuard
            } else {
                SquadRole::Patrol
            };
            let patrol_rank = rank.saturating_sub(home_guard_count);
            let post = post_for(role, unit, anchor, patrol, patrol_rank);
            assignments.insert(unit.id, SquadAssignment { role, post });
        }
    }

    let mut mobile_units: Vec<&UnitFacts> = nearest_asset[home_count..].to_vec();
    mobile_units.sort_by_key(|unit| unit.id);
    match mobile {
        MobileMode::AttackOnly => {
            for unit in &mobile_units {
                assignments.insert(
                    unit.id,
                    SquadAssignment {
                        role: SquadRole::Attack,
                        post: None,
                    },
                );
            }
        }
        MobileMode::ReserveOnly | MobileMode::ReserveAll | MobileMode::Idle => {
            for unit in &mobile_units {
                assignments.insert(
                    unit.id,
                    SquadAssignment {
                        role: SquadRole::Reserve,
                        post: None,
                    },
                );
            }
        }
        MobileMode::Split { reserve_cap } => {
            // Detach only the units nearest the rally focus, up to the cap;
            // the rest keep attacking normally.
            let mut reserve_order = mobile_units.clone();
            if let Some(focus) = rally_focus {
                reserve_order.sort_by_key(|unit| {
                    (cell_distance((unit.rx, unit.ry), focus), unit.id)
                });
            }
            let cap = reserve_cap.min(reserve_order.len());
            let reserve_ids: BTreeSet<u64> =
                reserve_order[..cap].iter().map(|unit| unit.id).collect();
            for unit in &mobile_units {
                let role = if reserve_ids.contains(&unit.id) {
                    SquadRole::Reserve
                } else {
                    SquadRole::Attack
                };
                assignments.insert(unit.id, SquadAssignment { role, post: None });
            }
        }
    }
    assignments
}

#[cfg(all(test, tests_sim_world_p_s))]
mod tests {
    use super::*;

    fn unit(id: u64, rx: u16, ry: u16) -> UnitFacts {
        UnitFacts {
            id,
            rx,
            ry,
            anti_air: false,
            ground: true,
            can_attack_move: true,
            damage: 10,
            health: 100,
            deployer: false,
            deployed: false,
            idle_guard: true,
        }
    }

    #[test]
    fn a_lone_unit_never_leaves_home() {
        let units = [unit(7, 2, 2)];
        let squads = assign_squads(
            &units,
            (15, 15),
            &[(15, 15)],
            &[(15, 15)],
            MobileMode::AttackOnly,
            None,
        );
        assert_eq!(squads[&7].role, SquadRole::HomeGuard);
        assert_eq!(squads[&7].post, Some((15, 15)));
    }

    #[test]
    fn home_guards_keep_at_least_one_guard_and_attackers_are_farther_out() {
        let units = [
            unit(1, 15, 15),
            unit(2, 16, 15),
            unit(3, 14, 15),
            unit(4, 15, 14),
            unit(5, 25, 25),
            unit(6, 26, 25),
            unit(7, 25, 26),
            unit(8, 26, 26),
        ];
        let squads = assign_squads(
            &units,
            (15, 15),
            &[(15, 15)],
            &[(15, 15), (25, 25)],
            MobileMode::AttackOnly,
            None,
        );
        let home = squads
            .values()
            .filter(|s| s.role == SquadRole::HomeGuard)
            .count();
        let patrol = squads
            .values()
            .filter(|s| s.role == SquadRole::Patrol)
            .count();
        let attack = squads
            .values()
            .filter(|s| s.role == SquadRole::Attack)
            .count();
        assert_eq!((home, patrol, attack), (2, 2, 4));
        for id in 1..=4 {
            assert!(matches!(
                squads[&id].role,
                SquadRole::HomeGuard | SquadRole::Patrol
            ));
        }
        for id in 5..=8 {
            assert_eq!(squads[&id].role, SquadRole::Attack);
        }
    }

    #[test]
    fn split_mobile_detaches_nearest_cap_and_keeps_the_rest_attacking() {
        let units = [
            unit(1, 15, 15),
            unit(2, 16, 15),
            unit(3, 14, 15),
            unit(4, 15, 14),
            unit(5, 30, 30),
            unit(6, 28, 28),
            unit(7, 26, 26),
            unit(8, 24, 24),
            unit(9, 22, 22),
            unit(10, 20, 20),
        ];
        let squads = assign_squads(
            &units,
            (15, 15),
            &[(15, 15)],
            &[(15, 15)],
            MobileMode::Split { reserve_cap: 2 },
            Some((20, 20)),
        );
        let reserve: BTreeSet<u64> = squads
            .iter()
            .filter(|(_, s)| s.role == SquadRole::Reserve)
            .map(|(&id, _)| id)
            .collect();
        let attack: BTreeSet<u64> = squads
            .iter()
            .filter(|(_, s)| s.role == SquadRole::Attack)
            .map(|(&id, _)| id)
            .collect();
        assert_eq!(reserve, BTreeSet::from([9, 10]));
        assert_eq!(attack, BTreeSet::from([5, 6, 7, 8]));
    }

    #[test]
    fn split_mobile_respects_the_rally_squad_cap() {
        let mut units = vec![
            unit(1, 15, 15),
            unit(2, 16, 15),
            unit(3, 14, 15),
            unit(4, 15, 14),
        ];
        for id in 5..=20 {
            units.push(unit(id, 30, 30));
        }
        let squads = assign_squads(
            &units,
            (15, 15),
            &[(15, 15)],
            &[(15, 15)],
            MobileMode::Split {
                reserve_cap: RALLY_SQUAD_MAX,
            },
            Some((30, 30)),
        );
        let reserve = squads
            .values()
            .filter(|s| s.role == SquadRole::Reserve)
            .count();
        let attack = squads
            .values()
            .filter(|s| s.role == SquadRole::Attack)
            .count();
        assert_eq!(reserve, RALLY_SQUAD_MAX);
        assert!(attack > 0, "the rest of the mobile half keeps attacking");
    }
}
