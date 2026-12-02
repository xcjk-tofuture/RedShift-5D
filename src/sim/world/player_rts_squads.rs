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
//! between attack and rally only when both tasks are active; otherwise it
//! follows the active one.

use std::collections::BTreeMap;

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
    ReserveOnly,
    Split,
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
pub(super) fn assign_squads(
    units: &[UnitFacts],
    anchor: (u16, u16),
    defensive: &[(u16, u16)],
    patrol: &[(u16, u16)],
    mobile: MobileMode,
) -> BTreeMap<u64, SquadAssignment> {
    let mut assignments = BTreeMap::new();
    if units.is_empty() {
        return assignments;
    }

    let count = units.len();
    // At least one guard. Up to 8 units keep half home-side; larger armies
    // scale home guards more gently so ~65-75% push decisively on offense.
    let home_count = if count <= 8 {
        ((count + 1) / 2).max(1).min(count)
    } else {
        (4 + (count - 8) / 4).min(6).min(count)
    };
    let patrol_count = if home_count >= 2 { home_count / 2 } else { 0 };
    let home_guard_count = home_count - patrol_count;

    let mut nearest_asset: Vec<&UnitFacts> = units.iter().collect();
    nearest_asset.sort_by_key(|unit| {
        let position = (unit.rx, unit.ry);
        (
            nearest(position, defensive).map_or(0, |point| cell_distance(position, point)),
            unit.id,
        )
    });

    // Home-side units sort by anchor so the closest become home guards and
    // the next ring patrols the choke points and mining line.
    let mut home: Vec<&UnitFacts> = nearest_asset[..home_count].to_vec();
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

    let mut mobile_units: Vec<&UnitFacts> = nearest_asset[home_count..].to_vec();
    mobile_units.sort_by_key(|unit| unit.id);
    let attack_count = match mobile {
        MobileMode::AttackOnly => mobile_units.len(),
        MobileMode::Split => mobile_units.len().div_ceil(2),
        MobileMode::ReserveOnly | MobileMode::Idle => 0,
    };
    for (rank, unit) in mobile_units.iter().enumerate() {
        let role = if rank < attack_count {
            SquadRole::Attack
        } else {
            SquadRole::Reserve
        };
        assignments.insert(unit.id, SquadAssignment { role, post: None });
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
    fn split_mobile_keeps_half_for_rally() {
        let units = [
            unit(1, 15, 15),
            unit(2, 16, 15),
            unit(3, 20, 20),
            unit(4, 21, 20),
        ];
        let squads = assign_squads(
            &units,
            (15, 15),
            &[(15, 15)],
            &[(15, 15)],
            MobileMode::Split,
        );
        assert_eq!(
            squads
                .values()
                .filter(|s| s.role == SquadRole::Attack)
                .count(),
            1
        );
        assert_eq!(
            squads
                .values()
                .filter(|s| s.role == SquadRole::Reserve)
                .count(),
            1
        );
    }
}
