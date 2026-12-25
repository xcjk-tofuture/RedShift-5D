import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { tickRate, validateChoices, validateOptions, validateStart } from './options.mjs';

const {rooms} = JSON.parse(readFileSync(
  new URL('../../tests/fixtures/lobby/options.json', import.meta.url), 'utf8'));
const names = o => o.launch.humans.map(h => h.name);
const publish = o => validateOptions(o, names(o), 'Player0');
const invalid = f => assert.throws(f, {message: 'invalid_options'});

// Keep the client's own serialized records as the wire contract.
for (const [key, room] of Object.entries(rooms)) {
  test('desktop v4 fixture: ' + key, () => {
    assert.equal(publish(room), true);
    assert.equal(validateStart(room, names(room)), true);
  });
}

function crew(size = 2, ai = true) {
  const o = structuredClone(rooms.fifteen_teams_of_thirty);
  const l = o.launch;
  delete l.options.queue;
  delete l.options.teams;
  o.map_metadata.player_capacity = 2;
  l.humans.length = size;
  for (const h of l.humans) {
    h.slot.team = 'None';
    h.slot.country = 0;
    h.slot.country_random = false;
  }
  l.opponents = [{...l.humans[0].slot, raw_slot_index: 9, difficulty: 'Hard'}];
  l.ai_player_count = 1;
  l.pre_fill_house_roster.human_nodes.length = 1;
  l.pre_fill_house_roster.ai_slots.push({slot_index:8, valid:false}, {slot_index:9, valid:true});
  l.options.host_rules.coop = {
    ai_rows: ai ? 1 : 0, operator_rows: ai ? 0 : 1,
    crew_leaders: Array(30).fill(0).fill(1, 0, size),
    ai_levels: Array(30).fill(0),
    damage_percent:125, armor_percent:20, rof_percent:150, range_percent:200,
    switch_seconds:5, death_seconds:10,
  };
  return o;
}

test('each speed is a wire value, not a slider index', () => {
  const o = crew();
  for (const [speed, rate] of [[0,60],[1,45],[2,30],[3,20],[4,15],[5,12],[6,10],[8,90],[9,120],[10,144]]) {
    o.launch.options.game_speed = speed;
    assert.equal(tickRate(o), rate);
    assert.equal(publish(o), true);
  }
  for (const speed of [7,11,-1,1.1,'8',null]) {
    o.launch.options.game_speed = speed;
    invalid(() => publish(o));
  }
});

test('host may publish while a player is joining, but cannot invent, duplicate or reorder players at start', () => {
  const o = crew();
  const joined = [...names(o), 'Waiting'];
  assert.equal(validateOptions(o, joined, 'Player0'), true);
  invalid(() => validateStart(o, joined));
  invalid(() => validateOptions(o, names(o), 'Waiting'));
  invalid(() => validateOptions(o, ['Player0'], 'Player0'));
  invalid(() => validateStart(o, names(o).reverse()));
  o.launch.humans[1].name = 'Player0';
  invalid(() => publish(o));
});

test('one base per crew, up to four pilots regardless of operator type', () => {
  for (const ai of [true, false]) {
    const max = ai ? 4 : 5;
    const o = crew(max, ai);
    assert.equal(validateStart(o, names(o)), true);
    invalid(() => publish(crew(max + 1, ai)));
    o.launch.opponents = [];
    o.launch.ai_player_count = 0;
    invalid(() => validateStart(o, names(o)));
  }
});

test('no overlapping seats, fake constructor rows, invalid links, conflicting roles or excessive bonuses', () => {
  for (const corrupt of [
    l => {l.selected_map_file = '../missing.map';},
    l => {l.humans[1].slot.country = 4;},
    l => {l.opponents[0].raw_slot_index = 1;},
    l => {l.humans[0].raw_slot_index = 1;},
    l => {l.pre_fill_house_roster.human_nodes[0].source_order = 1;},
    l => {l.pre_fill_house_roster.ai_slots[9].valid = false;},
    l => {l.options.host_rules.coop.crew_leaders[0] = 2;},
    l => {l.options.host_rules.coop.ai_levels[0] = 3;},
    l => {l.options.host_rules.coop.operator_rows = 2;},
    l => {l.options.host_rules.coop.damage_percent = 301;},
    l => {l.options.host_rules.coop.armor_percent = 76;},
    l => {l.options.host_rules.coop.death_seconds = 121;},
    l => {l.options.host_rules.coop.speed_percent = 301;},
    l => {l.options.host_rules.coop.headshot_percent = 501;},
  ]) {
    const o = crew();
    corrupt(o.launch);
    invalid(() => validateStart(o, names(o)));
  }
});

test('source index cannot impersonate another raw seat or adjust another AI', () => {
  const o = crew();
  o.launch.humans.reverse(); // Source 0 now belongs to raw row 1.
  const request = {
    row:1, observer:false,
    slot:{...o.launch.humans[0].slot, crew_leader:0, crew_difficulty:'Normal'},
  };
  const send = p => validateChoices(o, 'Player1', p);
  assert.equal(send(request), true);
  invalid(() => send({...request, from:'Player0'}));
  invalid(() => send({...request, row:0}));
  invalid(() => send({...request, slot:{...request.slot, crew_difficulty:'God'}}));
  invalid(() => send({...request, slot:{...request.slot, crew_leader:9}}));
  invalid(() => validateChoices(crew(2, false), 'Player1', request));
  assert.equal(send({...request, slot:{...o.launch.humans[0].slot, crew_leader:9}}), true);
});

test('first preferences can precede roster, but crew operations need a seat', () => {
  const o = crew();
  const slot = {...o.launch.humans[1].slot, team:'None', start_position:'Auto'};
  const pref = {row:1, observer:false, slot};
  assert.equal(validateChoices(undefined,'Player1',pref),true);
  invalid(()=>validateChoices(undefined,'Player1',{...pref,slot:{...slot,crew_leader:0}}));
});

test('guests may take their own AI or yield their own RTS without replacing a human', () => {
  const choose = (o,row,leader) => validateChoices(o,'Player'+row,{
    row, observer:false, slot:{...o.launch.humans[row].slot,crew_leader:leader}
  });
  assert.equal(choose(crew(),1,253), true);
  assert.equal(choose(crew(2,false),0,254), true);
  invalid(()=>choose(crew(2,false),1,253));
  invalid(()=>choose(crew(2,false),1,254));
  invalid(()=>choose(crew(5,false),0,254));
  const o=crew(3,false);
  o.launch.humans[2].role='Observer';
  assert.equal(validateChoices(o,'Player2',{row:2,observer:true,
    slot:{...o.launch.humans[2].slot,crew_leader:0}}),true);
});

test('a seated pilot and a spectator may request a different team, never another player’s seat',()=>{
  const o=crew();
  const h=o.launch.humans[1];
  const move=code=>validateChoices(o,h.name,{row:1,observer:h.role==='Observer',slot:{...h.slot,crew_leader:code}});
  assert.ok(move(239));
  invalid(()=>move(224));
  o.launch.options.teams=2;
  assert.ok(move(225));
  h.role='Observer';
  assert.ok(move(224));
  invalid(()=>move(226));
  invalid(()=>move(239));
});

test('single campaign House allows one commander and four pilots without AI opponents',()=>{
  const o=crew(5,false), l=o.launch;
  l.opponents=[]; l.ai_player_count=0;
  delete l.options.host_rules.coop;
  l.selected_map_file='ALL01UMD.MAP';
  o.observer_row=null;
  o.map_metadata.player_capacity=5;
  o.campaign={series:'RS5D_YR_ALL',stage:'ALL01UMD',player_limit:5,
    manifest_sha256:'f'.repeat(64),map_sha256:o.map_metadata.source_sha256,
    effective_map_digest:o.map_metadata.effective_digest,difficulty:1,attempt:1,
    carry_over:{globals:null,countdown_frames:null,map_stage:null,houses:[]},
    playing_sources:names(o).map((player,i)=>({player,role:i?'FPS'+i:'RTS'}))};
  assert.ok(validateStart(o,names(o)));
  const bad=mutate=>{const x=structuredClone(o);mutate(x);invalid(()=>publish(x));};
  o.campaign.fps={damage_percent:140,armor_percent:35,rof_percent:175,range_percent:225,
    switch_seconds:8,death_seconds:15,speed_percent:150,headshot_percent:250,ai_rows:0,operator_rows:0};
  assert.ok(publish(o));
  bad(x=>x.campaign.fps.range_percent=301);
  bad(x=>x.campaign.fps.speed_percent=301);
  bad(x=>x.campaign.fps.headshot_percent=501);
  bad(x=>x.campaign.fps.ai_rows=1);
  bad(x=>x.campaign.fps.crew_leaders=[]);
  bad(x=>x.campaign.operator_ai="unknown");
  bad(x=>delete x.launch.pre_fill_house_roster);
  bad(x=>x.campaign.playing_sources[1].role='RTS');
  bad(x=>x.campaign.map_sha256='a'.repeat(64));
  bad(x=>x.campaign.carry_over.map_stage=8);
  bad(x=>x.launch.selected_map_file='other.map');
  bad(x=>x.launch.humans[2].role='Observer');
  const choose=leader=>validateChoices(o,'Player1',{row:1,observer:false,slot:{...l.humans[1].slot,crew_leader:leader}});
  invalid(()=>choose(246)); invalid(()=>choose(243));
  l.humans.pop();o.campaign.playing_sources.pop();
  assert.ok(choose(243));
  o.campaign.playing_sources[0].role='FPS4';o.campaign.operator_ai="Hard";
  assert.ok(publish(o)); assert.ok(choose(244)); assert.ok(choose(253));
  invalid(()=>choose(247));
});
