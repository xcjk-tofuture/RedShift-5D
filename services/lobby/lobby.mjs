// v4 private playtest lobby. A room owns one ordered roster, map and vote revision.
import { randomUUID, randomBytes, randomInt, createHash, createHmac } from 'node:crypto';
import { isDeepStrictEqual } from 'node:util';
import { validateOptions, validateStart, validateChoices, tickRate, groups } from './options.mjs';

export function requireOk(ok, code='invalid_request', status=400) {
  if (!ok) throw Object.assign(new Error(code), {code, status});
}
const check = requireOk;
const token = () => randomBytes(32).toString('base64url');
const sha = data => createHash('sha256').update(data).digest('hex');
const now = () => Math.floor(Date.now()/1000);
const campaignFlag=0x2000;
const publicName = 'Lob_41_2';
const channel = r => {
  const out={...r.info, users:r.players.size, flags:r.password ? 256 : 0};
  if(out.game_flags&campaignFlag){
    // Only validated options identify a stock mission. Keep the original
    // agreement fields, but never publish a stale skirmish selection.
    const map=r.options?.launch.selected_map_file??'';
    const fields=out.ex_info.split(',',5);
    out.ex_info=fields.length===5?[...fields,map].join(','):'';
    if(map)out.room_summary={map};
  }
  return out;
};
const member = s => ({name:s.name, player_id:s.id, flags:s.room?.host===s ? 1 : 0});
function emit(s,kind,payload={}) {
  const event = {sequence:++s.seq,kind,payload};
  const size = Buffer.byteLength(JSON.stringify(event));
  s.events.push({event,size});
  s.bytes += size;
  while (s.bytes>1048576 || s.events.length>512) {
    const old=s.events.shift();
    s.bytes-=old.size;
    s.floor=old.event.sequence;
  }
}
function each(r,kind,payload) {
  for(const p of r.players) emit(p,kind,payload);
}
function joined(s,kind) {
  emit(s,kind,{channel:channel(s.room),members:Array.from(s.room.players,member)});
}
function reset(r) {
  r.revision++;
  r.votes=new Map();
}
function proof(p) {
  return [p.version,p.rules_digest,p.map_digest,p.effective_map_digest,p.staging_digest];
}
function checked(fn,...args) {
  try {fn(...args);} catch {check(false,'invalid_options');}
}

// Match identity, actor generation and source order never come from ticket requests.
// Layout shared with services/relay-protocol (Ticket v2, VO1C/VO2C and VMJ1).
function grant(key,address,m,s,ttl) {
  const sign=(domain,data)=>createHmac('sha256',key).update(domain+'\0').update(data).digest();
  const bytes=id=>Buffer.from(id.replaceAll('-',''),'hex');
  const index=m.users.indexOf(s);
  check(index>=0,'unknown_match',409);
  const t=Buffer.alloc(98);
  t[0]=2; bytes(m.id).copy(t,1); t[17]=index;
  t.writeBigUInt64LE(BigInt(now()+ttl),18);
  randomBytes(16).copy(t,26); bytes(s.id).copy(t,42);
  t.writeBigUInt64LE(BigInt(s.generation),58);
  sign('VERA20k relay ticket v2',t.subarray(0,66)).copy(t,66);
  let c;
  if(m.ordered_alone){
    c=Buffer.alloc(67);
    c.write('VO2C'); bytes(m.id).copy(c,4);
    c.writeUInt32LE(2**m.users.length-1,20); c.writeUInt16LE(m.rate,24);
    c.writeBigUInt64LE(BigInt(m.created+86400),26);
    c[34]=2; // CERTIFICATE_ORDERED_ALONE (pacing = On)
    sign('VERA20k relay ordering certificate v2',c.subarray(0,35)).copy(c,35);
  } else {
    c=Buffer.alloc(66);
    c.write('VO1C'); bytes(m.id).copy(c,4);
    c.writeUInt32LE(2**m.users.length-1,20); c.writeUInt16LE(m.rate,24);
    c.writeBigUInt64LE(BigInt(m.created+86400),26);
    sign('VERA20k relay ordering certificate v1',c.subarray(0,34)).copy(c,34);
  }
  return {address,source_index:index,ticket:t.toString('base64url'),payload_key:m.payload,
    packet_key:sign('VERA20k relay packet key v2',t).toString('base64url'),
    ordering_certificate:c.toString('base64url')};
}

// Signed mid-match join grant: expands sources_mask and binds (source, house, UnitsOnly).
function midJoinGrant(key,address,m,s,house,ttl) {
  const base=grant(key,address,m,s,ttl);
  const sign=(domain,data)=>createHmac('sha256',key).update(domain+'\0').update(data).digest();
  const bytes=id=>Buffer.from(id.replaceAll('-',''),'hex');
  const mj=Buffer.alloc(70);
  mj.write('VMJ1'); bytes(m.id).copy(mj,4);
  mj.writeUInt32LE(2**m.users.length-1,20); mj.writeUInt16LE(m.rate,24);
  mj.writeBigUInt64LE(BigInt(m.created+86400),26);
  mj[34]=m.ordered_alone?2:8; // VO2C ordered_alone (2) or VO1C legacy (8)
  mj[35]=base.source_index;
  mj[36]=house;
  mj[37]=1; // MID_JOIN_ROLE_UNITS_ONLY (FPS only; RTS never exposed externally)
  sign('VERA20k relay mid-join certificate v1',mj.subarray(0,38)).copy(mj,38);
  return {...base,mid_join_certificate:mj.toString('base64url')};
}

const activeMatchUsers = m => m.users.filter(u => !u.retired && !m.ended.has(u));
const matchBuild = r => r.match?.build ?? r.host?.build;

// Compute joinable Houses and open FPS slots for an active match.
// RTS seats are NEVER exposed externally; only open FPS (UnitsOnly) seats are listed.
// Reserved staging seats (`reserved_mid_joins`) hold slots so previewing players occupy a seat.
function openFpsHouses(m,excludeSession=null) {
  const maxTotal=m.options?.campaign?5:30;
  const activeUsersList=activeMatchUsers(m);
  const activeUsers=activeUsersList.length;
  const activeNames=new Set(activeUsersList.map(u=>u.name));
  let otherReserved=0;
  if(m.reserved_mid_joins){
    for(const u of m.reserved_mid_joins.keys())if(u!==excludeSession)otherReserved++;
  }
  const peerHeadroom=Math.min(30-m.users.length-otherReserved,maxTotal-activeUsers-otherReserved);
  if(peerHeadroom<=0)return [];
  const joinedForHouse=house=>m.mid_joins.filter(j=>j.house===house&&!j.user.retired&&!m.ended.has(j.user));
  const reservedForHouse=house=>{
    let n=0;
    if(m.reserved_mid_joins){
      for(const [u,entry] of m.reserved_mid_joins.entries()){
        if(u!==excludeSession&&entry.house===house)n++;
      }
    }
    return n;
  };
  if(m.options?.campaign){
    const house=0x80; // resolves to network_source_house(0) (campaign Player House)
    const lc=m.live_crew?.houses?.[0];
    let taken;
    if(lc){
      const knownFps=new Set();
      for(const name of lc.fps_players)if(activeNames.has(name))knownFps.add(name);
      for(const j of joinedForHouse(house)){
        if(j.user.name!==lc.rts_player&&!lc.standby_players.includes(j.user.name)){
          knownFps.add(j.user.name);
        }
      }
      taken=knownFps.size+reservedForHouse(house);
    } else {
      const ps=m.options.campaign.playing_sources??[];
      let initialActiveFps=0;
      for(const entry of ps){
        if(entry.role==='RTS')continue;
        const u=m.initial_users.find(x=>x.name===entry.player);
        if(u&&!u.retired&&!m.ended.has(u))initialActiveFps++;
      }
      taken=initialActiveFps+joinedForHouse(house).length+reservedForHouse(house);
    }
    const openFps=Math.max(0,Math.min(4-taken,peerHeadroom));
    return openFps>0?[{house,label:m.options.campaign.stage,open_fps:openFps,max_fps:4}]:[];
  }
  const crews=groups(m.options.launch);
  const out=[];
  for(const g of crews){
    const leaderSource=m.initial_users.findIndex(u=>u.name===g.leader.name);
    if(leaderSource<0||leaderSource>=30)continue;
    const house=0x80|leaderSource;
    const lc=m.live_crew?.houses?.find(h=>h.leader_source===leaderSource);
    let taken;
    if(lc){
      const knownFps=new Set();
      for(const name of lc.fps_players)if(activeNames.has(name))knownFps.add(name);
      for(const j of joinedForHouse(house)){
        if(j.user.name!==lc.rts_player&&!lc.standby_players.includes(j.user.name)){
          knownFps.add(j.user.name);
        }
      }
      taken=knownFps.size+reservedForHouse(house);
    } else {
      let initialActiveFps=0;
      for(const h of g.members){
        const isRts=!g.ai&&h===g.leader;
        if(isRts)continue;
        const u=m.initial_users.find(x=>x.name===h.name);
        if(u&&!u.retired&&!m.ended.has(u))initialActiveFps++;
      }
      taken=initialActiveFps+joinedForHouse(house).length+reservedForHouse(house);
    }
    const openFps=Math.max(0,Math.min(4-taken,peerHeadroom));
    if(openFps>0){
      out.push({house,label:g.leader.name,open_fps:openFps,max_fps:4});
    }
  }
  return out;
}

function buildMidJoinDisplayOptions(m,s,chosenHouse,anchorRowsOut=null) {
  const opts=structuredClone(m.options);
  const launch=opts.launch;
  const activeUsers=activeMatchUsers(m);
  const activeNames=new Set(activeUsers.map(u=>u.name));
  const reservedEntries=[];
  if(m.reserved_mid_joins){
    for(const [u,entry] of m.reserved_mid_joins.entries()){
      reservedEntries.push({user:u,house:u===s?chosenHouse:entry.house});
    }
  }
  if(s&&!reservedEntries.some(x=>x.user===s)){
    reservedEntries.push({user:s,house:chosenHouse});
  }
  const takenRows=new Set();
  for(const ai of launch.opponents)if(Number.isInteger(ai.raw_slot_index))takenRows.add(ai.raw_slot_index);
  const nextFreeRow=(limit)=>{for(let r=0;r<limit;r++)if(!takenRows.has(r)){takenRows.add(r);return r;}return null;};

  if(opts.campaign){
    const origPlaying=m.options.campaign.playing_sources??[];
    const origRts=origPlaying.find(x=>x.role==='RTS');
    const origRoleByName=new Map(origPlaying.map(x=>[x.player,x.role]));
    const lc=m.live_crew?.houses?.[0];
    const rtsName=lc
      ?(!lc.ai_rts&&lc.rts_player&&activeNames.has(lc.rts_player)?lc.rts_player:null)
      :(origRts&&activeNames.has(origRts.player)?origRts.player:null);
    if(rtsName===null){
      opts.campaign.operator_ai=['Hard','Normal','Easy'][lc?.ai_level??0]??'Hard';
    }
    const fpsRoles=['FPS1','FPS2','FPS3','FPS4'];
    const usedRoles=new Set();
    const entries=[];
    const seenNames=new Set();
    if(rtsName){
      entries.push({name:rtsName,role:'RTS'});
      usedRoles.add('RTS');
      seenNames.add(rtsName);
    }
    const candidateNames=[];
    for(const u of activeUsers){
      if(!seenNames.has(u.name)){seenNames.add(u.name);candidateNames.push(u.name);}
    }
    for(const {user} of reservedEntries){
      if(!seenNames.has(user.name)){seenNames.add(user.name);candidateNames.push(user.name);}
    }
    for(const name of candidateNames){
      if(entries.length>=5)break;
      const origRole=origRoleByName.get(name);
      const role=(origRole&&origRole!=='RTS'&&!usedRoles.has(origRole))
        ?origRole
        :fpsRoles.find(r=>!usedRoles.has(r));
      if(!role)continue;
      usedRoles.add(role);
      entries.push({name,role});
    }
    const baseSlot=structuredClone(m.options.launch.humans[0]?.slot??{country:0,country_random:false,color_index:0,color_random:false,start_position:'Auto',team:'None'});
    delete baseSlot.crew_leader;
    delete baseSlot.crew_difficulty;
    launch.humans=entries.map((entry,row)=>({
      name:entry.name,
      raw_slot_index:row,
      role:{Player:{group:0}},
      slot:structuredClone(baseSlot),
    }));
    launch.local_player_index=0;
    opts.campaign.playing_sources=entries
      .map(e=>({player:e.name,role:e.role}))
      .sort((a,b)=>a.player.toLowerCase()<b.player.toLowerCase()?-1:1);
    return opts;
  }

  // Skirmish: strip departed players, apply live crew roles, preserve tuning fields.
  const origLaunch=m.options.launch;
  const origCoop=origLaunch.options.host_rules?.coop??{};
  const origCrews=groups(origLaunch);
  const crewMetaByLeader=new Map();
  const memberToLeader=new Map();
  const origHumanByName=new Map();
  for(const h of origLaunch.humans)origHumanByName.set(h.name,h);
  for(const g of origCrews){
    const leaderSource=m.initial_users.findIndex(u=>u.name===g.leader.name);
    if(leaderSource<0||leaderSource>=30)continue;
    const templateSlot=structuredClone(g.leader.slot);
    delete templateSlot.crew_leader;
    delete templateSlot.crew_difficulty;
    const rawLevel=origCoop.ai_levels?.[g.leader.raw_slot_index]??0;
    crewMetaByLeader.set(leaderSource,{
      leaderSource,
      templateSlot,
      origAi:g.ai,
      origAiLevel:[0,1,2].includes(rawLevel)?rawLevel:0,
      origLeaderName:g.leader.name,
    });
    for(const h of g.members)memberToLeader.set(h.name,leaderSource);
  }
  for(const j of m.mid_joins){
    if(j.user.retired||m.ended.has(j.user))continue;
    const ls=(j.house&0x80)?(j.house&0x7f):0;
    memberToLeader.set(j.user.name,ls);
  }
  const fallbackMeta=crewMetaByLeader.values().next().value??{
    leaderSource:0,
    templateSlot:{country:0,country_random:false,color_index:0,color_random:false,start_position:'Auto',team:'None'},
    origAi:true,
    origAiLevel:0,
    origLeaderName:'',
  };
  const desired=[];
  const seenNames=new Set();
  for(const u of activeUsers){
    if(seenNames.has(u.name))continue;
    seenNames.add(u.name);
    const origH=origHumanByName.get(u.name);
    desired.push({
      name:u.name,
      leaderSource:memberToLeader.get(u.name)??fallbackMeta.leaderSource,
      origRow:origH?.raw_slot_index??null,
      observer:origH?.role==='Observer',
      origSlot:origH?.slot??null,
    });
  }
  for(const {user,house} of reservedEntries){
    if(seenNames.has(user.name))continue;
    seenNames.add(user.name);
    const ls=(house&0x80)?(house&0x7f):fallbackMeta.leaderSource;
    desired.push({
      name:user.name,
      leaderSource:ls,
      origRow:null,
      observer:false,
      origSlot:null,
    });
  }
  const newHumans=[];
  const groupHumansMap=new Map();
  // Reserve preserved original rows first so surviving initial players keep their seats.
  for(const d of desired){
    if(Number.isInteger(d.origRow)&&d.origRow>=0&&d.origRow<30&&!takenRows.has(d.origRow)){
      takenRows.add(d.origRow);
      d.assignedRow=d.origRow;
    } else {
      d.assignedRow=null;
    }
  }
  for(const d of desired){
    const row=d.assignedRow!==null?d.assignedRow:nextFreeRow(30);
    if(row===null)continue;
    const meta=crewMetaByLeader.get(d.leaderSource)??fallbackMeta;
    const slot=structuredClone(d.observer&&d.origSlot?d.origSlot:meta.templateSlot);
    delete slot.crew_leader;
    delete slot.crew_difficulty;
    const human={
      name:d.name,
      raw_slot_index:row,
      role:d.observer?'Observer':{Player:{group:0}},
      slot,
    };
    newHumans.push(human);
    if(!d.observer){
      if(!groupHumansMap.has(d.leaderSource))groupHumansMap.set(d.leaderSource,[]);
      groupHumansMap.get(d.leaderSource).push(human);
    }
  }
  launch.humans=newHumans;
  launch.local_player_index=0;
  if(Array.isArray(launch.options.queue)){
    launch.options.queue=launch.options.queue.filter(n=>newHumans.some(h=>h.name===n&&h.role==='Observer'));
  }
  launch.options.host_rules=launch.options.host_rules??{};
  const coop={...origCoop};
  const crew_leaders=Array(30).fill(0);
  const ai_levels=Array(30).fill(0);
  let ai_rows=0;
  let operator_rows=0;
  for(const [leaderSource,groupHumans] of groupHumansMap.entries()){
    if(!groupHumans.length)continue;
    const meta=crewMetaByLeader.get(leaderSource)??fallbackMeta;
    const lc=m.live_crew?.houses?.find(h=>h.leader_source===leaderSource);
    const rtsHuman=lc
      ?(!lc.ai_rts&&lc.rts_player?groupHumans.find(h=>h.name===lc.rts_player):null)
      :(!meta.origAi?groupHumans.find(h=>h.name===meta.origLeaderName):null);
    const isAiRts=lc?lc.ai_rts:(meta.origAi||!rtsHuman);
    const anchorRow=rtsHuman?rtsHuman.raw_slot_index:groupHumans[0].raw_slot_index;
    if(anchorRowsOut)anchorRowsOut.set(0x80|leaderSource,anchorRow);
    const aiLevel=lc?lc.ai_level:meta.origAiLevel;
    const safeAiLevel=[0,1,2].includes(aiLevel)?aiLevel:0;
    for(const h of groupHumans){
      crew_leaders[h.raw_slot_index]=anchorRow+1;
      if(isAiRts)ai_levels[h.raw_slot_index]=safeAiLevel;
    }
    if(isAiRts)ai_rows|=1<<anchorRow;
    else operator_rows|=1<<anchorRow;
  }
  coop.crew_leaders=crew_leaders;
  coop.ai_levels=ai_levels;
  coop.ai_rows=ai_rows;
  coop.operator_rows=operator_rows;
  launch.options.host_rules.coop=coop;
  return opts;
}

const SNAPSHOT_FRESH_SECONDS=2;
const SNAPSHOT_REQUEST_COOLDOWN_SECONDS=1;
const snapshotMeta=snap=>({digest:snap.digest,frame:snap.frame,byte_length:snap.bytes.length});
function freshMatchSnapshot(m){
  return (m.snapshot?.done&&now()-m.snapshot.created<=SNAPSHOT_FRESH_SECONDS)?m.snapshot:null;
}
function requestMatchSnapshot(dest,m,requester=null){
  const fresh=freshMatchSnapshot(m);
  if(fresh)return fresh;
  const t=now();
  if(!m.snapshot_pending||t-m.snapshot_pending.requested_at>=SNAPSHOT_REQUEST_COOLDOWN_SECONDS){
    const eligible=u=>u&&!u.retired&&m.users.includes(u)&&!m.ended.has(u)&&u!==requester;
    const preferred=m.donor_host??dest.host;
    const donor=eligible(preferred)?preferred:m.users.find(eligible);
    if(donor){
      const request_id=randomUUID();
      m.snapshot_pending={request_id,donor,requested_at:t};
      emit(donor,'snapshot_request',{match_id:m.id,request_id});
    }
  }
  return null;
}

function buildMidJoinRoomPayload(dest,m,s,chosenHouse) {
  const anchorRows=new Map();
  const options=buildMidJoinDisplayOptions(m,s,chosenHouse,anchorRows);
  const sessionByName=new Map();
  for(const u of m.users)if(!u.retired&&!m.ended.has(u))sessionByName.set(u.name,u);
  if(m.reserved_mid_joins)for(const u of m.reserved_mid_joins.keys())sessionByName.set(u.name,u);
  for(const u of dest.players)if(!m.ended.has(u)||m.reserved_mid_joins?.has(u))sessionByName.set(u.name,u);
  const displayHost=m.donor_host??dest.host;
  const members=options.launch.humans
    .map(h=>sessionByName.get(h.name))
    .filter(Boolean)
    .map(u=>({...member(u),flags:u===displayHost?1:0}));
  const reserved_names=[...(m.reserved_mid_joins?.keys()??[])].map(u=>u.name);
  const houses=openFpsHouses(m,s).map(h=>({
    ...h,
    anchor_row:anchorRows.has(h.house)?anchorRows.get(h.house):null,
  }));
  return {
    match_id:m.id,
    channel:channel(dest),
    members,
    reserved_names,
    options,
    elapsed_s:Math.max(0,now()-m.created),
    target_house:chosenHouse,
    houses,
  };
}

function buildMidJoinsRoster(m) {
  return m.mid_joins.map(j=>({source_index:j.source_index,name:j.user.name,house:j.house}));
}

function notifyMidJoinObservers(dest,m,exclude=null) {
  if(!m?.reserved_mid_joins?.size)return;
  for(const [observer,entry] of m.reserved_mid_joins.entries()){
    if(observer===exclude)continue;
    emit(observer,'mid_join_room',buildMidJoinRoomPayload(dest,m,observer,entry.house));
  }
}

export class Lobby {
  sessions=new Map();
  rooms=new Map();
  public={info:{name:publicName,kind:0,max_users:32},players:new Set()};
  constructor(key,address,build,previousBuild,legacyBuild,accounts) {
    this.accounts=accounts;
    this.key=key; this.address=address;
    this.builds=new Set([build,previousBuild,legacyBuild].filter(Boolean));
  }
  login(body,build,accountId) {
    const {nickname:name,protocol}=body;
    check(protocol===4 && this.builds.has(build),'upgrade_required',426);
    check(Object.keys(body).every(k=>['nickname','protocol'].includes(k)),'no_account',404);
    check(typeof name==='string' && /^[a-z0-9_-]{1,24}$/i.test(name));
    check(this.sessions.size<32,'service_full',503);
    check(![...this.sessions.values()].some(p=>p.name.toLowerCase()===name.toLowerCase()),'name_unavailable',409);
    const s={name,build,id:accountId??randomUUID(),registered:!!accountId,bearer:token(),generation:0,seen:now(),seq:0,events:[],bytes:0,
      floor:0,requests:new Map(),room:null,locale:0};
    this.sessions.set(s.bearer,s);
    return {player_id:s.id,nickname:name,token:s.bearer,expires_at:now()+120,features:['stock_campaign_rooms','mid_join']};
  }
  batch(s,after) {
    check(Number.isSafeInteger(after)&&after>=0&&after<=s.seq,'invalid_cursor',409);
    check(after>=s.floor,'history_expired',409);
    const events=[];let bytes=0;
    for(const item of s.events) {
      if(item.event.sequence<=after) continue;
      if(bytes+item.size>240*1024)break;
      bytes+=item.size;events.push(item.event);
    }
    return {events,cursor:events.at(-1)?.sequence??after};
  }
  close(r) {
    this.rooms.delete(r.detachedKey??r.info.name);
    for(const s of r.players){s.room=null;emit(s,'channel_left');}
    r.players.clear();
  }
  leave(s) {
    const r=s.room;
    if(!r)return;
    if(r.match?.reserved_mid_joins?.has(s)){
      r.match.reserved_mid_joins.delete(s);
      r.players.delete(s);s.room=null;emit(s,'channel_left');
      notifyMidJoinObservers(r,r.match,s);
      return;
    }
    if(r.match?.stage==='playing'){
      this.endPlayer(r,s,false);
      return;
    }
    if(r.host===s || r.match){this.close(r);return;}
    r.players.delete(s);s.room=null;emit(s,'channel_left');
    if(r.host)reset(r);
    each(r,'member_left',{name:s.name});
  }
  endPlayer(r,s,backToRoom) {
    // Host and guests can leave independently. Never renumber relay sources
    // or revoke the remaining players' grants when the original host leaves.
    const m=r.match;
    const wasHost=r.host===s;
    m.ended.add(s);
    if(m.snapshot_pending?.donor===s)m.snapshot_pending=null;
    const survivors=activeMatchUsers(m);
    const done=survivors.length===0;
    // In stock missions, finished players stay in join order until the last
    // finish or departure. Other modes keep their host-only rematch.
    const canReturn=r.options?.campaign ? r.players.has(r.host) : wasHost && done;
    if(!backToRoom || !canReturn){
      const drop=u=>{r.players.delete(u);u.room=null;emit(u,'channel_left');};
      drop(s);
      // No handover: release waiting guests as soon as their host leaves.
      if(wasHost)for(const u of r.players)if(m.ended.has(u))drop(u);
    }
    if(!r.players.size)this.close(r);
    else if(done){
      if(m.reserved_mid_joins){
        for(const u of m.reserved_mid_joins.keys()){r.players.delete(u);u.room=null;emit(u,'channel_left');}
        m.reserved_mid_joins.clear();
      }
      if(!r.players.size){
        this.close(r);
      } else {
        if(r.detachedKey){
          this.rooms.delete(r.detachedKey);
          delete r.detachedKey;
          if(this.rooms.has(r.info.name)){
            this.close(r);
            return;
          }
          this.rooms.set(r.info.name,r);
        }
        this.reopen(r);
      }
    }
    else if(wasHost&&!r.players.has(s)){
      // Keep r.host pointing to the original host (no room-return handover when
      // survivors finish), keep expiry/ticket renewal, assign a live donor for
      // mid-join snapshots, and rename the detached match so the departed host
      // creating a new room never produces duplicate room names.
      const oldMapKey=r.detachedKey??r.info.name;
      this.rooms.delete(oldMapKey);
      const nextDonor=survivors.find(u=>r.players.has(u))??survivors[0];
      if(nextDonor){
        m.donor_host=nextDonor;
        const baseName=`${nextDonor.name}'s_game`.slice(0,48);
        const nameTaken=candidate=>[...this.rooms.values()].some(other=>other!==r&&other.info.name===candidate);
        let nextName=baseName;
        for(let n=2;nameTaken(nextName);n++){
          const suffix=`#${n}`;
          nextName=`${baseName.slice(0,48-suffix.length)}${suffix}`;
        }
        r.info={...r.info,name:nextName};
      }
      r.detachedKey=Symbol();
      this.rooms.set(r.detachedKey,r);
      notifyMidJoinObservers(r,m,s);
    } else {
      if(m.donor_host===s){
        m.donor_host=survivors.find(u=>r.players.has(u))??survivors[0]??null;
      }
      notifyMidJoinObservers(r,m,s);
    }
  }
  reopen(r) {
    r.match=null;r.options=null;reset(r);
    for(const u of r.players){
      u.initialChoice=true;
      joined(u,'room_reopened');
    }
  }
  sweep() {
    for(const r of this.rooms.values()) {
      const m=r.match;
      if(m && now()>m.deadline) {
        if(m.stage==='playing'){this.close(r);continue;}
        r.match=null; each(r,'start_rejected',{message:'A player could not complete the peer latency check.'});
      }
    }
    for(const s of this.sessions.values()) {
      if(now()-s.seen>(s.room?.match?600:120)){
        this.leave(s); this.sessions.delete(s.bearer);
      }
    }
  }
  list(kind,viewer) {
    const rooms=kind===0?[this.public]:[...this.rooms.values()].filter(r=>
      !r.match && (!viewer || matchBuild(r)===viewer.build));
    return {kind,channels:rooms.map(channel)};
  }
  matches(viewer) {
    const matches=[];
    for(const r of this.rooms.values()){
      const m=r.match;
      if(!m||m.stage!=='playing')continue;
      if(viewer&&matchBuild(r)!==viewer.build)continue;
      const activeNames=activeMatchUsers(m).map(u=>u.name);
      if(!activeNames.length)continue;
      const houses=openFpsHouses(m);
      const open_fps_slots=houses.reduce((sum,h)=>sum+h.open_fps,0);
      const map=m.options?.campaign?m.options.campaign.stage:(m.options?.map_metadata?.display_name??'');
      matches.push({
        match_id:m.id,
        name:r.info.name,
        map,
        watchers:0,
        max_watchers:0,
        names:activeNames,
        campaign:!!m.options?.campaign,
        password:!!r.password,
        open_fps_slots,
        houses,
      });
    }
    return {matches};
  }
  map(s,digest,offset) {
    const m=s.room?.map;
    check(m && m.digest===digest,'map_changed',409);
    check(m.done,'map_pending',409);
    check(Number.isInteger(offset)&&offset>=0&&offset<m.bytes.length&&offset%32768===0);
    const chunk=m.bytes.subarray(offset,offset+32768);
    return {digest,byte_length:m.bytes.length,offset,data:chunk.toString('base64url'),complete:offset+chunk.length===m.bytes.length};
  }
  snapshot(s,digest,matchId,offset) {
    const dest=matchId
      ? [...this.rooms.values()].find(v=>v.match?.id===matchId)
      : s.room;
    const m=dest?.match;
    check(m && m.stage==='playing' && m.snapshot?.done && m.snapshot.digest===digest,'snapshot_unavailable',404);
    const authorized=s.room===dest || m.users.includes(s) || m.reserved_mid_joins?.has(s);
    check(authorized,'unauthorized',403);
    const snap=m.snapshot;
    check(Number.isInteger(offset)&&offset>=0&&offset<snap.bytes.length&&offset%32768===0);
    const chunk=snap.bytes.subarray(offset,offset+32768);
    return {digest,frame:snap.frame,byte_length:snap.bytes.length,offset,data:chunk.toString('base64url'),complete:offset+chunk.length===snap.bytes.length};
  }
  command(s,b) {
    const {operation:op,payload:p,request_id:id,after}=b;
    check(typeof id==='string' && id.length>0 && id.length<=64 && typeof op==='string' && p && typeof p==='object' && !Array.isArray(p));
    if(op==='logout') {
      this.leave(s);this.sessions.delete(s.bearer);
      return {events:[],cursor:0};
    }
    this.batch(s,after);
    const signature=sha(JSON.stringify([op,p]));
    if(s.requests.has(id)) check(s.requests.get(id)===signature,'request_conflict',409);
    else {
      this.execute(s,op,p);
      s.requests.set(id,signature);
      if(s.requests.size>2048)s.requests.delete(s.requests.keys().next().value);
    }
    return this.batch(s,after);
  }
  execute(s,op,p) {
    const r=s.room;
    if(op==='leave'){this.leave(s);return;}
    if(op==='set_locale'){check(Number.isInteger(p.locale));s.locale=p.locale;return;}
    if(op==='ping')return;
    if(op==='ladder')return emit(s,'ladder',{season:null,records:[],high_scores:[]});
    if(op==='buddies')return emit(s,'buddies',{names:[]});
    if(op==='locales')return emit(s,'locales',{locales:[...(r?.players??[])].map(v=>({name:v.name,locale:v.locale}))});
    if(op==='mid_join_preview'){
      const dest=[...this.rooms.values()].find(v=>v.match?.id===p.match_id);
      check(typeof p.match_id==='string'&&p.match_id.length>0);
      check(dest && dest.match?.stage==='playing','unknown_match',409);
      const alreadyReserved=r===dest && dest.match.reserved_mid_joins?.has(s);
      check(!r || r===this.public || alreadyReserved,'match_active',409);
      check(matchBuild(dest)===s.build,'upgrade_required',426);
      check(alreadyReserved || !dest.password || (typeof p.key==='string'&&sha(p.key)===dest.password),'room_password',403);
      const m=dest.match;
      check(!m.users.includes(s) || m.ended.has(s),'match_active',409);
      const houses=openFpsHouses(m,s);
      check(houses.length>0,'room_full',409);
      const chosen=p.house===undefined?houses[0]:houses.find(h=>h.house===p.house);
      check(chosen,'room_full',409);
      if(!alreadyReserved){
        if(r){r.players.delete(s);each(r,'member_left',{name:s.name});}
        s.room=dest;
        dest.players.add(s);
      }
      m.reserved_mid_joins.set(s,{house:chosen.house,reserved_at:now()});
      emit(s,'mid_join_room',buildMidJoinRoomPayload(dest,m,s,chosen.house));
      notifyMidJoinObservers(dest,m,s);
      if(dest.map?.done){
        emit(s,'map_available',{digest:dest.map.digest,byte_length:dest.map.bytes.length});
      }
      return;
    }
    if(op==='mid_join'){
      check(typeof p.match_id==='string'&&p.match_id.length>0);
      check(p.role===undefined||p.role==='fps','mid_join_fps_only',400);
      const dest=[...this.rooms.values()].find(v=>v.match?.id===p.match_id);
      check(dest && dest.match?.stage==='playing','unknown_match',409);
      const reserved=r===dest ? dest.match.reserved_mid_joins?.get(s) : null;
      check(!r || r===this.public || !!reserved,'match_active',409);
      check(matchBuild(dest)===s.build,'upgrade_required',426);
      check(!!reserved || !dest.password || (typeof p.key==='string'&&sha(p.key)===dest.password),'room_password',403);
      const m=dest.match;
      check(!m.users.includes(s) || m.ended.has(s),'match_active',409);
      check(m.users.length<30,'room_full',409);
      const houses=openFpsHouses(m,s);
      check(houses.length>0,'room_full',409);
      const desiredHouse=p.house!==undefined?p.house:reserved?.house;
      const chosen=desiredHouse===undefined?houses[0]:houses.find(h=>h.house===desiredHouse);
      check(chosen,'room_full',409);
      if(reserved){
        m.reserved_mid_joins.delete(s);
      } else {
        if(r){r.players.delete(s);each(r,'member_left',{name:s.name});}
        s.room=dest;
        dest.players.add(s);
      }
      const generation=s.registered?this.accounts.reserve([s])[0]:s.generation+1;
      s.generation=generation;
      if(m.users.includes(s)){
        const retired={id:s.id,name:s.name,retired:true};
        for(let i=0;i<m.users.length;i++)if(m.users[i]===s)m.users[i]=retired;
        for(let i=0;i<m.initial_users.length;i++)if(m.initial_users[i]===s)m.initial_users[i]=retired;
        for(const j of m.mid_joins)if(j.user===s)j.user=retired;
        m.ended.delete(s);
        m.ended.add(retired);
      }
      m.users.push(s);
      const source_index=m.users.length-1;
      m.mid_joins.push({user:s,source_index,house:chosen.house});
      const mid_joins_roster=buildMidJoinsRoster(m);
      const joinSnap=freshMatchSnapshot(m);
      emit(s,'mid_join_started',{
        match_id:m.id,
        version:m.version,
        rules_digest:m.rules_digest,
        seed:m.seed,
        tournament:0,
        quick_coop:false,
        users:m.initial_roster,
        mid_joins:mid_joins_roster,
        options:m.options,
        pings:m.pings,
        joined_source:source_index,
        target_house:chosen.house,
        snapshot:joinSnap?snapshotMeta(joinSnap):null,
        relay:midJoinGrant(this.key,this.address,m,s,chosen.house,300),
      });
      each(dest,'mid_join_roster',{match_id:m.id,mid_joins:mid_joins_roster});
      notifyMidJoinObservers(dest,m,s);
      if(dest.map?.done){
        emit(s,'map_available',{digest:dest.map.digest,byte_length:dest.map.bytes.length});
      }
      return;
    }
    if(op==='create'||op==='join') {
      check(!r || r===this.public,'match_active',409);
      const create=op==='create';
      const info=p.channel;
      const name=create?info?.name:info;
      check(typeof name==='string'&&name.length>0&&name.length<=48&&!/[\x00-\x1f]/.test(name));
      let dest=name===publicName?this.public:this.rooms.get(name);
      if(create) {
        check(!dest,'name_unavailable',409);
        check(info.kind===41 && Number.isInteger(info.max_users)&&info.max_users>=1&&info.max_users<=30);
        check(typeof (p.key??'')==='string' && (p.key??'').length<=128 && !p.ranked);
        check(typeof info.ex_info==='string' && info.ex_info.length<=2048);
        const game_flags=(info.game_flags??0)&campaignFlag;
        dest={host:s,info:{kind:41,name,game_flags,max_users:game_flags?5:info.max_users,ex_info:info.ex_info},players:new Set(),revision:0,votes:new Map(),password:p.key?sha(p.key):null};
        this.rooms.set(name,dest);
      }
      check(dest && !dest.match,'room_unavailable',409);
      // During a rollout, old and new clients may chat but never share a simulation.
      check(!dest.host || dest.host.build===s.build,'upgrade_required',426);
      check(!dest.password||typeof p.key==='string'&&sha(p.key)===dest.password,'room_password',403);
      check(dest.players.size<dest.info.max_users,'room_full',409);
      if(r){r.players.delete(s);each(r,'member_left',{name:s.name});}
      s.room=dest;s.initialChoice=true;
      if(dest.host) reset(dest);
      each(dest,'member_joined',{member:member(s)});
      dest.players.add(s); joined(s,create?'created':'joined');
      return;
    }
    // A late finish after departure is terminal, even if the user already
    // joined another channel. Do not make this client retry the old match.
    if(op==='finish'&&!r?.match)check(false,'unknown_match',409);
    check(r,'not_in_room',409);
    if(op==='chat') {
      check(typeof p.text==='string' && Buffer.byteLength(p.text)<=2048 && !p.visit);
      check(Array.isArray(p.to));
      for(const u of r.players) if(!p.to.length||p.to.includes(u.name)||u===s) {
        emit(u,'chat',{from:member(s),text:p.text,private:!!p.to.length,action:!!p.action,sent_at:now()});
      }
      return;
    }
    check(r.host,'not_in_room',409);
    if(['relay_ready','latency_ready','renew_relay','finish','snapshot_upload','crew_roles','request_snapshot'].includes(op))return this.matchCommand(s,op,p);
    check(!r.match,'match_active',409);
    const host=()=>check(r.host===s,'not_host',403);
    const names=Array.from(r.players,v=>v.name);
    if(op==='advertise'){
      host();const c=p.channel;
      check(c?.name===r.info.name&&c.kind===41&&Number.isInteger(c.max_users)&&c.max_users>=names.length&&c.max_users<=30);
      r.info={...r.info,max_users:r.info.game_flags&campaignFlag?5:c.max_users}; return;
    }
    if(op==='kick'){
      host();const u=[...r.players].find(v=>v.name===p.name);
      check(u&&u!==s);this.leave(u);return;
    }
    if(op==='options'){
      host();const o=p.options;
      check(!!(r.info.game_flags&campaignFlag)===(o?.campaign!=null),'invalid_options');
      checked(validateOptions,o,names,s.name);
      const md=o.map_metadata;
      // Validate before publishing a new revision or invalidating anyone's vote.
      if(o.campaign){
        r.map=null;
      } else if(r.map?.digest===md.source_sha256) {
        check(r.map.bytes.length===md.byte_length,'invalid_options');
      } else {
        let total=md.byte_length;
        for(const room of this.rooms.values())if(room!==r)total+=room.map?.bytes.length??0;
        check(total<=64*1024*1024,'service_full',503);
        r.map={digest:md.source_sha256,bytes:Buffer.alloc(md.byte_length),size:0,done:false};
      }
      if(!isDeepStrictEqual(o,r.options))reset(r);
      r.options=o;
      for(const u of r.players)if(o.launch.humans.some(h=>h.name===u.name)){
        emit(u,'options',{revision:r.revision,options:o});
        if(r.map?.done)emit(u,'map_available',{digest:r.map.digest,byte_length:md.byte_length});
      }
      return;
    }
    if(op==='choices'){
      // A guest's first automatic preferences can race the host assigning a
      // different row. Resolve that one message by membership, never by row.
      const initial=s.initialChoice && p.slot?.start_position==='Auto' && p.slot?.team==='None'
        && !Object.hasOwn(p.slot,'crew_leader') && !Object.hasOwn(p.slot,'crew_difficulty');
      const seat=r.options?.launch.humans.find(h=>h.name===s.name)?.raw_slot_index;
      if(initial && Number.isInteger(seat))p.row=seat;
      checked(validateChoices,r.options,s.name,p);
      s.initialChoice=false;
      const vote=r.votes.get(s);
      if(vote?.ready){
        vote.ready=false;
        each(r,'ready',{from:s.name,ready:false,revision:r.revision});
      }
      emit(r.host,'choices',{...p,from:s.name});return;
    }
    if(op==='map_upload'){
      host();const m=r.map;
      check(m && m.digest===p.digest && p.byte_length===m.bytes.length,'map_changed',409);
      check(typeof p.data==='string' && (!p.resource||p.resource==='map') && Number.isInteger(p.offset)
        && p.offset>=0 && p.offset<=m.size && p.offset%32768===0);
      const data=Buffer.from(p.data,'base64url');
      check(data.length>0 && data.length===Math.min(32768,p.byte_length-p.offset));
      if(p.offset<m.size){check(data.equals(m.bytes.subarray(p.offset,p.offset+data.length)));return;}
      data.copy(m.bytes,p.offset);m.size+=data.length;
      if(m.size===m.bytes.length){
        if(sha(m.bytes)!==m.digest){m.size=0;check(false,'hash_mismatch');}
        m.done=true;each(r,'map_available',{digest:m.digest,byte_length:m.size});
      }
      return;
    }
    check(r.options && p.revision===r.revision,'stale_revision',409);
    if(op==='map_status'||op==='ready'){
      if(op==='ready')check(typeof p.ready==='boolean');
      else check([0,1,2].includes(p.status));
      const vote=r.votes.get(s)??{};
      const positive=op==='ready'?p.ready:p.status===1;
      if(positive){
        const map=r.options.map_metadata;
        check(p.version===s.build && s.build===r.host.build && typeof p.rules_digest==='string'&&p.rules_digest.length>0
          && p.map_digest===map.source_sha256 && p.effective_map_digest===map.effective_digest
          && p.staging_digest==='','agreement_mismatch',409);
        if(vote.proof && !isDeepStrictEqual(vote.proof,proof(p)))vote.ready=false;
        vote.proof=proof(p);
      }
      if(op==='ready')vote.ready=p.ready;
      else {vote.status=p.status;if(p.status!==1)vote.ready=false;}
      r.votes.set(s,vote);
      each(r,op,{from:s.name,ready:vote.ready,status:vote.status,revision:r.revision});
      return;
    }
    if(op==='start'){
      host();check(r.map?.done || r.options?.campaign,'map_pending',409);
      checked(validateOptions,r.options,names,s.name);
      checked(validateStart,r.options,p.users);
      check(p.users.length===names.length && names.length>=1,'not_ready',409);
      const users=p.users.map(name=>[...r.players].find(u=>u.name===name));
      for(const u of users){
        const v=r.votes.get(u);
        check(v?.ready&&v.status===1,'not_ready',409);
        check(isDeepStrictEqual(v.proof,proof({...p,map_digest:p.map_digest??r.options.map_metadata.source_sha256})),'agreement_mismatch',409);
      }
      check([...this.rooms.values()].filter(v=>v.match).length<4,'service_full',503);
      const generations=users.some(u=>u.registered) ? this.accounts.reserve(users) : users.map(u=>u.generation+1);
      const roster=users.map((u,source_index)=>({...member(u),source_index}));
      const seed=randomInt(1,2147483647);
      const m=r.match={id:randomUUID(),created:now(),build:r.host.build,live_crew:null,rate:tickRate(r.options),users:[...users],
        initial_users:[...users],initial_roster:roster,ordered_alone:users.length===1,
        options:structuredClone(r.options),version:p.version,rules_digest:p.rules_digest,
        seed,pings:null,mid_joins:[],reserved_mid_joins:new Map(),
        snapshot:null,snapshot_pending:null,snapshot_upload:null,
        payload:token(),stage:'relay',deadline:now()+35,ready:new Set(),latencies:new Map(),ended:new Set()};
      for(const [i,u] of users.entries()){
        u.generation=generations[i];
        emit(u,'game_started',{match_id:m.id,revision:r.revision,version:p.version,rules_digest:p.rules_digest,
          users:roster,seed,relay:grant(this.key,this.address,m,u,120)});
      }
      return;
    }
    check(false,'unsupported_operation');
  }
  matchCommand(s,op,p) {
    const r=s.room,m=r.match;
    check(m && m.id===p.match_id && m.users.includes(s),'unknown_match',409);
    const match_id=m.id;
    if(op==='relay_ready'){
      check(m.stage==='relay','not_ready',409);
      m.ready.add(s);
      if(m.ready.size===m.users.length){m.stage='latency';m.deadline=now()+35;each(r,'start_confirmed',{match_id});}
    }else if(op==='latency_ready'){
      check(m.stage==='latency' && Array.isArray(p.pings) && p.pings.length===m.users.length-1);
      const seen=new Set();
      for(const {source_index:i,round_trip_ms:ms} of p.pings){
        check(Number.isInteger(i)&&m.users[i]&&m.users[i]!==s&&!seen.has(i)&&Number.isInteger(ms)&&ms>=0&&ms<=60000);
        seen.add(i);
      }
      m.latencies.set(s,p.pings);
      if(m.latencies.size===m.users.length){
        const pings=m.users.map(()=>0);
        for(const messages of m.latencies.values())for(const v of messages)pings[v.source_index]=Math.max(pings[v.source_index],v.round_trip_ms);
        m.pings=pings;
        m.stage='playing';m.deadline=m.created+86400;
        for(const u of m.users)emit(u,'timing_confirmed',{match_id,pings,relay:grant(this.key,this.address,m,u,300)});
      }
    }else if(op==='renew_relay'){
      check(m.stage==='playing'&&!m.ended.has(s),'unknown_match',409);
      emit(s,'relay_renewed',{match_id,relay:grant(this.key,this.address,m,s,300)});
    }else if(op==='request_snapshot'){
      check(m.stage==='playing'&&!m.ended.has(s),'unknown_match',409);
      const fresh=requestMatchSnapshot(r,m,s);
      if(fresh){
        emit(s,'snapshot_available',{match_id,...snapshotMeta(fresh)});
      }
    }else if(op==='crew_roles'){
      check(m.stage==='playing'&&!m.ended.has(s),'unknown_match',409);
      check(Number.isInteger(p.frame)&&p.frame>=0&&Array.isArray(p.houses)&&p.houses.length<=30);
      const houses=[];
      for(const h of p.houses){
        check(h&&typeof h==='object'&&!Array.isArray(h));
        check(Number.isInteger(h.house)&&h.house>=0&&h.house<128);
        check(typeof h.ai_rts==='boolean');
        check(h.rts_player===null||typeof h.rts_player==='string');
        check(Array.isArray(h.fps_players)&&h.fps_players.length<=30&&h.fps_players.every(n=>typeof n==='string'));
        check(Array.isArray(h.standby_players)&&h.standby_players.length<=30&&h.standby_players.every(n=>typeof n==='string'));
        const leader_source=(h.leader_source===undefined||h.leader_source===null)?null:h.leader_source;
        check(leader_source===null||(Number.isInteger(leader_source)&&leader_source>=0&&leader_source<30));
        const ai_level=(h.ai_level===undefined||h.ai_level===null)?0:h.ai_level;
        check([0,1,2].includes(ai_level));
        houses.push({
          house:h.house,
          leader_source,
          ai_rts:h.ai_rts,
          ai_level,
          rts_player:h.rts_player,
          fps_players:[...h.fps_players],
          standby_players:[...h.standby_players],
        });
      }
      houses.sort((a,b)=>a.house-b.house);
      if(m.live_crew&&p.frame<m.live_crew.frame)return;
      const changed=!m.live_crew||!isDeepStrictEqual(m.live_crew.houses,houses);
      m.live_crew={frame:p.frame,houses};
      if(changed)notifyMidJoinObservers(r,m);
    }else if(op==='snapshot_upload'){
      check(m.stage==='playing'&&!m.ended.has(s),'unknown_match',409);
      check(typeof p.request_id==='string'&&p.request_id.length>0&&p.request_id.length<=64);
      check(typeof p.digest==='string'&&/^[a-f0-9]{64}$/.test(p.digest));
      check(Number.isInteger(p.frame)&&p.frame>=0);
      check(Number.isInteger(p.byte_length)&&p.byte_length>0&&p.byte_length<=8*1024*1024);
      check(Number.isInteger(p.offset)&&p.offset>=0&&p.offset%32768===0);
      check(typeof p.data==='string');
      const data=Buffer.from(p.data,'base64url');
      check(data.length>0&&data.length===Math.min(32768,p.byte_length-p.offset));
      let up=m.snapshot_upload;
      if(!up||up.request_id!==p.request_id||up.digest!==p.digest||up.uploader!==s){
        check(p.offset===0,'snapshot_changed',409);
        up=m.snapshot_upload={request_id:p.request_id,digest:p.digest,frame:p.frame,uploader:s,bytes:Buffer.alloc(p.byte_length),size:0};
      } else {
        check(up.frame===p.frame&&up.bytes.length===p.byte_length,'snapshot_changed',409);
      }
      check(p.offset<=up.size,'snapshot_gap',409);
      if(p.offset<up.size){check(data.equals(up.bytes.subarray(p.offset,p.offset+data.length)));return;}
      data.copy(up.bytes,p.offset);
      up.size+=data.length;
      if(up.size===up.bytes.length){
        if(sha(up.bytes)!==up.digest){m.snapshot_upload=null;check(false,'hash_mismatch');}
        m.snapshot={digest:up.digest,frame:up.frame,bytes:up.bytes,created:now(),done:true};
        m.snapshot_upload=null;
        m.snapshot_pending=null;
        const meta={match_id:m.id,...snapshotMeta(m.snapshot)};
        const recipients=new Set();
        for(const u of m.reserved_mid_joins.keys())recipients.add(u);
        for(const j of m.mid_joins)if(!j.user.retired&&!m.ended.has(j.user))recipients.add(j.user);
        for(const u of recipients)emit(u,'snapshot_available',meta);
      }
    }else{
      if(m.stage!=='playing'){
        r.match=null;each(r,'start_rejected',{message:'A player cancelled the game start.'});return;
      }
      if(!m.ended.has(s))this.endPlayer(r,s,p.back_to_room===true);
    }
  }
}
