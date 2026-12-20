//! VERA's economy director and radial base expansion for computer houses and
//! for the locally delegated RTS player.
//!
//! ## Native ownership this extends
//!
//! Stock gamemd gives a computer house two economic loops:
//! `HouseClass::AI_Building_Strategy @ 0x004FD500` ->
//! `AI_Check_Build_Need @ 0x004FD9A0` -> `AI_Manage_Build_Queue @ 0x004FDD10`
//! (`sim::ai_build_need`, driven by `sim::house_strategy`) and the per-eight-
//! frame choosers (`sim::ai_base_building::update_production_choices` and
//! `sim::ai_unit_choice`). The delegated local RTS controller
//! (`sim::world::player_rts::delegated_production`) is a *human* house, so the
//! strategy tick and `AI_Manage_Build_Queue` never run for it; it reuses
//! `choose_building`, `find_base_building_site` and the ordinary House
//! factories.
//!
//! This module adds a third, explicitly opt-in loop around those shared
//! owners. It owns no production queue, pathfinder or ore store: it reads the
//! existing ones and writes the existing AI choices/plan nodes/commands.
//!
//! - `computer_economy_tick` is called from `house_strategy` only when the
//!   house's [`EconomyMemory::enhanced`] flag is set; the default keeps stock
//!   gamemd behavior byte-for-byte.
//! - `delegated_economy_tick` runs only for the locally delegated RTS house
//!   (`Simulation::player_rts_delegated`), which has no stock recovery at all.
//!
//! Every switch is runtime data (a serialized per-house flag), never a build
//! feature.
//!
//! ## The three economic failures
//!
//! [`diagnose`] distinguishes them from VERA's own state:
//! - **Harvester loss** (`EconomyDiagnosis::HarvesterLoss`): a refinery
//!   (`ResourceDestination=`) exists without a gatherer, including the last
//!   harvester dying. The budget then prioritises the missing refinery, war
//!   factory or harvester, in engine prerequisite order, so the house cannot
//!   deadlock with no income.
//! - **Route blocked** (`RouteBlocked`): gatherers exist and resource cells
//!   are near the base, but the wallet has not gained credits for
//!   `DROUGHT_FRAMES`. In-range ore, blocked routes and enemy interdiction
//!   share this signature, so this module asks for escort/clearance instead of
//!   ordering yet another harvester.
//! - **Field depleted** (`FieldDepleted`): the near-base resource scan is
//!   exhausted (cell count or value below threshold), which asks the expansion
//!   planner to look further out.
//!
//! ## Expansion
//!
//! `plan_expansion` follows OpenRA's resource-map idea (value-weighted ore
//! cells) and 0 A.D. Petra's queue budget (an expansion is only started when
//! its start cost fits the wallet plus measured income). A site must pass VERA's
//! ordinary placement rules (`can_place_building_at`), height-aware terrain,
//! route reachability on the live path grid, and a threat count.
//!
//! In the current build area the planner queues a refinery node at the ore.
//! Outside it the planner first requires the main Construction Yard and a base
//! garrison, then queues an MCV. The expanding state machine only declares
//! success after the new refinery exists *and* a gatherer works near it *and*
//! credits rose above the deployment baseline; before that a timeout backs off
//! to a cooldown instead of repeating MCVs.
//!
//! ## Walls
//!
//! [`wall_mode`] makes automatic walls an opt-in for VERA-managed houses
//! (default [`WallProtection::Skip`]) and leaves stock computer houses on the
//! native policy. Whenever a managed house does wall, [`filter_wall_nodes`]
//! removes cells next to producers/refineries and proves that every producer's
//! exit ring can still reach open ground; if it cannot, the wall set is dropped
//! rather than sealing the factory. `build_walls` in `ai_base_building` and the
//! perimeter scan both route their nodes through it.

use std::collections::{BTreeSet, VecDeque};

use crate::map::entities::EntityCategory;
use crate::rules::object_type::{FactoryType, ObjectCategory, ObjectType};
use crate::rules::overlay_types::OverlayTypeRegistry;
use crate::rules::ruleset::RuleSet;
use crate::sim::ai_base_site::foundation_size;
use crate::sim::ai_build_need::EconomyTypes;
use crate::sim::ai_buildable::first_owner_compatible;
use crate::sim::ai_unit_choice::UnitChoiceKind;
use crate::sim::base_plan::{BasePlanNode, pack_base_plan_cell, unpack_base_plan_cell};
use crate::sim::build_site::can_place_building_at;
use crate::sim::command::Command;
use crate::sim::credit_income::available_money;
use crate::sim::house_state::HouseState;
use crate::sim::intern::{InternedId, StringInterner};
use crate::sim::movement::locomotor::MovementLayer;
use crate::sim::pathfinding::PathGrid;
use crate::sim::production::is_within_build_area;
use crate::sim::tiberium::tiberium_cell_view;
use crate::sim::world::FrameEffects;
use crate::sim::world::{ObjectSubstrate, Simulation};

/// How often the director re-reads the economy for one house.
const EVAL_INTERVAL_FRAMES: i32 = 90;
/// Resource cells counted as "near the base" when diagnosing depletion.
const BASE_ORE_RADIUS: i32 = 14;
/// How far the expansion planner looks for a new field.
const EXPANSION_SCAN_RADIUS: i32 = 40;
/// Fewer live cells (or this little value) near the base means depleted.
const DEPLETED_ORE_CELLS: i32 = 4;
const DEPLETED_ORE_VALUE: i64 = 100;
/// No credit gain for this long while gatherers and nearby ore exist.
const DROUGHT_FRAMES: i32 = 1_800;
/// An expansion is abandoned for this long when it cannot complete.
const EXPANSION_TIMEOUT_FRAMES: i32 = 9_000;
const EXPANSION_COOLDOWN_FRAMES: i32 = 4_500;
/// Credits of real income that prove a new refinery is paying.
const INCOME_PROOF_CREDITS: i32 = 100;
/// Income is averaged over this window and projected this far ahead.
const INCOME_WINDOW_FRAMES: i32 = 600;
const INCOME_HORIZON_FRAMES: i32 = 1_800;
/// Enemy objects this close to an expansion site make it unattractive.
const THREAT_RADIUS: i32 = 8;
const MAX_THREAT: i32 = 6;
/// The main base keeps at least this many non-gatherer vehicles.
const MIN_BASE_DEFENDERS: i32 = 2;
const MCV_SEARCH_RADIUS: i32 = 24;
const ESCORT_COUNT: usize = 2;

/// Whether a VERA-managed house may build automatic walls.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub(crate) enum WallProtection {
    /// VERA default: no automatic walls or automatic wall repair.
    #[default]
    Skip,
    /// Only the Construction Yard, `[AI] BuildTech=` buildings and
    /// superweapon buildings may be ringed.
    KeyBuildingsOnly,
    /// The stock gamemd policy.
    Stock,
}

/// What `build_walls`/the perimeter scan may do for one house.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WallMode {
    Disabled,
    KeyBuildingsOnly,
    Stock,
}

/// One phase of the expansion state machine.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub(crate) enum ExpansionPhase {
    #[default]
    Idle,
    /// An in-range refinery node is queued at `site`.
    Refinery {
        site: (u16, u16),
        started: i32,
    },
    /// An MCV is being produced before it can be sent.
    AwaitMcv {
        site: (u16, u16),
        started: i32,
    },
    /// The MCV is driving to its deployment cell.
    McvOutbound {
        mcv: u64,
        site: (u16, u16),
        started: i32,
    },
    /// The deploy order went out; wait for the new Construction Yard.
    NewBase {
        site: (u16, u16),
        started: i32,
    },
    /// The new refinery exists; success needs gatherers and income.
    AwaitIncome {
        site: (u16, u16),
        started: i32,
        baseline: i32,
    },
    Cooldown {
        until: i32,
    },
}

/// Per-house VERA economy state. Every field is plain `Copy` data so it keeps
/// `HouseAiProduction` `Copy`, serializes with the House block and hashes only
/// while it differs from its default.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub(crate) struct EconomyMemory {
    /// Explicit opt-in for the stock computer AI (`computer_economy_tick`).
    pub(crate) enhanced: bool,
    /// Explicit opt-in for VERA's skirmish computer tactical AI improvements
    /// (Navy SEAL cap, active paradrop targeting, and active tank crushing).
    #[serde(default)]
    pub(crate) tactical_ai: bool,
    /// Automatic-wall policy while managed.
    pub(crate) wall_protection: WallProtection,
    phase: ExpansionPhase,
    last_eval_frame: i32,
    last_credits: i32,
    have_credits: bool,
    last_income_frame: i32,
    income_window_start: i32,
    income_window_gained: i32,
    income_per_300: i32,
}

impl Default for EconomyMemory {
    fn default() -> Self {
        Self {
            enhanced: false,
            tactical_ai: false,
            wall_protection: WallProtection::Skip,
            phase: ExpansionPhase::Idle,
            last_eval_frame: 0,
            last_credits: 0,
            have_credits: false,
            last_income_frame: 0,
            income_window_start: 0,
            income_window_gained: 0,
            income_per_300: 0,
        }
    }
}

impl EconomyMemory {
    pub(crate) const fn phase(&self) -> ExpansionPhase {
        self.phase
    }

    /// Record the wallet and update the measured income. Returns whether the
    /// wallet moved upwards since the previous sighting.
    fn observe_credits(&mut self, credits: i32, now: i32) -> bool {
        if !self.have_credits {
            self.have_credits = true;
            self.last_credits = credits;
            self.last_income_frame = now;
            self.income_window_start = now;
            return false;
        }
        let gained = credits.saturating_sub(self.last_credits);
        self.last_credits = credits;
        if gained > 0 {
            self.last_income_frame = now;
            self.income_window_gained = self.income_window_gained.saturating_add(gained);
        }
        let elapsed = now.saturating_sub(self.income_window_start);
        if elapsed >= INCOME_WINDOW_FRAMES {
            self.income_per_300 = self
                .income_window_gained
                .max(0)
                .saturating_mul(300)
                .checked_div(elapsed)
                .unwrap_or(0);
            self.income_window_start = now;
            self.income_window_gained = 0;
        }
        gained > 0
    }

    fn frames_without_income(&self, now: i32) -> i32 {
        now.saturating_sub(self.last_income_frame)
    }

    /// Test fixture: pretend the wallet has been observed and no credit has
    /// arrived since `last_income_frame`.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn seed_income_for_test(&mut self, last_income_frame: i32, per_300: i32) {
        self.have_credits = true;
        self.last_income_frame = last_income_frame;
        self.income_per_300 = per_300;
    }
}

/// What the director believes about one house's economy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EconomyDiagnosis {
    Healthy,
    /// A resource destination with too few gatherers (including the last one
    /// dying) or a gatherer with no destination left.
    HarvesterLoss {
        gatherers: i32,
        want: i32,
        refinery_missing: bool,
        war_factory_missing: bool,
    },
    /// Harvesters and ore exist, but no credit has arrived for a long time.
    RouteBlocked {
        gatherers: i32,
        ore_cells: i32,
        frames_without_income: i32,
    },
    /// The near-base field is exhausted.
    FieldDepleted {
        ore_cells: i32,
        ore_value: i64,
        far_ore_cells: i32,
    },
}

/// Which economic item the budget protects first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BudgetPriority {
    None,
    Harvester,
    Refinery,
    WarFactory,
    Power,
    /// An out-of-range expansion's Construction Yard maker.
    Mcv,
}

/// The reserved-credit plan of [`diagnose`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct BudgetPlan {
    pub(crate) priority: BudgetPriority,
    /// Credits the house keeps for the priority item plus the item the
    /// priority depends on.
    pub(crate) reserve: i32,
    pub(crate) harvester_price: i32,
    pub(crate) refinery_price: i32,
    pub(crate) war_factory_price: i32,
    pub(crate) power_price: i32,
    /// The plan-node type index to choose, when the priority is a building.
    pub(crate) building_choice: Option<i32>,
    /// The UnitChoice index to choose, when the priority is a unit.
    pub(crate) unit_choice: Option<i32>,
}

impl Default for BudgetPriority {
    fn default() -> Self {
        Self::None
    }
}

impl BudgetPlan {
    fn is_reserved(&self) -> bool {
        self.reserve > 0
    }

    /// The reserved building type, when the priority is a building.
    fn reserved_building<'r>(&self, rules: &'r RuleSet) -> Option<&'r ObjectType> {
        self.building_choice
            .and_then(|index| rules.building_type_at(index))
    }

    /// The reserved vehicle type, when the priority is a unit.
    fn reserved_unit<'r>(&self, rules: &'r RuleSet) -> Option<&'r ObjectType> {
        self.unit_choice
            .and_then(|index| rules.type_array_at(ObjectCategory::Vehicle, index))
    }

    /// Whether `name` is the building this plan holds credits for. The
    /// delegated production queue may start that item even while it reserves.
    pub(crate) fn protects_building(&self, rules: &RuleSet, name: &str) -> bool {
        self.reserved_building(rules)
            .is_some_and(|ty| ty.id.eq_ignore_ascii_case(name))
    }

    /// Whether `name` is the vehicle this plan holds credits for (a harvester
    /// or an expansion MCV).
    pub(crate) fn protects_unit(&self, rules: &RuleSet, name: &str) -> bool {
        self.reserved_unit(rules)
            .is_some_and(|ty| ty.id.eq_ignore_ascii_case(name))
    }
}

/// One diagnostic pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct EconomyReport {
    pub(crate) diagnosis: EconomyDiagnosis,
    pub(crate) budget: BudgetPlan,
    pub(crate) near_ore_cells: i32,
    pub(crate) near_ore_value: i64,
    pub(crate) nearest_ore_cell: Option<(u16, u16)>,
}

/// Where an expansion puts its refinery.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ExpansionMethod {
    /// The selected site is already inside the house's build area.
    Refinery,
    /// An MCV must deploy first; the refund is complete only after income.
    Mcv,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ExpansionPlan {
    pub(crate) site: (u16, u16),
    pub(crate) target: (u16, u16),
    pub(crate) method: ExpansionMethod,
    pub(crate) cost: i32,
    pub(crate) threat: i32,
}

/// Aggregate resource facts around a centre, deterministic and bounded.
#[derive(Debug, Clone, Copy, Default)]
struct ResourceScan {
    cells: i32,
    value: i64,
    nearest: Option<(u16, u16)>,
}

/// Read the live overlay grid for resource cells within `radius` cells of
/// `center`. The overlay grid is the only tiberium authority.
fn resource_cells(
    sim: &Simulation,
    rules: &RuleSet,
    center: (u16, u16),
    radius: i32,
) -> Vec<(u16, u16, i64)> {
    let Some(grid) = sim.overlay_grid.as_ref() else {
        return Vec::new();
    };
    let registry = rules.overlay_registry();
    let mut cells = Vec::new();
    let cx = i32::from(center.0);
    let cy = i32::from(center.1);
    for y in cy.saturating_sub(radius)..=cy.saturating_add(radius) {
        for x in cx.saturating_sub(radius)..=cx.saturating_add(radius) {
            let (Ok(rx), Ok(ry)) = (u16::try_from(x), u16::try_from(y)) else {
                continue;
            };
            if !sim.map_cell_in_bounds((rx as i16, ry as i16)) {
                continue;
            }
            let Ok(Some(view)) =
                tiberium_cell_view(grid, registry, &rules.tiberium_types, (rx, ry))
            else {
                continue;
            };
            cells.push((rx, ry, i64::from(view.nominal_value.max(1))));
        }
    }
    cells
}

fn scan_resources(
    sim: &Simulation,
    rules: &RuleSet,
    center: (u16, u16),
    radius: i32,
) -> ResourceScan {
    let cells = resource_cells(sim, rules, center, radius);
    let mut scan = ResourceScan {
        cells: cells.len() as i32,
        value: 0,
        nearest: None,
    };
    let mut best_key: Option<(u64, u16, u16)> = None;
    for &(rx, ry, value) in &cells {
        scan.value = scan.value.saturating_add(value);
        // Deterministic nearest-cell choice: distance, then row, then column.
        let dx = u64::from(rx.abs_diff(center.0));
        let dy = u64::from(ry.abs_diff(center.1));
        let key = (dx * dx + dy * dy, ry, rx);
        if best_key.is_none_or(|best| key < best) {
            best_key = Some(key);
        }
    }
    scan.nearest = best_key.map(|(_, ry, rx)| (rx, ry));
    scan
}

/// The base cell VERA plans around: the scenario base centre, else the base
/// plan centre, else the house's own centre (0, 0 when neither exists).
fn base_cell(house: &HouseState) -> (u16, u16) {
    let origin = house.base_origin();
    if origin != (0, 0) {
        origin
    } else {
        house.base_plan_center()
    }
}

/// The economy types of a house's country, through the shared owner in
/// `ai_build_need`.
fn economy_types<'r>(sim: &Simulation, rules: &'r RuleSet, house: &HouseState) -> EconomyTypes<'r> {
    EconomyTypes::of(sim, rules, house)
}

fn price_of(sim: &Simulation, rules: &RuleSet, owner: InternedId, ty: &ObjectType) -> i32 {
    sim.cost_of(owner, ty, rules).max(0)
}

fn building_price(
    sim: &Simulation,
    rules: &RuleSet,
    owner: InternedId,
    ty: Option<&ObjectType>,
) -> i32 {
    ty.map_or(0, |ty| price_of(sim, rules, owner, ty))
}

/// The budget priority and reserve for one house. This is the queue-budget
/// rule: the engine prerequisite chain (refinery -> war factory -> harvester)
/// decides what must be paid for before other production may claim credits.
fn budget_for(
    sim: &Simulation,
    rules: &RuleSet,
    owner: InternedId,
    house: &HouseState,
    types: &EconomyTypes<'_>,
) -> BudgetPlan {
    let tracking = house.tracking();
    let gatherers = tracking.resource_gatherers();
    let destinations = tracking.resource_destinations();
    let war_factories = tracking.war_factories();
    let wanted = house
        .difficulty_value(&rules.general.harvesters_per_refinery)
        .saturating_mul(destinations.max(1))
        .max(if destinations > 0 { 1 } else { 0 });
    let harvester_index = types
        .harvester
        .and_then(|ty| rules.type_array_index(ObjectCategory::Vehicle, &ty.id));
    let refinery_index = types
        .refinery
        .and_then(|ty| rules.building_type_index(&ty.id));
    let war_factory_index = types
        .war_factory
        .and_then(|ty| rules.building_type_index(&ty.id));
    let power = power_plant_type(rules, house.side_index());
    let power_index = power.and_then(|ty| rules.building_type_index(&ty.id));
    let blackout = power.is_some()
        && sim
            .power_states
            .get(&owner)
            .is_some_and(|state| state.blackout_remaining(sim.session.binary_frame()) > 0);

    let mut plan = BudgetPlan {
        harvester_price: building_price(sim, rules, owner, types.harvester),
        refinery_price: building_price(sim, rules, owner, types.refinery),
        war_factory_price: building_price(sim, rules, owner, types.war_factory),
        power_price: building_price(sim, rules, owner, power),
        ..BudgetPlan::default()
    };

    if destinations == 0 {
        if let Some(index) = refinery_index {
            plan.priority = BudgetPriority::Refinery;
            plan.reserve = plan.refinery_price;
            plan.building_choice = Some(index);
        }
        return plan;
    }
    if war_factories == 0 {
        if let Some(index) = war_factory_index {
            plan.priority = BudgetPriority::WarFactory;
            plan.reserve = plan.war_factory_price;
            plan.building_choice = Some(index);
        }
        return plan;
    }
    if gatherers < wanted {
        if let Some(index) = harvester_index {
            plan.priority = BudgetPriority::Harvester;
            plan.reserve = plan.harvester_price;
            plan.unit_choice = Some(index);
        }
        return plan;
    }
    if blackout {
        if let Some(index) = power_index {
            plan.priority = BudgetPriority::Power;
            plan.reserve = plan.power_price;
            plan.building_choice = Some(index);
        }
    }
    plan
}

fn power_plant_type<'r>(rules: &'r RuleSet, side_index: i32) -> Option<&'r ObjectType> {
    let plants = &rules.general.building_types;
    let name = match side_index {
        0 => plants.gdi_power_plant.as_deref(),
        2 => plants.third_power_plant.as_deref(),
        _ => plants
            .nod_advanced_power
            .as_deref()
            .or(plants.nod_regular_power.as_deref()),
    };
    name.and_then(|name| {
        rules
            .object(name)
            .filter(|ty| ty.category == ObjectCategory::Building)
    })
}

/// Diagnose one house and compute its budget. Reads only existing owners.
pub(crate) fn diagnose(
    sim: &Simulation,
    rules: &RuleSet,
    owner: InternedId,
) -> Option<EconomyReport> {
    let house = sim.houses.get(&owner)?;
    let center = base_cell(house);
    let near = scan_resources(sim, rules, center, BASE_ORE_RADIUS);
    let tracking = house.tracking();
    let gatherers = tracking.resource_gatherers();
    let destinations = tracking.resource_destinations();
    let war_factories = tracking.war_factories();
    let now = sim.session.binary_frame() as i32;
    let memory = house.ai_production().economy_expansion();
    let types = economy_types(sim, rules, house);

    let diagnosis = if destinations == 0 && types.refinery.is_none() && gatherers == 0 {
        EconomyDiagnosis::HarvesterLoss {
            gatherers,
            want: 1,
            refinery_missing: true,
            war_factory_missing: war_factories == 0,
        }
    } else if destinations == 0 || gatherers == 0 {
        EconomyDiagnosis::HarvesterLoss {
            gatherers,
            want: destinations.max(1),
            refinery_missing: destinations == 0,
            war_factory_missing: war_factories == 0,
        }
    } else if near.cells < DEPLETED_ORE_CELLS || near.value < DEPLETED_ORE_VALUE {
        // The far count is only needed for the expansion decision, but it
        // makes the report actionable without a second scan by callers.
        let far = scan_resources(sim, rules, center, EXPANSION_SCAN_RADIUS);
        EconomyDiagnosis::FieldDepleted {
            ore_cells: near.cells,
            ore_value: near.value,
            far_ore_cells: far.cells,
        }
    } else if memory.have_credits && memory.frames_without_income(now) >= DROUGHT_FRAMES {
        EconomyDiagnosis::RouteBlocked {
            gatherers,
            ore_cells: near.cells,
            frames_without_income: memory.frames_without_income(now),
        }
    } else {
        EconomyDiagnosis::Healthy
    };

    Some(EconomyReport {
        diagnosis,
        budget: budget_for(sim, rules, owner, house, &types),
        near_ore_cells: near.cells,
        near_ore_value: near.value,
        nearest_ore_cell: near.nearest,
    })
}

/// The expansion state machine's current phase for `owner`.
pub(crate) fn phase(sim: &Simulation, owner: InternedId) -> ExpansionPhase {
    sim.houses
        .get(&owner)
        .map_or(ExpansionPhase::Idle, |house| {
            house.ai_production().economy_expansion().phase()
        })
}

/// The credits this house must keep before non-economy production may spend.
///
/// Recovery (`HarvesterLoss`, `RouteBlocked`, `FieldDepleted`) reserves the
/// [`budget_for`] item. An expansion in progress reserves its next refinery or
/// MCV even when the ordinary economy is healthy: otherwise a cheap combat
/// unit could spend the expansion's savings before it is complete. `None`
/// means nothing is reserved and production may spend freely.
pub(crate) fn reserved_economy_budget(
    sim: &Simulation,
    rules: &RuleSet,
    owner: InternedId,
) -> Option<BudgetPlan> {
    let report = diagnose(sim, rules, owner)?;
    if report.diagnosis != EconomyDiagnosis::Healthy && report.budget.is_reserved() {
        return Some(report.budget);
    }
    let house = sim.houses.get(&owner)?;
    let types = economy_types(sim, rules, house);
    let plan = match phase(sim, owner) {
        ExpansionPhase::Refinery { .. } | ExpansionPhase::NewBase { .. } => {
            let refinery = types.refinery?;
            let index = rules.building_type_index(&refinery.id)?;
            BudgetPlan {
                priority: BudgetPriority::Refinery,
                reserve: price_of(sim, rules, owner, refinery),
                refinery_price: price_of(sim, rules, owner, refinery),
                building_choice: Some(index),
                ..BudgetPlan::default()
            }
        }
        ExpansionPhase::AwaitMcv { .. } => {
            let country = sim.interner.resolve(house.house_type_id());
            let country_bit = rules.country_owner_mask(country);
            let mcv = first_owner_compatible(
                rules,
                &rules.general.base_unit_types,
                ObjectCategory::Vehicle,
                country_bit,
            )?;
            let index = rules.type_array_index(ObjectCategory::Vehicle, &mcv.id)?;
            BudgetPlan {
                priority: BudgetPriority::Mcv,
                reserve: price_of(sim, rules, owner, mcv),
                unit_choice: Some(index),
                ..BudgetPlan::default()
            }
        }
        _ => return None,
    };
    plan.is_reserved().then_some(plan)
}

/// The ore cell a [`EconomyDiagnosis::RouteBlocked`] house should clear,
/// when that is the current diagnosis. The RTS guard planner posts patrols
/// here so they clear the blocked mining line instead of waiting at home.
pub(crate) fn route_blocked_ore_cell(
    sim: &Simulation,
    rules: &RuleSet,
    owner: InternedId,
) -> Option<(u16, u16)> {
    let report = diagnose(sim, rules, owner)?;
    matches!(report.diagnosis, EconomyDiagnosis::RouteBlocked { .. })
        .then_some(report.nearest_ore_cell)
        .flatten()
}

/// Whether the cell is inside the playfield and walkable for a ground mover.
fn ground_cell_passable(sim: &Simulation, cell: (u16, u16)) -> bool {
    if !sim.map_cell_in_bounds((cell.0 as i16, cell.1 as i16)) {
        return false;
    }
    if sim
        .substrate
        .occupancy
        .first_building_on_layer(cell.0, cell.1, MovementLayer::Ground)
        .is_some()
    {
        return false;
    }
    match sim.path_grid.as_deref() {
        Some(grid) => grid.is_walkable(cell.0, cell.1),
        None => true,
    }
}

/// 8-way reachability on the live path grid, deterministic order, bounded.
fn route_reachable(sim: &Simulation, from: (u16, u16), to: (u16, u16)) -> bool {
    if from == to {
        return true;
    }
    let Some(grid) = sim.path_grid.as_deref() else {
        return true;
    };
    let (width, height) = (grid.width(), grid.height());
    if from.0 >= width || from.1 >= height || to.0 >= width || to.1 >= height {
        return false;
    }
    let mut seen = vec![false; usize::from(width) * usize::from(height)];
    let mut queue = VecDeque::new();
    seen[usize::from(from.1) * usize::from(width) + usize::from(from.0)] = true;
    queue.push_back(from);
    let mut visited = 0usize;
    while let Some(cell) = queue.pop_front() {
        visited += 1;
        if visited > 20_000 {
            return false;
        }
        if cell == to {
            return true;
        }
        for (dx, dy) in crate::util::direction::DIRECTION_DELTAS {
            let (Some(x), Some(y)) = (
                u16::try_from(i32::from(cell.0) + dx).ok(),
                u16::try_from(i32::from(cell.1) + dy).ok(),
            ) else {
                continue;
            };
            if x >= width || y >= height {
                continue;
            }
            let index = usize::from(y) * usize::from(width) + usize::from(x);
            if seen[index] || !ground_cell_passable(sim, (x, y)) {
                continue;
            }
            seen[index] = true;
            queue.push_back((x, y));
        }
    }
    false
}

fn hostile_owner(sim: &Simulation, owner: InternedId, other: InternedId) -> bool {
    other != owner
        && sim
            .houses
            .get(&other)
            .is_some_and(|house| !house.multiplay_passive() && !house.is_defeated())
        && !sim.house_alliances.is_allied(&sim.interner, owner, other)
}

/// Enemy weight within `THREAT_RADIUS` of `site`; structures count double.
fn threat_at(sim: &Simulation, rules: &RuleSet, owner: InternedId, site: (u16, u16)) -> i32 {
    let mut threat = 0;
    for entity in sim.substrate.entities.values() {
        if !hostile_owner(sim, owner, entity.owner()) || entity.lifecycle.in_limbo() {
            continue;
        }
        let dx = i32::from(entity.position.rx()).abs_diff(i32::from(site.0)) as i32;
        let dy = i32::from(entity.position.ry()).abs_diff(i32::from(site.1)) as i32;
        if dx.max(dy) > THREAT_RADIUS {
            continue;
        }
        let is_structure = entity.category() == EntityCategory::Structure;
        let armed = sim
            .object_type(entity.type_ref(), rules)
            .is_some_and(|ty| is_combat_type(ty));
        if armed || is_structure {
            threat += if is_structure { 2 } else { 1 };
        }
    }
    threat
}

fn is_combat_type(ty: &ObjectType) -> bool {
    !ty.resource_gatherer && (0..ty.weapon_record_count()).any(|slot| ty.weapon_at(slot).is_some())
}

fn chebyshev(a: (u16, u16), b: (u16, u16)) -> i32 {
    let dx = i32::from(a.0.abs_diff(b.0));
    let dy = i32::from(a.1.abs_diff(b.1));
    dx.max(dy)
}

/// A legal refinery site near `target`: rings outward, checking the ordinary
/// placement rule (terrain, slope, occupancy, foundation) and route.
fn find_refinery_site(
    sim: &Simulation,
    rules: &RuleSet,
    owner: InternedId,
    refinery: &ObjectType,
    target: (u16, u16),
    registry: Option<&OverlayTypeRegistry>,
) -> Option<(u16, u16)> {
    let (width, height) = foundation_size(refinery);
    let mut best: Option<((i32, u16, u16), (u16, u16))> = None;
    for radius in 0..=8_i32 {
        for dy in -radius..=radius {
            for dx in -radius..=radius {
                if radius > 0 && dx.abs() != radius && dy.abs() != radius {
                    continue;
                }
                let (Some(x), Some(y)) = (
                    u16::try_from(i32::from(target.0) + dx).ok(),
                    u16::try_from(i32::from(target.1) + dy).ok(),
                ) else {
                    continue;
                };
                if !sim.map_cell_in_bounds((x as i16, y as i16)) {
                    continue;
                }
                // The whole foundation must be in bounds.
                let (Ok(max_x), Ok(max_y)) = (
                    u16::try_from(i32::from(x) + width - 1),
                    u16::try_from(i32::from(y) + height - 1),
                ) else {
                    continue;
                };
                if !sim.map_cell_in_bounds((max_x as i16, max_y as i16)) {
                    continue;
                }
                if !can_place_building_at(
                    sim,
                    rules,
                    registry,
                    refinery,
                    (x as i16, y as i16),
                    Some(owner),
                    None,
                    None,
                ) {
                    continue;
                }
                if !route_reachable(sim, (x, y), target) {
                    continue;
                }
                let distance = chebyshev((x, y), target);
                let key = (distance, y, x);
                if best.as_ref().is_none_or(|&(best_key, _)| key < best_key) {
                    best = Some((key, (x, y)));
                }
            }
        }
        if best.is_some() && radius >= 2 {
            break;
        }
    }
    best.map(|(_, site)| site)
}

/// Pick the highest-value 8x8 resource cluster outside the near-base scan
/// and return its representative ore cell.
fn expansion_target(
    sim: &Simulation,
    rules: &RuleSet,
    center: (u16, u16),
) -> Option<(u16, u16, i64)> {
    let cells = resource_cells(sim, rules, center, EXPANSION_SCAN_RADIUS);
    if cells.is_empty() {
        return None;
    }
    let mut tiles: std::collections::BTreeMap<(u16, u16), (i64, i32, i64, i64)> =
        std::collections::BTreeMap::new();
    for &(x, y, value) in &cells {
        let tile = (x / 8, y / 8);
        let entry = tiles.entry(tile).or_insert((0, 0, 0, 0));
        entry.0 = entry.0.saturating_add(value);
        entry.1 += 1;
        entry.2 = entry.2.saturating_add(i64::from(x));
        entry.3 = entry.3.saturating_add(i64::from(y));
    }
    tiles
        .into_iter()
        .map(|((tx, ty), (value, count, sum_x, sum_y))| {
            let cx = u16::try_from(sum_x / i64::from(count.max(1))).unwrap_or(tx * 8 + 4);
            let cy = u16::try_from(sum_y / i64::from(count.max(1))).unwrap_or(ty * 8 + 4);
            let distance = chebyshev(center, (cx, cy)).max(1);
            // Value per distance: nearest rich cluster wins.
            let score = value.saturating_mul(1_000) / i64::from(distance);
            (score, distance, cx, cy, value)
        })
        .min_by_key(|&(score, distance, x, y, _)| (-score, distance, x, y))
        .map(|(_, _, x, y, value)| (x, y, value))
}

/// Evaluate one expansion. Start cost, route, threat, build-area legality and
/// the base-defence precondition all gate it.
pub(crate) fn plan_expansion(
    sim: &Simulation,
    rules: &RuleSet,
    owner: InternedId,
    registry: Option<&OverlayTypeRegistry>,
    memory: &EconomyMemory,
) -> Option<ExpansionPlan> {
    let house = sim.houses.get(&owner)?;
    let (center, target_cell) = {
        let center = base_cell(house);
        let near = scan_resources(sim, rules, center, BASE_ORE_RADIUS);
        if near.cells >= DEPLETED_ORE_CELLS && near.value >= DEPLETED_ORE_VALUE {
            return None;
        }
        let (x, y, _value) = expansion_target(sim, rules, center)?;
        (center, (x, y))
    };
    let types = economy_types(sim, rules, house);
    let refinery = types.refinery?;
    let site = find_refinery_site(sim, rules, owner, refinery, target_cell, registry)?;
    if !route_reachable(sim, center, site) {
        return None;
    }
    let threat = threat_at(sim, rules, owner, site);
    if threat > MAX_THREAT {
        return None;
    }
    let owner_name = sim.interner.resolve(owner).to_owned();
    let in_range = is_within_build_area(sim, rules, &owner_name, refinery, site.0, site.1);
    let refinery_cost = price_of(sim, rules, owner, refinery);
    let country = sim.interner.resolve(house.house_type_id());
    let country_bit = rules.country_owner_mask(country);
    let mcv = first_owner_compatible(
        rules,
        &rules.general.base_unit_types,
        ObjectCategory::Vehicle,
        country_bit,
    );
    let mcv_cost = mcv.map_or(0, |ty| price_of(sim, rules, owner, ty));
    let cost = if in_range {
        refinery_cost
    } else {
        mcv_cost.saturating_add(refinery_cost)
    };
    let money = available_money(&sim.houses, owner);
    let projected = money.saturating_add(
        memory
            .income_per_300
            .max(0)
            .saturating_mul(INCOME_HORIZON_FRAMES / 300),
    );
    if cost <= 0 || projected < cost {
        return None;
    }
    let method = if in_range {
        ExpansionMethod::Refinery
    } else {
        // The main yard and a base garrison stay behind: an expansion never
        // strips the home base.
        let tracking = house.tracking();
        let defenders = tracking
            .vehicles()
            .saturating_sub(tracking.resource_gatherers());
        if mcv.is_none()
            || !has_construction_yard(sim, rules, owner)
            || tracking.war_factories() == 0
            || defenders < MIN_BASE_DEFENDERS
        {
            return None;
        }
        ExpansionMethod::Mcv
    };
    Some(ExpansionPlan {
        site,
        target: target_cell,
        method,
        cost,
        threat,
    })
}

fn has_construction_yard(sim: &Simulation, rules: &RuleSet, owner: InternedId) -> bool {
    sim.substrate.entities.values().any(|entity| {
        entity.owner() == owner
            && entity.category() == EntityCategory::Structure
            && entity.is_ai_alive()
            && !entity.lifecycle.in_limbo()
            && sim
                .object_type(entity.type_ref(), rules)
                .is_some_and(|ty| ty.construction_yard)
    })
}

fn owned_structure_near(
    sim: &Simulation,
    rules: &RuleSet,
    owner: InternedId,
    site: (u16, u16),
    radius: i32,
    predicate: impl Fn(&ObjectType) -> bool,
) -> bool {
    sim.substrate.entities.values().any(|entity| {
        entity.owner() == owner
            && entity.category() == EntityCategory::Structure
            && entity.is_ai_alive()
            && !entity.lifecycle.in_limbo()
            && chebyshev((entity.position.rx(), entity.position.ry()), site) <= radius
            && sim
                .object_type(entity.type_ref(), rules)
                .is_some_and(|ty| predicate(ty))
    })
}

fn has_gatherer_near(
    sim: &Simulation,
    rules: &RuleSet,
    owner: InternedId,
    site: (u16, u16),
    radius: i32,
) -> bool {
    sim.substrate.entities.values().any(|entity| {
        entity.owner() == owner
            && entity.category() == EntityCategory::Unit
            && entity.is_ai_alive()
            && !entity.lifecycle.in_limbo()
            && chebyshev((entity.position.rx(), entity.position.ry()), site) <= radius
            && sim
                .object_type(entity.type_ref(), rules)
                .is_some_and(|ty| ty.resource_gatherer)
    })
}

fn idle_mcv_near(
    sim: &Simulation,
    rules: &RuleSet,
    owner: InternedId,
    center: (u16, u16),
) -> Option<u64> {
    sim.substrate
        .entities
        .values()
        .filter(|entity| {
            let id = entity.stable_id();
            // The FPS pilot owns this unit: the economy director may never
            // move or deploy it, even when it looks like an idle expansion MCV.
            entity.owner() == owner
                && !sim.directly_piloted(id)
                && sim.order_actor_admits(id)
                && entity.category() == EntityCategory::Unit
                && entity.is_ai_alive()
                && !entity.lifecycle.in_limbo()
                && chebyshev((entity.position.rx(), entity.position.ry()), center)
                    <= MCV_SEARCH_RADIUS
                && sim
                    .object_type(entity.type_ref(), rules)
                    .is_some_and(|ty| ty.deploys_into.is_some())
        })
        .map(|entity| entity.stable_id())
        .min()
}

/// Insert one plan node for a refinery site if the plan does not already hold
/// that node. Returns the type index used.
fn insert_refinery_node(
    sim: &mut Simulation,
    rules: &RuleSet,
    owner: InternedId,
    refinery: &ObjectType,
    site: (u16, u16),
) -> Option<i32> {
    let index = rules.building_type_index(&refinery.id)?;
    let packed = pack_base_plan_cell(i32::from(site.0), i32::from(site.1));
    let house = sim.houses.get_mut(&owner)?;
    let plan = house.base_plan_mut();
    if plan
        .nodes()
        .iter()
        .any(|node| node.type_or_control == index && node.packed_cell == packed)
    {
        return Some(index);
    }
    let at = plan.nodes().len();
    plan.insert(
        at,
        BasePlanNode {
            type_or_control: index,
            packed_cell: packed,
            filled: false,
            retry_count: 0,
        },
    );
    Some(index)
}

fn set_phase(sim: &mut Simulation, owner: InternedId, phase: ExpansionPhase) {
    if let Some(house) = sim.houses.get_mut(&owner) {
        house.ai_production_mut().economy_expansion_mut().phase = phase;
    }
}

fn set_choice(sim: &mut Simulation, owner: InternedId, building: Option<i32>, unit: Option<i32>) {
    if let Some(house) = sim.houses.get_mut(&owner) {
        if let Some(index) = building {
            house.ai_production_mut().set_building_choice(index);
            house.ai_production_mut().set_mode(1);
        }
        if let Some(index) = unit {
            house.ai_unit_choices_mut().set(UnitChoiceKind::Unit, index);
            house.ai_production_mut().set_mode(2);
        }
    }
}

fn owner_name(sim: &Simulation, owner: InternedId) -> String {
    sim.interner.resolve(owner).to_owned()
}

fn apply_order(
    sim: &mut Simulation,
    rules: &RuleSet,
    registry: Option<&OverlayTypeRegistry>,
    owner: InternedId,
    command: Command,
) -> bool {
    let name = owner_name(sim, owner);
    sim.apply_command_with_overlays(
        None,
        &name,
        &command,
        rules,
        registry,
        &mut FrameEffects::empty(),
    )
}

/// Drive the expansion state machine. Returns whether it consumed this tick.
fn step_expansion(
    sim: &mut Simulation,
    rules: &RuleSet,
    owner: InternedId,
    registry: Option<&OverlayTypeRegistry>,
    now: i32,
) {
    let Some(house) = sim.houses.get(&owner) else {
        return;
    };
    let phase = house.ai_production().economy_expansion().phase();
    let credits = available_money(&sim.houses, owner);
    match phase {
        ExpansionPhase::Idle => {}
        ExpansionPhase::Cooldown { until } => {
            if now >= until {
                set_phase(sim, owner, ExpansionPhase::Idle);
            }
        }
        ExpansionPhase::Refinery { site, started } => {
            if owned_structure_near(sim, rules, owner, site, 4, |ty| ty.resource_destination) {
                let baseline = available_money(&sim.houses, owner);
                set_phase(
                    sim,
                    owner,
                    ExpansionPhase::AwaitIncome {
                        site,
                        started: now,
                        baseline,
                    },
                );
            } else if now.saturating_sub(started) > EXPANSION_TIMEOUT_FRAMES {
                set_phase(
                    sim,
                    owner,
                    ExpansionPhase::Cooldown {
                        until: now.saturating_add(EXPANSION_COOLDOWN_FRAMES),
                    },
                );
            }
        }
        ExpansionPhase::AwaitMcv { site, started } => {
            if let Some(mcv) = idle_mcv_near(sim, rules, owner, base_cell(house)) {
                if apply_order(
                    sim,
                    rules,
                    registry,
                    owner,
                    Command::Move {
                        entity_id: mcv,
                        target_rx: site.0,
                        target_ry: site.1,
                    },
                ) {
                    set_phase(
                        sim,
                        owner,
                        ExpansionPhase::McvOutbound {
                            mcv,
                            site,
                            started: now,
                        },
                    );
                }
            } else if now.saturating_sub(started) > EXPANSION_TIMEOUT_FRAMES {
                set_phase(
                    sim,
                    owner,
                    ExpansionPhase::Cooldown {
                        until: now.saturating_add(EXPANSION_COOLDOWN_FRAMES),
                    },
                );
            }
        }
        ExpansionPhase::McvOutbound { mcv, site, started } => {
            let mcv_alive = sim.substrate.entities.get(mcv).is_some_and(|entity| {
                entity.owner() == owner && entity.is_ai_alive() && !entity.lifecycle.in_limbo()
            });
            if !mcv_alive {
                if owned_structure_near(sim, rules, owner, site, 4, |ty| ty.construction_yard) {
                    set_phase(sim, owner, ExpansionPhase::NewBase { site, started: now });
                } else {
                    set_phase(
                        sim,
                        owner,
                        ExpansionPhase::Cooldown {
                            until: now.saturating_add(EXPANSION_COOLDOWN_FRAMES),
                        },
                    );
                }
                return;
            }
            // The player may take the expansion MCV with FPS control at any
            // time. Never move or deploy a piloted unit; wait for release and
            // keep the timeout so an abandoned expansion still backs off.
            if sim.directly_piloted(mcv) || !sim.order_actor_admits(mcv) {
                if now.saturating_sub(started) > EXPANSION_TIMEOUT_FRAMES {
                    set_phase(
                        sim,
                        owner,
                        ExpansionPhase::Cooldown {
                            until: now.saturating_add(EXPANSION_COOLDOWN_FRAMES),
                        },
                    );
                }
                return;
            }
            let position = sim
                .substrate
                .entities
                .get(mcv)
                .map(|entity| (entity.position.rx(), entity.position.ry()));
            if position.is_some_and(|cell| chebyshev(cell, site) <= 2) {
                if apply_order(
                    sim,
                    rules,
                    registry,
                    owner,
                    Command::DeployMcv { entity_id: mcv },
                ) {
                    set_phase(sim, owner, ExpansionPhase::NewBase { site, started: now });
                }
            } else {
                apply_order(
                    sim,
                    rules,
                    registry,
                    owner,
                    Command::Move {
                        entity_id: mcv,
                        target_rx: site.0,
                        target_ry: site.1,
                    },
                );
            }
            if now.saturating_sub(started) > EXPANSION_TIMEOUT_FRAMES {
                set_phase(
                    sim,
                    owner,
                    ExpansionPhase::Cooldown {
                        until: now.saturating_add(EXPANSION_COOLDOWN_FRAMES),
                    },
                );
            }
        }
        ExpansionPhase::NewBase { site, started } => {
            if owned_structure_near(sim, rules, owner, site, 4, |ty| ty.construction_yard) {
                let refinery_type = sim
                    .houses
                    .get(&owner)
                    .and_then(|house| economy_types(sim, rules, house).refinery);
                if let Some(refinery) = refinery_type {
                    if let Some(index) = insert_refinery_node(sim, rules, owner, refinery, site) {
                        set_choice(sim, owner, Some(index), None);
                    }
                }
                set_phase(sim, owner, ExpansionPhase::Refinery { site, started: now });
            } else if now.saturating_sub(started) > EXPANSION_TIMEOUT_FRAMES {
                set_phase(
                    sim,
                    owner,
                    ExpansionPhase::Cooldown {
                        until: now.saturating_add(EXPANSION_COOLDOWN_FRAMES),
                    },
                );
            }
        }
        ExpansionPhase::AwaitIncome {
            site,
            started,
            baseline,
        } => {
            let refinery =
                owned_structure_near(sim, rules, owner, site, 4, |ty| ty.resource_destination);
            let gathered = has_gatherer_near(sim, rules, owner, site, 16);
            if refinery && gathered && credits >= baseline.saturating_add(INCOME_PROOF_CREDITS) {
                // Only real income at the new refinery completes the expansion.
                set_phase(sim, owner, ExpansionPhase::Idle);
            } else if now.saturating_sub(started) > EXPANSION_TIMEOUT_FRAMES {
                set_phase(
                    sim,
                    owner,
                    ExpansionPhase::Cooldown {
                        until: now.saturating_add(EXPANSION_COOLDOWN_FRAMES),
                    },
                );
            }
        }
    }
}

/// Begin one expansion when the planner admits it.
fn start_expansion(
    sim: &mut Simulation,
    rules: &RuleSet,
    owner: InternedId,
    registry: Option<&OverlayTypeRegistry>,
    now: i32,
) -> bool {
    let Some(house) = sim.houses.get(&owner) else {
        return false;
    };
    let memory = *house.ai_production().economy_expansion();
    let Some(plan) = plan_expansion(sim, rules, owner, registry, &memory) else {
        return false;
    };
    let types = economy_types(sim, rules, house);
    let Some(refinery) = types.refinery else {
        return false;
    };
    match plan.method {
        ExpansionMethod::Refinery => {
            let Some(index) = insert_refinery_node(sim, rules, owner, refinery, plan.site) else {
                return false;
            };
            set_choice(sim, owner, Some(index), None);
            set_phase(
                sim,
                owner,
                ExpansionPhase::Refinery {
                    site: plan.site,
                    started: now,
                },
            );
            true
        }
        ExpansionMethod::Mcv => {
            let country = sim.interner.resolve(house.house_type_id());
            let country_bit = rules.country_owner_mask(country);
            let Some(mcv) = first_owner_compatible(
                rules,
                &rules.general.base_unit_types,
                ObjectCategory::Vehicle,
                country_bit,
            ) else {
                return false;
            };
            let Some(index) = rules.type_array_index(ObjectCategory::Vehicle, &mcv.id) else {
                return false;
            };
            set_choice(sim, owner, None, Some(index));
            set_phase(
                sim,
                owner,
                ExpansionPhase::AwaitMcv {
                    site: plan.site,
                    started: now,
                },
            );
            true
        }
    }
}

/// The nearest combat units this house may send to clear the route to `ore`,
/// nearest first. The FPS pilot and units the order gate refuses are never
/// candidates: the economy director does not own a player's direct-control
/// unit.
fn route_clearance_escorts(
    sim: &Simulation,
    rules: &RuleSet,
    owner: InternedId,
    ore: (u16, u16),
) -> Vec<u64> {
    let mut escorts: Vec<(i32, u64)> = sim
        .substrate
        .entities
        .values()
        .filter(|entity| {
            let id = entity.stable_id();
            entity.owner() == owner
                && !sim.directly_piloted(id)
                && sim.order_actor_admits(id)
                && matches!(entity.category(), EntityCategory::Unit)
                && entity.is_ai_alive()
                && !entity.lifecycle.in_limbo()
                && sim
                    .object_type(entity.type_ref(), rules)
                    .is_some_and(is_combat_type)
        })
        .map(|entity| {
            (
                chebyshev((entity.position.rx(), entity.position.ry()), ore),
                entity.stable_id(),
            )
        })
        .collect();
    escorts.sort_unstable();
    escorts
        .into_iter()
        .take(ESCORT_COUNT)
        .map(|(_, id)| id)
        .collect()
}

/// Move up to [`ESCORT_COUNT`] idle combat units toward the ore cell that the
/// blocked route serves. This is the "clear the route" answer, not another
/// harvester.
fn request_route_clearance(
    sim: &mut Simulation,
    rules: &RuleSet,
    owner: InternedId,
    registry: Option<&OverlayTypeRegistry>,
) {
    let Some(house) = sim.houses.get(&owner) else {
        return;
    };
    let center = base_cell(house);
    let Some(ore) = scan_resources(sim, rules, center, BASE_ORE_RADIUS).nearest else {
        return;
    };
    for id in route_clearance_escorts(sim, rules, owner, ore) {
        apply_order(
            sim,
            rules,
            registry,
            owner,
            Command::Move {
                entity_id: id,
                target_rx: ore.0,
                target_ry: ore.1,
            },
        );
    }
}

/// When recovery is running, keep credits for the next economic item and do
/// not let infantry/aircraft or a non-economic building start first.
fn apply_budget_guard(
    sim: &mut Simulation,
    owner: InternedId,
    budget: &BudgetPlan,
    recovering: bool,
) {
    if !recovering || !budget.is_reserved() {
        return;
    }
    let money = available_money(&sim.houses, owner);
    if money >= budget.reserve {
        return;
    }
    let Some(house) = sim.houses.get_mut(&owner) else {
        return;
    };
    // Non-economic queues stand down; the critical building/unit choice stays.
    house.ai_unit_choices_mut().clear(UnitChoiceKind::Infantry);
    house.ai_unit_choices_mut().clear(UnitChoiceKind::Aircraft);
    if let Some(critical) = budget.building_choice
        && house.ai_production().building_choice() != critical
    {
        house.ai_production_mut().clear_building_choice();
    }
}

fn economy_step(
    sim: &mut Simulation,
    rules: &RuleSet,
    owner: InternedId,
    registry: Option<&OverlayTypeRegistry>,
    now: i32,
) {
    step_expansion(sim, rules, owner, registry, now);
    let Some(report) = diagnose(sim, rules, owner) else {
        return;
    };
    let recovering = report.diagnosis != EconomyDiagnosis::Healthy;
    match report.diagnosis {
        EconomyDiagnosis::HarvesterLoss { .. } => {
            set_choice(
                sim,
                owner,
                report.budget.building_choice,
                report.budget.unit_choice,
            );
        }
        EconomyDiagnosis::RouteBlocked { .. } => {
            request_route_clearance(sim, rules, owner, registry);
        }
        EconomyDiagnosis::FieldDepleted { far_ore_cells, .. } => {
            let idle = sim.houses.get(&owner).is_some_and(|house| {
                matches!(
                    house.ai_production().economy_expansion().phase(),
                    ExpansionPhase::Idle
                )
            });
            if far_ore_cells > 0 && idle {
                start_expansion(sim, rules, owner, registry, now);
            }
        }
        EconomyDiagnosis::Healthy => {}
    }
    apply_budget_guard(sim, owner, &report.budget, recovering);
}

/// The stock computer AI's opt-in economy pass. `house_strategy` calls this
/// after the native `AI_Manage_Build_Queue` question; it does nothing unless
/// the house's [`EconomyMemory::enhanced`] flag was set.
pub(crate) fn computer_economy_tick(
    sim: &mut Simulation,
    rules: &RuleSet,
    owner: InternedId,
    registry: Option<&OverlayTypeRegistry>,
) {
    let Some(house) = sim.houses.get(&owner) else {
        return;
    };
    if !house.ai_production().economy_expansion().enhanced {
        return;
    }
    let now = sim.session.binary_frame() as i32;
    let last = house.ai_production().economy_expansion().last_eval_frame;
    if now.saturating_sub(last) < EVAL_INTERVAL_FRAMES {
        return;
    }
    let credits = available_money(&sim.houses, owner);
    if let Some(house) = sim.houses.get_mut(&owner) {
        let memory = house.ai_production_mut().economy_expansion_mut();
        memory.last_eval_frame = now;
        memory.observe_credits(credits, now);
    }
    economy_step(sim, rules, owner, registry, now);
}

/// The delegated local RTS has no stock recovery; this runs only while the
/// current human house is locally delegated. It is the default VERA path for
/// RTS delegation, so it does not require the `enhanced` opt-in.
pub(crate) fn delegated_economy_tick(
    sim: &mut Simulation,
    rules: &RuleSet,
    owner: InternedId,
    registry: Option<&OverlayTypeRegistry>,
) {
    if !sim.network_ai_operator(owner) && (!sim.player_rts_delegated() || sim.session.current_house() != Some(owner)) {
        return;
    }
    let now = sim.session.binary_frame() as i32;
    let Some(house) = sim.houses.get(&owner) else {
        return;
    };
    let last = house.ai_production().economy_expansion().last_eval_frame;
    if now.saturating_sub(last) < EVAL_INTERVAL_FRAMES {
        return;
    }
    let credits = available_money(&sim.houses, owner);
    if let Some(house) = sim.houses.get_mut(&owner) {
        let memory = house.ai_production_mut().economy_expansion_mut();
        memory.last_eval_frame = now;
        memory.observe_credits(credits, now);
    }
    economy_step(sim, rules, owner, registry, now);
}

/// Enable or disable the opt-in stock-computer economy pass for a house.
#[allow(dead_code)]
pub(crate) fn set_enhanced(sim: &mut Simulation, owner: InternedId, enabled: bool) {
    if let Some(house) = sim.houses.get_mut(&owner) {
        house.ai_production_mut().economy_expansion_mut().enhanced = enabled;
    }
}

/// Choose the automatic-wall policy for a managed house.
#[allow(dead_code)]
pub(crate) fn set_wall_protection(
    sim: &mut Simulation,
    owner: InternedId,
    protection: WallProtection,
) {
    if let Some(house) = sim.houses.get_mut(&owner) {
        house
            .ai_production_mut()
            .economy_expansion_mut()
            .wall_protection = protection;
    }
}

/// The expansion cell a ready refinery should use, for the delegated RTS
/// integration (`player_rts::delegated_production`). It returns the site of
/// an in-progress in-range/new-base expansion so the existing PLACE command
/// can keep the refinery next to the new field instead of calling only
/// `find_base_building_site`.
pub(crate) fn planned_refinery_site(sim: &Simulation, owner: InternedId) -> Option<(u16, u16)> {
    match phase(sim, owner) {
        ExpansionPhase::Refinery { site, .. }
        | ExpansionPhase::NewBase { site, .. }
        | ExpansionPhase::AwaitIncome { site, .. } => Some(site),
        _ => None,
    }
}

/// Enable or disable VERA's tactical AI improvements for a computer house.
#[allow(dead_code)]
pub(crate) fn set_tactical_ai(sim: &mut Simulation, owner: InternedId, enabled: bool) {
    if let Some(house) = sim.houses.get_mut(&owner) {
        house
            .ai_production_mut()
            .economy_expansion_mut()
            .tactical_ai = enabled;
    }
}

/// Whether VERA's skirmish tactical AI enhancements are enabled for `owner`.
/// Defaults to `false` so retail campaign/oracle parity fixtures stay exact.
pub(crate) fn tactical_ai_enabled(sim: &Simulation, owner: InternedId) -> bool {
    let policy = sim.session.rule_policy();
    sim.houses.get(&owner).is_some_and(|house| {
        !house.is_controlled_by_human(policy)
            && !house.multiplay_passive()
            && house.ai_production().economy_expansion().tactical_ai
    })
}

/// Whether a VERA director (the opt-in computer pass or local RTS delegation)
/// manages this house. Unmanaged stock houses keep the native wall policy
/// and native autofill behavior exactly.
pub(crate) fn managed_house(sim: &Simulation, owner: InternedId) -> bool {
    let Some(house) = sim.houses.get(&owner) else {
        return false;
    };
    house.ai_production().economy_expansion().enhanced
        || sim.network_ai_operator(owner)
        || (sim.player_rts_delegated() && sim.session.current_house() == Some(owner))
}

/// The wall policy for one house.
pub(crate) fn wall_mode(sim: &Simulation, owner: InternedId) -> WallMode {
    let Some(house) = sim.houses.get(&owner) else {
        return WallMode::Stock;
    };
    let memory = house.ai_production().economy_expansion();
    if !managed_house(sim, owner) {
        return WallMode::Stock;
    }
    match memory.wall_protection {
        WallProtection::Skip => WallMode::Disabled,
        WallProtection::KeyBuildingsOnly => WallMode::KeyBuildingsOnly,
        WallProtection::Stock => WallMode::Stock,
    }
}

/// The buildings a [`WallMode::KeyBuildingsOnly`] policy may ring.
pub(crate) fn is_key_wall_building(rules: &RuleSet, ty: &ObjectType) -> bool {
    ty.construction_yard
        || rules.is_build_tech(&ty.id)
        || ty.super_weapon.is_some()
        || ty.super_weapon2.is_some()
}

/// Whether `build_walls` may ring a building of `ty` under `mode`.
pub(crate) fn wall_protects(mode: WallMode, rules: &RuleSet, ty: &ObjectType) -> bool {
    match mode {
        WallMode::Disabled => false,
        WallMode::KeyBuildingsOnly => is_key_wall_building(rules, ty),
        WallMode::Stock => true,
    }
}

/// An automatic wall repair/gap-fill runs only under the stock policy.
pub(crate) fn autofill_allowed(sim: &Simulation, owner: InternedId) -> bool {
    wall_mode(sim, owner) == WallMode::Stock
}

/// The perimeter scan is the stock automatic base wall; managed houses skip
/// it unless they explicitly asked for stock walls.
pub(crate) fn perimeter_walls_allowed(sim: &Simulation, owner: InternedId) -> bool {
    wall_mode(sim, owner) == WallMode::Stock
}

/// One producer/refinery whose exit ring must stay connected.
struct ExitArea {
    footprint: BTreeSet<(u16, u16)>,
}

fn is_exit_producer(ty: &ObjectType) -> bool {
    if ty.construction_yard {
        return false;
    }
    ty.weapons_factory
        || ty.refinery
        || ty.weeder
        || matches!(
            ty.factory_type(),
            Some(FactoryType::InfantryType | FactoryType::AircraftType)
        )
}

fn exit_areas(
    interner: &StringInterner,
    substrate: &ObjectSubstrate,
    rules: &RuleSet,
    owner: InternedId,
) -> Vec<ExitArea> {
    let mut areas = Vec::new();
    for entity in substrate.entities.values() {
        if entity.owner() != owner
            || entity.category() != EntityCategory::Structure
            || entity.lifecycle.in_limbo()
        {
            continue;
        }
        let Some(ty) = interner.object_type(entity.type_ref(), rules) else {
            continue;
        };
        if !is_exit_producer(ty) {
            continue;
        }
        let origin = (entity.position.rx(), entity.position.ry());
        let mut footprint = BTreeSet::new();
        for (dx, dy) in ty.foundation.cell_offsets() {
            let (Some(x), Some(y)) = (
                u16::try_from(i32::from(origin.0) + i32::from(dx)).ok(),
                u16::try_from(i32::from(origin.1) + i32::from(dy)).ok(),
            ) else {
                continue;
            };
            footprint.insert((x, y));
        }
        if !footprint.is_empty() {
            areas.push(ExitArea { footprint });
        }
    }
    areas
}

fn ring_cells(area: &ExitArea) -> impl Iterator<Item = (u16, u16)> + '_ {
    let mut cells = BTreeSet::new();
    for &(x, y) in &area.footprint {
        for (dx, dy) in crate::util::direction::DIRECTION_DELTAS {
            let (Some(nx), Some(ny)) = (
                u16::try_from(i32::from(x) + dx).ok(),
                u16::try_from(i32::from(y) + dy).ok(),
            ) else {
                continue;
            };
            if !area.footprint.contains(&(nx, ny)) {
                cells.insert((nx, ny));
            }
        }
    }
    cells.into_iter()
}

fn wall_cell_passable(
    substrate: &ObjectSubstrate,
    path_grid: Option<&PathGrid>,
    cell: (u16, u16),
) -> bool {
    if substrate
        .occupancy
        .first_building_on_layer(cell.0, cell.1, MovementLayer::Ground)
        .is_some()
    {
        return false;
    }
    path_grid.is_none_or(|grid| grid.is_walkable(cell.0, cell.1))
}

/// Whether every producer's exit ring reaches open ground with `walls`
/// blocked. A producer already boxed in by buildings is ignored: walls cannot
/// be the cause there.
fn exits_connected(
    substrate: &ObjectSubstrate,
    path_grid: Option<&PathGrid>,
    walls: &BTreeSet<(u16, u16)>,
    areas: &[ExitArea],
) -> bool {
    for area in areas {
        let exits: Vec<(u16, u16)> = ring_cells(area)
            .filter(|&cell| {
                !walls.contains(&cell) && wall_cell_passable(substrate, path_grid, cell)
            })
            .collect();
        if exits.is_empty() {
            continue;
        }
        let mut seen: BTreeSet<(u16, u16)> = exits.iter().copied().collect();
        let mut queue: VecDeque<(u16, u16)> = exits.into_iter().collect();
        let mut reached_open = false;
        let mut visited = 0usize;
        while let Some(cell) = queue.pop_front() {
            visited += 1;
            if visited > 4_096 {
                break;
            }
            let distance = area
                .footprint
                .iter()
                .map(|&(x, y)| chebyshev(cell, (x, y)))
                .max()
                .unwrap_or(0);
            if distance > 3 {
                reached_open = true;
                break;
            }
            for (dx, dy) in crate::util::direction::DIRECTION_DELTAS {
                let (Some(x), Some(y)) = (
                    u16::try_from(i32::from(cell.0) + dx).ok(),
                    u16::try_from(i32::from(cell.1) + dy).ok(),
                ) else {
                    continue;
                };
                if seen.contains(&(x, y))
                    || walls.contains(&(x, y))
                    || !wall_cell_passable(substrate, path_grid, (x, y))
                {
                    continue;
                }
                seen.insert((x, y));
                queue.push_back((x, y));
            }
        }
        if !reached_open {
            return false;
        }
    }
    true
}

fn node_cell(node: &BasePlanNode) -> Option<(u16, u16)> {
    let (x, y) = unpack_base_plan_cell(node.packed_cell);
    Some((u16::try_from(x).ok()?, u16::try_from(y).ok()?))
}

/// Drop planned wall cells next to producer exits and prove the exits still
/// reach open ground. When no safe subset exists, the whole wall set is
/// dropped: a sealed factory is never preferable to no wall.
pub(crate) fn filter_wall_nodes(
    interner: &StringInterner,
    substrate: &ObjectSubstrate,
    path_grid: Option<&PathGrid>,
    rules: &RuleSet,
    owner: InternedId,
    nodes: Vec<BasePlanNode>,
) -> Vec<BasePlanNode> {
    let areas = exit_areas(interner, substrate, rules, owner);
    if areas.is_empty() {
        return nodes;
    }
    let mut reserved: BTreeSet<(u16, u16)> = BTreeSet::new();
    for area in &areas {
        reserved.extend(area.footprint.iter().copied());
        reserved.extend(ring_cells(area));
    }
    let mut filtered: Vec<BasePlanNode> = nodes
        .into_iter()
        .filter(|node| node_cell(node).is_none_or(|cell| !reserved.contains(&cell)))
        .collect();
    let set = |nodes: &[BasePlanNode]| -> BTreeSet<(u16, u16)> {
        nodes.iter().filter_map(node_cell).collect()
    };
    if exits_connected(substrate, path_grid, &set(&filtered), &areas) {
        return filtered;
    }
    // Widen the clearance until the exits open or nothing is left.
    for radius in 1..=3 {
        filtered.retain(|node| {
            node_cell(node).is_none_or(|cell| {
                areas.iter().all(|area| {
                    area.footprint
                        .iter()
                        .all(|&(x, y)| chebyshev(cell, (x, y)) > radius)
                })
            })
        });
        if exits_connected(substrate, path_grid, &set(&filtered), &areas) {
            return filtered;
        }
    }
    Vec::new()
}

/// Filter the cells an automatic wall repair would fill so it never seals a
/// factory, barracks, airfield or refinery exit.
///
/// `autofill_walls` runs from BuildingExit and from PLACE, so it bypasses the
/// base-plan path that [`filter_wall_nodes`] protects. This is the same exit
/// rule over the overlay gap: drop cells on a producer footprint or its exit
/// ring, then prove the remaining fill still leaves every producer connected.
/// When it cannot, none of the gap is filled (a sealed factory is worse than
/// an open gap). Callers apply this only to managed houses; stock houses keep
/// the native scan unchanged.
pub(crate) fn filter_autofill_cells(
    sim: &Simulation,
    rules: &RuleSet,
    owner: InternedId,
    gap: Vec<(u16, u16)>,
) -> Vec<(u16, u16)> {
    let areas = exit_areas(&sim.interner, &sim.substrate, rules, owner);
    if areas.is_empty() {
        return gap;
    }
    let mut reserved: BTreeSet<(u16, u16)> = BTreeSet::new();
    for area in &areas {
        reserved.extend(area.footprint.iter().copied());
        reserved.extend(ring_cells(area));
    }
    let filtered: Vec<(u16, u16)> = gap
        .into_iter()
        .filter(|cell| !reserved.contains(cell))
        .collect();
    let set: BTreeSet<(u16, u16)> = filtered.iter().copied().collect();
    if exits_connected(&sim.substrate, sim.path_grid.as_deref(), &set, &areas) {
        filtered
    } else {
        Vec::new()
    }
}
#[cfg(any(test, feature = "test-support"))]
pub(crate) fn wall_cells_leave_exits_open(
    interner: &StringInterner,
    substrate: &ObjectSubstrate,
    path_grid: Option<&PathGrid>,
    rules: &RuleSet,
    owner: InternedId,
    walls: &BTreeSet<(u16, u16)>,
) -> bool {
    exits_connected(
        substrate,
        path_grid,
        walls,
        &exit_areas(interner, substrate, rules, owner),
    )
}

/// Write methods live on the native owner so no second state store appears.
impl super::HouseAiProduction {
    pub(crate) const fn economy_expansion(&self) -> &EconomyMemory {
        &self.vera_economy
    }

    pub(crate) fn economy_expansion_mut(&mut self) -> &mut EconomyMemory {
        &mut self.vera_economy
    }

    pub(crate) fn set_building_choice(&mut self, index: i32) {
        self.building_choice = index;
    }
}

#[cfg(all(test, tests_sim_a_b))]
#[path = "ai_economy_expansion_tests.rs"]
mod tests;
