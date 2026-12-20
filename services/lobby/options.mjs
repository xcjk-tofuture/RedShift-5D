// Online room validation for the desktop client's v4 HostOptions.
// Source order, the raw seat row and the shared House are distinct.
import { isDeepStrictEqual } from 'node:util';

const seats = 30;
const levels = ['Easy', 'Normal', 'Hard'];
const rates = [60, 45, 30, 20, 15, 12, 10, null, 90, 120, 144];
const isInt = (v, min, max) => Number.isInteger(v) && v >= min && v <= max;
const isRow = v => isInt(v, 0, seats - 1);
const isBool = v => typeof v === 'boolean';
const isObject = v => v !== null && typeof v === 'object' && !Array.isArray(v);
const sha = v => typeof v === 'string' && /^[a-f0-9]{64}$/.test(v);
const observer = h => h.role === 'Observer';

// Match the map-name boundary in src/map/source.rs on both Windows and Linux.
function logicalMap(name) {
  const device = /^(con(in\$|out\$)?|prn|aux|nul|(com|lpt)[\d¹²³])$/i;
  return typeof name === 'string' && Buffer.byteLength(name) <= 1024 && !/[:\p{Cc}]/u.test(name)
    && name.split(/[\\/]/).every(p => p && p !== '.' && p !== '..'
      && !device.test(p.split('.')[0].trimEnd()));
}

function check(value) {
  if (!value) throw new Error('invalid_options');
}

function fields(obj, allowed) {
  check(isObject(obj) && Object.keys(obj).every(key => allowed.includes(key)));
}

export function tickRate(options) {
  const speed = options?.launch?.options?.game_speed;
  check(isInt(speed, 0, rates.length - 1) && rates[speed]);
  return rates[speed];
}

const commonSlot = ['country', 'country_random', 'color_index', 'color_random', 'team', 'start_position'];
function checkSlot(slot, capacity, extra = []) {
  fields(slot, [...commonSlot, ...extra]);
  check(isInt(slot.country, 0, 65535) && isInt(slot.color_index, 0, 255));
  check(isBool(slot.country_random) && isBool(slot.color_random));
  if (slot.team !== 'None') {
    fields(slot.team, ['Team']);
    check(isInt(slot.team.Team, 0, 14));
  }
  if (slot.start_position !== 'Auto') {
    fields(slot.start_position, ['Position']);
    check(isInt(slot.start_position.Position, 0, capacity - 1));
  }
}

function checkCrew(coop, active) {
  const bounds = {
    armor_percent: [0, 75], switch_seconds: [0, 120], death_seconds: [0, 120],
    damage_percent: [100, 300], rof_percent: [100, 300], range_percent: [100, 300],
    ai_rows: [0, 2 ** seats - 1], operator_rows: [0, 2 ** seats - 1],
  };
  fields(coop, [...Object.keys(bounds), 'crew_leaders', 'ai_levels']);
  for (const [key, [min, max]] of Object.entries(bounds)) {
    if (key in coop) check(isInt(coop[key], min, max));
  }
  const {ai_rows: ai = 0, operator_rows: operators = 0} = coop;
  check(!(ai & operators) && !((ai | operators) & ~active));
  if ('ai_levels' in coop) {
    check(Array.isArray(coop.ai_levels) && coop.ai_levels.length === seats &&
      coop.ai_levels.every(n => isInt(n, 0, 2)));
  }
  if ('crew_leaders' in coop) {
    const a = coop.crew_leaders;
    check(Array.isArray(a) && a.length === seats);
    a.forEach((key, row) => {
      check(isInt(key, 0, seats));
      if (key) check((active & (1 << row)) && (active & (1 << (key - 1))) && a[key - 1] === key);
    });
  }
}

// Mirror SkirmishLaunchSession::humans_with_house_leaders. Explicit assignments
// use 1-based links; legacy rooms can also share a start, even with Teams off.
function groups(launch) {
  const coop = launch.options.host_rules?.coop ?? {};
  const { ai_rows: ai = 0, operator_rows: op = 0 } = coop;
  const rooms = new Map();
  for (const h of launch.humans) {
    if (observer(h) || h.raw_slot_index === null) continue;
    const row = h.raw_slot_index, bit = 1 << row;
    const link = coop.crew_leaders?.[row];
    let key = 'row' + row;
    if (launch.mode.class !== 'Cooperative') {
      if (link) key = 'crew' + link;
      else if (h.slot.start_position !== 'Auto') key = 'pos' + h.slot.start_position.Position;
      else if ((ai & bit) && launch.opponents.length) key = 'ai' + h.slot.team.Team;
    }
    const g = rooms.get(key) ?? {members: [], ai: false, operator: false};
    g.members.push(h);
    if (ai & bit) g.ai = true;
    if (op & bit) {
      check(!g.operator);
      g.operator = true;
    }
    const rank = row + (((ai | op) & bit) ? 0 : seats);
    if (!g.leader || rank < g.rank) Object.assign(g, {leader: h, rank});
    rooms.set(key, g);
  }
  for (const g of rooms.values()) {
    check(!(g.ai && g.operator) && g.members.length <= (g.ai ? 4 : 5));
  }
  return [...rooms.values()];
}

// A stock mission is already on every client. No user-supplied paths,
// scripted overrides or carried state enter the shared player's House.
function checkMission(options, final, members) {
  const {campaign:c,launch:l,map_metadata:m} = options;
  fields(c,['series','stage','manifest_sha256','map_sha256','effective_map_digest',
    'attempt','player_limit','difficulty','playing_sources','carry_over','fps','operator_ai']);
  if ('operator_ai' in c) check(levels.includes(c.operator_ai));
  if ('fps' in c) {
    fields(c.fps,['ai_rows','operator_rows','damage_percent','armor_percent','rof_percent','range_percent','switch_seconds','death_seconds']);
    checkCrew(c.fps,0);
  }
  const side = typeof c.series==='string' && /^RS5D_(?:YR|RA2)_(ALL|SOV|TRN)$/.exec(c.series)?.[1];
  check(side && typeof c.stage==='string' && c.stage.startsWith(side)
    && /^[A-Z]{3}\d\d[A-Z0-9]{0,20}$/.test(c.stage) && l.selected_map_file===c.stage+'.MAP');
  check(c.player_limit===5 && m.player_capacity===5 && sha(c.manifest_sha256)
    && c.map_sha256===m.source_sha256 && c.effective_map_digest===m.effective_digest
    && isInt(c.attempt,1,0xffffffff) && isInt(c.difficulty,0,2));
  check(isDeepStrictEqual(c.carry_over,{globals:null,countdown_frames:null,map_stage:null,houses:[]}));
  check(options.observer_row===null && !options.random_map && !options.cooperative_campaign
    && !l.opponents.length && !l.ai_player_count && l.humans.length<=5 &&
    l.humans.every(h=>!observer(h) && isInt(h.raw_slot_index,0,4)));
  const roles=new Set(), names=l.humans.map(h=>h.name).sort((a,b)=>
    a.toLowerCase() < b.toLowerCase() ? -1 : 1);
  check(Array.isArray(c.playing_sources) && c.playing_sources.length===names.length);
  c.playing_sources.forEach((p,i)=>{
    fields(p,['player','role']);
    check(p.player===names[i] && ['RTS','FPS1','FPS2','FPS3','FPS4'].includes(p.role)
      && !roles.has(p.role));
    roles.add(p.role);
  });
  if(final) check(names.length===members.size);
}

function inspect(options, members, hostName, final) {
  tickRate(options);
  const {launch, map_metadata: map, vacancies} = options;
  check(Array.isArray(vacancies) && vacancies.length === seats &&
    vacancies.every(x => ['open', 'closed', 'observer', 'waiting'].includes(x)));
  check(options.seed === null || isInt(options.seed, 0, 0xffffffff));
  check(isObject(map) && isInt(map.player_capacity, 1, seats) &&
    isInt(map.byte_length, 1, 8 * 1024 * 1024) && sha(map.source_sha256) && sha(map.effective_digest));
  check(logicalMap(launch.selected_map_file));
  check(typeof map.display_name === 'string' && Buffer.byteLength(map.display_name) <= 256 &&
    !/\p{Cc}/u.test(map.display_name) && isBool(map.official) && typeof map.digest === 'string');
  check(options.observer_row === null || isRow(options.observer_row));
  check(isInt(options.cooperative_difficulty, -1, 2));
  check(['Battle', 'FreeForAll', 'Siege', 'ManBattle', 'Unholy', 'Cooperative'].includes(launch.mode?.class));
  const {humans, opponents, options: rules} = launch;
  check(Array.isArray(humans) && humans.length && Array.isArray(opponents) &&
    humans.length + opponents.length <= seats && launch.local_player_index === 0);
  check(isInt(launch.ai_player_count, 0, seats));
  if (launch.mode.class !== 'Cooperative') check(launch.ai_player_count === opponents.length);
  for (const key of ['short_game','bases','bridges_destroyable','super_weapons','build_off_ally',
    'crates','mcv_redeploy','fog_of_war','shroud','tiberium_grows','multi_engineer',
    'harvester_truce','ally_change_allowed']) check(isBool(rules[key]));
  for (const key of ['starting_credits','unit_count','tech_level','default_ai_difficulty']) {
    check(isInt(rules[key], -2147483648, 2147483647));
  }
  if ('teams' in rules) check(isInt(rules.teams, 2, 15));
  const hostRules = rules.host_rules === undefined ? {} : rules.host_rules;
  fields(hostRules, ['terrain_deformation', 'superweapon_limit', 'building_production_queue', 'coop']);
  for (const key of ['terrain_deformation', 'building_production_queue']) {
    if (key in hostRules) check(isBool(hostRules[key]));
  }
  if ('superweapon_limit' in hostRules) check(isInt(hostRules.superweapon_limit, 2, 20));

  const rows = new Set(), names = new Set();
  let active = 0;
  for (const h of humans) {
    fields(h, ['name', 'raw_slot_index', 'role', 'slot']);
    check(typeof h.name === 'string' && members.has(h.name) && !names.has(h.name));
    names.add(h.name);
    if (!observer(h)) check(isInt(h.role?.Player?.group, 0, 255));
    checkSlot(h.slot, map.player_capacity);
    if (!final && h.raw_slot_index === null) continue;
    check(isRow(h.raw_slot_index) && !rows.has(h.raw_slot_index));
    rows.add(h.raw_slot_index);
    if (!observer(h)) active |= 1 << h.raw_slot_index;
  }
  check(names.has(hostName));
  if ('queue' in rules) {
    check(Array.isArray(rules.queue) && new Set(rules.queue).size === rules.queue.length &&
      rules.queue.every(n => humans.some(h => h.name === n && observer(h))));
  }
  for (const ai of opponents) {
    checkSlot(ai, map.player_capacity, ['raw_slot_index', 'difficulty']);
    check(isRow(ai.raw_slot_index) && !rows.has(ai.raw_slot_index) && levels.includes(ai.difficulty));
    rows.add(ai.raw_slot_index);
  }
  if ('coop' in hostRules) checkCrew(hostRules.coop, active);
  const roster = launch.pre_fill_house_roster;
  check(isObject(roster) && Array.isArray(roster.human_nodes) && Array.isArray(roster.ai_slots));
  if (options.campaign!=null) return checkMission(options,final,members);
  const crews = groups(launch);
  const houses = [...crews.map(g => g.leader.slot), ...opponents];
  const starts = new Set(houses.map((slot, i) =>
    rules.teams && slot.team !== 'None' ? 'team' + slot.team.Team : i));
  check(starts.size <= map.player_capacity);

  if (!final) return;
  check(humans.length === members.size && houses.length >= 2);
  for (const {members,leader} of crews) {
    check(members.every(h => h.slot.country === leader.slot.country &&
      h.slot.country_random === leader.slot.country_random));
  }
  if (launch.mode.class !== 'Cooperative') {
    const team = houses[0].team.Team;
    check(team === undefined || !houses.every(s => s.team.Team === team));
  }
  // The constructor roster consumes synchronized RNG. Build it from House
  // leaders and observers, never from each FPS connection independently.
  const human_nodes = [...crews.map(g => g.leader), ...humans.filter(observer)]
    .map(h => ({priority:h.slot.color_index, source_order:h.raw_slot_index, observer:observer(h)}))
    .sort((a,b) => a.priority - b.priority || a.source_order - b.source_order);
  const aiRows = new Set(opponents.map(ai => ai.raw_slot_index));
  const ai_slots = Array.from({length:Math.max(8, ...[...aiRows].map(r => r+1))},
    (_, slot_index) => ({slot_index, valid:aiRows.has(slot_index)}));
  check(isDeepStrictEqual(roster, {human_nodes, ai_slots, fixed_tail:['Neutral', 'Special']}));
}

export function validateOptions(options, memberNames, hostName) {
  inspect(options, new Set(memberNames), hostName, false);
  return true;
}

export function validateStart(options, orderedNames) {
  check(Array.isArray(orderedNames) && orderedNames.length > 0);
  inspect(options, new Set(orderedNames), orderedNames[0], true);
  check(isDeepStrictEqual(orderedNames, options.launch.humans.map(h => h.name)));
  return true;
}

export function validateChoices(options, nickname, payload) {
  fields(payload, ['row','slot','observer']);
  const {row, slot, observer: watching} = payload;
  const launch = options?.launch;
  const h = launch?.humans.find(p => p.name === nickname);
  check(isRow(row) && isBool(watching) && isObject(slot));
  const crewChange = 'crew_leader' in slot || 'crew_difficulty' in slot;
  // On admission the desktop sends initial preferences before the host publishes
  // a seat. The host resolves preferences by authenticated nickname, never by row.
  if (!h || h.raw_slot_index === null) {
    check(!crewChange && slot.start_position === 'Auto' && slot.team === 'None');
    checkSlot(slot, seats);
    return true;
  }
  check(row === h.raw_slot_index);
  checkSlot(slot, options.map_metadata.player_capacity, ['crew_leader','crew_difficulty']);
  if (crewChange) {
    check(watching === observer(h));
    const leader = slot.crew_leader;
    if (options.campaign) {
      const players=options.campaign.playing_sources;
      const commander=players.find(p=>p.role==='RTS');
      const self=players.find(p=>p.player===nickname);
      check(self && !watching && !('crew_difficulty' in slot));
      if (isInt(leader,240,243)) {
        check(!players.some(p=>p.role==='FPS'+(leader-239)));
      } else if(isInt(leader,244,246)){
        check(!commander || (commander===self && players.length<5));
      } else {
        check(leader===253 ? !commander : leader===254 && players.length<5 && commander===self);
      }
      return true;
    }
    if (isInt(leader,224,239)) {
      const teams=launch.options.teams;
      check(!('crew_difficulty' in slot) && (teams ? leader-224<teams : leader===239));
      return true;
    }
    const crews = groups(launch);
    const mine = crews.find(c => c.members.includes(h));
    if (watching) {
      // Joining an existing crew is legal even if all independent starts are full.
      const target = crews.find(c => c.leader.raw_slot_index === leader);
      check(!('crew_difficulty' in slot) && (launch.opponents.some(a => a.raw_slot_index === leader)
        || (target && target.members.length < (target.ai ? 4 : 5))));
      return true;
    }
    check(mine);
    if ('crew_difficulty' in slot) {
      check(levels.includes(slot.crew_difficulty) && mine.leader.raw_slot_index === leader &&
        (launch.options.host_rules?.coop?.ai_rows & (1 << leader)));
    } else if (leader === 253) {
      check(mine.ai);
    } else if (leader === 254) {
      check(!mine.ai && mine.leader === h && mine.members.length <= 4);
    } else {
      const target = crews.find(c => c.leader.raw_slot_index === leader);
      check(leader === row || launch.opponents.some(a => a.raw_slot_index === leader) ||
        (target && (target === mine || target.members.length < (target.ai ? 4 : 5))));
    }
  }
  return true;
}
