import assert from 'node:assert/strict';
import test from 'node:test';
import { randomBytes, createHash, createHmac } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { createSocket } from 'node:dgram';
import { once } from 'node:events';
import { Lobby } from './lobby.mjs';

const fixture = new URL('../../tests/fixtures/lobby/options.json', import.meta.url);
const digest = data => createHash('sha256').update(data).digest('hex');
const decode = data => Buffer.from(data, 'base64url');
const addr = process.env.TEST_LOBBY;
const version = process.env.TEST_BUILD ?? 'local';
const assertEvent = (events,kind) => {
  const entry=events.find(e=>e.kind===kind);
  assert.ok(entry, 'missing '+kind);
  return entry.payload;
};

test('an explicitly pinned previous build can play only with its own version',()=>{
  const lobby=new Lobby(randomBytes(32),'127.0.0.1:5000','new','old');
  const session=(nickname,build)=>lobby.sessions.get(lobby.login({nickname,protocol:4},build).token);
  assert.throws(()=>session('unknown','other'),/upgrade_required/);
  assert.throws(()=>session('noBuild',undefined),/upgrade_required/);
  const host=session('host','new'),peer=session('peer','new'),old=session('legacy','old');
  lobby.execute(host,'create',{channel:{name:'room',kind:41,max_users:3,ex_info:''}});
  assert.equal(lobby.list(41,peer).channels.length,1);
  assert.equal(lobby.list(41,old).channels.length,0);
  assert.throws(()=>lobby.execute(old,'join',{channel:'room'}),/upgrade_required/);
  lobby.execute(peer,'join',{channel:'room'});
  assert.equal(peer.room.players.size,2);
  lobby.execute(old,'create',{channel:{name:'oldroom',kind:41,max_users:2,ex_info:''}});
  assert.deepEqual(lobby.list(41,old).channels.map(c=>c.name),['oldroom']);
});

// Exercise the real relay using only the grant returned to an ordinary guest.
async function hop(grant, sockets) {
  const [ip,port]=grant.address.split(':');
  assert.equal(ip,new URL(addr).hostname);
  assert.equal(port,'5000');
  const socket=createSocket('udp4');
  sockets.push(socket);
  socket.connect(+port,ip);
  await once(socket,'connect');
  let seq=0, session=0;
  function tag(side,b) {
    return createHmac('sha256',decode(grant.packet_key))
      .update('VERA20k relay '+side+' v3\0').update(b).digest().subarray(0,4);
  }
  function send(kind,...payload) {
    const h=Buffer.alloc(9);
    h[0]=96+kind;
    h.writeUInt32LE(session,1);
    h.writeUInt32LE(++seq,5);
    const body=Buffer.concat([h,...payload]);
    socket.send(Buffer.concat([body,tag('client',body)]));
  }
  async function receive(kind) {
    const [data]=await once(socket,'message',{signal:AbortSignal.timeout(4000)});
    assert.ok(tag('server',data.subarray(0,-4)).equals(data.subarray(-4)));
    assert.equal(data[0],96+kind);
    if(kind===1)session=data.readUInt32LE(1);
    assert.equal(data.readUInt32LE(1),session);
    return data.subarray(9,-4);
  }
  const ticket=decode(grant.ticket);
  send(0,ticket);
  const cookie=await receive(0);
  send(1,ticket,cookie);
  await receive(1);
  assert.ok(session);
  return {send,receive};
}

async function play(remote,hostExit='') {
  const server=new Lobby(randomBytes(32),'127.0.0.1:5000',version);
  const sockets=[], clients=[];
  const suffix=randomBytes(5).toString('hex');
  const users=['Qa'+suffix,'Qb'+suffix];
  async function request(path,data,token) {
    const headers={'Vera-Build':version,'Content-Type':'application/json'};
    if(token)headers.Authorization='Bearer '+token;
    const res=await fetch(addr+'/v1/'+path,{method:data?'POST':'GET',headers,
      body:JSON.stringify(data),signal:AbortSignal.timeout(7000),redirect:'error'});
    const output=await res.json();
    if(!res.ok)throw new Error((data?.operation??path)+' '+res.status+' '+output.error?.code);
    return output;
  }
  async function login(nickname) {
    const body={nickname,protocol:4};
    const {token}=remote?await request('sessions',body):server.login(body,version);
    const s=server.sessions.get(token);
    let after=0,id=0;
    const cmd=async(operation,payload={})=>{
      const b={operation,payload,after,request_id:String(++id)};
      const batch=remote?await request('commands',b,token):server.command(s,b);
      after=batch.cursor;
      return batch.events;
    };
    clients.push(cmd);
    return {cmd,download:(d,offset)=>remote?request('maps/'+d+'?offset='+offset,undefined,token):server.map(s,d,offset)};
  }
  try {
    const a=await login(users[0]), b=await login(users[1]);
    const channel={kind:41,name:users[0],max_users:2,users:1,ex_info:''};
    const key=randomBytes(8).toString('hex');
    await a.cmd('create',{channel,key});
    await b.cmd('join',{channel:channel.name,key});
    const options=JSON.parse(readFileSync(fixture)).rooms.cooperative;
    options.launch.humans.forEach((h,i)=>h.name=users[i]);
    const bytes=randomBytes(32773);
    const d=digest(bytes);
    Object.assign(options.map_metadata,{source_sha256:d,byte_length:bytes.length});
    const slot=options.launch.humans[1].slot;
    await b.cmd('choices',{row:1,slot,observer:false});
    const published=await a.cmd('options',{options});
    assert.equal(assertEvent(published,'choices').from,users[1]);
    const {revision}=assertEvent(published,'options');
    for(const offset of [0,32768])await a.cmd('map_upload',{offset,byte_length:bytes.length,
      digest:d,data:bytes.subarray(offset,offset+32768).toString('base64url')});
    for(const offset of [0,32768])assert.ok(decode((await b.download(d,offset)).data)
      .equals(bytes.subarray(offset,offset+32768)));
    const agree={revision,version,rules_digest:digest('test'),map_digest:d,
      effective_map_digest:options.map_metadata.effective_digest,staging_digest:''};
    for(const cmd of clients){
      await cmd('map_status',{...agree,status:1});
      await cmd('ready',{...agree,ready:true});
    }
    await b.cmd('ready',{...agree,ready:false});
    await b.cmd('choices',{row:1,slot:{...slot,crew_leader:254},observer:false});
    const responses=await a.cmd('ladder',{names:users});
    assert.equal(assertEvent(responses,'choices').slot.crew_leader,254);
    assertEvent(responses,'ladder');
    await assert.rejects(a.cmd('start',{...agree,users}),/not_ready/);
    await b.cmd('ready',{...agree,ready:true});
    const invalid=structuredClone(options);
    invalid.map_metadata.byte_length++;
    await assert.rejects(a.cmd('options',{options:invalid}),/invalid_options/);
    await assert.rejects(a.cmd('start',{...agree,users,rules_digest:digest('wrong')}),/agreement_mismatch/);
    const first=assertEvent(await a.cmd('start',{...agree,users}),'game_started');
    const second=assertEvent(await b.cmd('locales',{names:users}),'game_started');
    assert.equal(first.match_id,second.match_id);
    const match={match_id:first.match_id};
    if(remote){
      const h=await hop(first.relay,sockets), g=await hop(second.relay,sockets);
      const payload=randomBytes(32);
      h.send(2,Buffer.from([1]),payload);
      assert.ok((await g.receive(2)).equals(Buffer.concat([Buffer.from([0]),payload])));
      g.send(2,Buffer.from([0]),payload);
      assert.ok((await h.receive(2)).equals(Buffer.concat([Buffer.from([1]),payload])));
      console.log('Both public UDP hops authenticated and exchanged data');
    }
    await a.cmd('relay_ready',match);
    assertEvent(await b.cmd('relay_ready',match),'start_confirmed');
    await a.cmd('latency_ready',{...match,pings:[{source_index:1,round_trip_ms:50}]});
    const timing=assertEvent(await b.cmd('latency_ready',{...match,pings:[{source_index:0,round_trip_ms:60}]}),'timing_confirmed');
    assert.equal(timing.match_id,first.match_id);
    assertEvent(await a.cmd('renew_relay',match),'relay_renewed');
    if(hostExit){
      if(hostExit==='timeout'){
        const host=server.rooms.get(channel.name).host;
        host.seen-=601;
        server.sweep();
        assert.ok(!server.sessions.has(host.bearer));
      }else if(hostExit==='logout'){
        await a.cmd('logout');
      }else{
        assertEvent(await a.cmd('finish',{...match,back_to_room:true}),'channel_left');
        assertEvent(await a.cmd('join',{channel:'Lob_41_2',key:''}),'joined');
        assertEvent(await a.cmd('create',{channel,key}),'created');
      }
      const relay=assertEvent(await b.cmd('renew_relay',match),'relay_renewed');
      assert.equal(relay.relay.source_index,1);
      assertEvent(await b.cmd('finish',{...match,back_to_room:true}),'channel_left');
      if(server.rooms.has(channel.name)){
        assert.equal(server.rooms.get(channel.name).host.name,users[0]);
        await a.cmd('leave');
      }
      assert.equal(server.rooms.size,0);
      assertEvent(await b.cmd('join',{channel:'Lob_41_2',key:''}),'joined');
      await assert.rejects(b.cmd('finish',match),/unknown_match/);
      return;
    }
    assertEvent(await b.cmd('finish',{...match,back_to_room:true}),'channel_left');
    assertEvent(await b.cmd('join',{channel:'Lob_41_2',key:''}),'joined');
    assertEvent(await a.cmd('renew_relay',match),'relay_renewed');
    const reopened=assertEvent(await a.cmd('finish',{...match,back_to_room:true}),'room_reopened');
    assert.deepEqual(reopened.members.map(m=>m.name),users.slice(0,1));
  }finally{
    for(const s of sockets)s.close();
    for(const cmd of clients)await cmd('logout').catch(()=>{});
  }
}
test('two guests, map transfer, agreement, start, renewal and rematch',()=>play(false));
for(const reason of ['finish','logout','timeout'])
  test('guest can renew and leave after host '+reason,()=>play(false,reason));
test('opt-in HTTPS and UDP round trip',{skip:!addr},()=>play(true));

function missionRoom(){
  const srv=new Lobby(randomBytes(32),'127.0.0.1:5000','local');
  const sign=nickname=>srv.sessions.get(srv.login({nickname,protocol:4},'local').token);
  const host=sign('Zulu'), guest=sign('Alice');
  srv.execute(host,'create',{channel:{name:'story',kind:41,max_users:30,game_flags:8192,ex_info:'25,-123,0,0,0,Dustbowl.mmx'}});
  const published=()=>srv.list(41).channels[0];
  assert.equal(published().ex_info,'25,-123,0,0,0,');
  assert.equal(published().room_summary,undefined);
  srv.execute(guest,'join',{channel:'story'});
  srv.execute(host,'advertise',{channel:{name:'story',kind:41,max_users:30}});
  assert.equal(host.room.info.max_users,5);
  const o=JSON.parse(readFileSync(fixture)).rooms.cooperative;
  assert.throws(()=>srv.execute(host,'options',{options:o}),/invalid_options/);
  const l=o.launch, md=o.map_metadata;
  l.humans.forEach((h,i)=>{h.name=i?'Alice':'Zulu'; h.raw_slot_index=i;});
  l.ai_player_count=0;l.opponents=[];l.selected_map_file='ALL01UMD.MAP';
  md.player_capacity=5;o.observer_row=null;o.cooperative_campaign=null;
  o.campaign={series:'RS5D_YR_ALL',stage:'ALL01UMD',player_limit:5,
    manifest_sha256:'1'.repeat(64),map_sha256:md.source_sha256,
    effective_map_digest:md.effective_digest,difficulty:1,attempt:1,
    carry_over:{globals:null,countdown_frames:null,map_stage:null,houses:[]},
    playing_sources:[{player:'Alice',role:'FPS1'},{player:'Zulu',role:'RTS'}]};
  return {srv,host,guest,o,published};
}

test('built-in mission uses locally verified bytes, no upload, and fixed player limit',()=>{
  const {srv,host,o,published}=missionRoom();
  srv.execute(host,'options',{options:o});
  assert.equal(host.room.map,null);
  srv.execute(host,'advertise',{channel:{name:'story',kind:41,max_users:5,ex_info:'wrong'}});
  assert.equal(published().ex_info,'25,-123,0,0,0,ALL01UMD.MAP');
  assert.equal(published().room_summary.map,'ALL01UMD.MAP');
  const next=structuredClone(o);
  next.campaign.stage='ALL02UMD';
  assert.throws(()=>srv.execute(host,'options',{options:next}),/invalid_options/);
  assert.equal(published().room_summary.map,'ALL01UMD.MAP');
  next.launch.selected_map_file='ALL02UMD.MAP';
  srv.execute(host,'options',{options:next});
  assert.equal(published().room_summary.map,'ALL02UMD.MAP');
});

function playMission(){
  const {srv,host,guest,o}=missionRoom();
  const md=o.map_metadata;
  srv.execute(host,'options',{options:o});
  const proof={revision:host.room.revision,version:'local',rules_digest:digest('test'),
    map_digest:md.source_sha256,effective_map_digest:md.effective_digest,staging_digest:''};
  const start=()=>srv.execute(host,'start',{...proof,users:['Zulu','Alice']});
  assert.throws(start,/not_ready/);
  for(const user of [host,guest]){
    srv.execute(user,'map_status',{...proof,status:1});
    srv.execute(user,'ready',{...proof,ready:true});
  }
  start();
  assert.deepEqual(host.room.match.users.map(u=>u.name),['Zulu','Alice']);
  const match={match_id:host.room.match.id};
  for(const u of [host,guest])srv.execute(u,'relay_ready',match);
  srv.execute(host,'latency_ready',{...match,pings:[{source_index:1,round_trip_ms:50}]});
  srv.execute(guest,'latency_ready',{...match,pings:[{source_index:0,round_trip_ms:60}]});
  const cursors=new Map([host,guest].map(u=>[u,u.seq]));
  const events=u=>srv.batch(u,cursors.get(u)).events;
  const finish=u=>srv.execute(u,'finish',{...match,back_to_room:true});
  return {srv,host,guest,match,finish,events,options:o};
}

test('built-in mission returns both players once in either finish order, owner first',()=>{
  for(const hostFirst of [true,false]){
    const {srv,host,guest,match,finish,events,options}=playMission();
    guest.initialChoice=false;
    const [first,last]=hostFirst?[host,guest]:[guest,host];
    finish(first);
    assert.deepEqual(events(first),[]);
    finish(first);
    assert.throws(()=>srv.execute(first,'renew_relay',match),/unknown_match/);
    srv.execute(last,'renew_relay',match);
    finish(last);
    assert.throws(()=>finish(first),/unknown_match/);
    for(const u of [host,guest]){
      const reopened=assertEvent(events(u),'room_reopened');
      assert.deepEqual(reopened.members.map(m=>[m.name,m.flags]),[['Zulu',1],['Alice',0]]);
      assert.equal(events(u).filter(e=>e.kind==='room_reopened').length,1);
    }
    assert.equal(host.room.votes.size,0);
    assert.equal(srv.list(41).channels[0].users,2);
    srv.execute(host,'options',{options});
    assert.equal(assertEvent(events(guest),'options').options.campaign.stage,'ALL01UMD');
    // The first guest preference can race the new host publication.
    const slot={...options.launch.humans[1].slot,team:'None',start_position:'Auto'};
    srv.execute(guest,'choices',{row:0,observer:false,slot});
    assert.equal(assertEvent(events(host),'choices').row,1);
    assert.throws(()=>srv.execute(guest,'choices',{row:0,observer:false,slot}),/invalid_options/);
  }
});

test('a mission departure reopens for a waiting host and releases a guest without a host',()=>{
  const {srv,host,guest,finish,events}=playMission();
  finish(host);
  srv.execute(guest,'leave',{});
  assert.deepEqual(assertEvent(events(host),'room_reopened').members.map(m=>m.name),['Zulu']);
  assertEvent(events(guest),'channel_left');

  const abandoned=playMission();
  abandoned.finish(abandoned.guest);
  assert.deepEqual(abandoned.events(abandoned.guest),[]);
  abandoned.host.seen-=601;
  abandoned.srv.sweep();
  assertEvent(abandoned.events(abandoned.guest),'channel_left');
  assert.equal(abandoned.srv.rooms.size,0);
});

test('cancelling the mission return releases the name and keeps the remaining relay alive',()=>{
  const {srv,host,guest,match,finish,events}=playMission();
  finish(host);
  assert.deepEqual(events(host),[]);
  srv.execute(host,'leave',{});
  assertEvent(events(host),'channel_left');
  srv.execute(host,'create',{channel:{name:'story',kind:41,max_users:2,ex_info:''}});
  srv.execute(guest,'renew_relay',match);
  finish(guest);
  assertEvent(events(guest),'channel_left');
  assert.equal(srv.rooms.size,1);
  assert.equal(srv.rooms.get('story'),host.room);
});

test('mid_join supports online campaign FPS seats, blocks RTS, and enforces 5-player cap',()=>{
  const {srv,match}=playMission();
  const sign=nickname=>srv.sessions.get(srv.login({nickname,protocol:4},'local').token);
  const viewer=sign('Charlie');
  const listed=srv.matches(viewer).matches;
  assert.equal(listed.length,1);
  assert.equal(listed[0].match_id,match.match_id);
  assert.equal(listed[0].campaign,true);
  assert.equal(listed[0].open_fps_slots,3);
  assert.equal(listed[0].houses[0].house,0x80);

  // External mid-join can NEVER request RTS.
  assert.throws(()=>srv.execute(viewer,'mid_join',{match_id:match.match_id,role:'rts'}),/mid_join_fps_only/);

  // Join as FPS (source_index 2) into the shared campaign player House.
  const c0=viewer.seq;
  srv.execute(viewer,'mid_join',{match_id:match.match_id});
  const ev=assertEvent(srv.batch(viewer,c0).events,'mid_join_started');
  assert.equal(ev.joined_source,2);
  assert.equal(ev.target_house,0x80);
  assert.equal(ev.users.length,2); // exact initial startup roster!
  assert.equal(ev.relay.source_index,2);
  const mj=Buffer.from(ev.relay.mid_join_certificate,'base64url');
  assert.equal(mj.length,70);
  assert.equal(mj.subarray(0,4).toString(),'VMJ1');
  assert.equal(mj.readUInt32LE(20),0b111);
  assert.equal(mj[35],2);
  assert.equal(mj[36],0x80);
  assert.equal(mj[37],1);

  // Fill remaining 2 FPS slots (total 5 players: 1 RTS + 4 FPS), then 6th is rejected.
  const p4=sign('Dave'), p5=sign('Eve'), p6=sign('Frank');
  srv.execute(p4,'mid_join',{match_id:match.match_id});
  srv.execute(p5,'mid_join',{match_id:match.match_id});
  assert.equal(srv.matches(p6).matches[0].open_fps_slots,0);
  assert.throws(()=>srv.execute(p6,'mid_join',{match_id:match.match_id}),/room_full/);

  // Mid-joiner leaving frees its FPS slot again.
  srv.execute(p5,'leave',{});
  assert.equal(srv.matches(p6).matches[0].open_fps_slots,1);
  srv.execute(p6,'mid_join',{match_id:match.match_id});
});

test('mid_join supports online skirmish per-House FPS seats and map download',()=>{
  const srv=new Lobby(randomBytes(32),'127.0.0.1:5000','local');
  const sign=nickname=>srv.sessions.get(srv.login({nickname,protocol:4},'local').token);
  const host=sign('Host'), guest=sign('Guest'), late=sign('LateFps');
  srv.execute(host,'create',{channel:{name:'skirmish',kind:41,max_users:8,ex_info:''}});
  srv.execute(guest,'join',{channel:'skirmish'});
  const o=JSON.parse(readFileSync(fixture)).rooms.cooperative;
  o.launch.humans[0].name='Host';
  o.launch.humans[1].name='Guest';
  const map=Buffer.from('[Basic]\nName=MidJoinTest\n');
  const mapDigest=digest(map);
  o.map_metadata.byte_length=map.length;
  o.map_metadata.source_sha256=mapDigest;
  o.map_metadata.effective_digest=mapDigest;
  srv.execute(host,'options',{options:o});
  srv.execute(host,'map_upload',{digest:mapDigest,byte_length:map.length,offset:0,data:map.toString('base64url')});
  const proof={revision:host.room.revision,version:'local',rules_digest:'rules',
    map_digest:mapDigest,effective_map_digest:mapDigest,staging_digest:''};
  for(const u of [host,guest]){
    srv.execute(u,'map_status',{...proof,status:1});
    srv.execute(u,'ready',{...proof,ready:true});
  }
  srv.execute(host,'start',{...proof,users:['Host','Guest']});
  const match={match_id:host.room.match.id};
  for(const u of [host,guest])srv.execute(u,'relay_ready',match);
  srv.execute(host,'latency_ready',{...match,pings:[{source_index:1,round_trip_ms:30}]});
  srv.execute(guest,'latency_ready',{...match,pings:[{source_index:0,round_trip_ms:40}]});

  const listed=srv.matches(late).matches;
  assert.equal(listed.length,1);
  assert.equal(listed[0].campaign,false);
  assert.equal(listed[0].houses.length,2);
  assert.deepEqual(listed[0].houses.map(h=>h.house),[0x80,0x81]);
  assert.equal(listed[0].open_fps_slots,8);

  // Late player chooses Guest's House (0x81) specifically.
  const c0=late.seq;
  srv.execute(late,'mid_join',{match_id:match.match_id,house:0x81});
  const ev=assertEvent(srv.batch(late,c0).events,'mid_join_started');
  assert.equal(ev.joined_source,2);
  assert.equal(ev.target_house,0x81);
  assert.equal(ev.pings.length,2);
  // Late joiner can download the room's map directly!
  const chunk=srv.map(late,mapDigest,0);
  assert.equal(chunk.complete,true);
});

test('solo online start emits VO2C ordered_alone and mid_join_preview reserves and releases FPS seat',()=>{
  const srv=new Lobby(randomBytes(32),'127.0.0.1:5000','local');
  const sign=nickname=>srv.sessions.get(srv.login({nickname,protocol:4},'local').token);
  const host=sign('SoloHost'), late=sign('PreviewFps'), other=sign('OtherViewer');
  srv.execute(host,'create',{channel:{name:'solo-camp',kind:41,max_users:5,game_flags:8192,ex_info:''}});
  const o=JSON.parse(readFileSync(fixture)).rooms.cooperative;
  const l=o.launch, md=o.map_metadata;
  l.humans=[l.humans[0]];
  l.humans[0].name='SoloHost';
  l.humans[0].raw_slot_index=0;
  delete l.humans[0].slot.crew_leader;
  delete l.humans[0].slot.crew_difficulty;
  delete l.options.host_rules;
  l.ai_player_count=0;l.opponents=[];l.selected_map_file='ALL01UMD.MAP';
  md.player_capacity=5;o.observer_row=null;o.cooperative_campaign=null;
  o.campaign={series:'RS5D_YR_ALL',stage:'ALL01UMD',player_limit:5,
    manifest_sha256:'1'.repeat(64),map_sha256:md.source_sha256,
    effective_map_digest:md.effective_digest,difficulty:1,attempt:1,
    carry_over:{globals:null,countdown_frames:null,map_stage:null,houses:[]},
    playing_sources:[{player:'SoloHost',role:'RTS'}]};
  srv.execute(host,'options',{options:o});
  const proof={revision:host.room.revision,version:'local',rules_digest:'rules',
    map_digest:o.map_metadata.source_sha256,effective_map_digest:o.map_metadata.effective_digest,staging_digest:''};
  srv.execute(host,'map_status',{...proof,status:1});
  srv.execute(host,'ready',{...proof,ready:true});
  const c0=host.seq;
  srv.execute(host,'start',{...proof,users:['SoloHost']});
  const started=assertEvent(srv.batch(host,c0).events,'game_started');
  const cert=Buffer.from(started.relay.ordering_certificate,'base64url');
  assert.equal(cert.subarray(0,4).toString(),'VO2C');
  assert.equal(cert[34],2); // CERTIFICATE_ORDERED_ALONE
  const match={match_id:host.room.match.id};
  srv.execute(host,'relay_ready',match);
  srv.execute(host,'latency_ready',{...match,pings:[]});
  assert.equal(host.room.match.stage,'playing');

  // 4 FPS seats initially open.
  assert.equal(srv.matches(other).matches[0].open_fps_slots,4);

  // Preview enters the staging room and RESERVES 1 FPS seat (占位).
  const c1=late.seq;
  srv.execute(late,'mid_join_preview',{match_id:match.match_id});
  const preview=assertEvent(srv.batch(late,c1).events,'mid_join_room');
  assert.equal(preview.channel.name,'solo-camp');
  assert.equal(preview.options.campaign.stage,'ALL01UMD');
  assert.equal(preview.options.launch.humans.some(h=>h.name==='PreviewFps'),true);
  assert.equal(preview.members.some(m=>m.name==='PreviewFps'),true);
  assert.equal(preview.reserved_names.includes('PreviewFps'),true);
  assert.equal(preview.target_house,0x80);
  assert.equal(srv.matches(other).matches[0].open_fps_slots,3);

  // Leaving staging room frees the reserved seat immediately.
  srv.execute(late,'leave',{});
  assert.equal(srv.matches(other).matches[0].open_fps_slots,4);

  // Preview again, then confirm mid_join using the reserved seat!
  srv.execute(late,'mid_join_preview',{match_id:match.match_id});
  assert.equal(srv.matches(other).matches[0].open_fps_slots,3);
  const c2=late.seq;
  srv.execute(late,'mid_join',{match_id:match.match_id});
  const mj=assertEvent(srv.batch(late,c2).events,'mid_join_started');
  const mjCert=Buffer.from(mj.relay.mid_join_certificate,'base64url');
  assert.equal(mjCert.subarray(0,4).toString(),'VMJ1');
  assert.equal(mjCert[34],2); // matches VO2C ordered_alone!
  assert.equal(mj.joined_source,1);
  assert.equal(srv.matches(other).matches[0].open_fps_slots,3);

  // If player 2 disconnects/fails (finish), they can preview and re-mid-join cleanly
  // with a fresh source_index without hitting 409 match_active!
  srv.execute(late,'finish',{match_id:match.match_id});
  assert.equal(srv.matches(other).matches[0].open_fps_slots,4);
  const c3=late.seq;
  srv.execute(late,'mid_join_preview',{match_id:match.match_id});
  const preview2=assertEvent(srv.batch(late,c3).events,'mid_join_room');
  assert.equal(preview2.reserved_names.includes('PreviewFps'),true);
  assert.equal(srv.matches(other).matches[0].open_fps_slots,3);
  const c4=late.seq;
  srv.execute(late,'mid_join',{match_id:match.match_id});
  const mj2=assertEvent(srv.batch(late,c4).events,'mid_join_started');
  assert.equal(mj2.joined_source,2);
  assert.equal(mj2.relay.source_index,2);
  assert.equal(srv.matches(other).matches[0].open_fps_slots,3);

  // When both host and re-joined player 2 finish with back_to_room, the room cleanly reopens.
  srv.execute(host,'finish',{match_id:match.match_id,back_to_room:true});
  srv.execute(late,'finish',{match_id:match.match_id,back_to_room:true});
  assert.equal(host.room.match,null);
  assert.equal(srv.matches(other).matches.length,0);
});

test('mid-join broadcasts mid_join_roster to in-game peers and refreshes staging observers',()=>{
  const srv=new Lobby(randomBytes(32),'127.0.0.1:5000','local');
  const sign=nickname=>srv.sessions.get(srv.login({nickname,protocol:4},'local').token);
  const host=sign('CampHost'), p2=sign('MidFpsTwo'), p3=sign('MidFpsThree');
  srv.execute(host,'create',{channel:{name:'roster-test',kind:41,max_users:5,game_flags:8192,ex_info:''}});
  const o=JSON.parse(readFileSync(fixture)).rooms.cooperative;
  const l=o.launch, md=o.map_metadata;
  l.humans=[l.humans[0]];
  l.humans[0].name='CampHost';
  l.humans[0].raw_slot_index=0;
  delete l.humans[0].slot.crew_leader;
  delete l.humans[0].slot.crew_difficulty;
  delete l.options.host_rules;
  l.ai_player_count=0;l.opponents=[];l.selected_map_file='ALL01UMD.MAP';
  md.player_capacity=5;o.observer_row=null;o.cooperative_campaign=null;
  o.campaign={series:'RS5D_YR_ALL',stage:'ALL01UMD',player_limit:5,
    manifest_sha256:'1'.repeat(64),map_sha256:md.source_sha256,
    effective_map_digest:md.effective_digest,difficulty:1,attempt:1,
    carry_over:{globals:null,countdown_frames:null,map_stage:null,houses:[]},
    playing_sources:[{player:'CampHost',role:'RTS'}]};
  srv.execute(host,'options',{options:o});
  const proof={revision:host.room.revision,version:'local',rules_digest:'rules',
    map_digest:o.map_metadata.source_sha256,effective_map_digest:o.map_metadata.effective_digest,staging_digest:''};
  srv.execute(host,'map_status',{...proof,status:1});
  srv.execute(host,'ready',{...proof,ready:true});
  const c0=host.seq;
  srv.execute(host,'start',{...proof,users:['CampHost']});
  const match=assertEvent(srv.batch(host,c0).events,'game_started');
  srv.execute(host,'relay_ready',match);
  srv.execute(host,'latency_ready',{...match,pings:[]});

  // Both p2 and p3 enter the staging room (both in reserved_names -> 待进入; Host NOT -> 游戏中).
  const p2c0=p2.seq, p3c0=p3.seq, hc0=host.seq;
  srv.execute(p2,'mid_join_preview',{match_id:match.match_id});
  const p2Preview1=assertEvent(srv.batch(p2,p2c0).events,'mid_join_room');
  assert.equal(p2Preview1.reserved_names.includes('CampHost'),false);
  assert.equal(p2Preview1.reserved_names.includes('MidFpsTwo'),true);

  const p2c1=p2.seq;
  srv.execute(p3,'mid_join_preview',{match_id:match.match_id});
  const p3Preview1=assertEvent(srv.batch(p3,p3c0).events,'mid_join_room');
  assert.equal(p3Preview1.reserved_names.includes('MidFpsTwo'),true);
  assert.equal(p3Preview1.reserved_names.includes('MidFpsThree'),true);
  // p2 got live observer refresh showing p3 reserved too.
  const p2Preview2=assertEvent(srv.batch(p2,p2c1).events,'mid_join_room');
  assert.equal(p2Preview2.reserved_names.includes('MidFpsThree'),true);

  // p2 enters the match: host gets mid_join_roster, p3 gets refreshed mid_join_room
  // where MidFpsTwo is NO LONGER in reserved_names (-> 游戏中!).
  const p3c1=p3.seq;
  srv.execute(p2,'mid_join',{match_id:match.match_id});
  const hostRoster=assertEvent(srv.batch(host,hc0).events,'mid_join_roster');
  assert.deepEqual(hostRoster.mid_joins,[{source_index:1,name:'MidFpsTwo',house:0x80}]);
  const p3Preview2=assertEvent(srv.batch(p3,p3c1).events,'mid_join_room');
  assert.equal(p3Preview2.reserved_names.includes('MidFpsTwo'),false);
  assert.equal(p3Preview2.reserved_names.includes('MidFpsThree'),true);

  // p3 enters the match and receives BOTH MidFpsTwo and MidFpsThree in mid_joins.
  const p3c2=p3.seq;
  srv.execute(p3,'mid_join',{match_id:match.match_id});
  const p3Started=assertEvent(srv.batch(p3,p3c2).events,'mid_join_started');
  assert.deepEqual(p3Started.mid_joins,[
    {source_index:1,name:'MidFpsTwo',house:0x80},
    {source_index:2,name:'MidFpsThree',house:0x80},
  ]);
  const hostRoster2=assertEvent(srv.batch(host,host.seq-1).events,'mid_join_roster');
  assert.equal(hostRoster2.mid_joins.length,2);
});

test('mid-join snapshot relay handles request, chunked upload, sha256 check, broadcast, reuse, and auth',()=>{
  const srv=new Lobby(randomBytes(32),'127.0.0.1:5000','local');
  const sign=nickname=>srv.sessions.get(srv.login({nickname,protocol:4},'local').token);
  const host=sign('SnapHost'), p2=sign('SnapP2'), p3=sign('SnapP3'), outsider=sign('Outsider');
  srv.execute(host,'create',{channel:{name:'snap-test',kind:41,max_users:5,game_flags:8192,ex_info:''}});
  const o=JSON.parse(readFileSync(fixture)).rooms.cooperative;
  const l=o.launch, md=o.map_metadata;
  l.humans=[l.humans[0]];
  l.humans[0].name='SnapHost';
  l.humans[0].raw_slot_index=0;
  delete l.humans[0].slot.crew_leader;
  delete l.humans[0].slot.crew_difficulty;
  delete l.options.host_rules;
  l.ai_player_count=0;l.opponents=[];l.selected_map_file='ALL01UMD.MAP';
  md.player_capacity=5;o.observer_row=null;o.cooperative_campaign=null;
  o.campaign={series:'RS5D_YR_ALL',stage:'ALL01UMD',player_limit:5,
    manifest_sha256:'1'.repeat(64),map_sha256:md.source_sha256,
    effective_map_digest:md.effective_digest,difficulty:1,attempt:1,
    carry_over:{globals:null,countdown_frames:null,map_stage:null,houses:[]},
    playing_sources:[{player:'SnapHost',role:'RTS'}]};
  srv.execute(host,'options',{options:o});
  const proof={revision:host.room.revision,version:'local',rules_digest:'rules',
    map_digest:o.map_metadata.source_sha256,effective_map_digest:o.map_metadata.effective_digest,staging_digest:''};
  srv.execute(host,'map_status',{...proof,status:1});
  srv.execute(host,'ready',{...proof,ready:true});
  const c0=host.seq;
  srv.execute(host,'start',{...proof,users:['SnapHost']});
  const match=assertEvent(srv.batch(host,c0).events,'game_started');
  srv.execute(host,'relay_ready',match);
  srv.execute(host,'latency_ready',{...match,pings:[]});

  // p2 previews and joins; preview/mid_join do NOT prematurely capture a stale pre-load snapshot.
  const hc0=host.seq;
  srv.execute(p2,'mid_join_preview',{match_id:match.match_id});
  srv.execute(p2,'mid_join',{match_id:match.match_id});
  assert.equal(srv.batch(host,hc0).events.some(e=>e.type==='snapshot_request'),false);

  // After loading map/3D assets, p2 calls request_snapshot -> lobby emits snapshot_request to host.
  const hc1=host.seq;
  srv.execute(p2,'request_snapshot',{match_id:match.match_id});
  const snapReq=assertEvent(srv.batch(host,hc1).events,'snapshot_request');
  assert.equal(snapReq.match_id,match.match_id);
  assert.ok(snapReq.request_id);

  // Bad digest is rejected cleanly.
  const payload=Buffer.alloc(40000,0x5a);
  const digest=createHash('sha256').update(payload).digest('hex');
  const badDigest='0'.repeat(64);
  assert.throws(()=>srv.execute(host,'snapshot_upload',{
    match_id:match.match_id,request_id:'bad1',digest:badDigest,frame:120,
    byte_length:32768,offset:0,data:payload.subarray(0,32768).toString('base64url'),
  }),{code:'hash_mismatch'});

  // Multi-chunk upload (40,000 bytes across 2 chunks) broadcasts snapshot_available to waiting p2.
  const p2c=p2.seq;
  srv.execute(host,'snapshot_upload',{
    match_id:match.match_id,request_id:snapReq.request_id,digest,frame:120,
    byte_length:payload.length,offset:0,data:payload.subarray(0,32768).toString('base64url'),
  });
  // Idempotent retry of chunk 0 succeeds without error.
  srv.execute(host,'snapshot_upload',{
    match_id:match.match_id,request_id:snapReq.request_id,digest,frame:120,
    byte_length:payload.length,offset:0,data:payload.subarray(0,32768).toString('base64url'),
  });
  srv.execute(host,'snapshot_upload',{
    match_id:match.match_id,request_id:snapReq.request_id,digest,frame:120,
    byte_length:payload.length,offset:32768,data:payload.subarray(32768).toString('base64url'),
  });
  const avail=assertEvent(srv.batch(p2,p2c).events,'snapshot_available');
  assert.equal(avail.digest,digest);
  assert.equal(avail.frame,120);
  assert.equal(avail.byte_length,payload.length);

  // Authorized download succeeds and reassembles identically; outsider is denied (403).
  assert.throws(()=>srv.snapshot(outsider,digest,match.match_id,0),{status:403});
  const ch0=srv.snapshot(p2,digest,match.match_id,0);
  assert.equal(ch0.complete,false);
  const ch1=srv.snapshot(p2,digest,match.match_id,32768);
  assert.equal(ch1.complete,true);
  const downloaded=Buffer.concat([Buffer.from(ch0.data,'base64url'),Buffer.from(ch1.data,'base64url')]);
  assert.deepEqual(downloaded,payload);

  // Within the 2s freshness window, p3 calling request_snapshot reuses the fresh snapshot without re-asking host.
  srv.execute(p3,'mid_join_preview',{match_id:match.match_id});
  const p3j=p3.seq;
  srv.execute(p3,'mid_join',{match_id:match.match_id});
  const p3Started=assertEvent(srv.batch(p3,p3j).events,'mid_join_started');
  assert.deepEqual(p3Started.snapshot,{digest,frame:120,byte_length:payload.length});
  const hc2=host.seq;
  const p3r=p3.seq;
  srv.execute(p3,'request_snapshot',{match_id:match.match_id});
  const p3Avail=assertEvent(srv.batch(p3,p3r).events,'snapshot_available');
  assert.equal(p3Avail.digest,digest);
  assert.equal(srv.batch(host,hc2).events.some(e=>e.type==='snapshot_request'),false);
});

function startSoloCampaign(srv, hostName, roomName) {
  const host=srv.sessions.get(srv.login({nickname:hostName,protocol:4},'local').token);
  srv.execute(host,'create',{channel:{name:roomName,kind:41,max_users:5,game_flags:8192,ex_info:''}});
  const o=JSON.parse(readFileSync(fixture)).rooms.cooperative;
  const l=o.launch, md=o.map_metadata;
  l.humans=[l.humans[0]];
  l.humans[0].name=hostName;
  l.humans[0].raw_slot_index=0;
  delete l.humans[0].slot.crew_leader;
  delete l.humans[0].slot.crew_difficulty;
  delete l.options.host_rules;
  l.ai_player_count=0;l.opponents=[];l.selected_map_file='ALL01UMD.MAP';
  md.player_capacity=5;o.observer_row=null;o.cooperative_campaign=null;
  o.campaign={series:'RS5D_YR_ALL',stage:'ALL01UMD',player_limit:5,
    manifest_sha256:'1'.repeat(64),map_sha256:md.source_sha256,
    effective_map_digest:md.effective_digest,difficulty:1,attempt:1,
    carry_over:{globals:null,countdown_frames:null,map_stage:null,houses:[]},
    playing_sources:[{player:hostName,role:'RTS'}]};
  srv.execute(host,'options',{options:o});
  const proof={revision:host.room.revision,version:'local',rules_digest:'rules',
    map_digest:o.map_metadata.source_sha256,effective_map_digest:o.map_metadata.effective_digest,staging_digest:''};
  srv.execute(host,'map_status',{...proof,status:1});
  srv.execute(host,'ready',{...proof,ready:true});
  srv.execute(host,'start',{...proof,users:[hostName]});
  const match={match_id:host.room.match.id};
  srv.execute(host,'relay_ready',match);
  srv.execute(host,'latency_ready',{...match,pings:[]});
  return {host,match};
}

test('host leaving active campaign match transfers host, renames room, and keeps mid_join 1-to-1',()=>{
  const srv=new Lobby(randomBytes(32),'127.0.0.1:5000','local');
  const sign=nickname=>srv.sessions.get(srv.login({nickname,protocol:4},'local').token);
  const {host,match}=startSoloCampaign(srv,'OrigHost',"OrigHost's_game");
  const p2=sign('SurvTwo'), p3=sign('LateThree'), viewer=sign('LobbyView');

  srv.execute(p2,'mid_join_preview',{match_id:match.match_id});
  srv.execute(p2,'mid_join',{match_id:match.match_id});

  // Original host leaves while P2 remains alive.
  srv.execute(host,'finish',{match_id:match.match_id});

  // Match room host transfers to P2 and renames cleanly (no duplicate name when host creates a new room).
  const activeMatches=srv.matches(viewer).matches;
  assert.equal(activeMatches.length,1);
  assert.equal(activeMatches[0].name,"SurvTwo's_game");
  assert.deepEqual(activeMatches[0].names,['SurvTwo']);

  srv.execute(host,'create',{channel:{name:"OrigHost's_game",kind:41,max_users:5,game_flags:8192,ex_info:''}});
  const openRooms=srv.list(41,viewer).channels;
  assert.deepEqual(openRooms.map(c=>c.name),["OrigHost's_game"]);
  assert.notEqual(openRooms[0].name,activeMatches[0].name);

  // P3 previews AFTER host left: no departed host, members 1-to-1 with launch.humans, operator_ai set.
  const p2c0=p2.seq;
  const p3c0=p3.seq;
  srv.execute(p3,'mid_join_preview',{match_id:match.match_id});
  const roomEv=assertEvent(srv.batch(p3,p3c0).events,'mid_join_room');
  assert.equal(roomEv.members.length,roomEv.options.launch.humans.length);
  assert.deepEqual(roomEv.members.map(m=>m.name),roomEv.options.launch.humans.map(h=>h.name));
  assert.equal(roomEv.members.some(m=>m.name==='OrigHost'),false);
  assert.equal(roomEv.options.campaign.operator_ai,'Hard');
  assert.equal(roomEv.options.campaign.playing_sources.some(p=>p.role==='RTS'),false);

  // P3 completes mid_join cleanly, then calls post-load request_snapshot.
  const p3c1=p3.seq;
  srv.execute(p3,'mid_join',{match_id:match.match_id});
  const started=assertEvent(srv.batch(p3,p3c1).events,'mid_join_started');
  assert.equal(started.joined_source,2);

  // Surviving P2 receives snapshot_request as the new donor!
  const p2c1=p2.seq;
  srv.execute(p3,'request_snapshot',{match_id:match.match_id});
  const snapReq=assertEvent(srv.batch(p2,p2c1).events,'snapshot_request');
  assert.equal(snapReq.match_id,match.match_id);
});

test('crew_roles updates open_fps_slots and mid_join_room RTS/AI/FPS display live',()=>{
  const srv=new Lobby(randomBytes(32),'127.0.0.1:5000','local');
  const sign=nickname=>srv.sessions.get(srv.login({nickname,protocol:4},'local').token);
  const {host,match}=startSoloCampaign(srv,'RoleHost','role-camp');
  const p2=sign('RoleP2'), viewer=sign('RoleViewer');

  assert.equal(srv.matches(viewer).matches[0].open_fps_slots,4);

  // Host yields RTS to AI (now occupying 1 FPS seat).
  srv.execute(host,'crew_roles',{
    match_id:match.match_id,frame:15,
    houses:[{house:0,leader_source:0,ai_rts:true,ai_level:0,rts_player:null,fps_players:['RoleHost'],standby_players:[]}],
  });
  assert.equal(srv.matches(viewer).matches[0].open_fps_slots,3);

  const p2c0=p2.seq;
  srv.execute(p2,'mid_join_preview',{match_id:match.match_id});
  const room1=assertEvent(srv.batch(p2,p2c0).events,'mid_join_room');
  assert.equal(room1.options.campaign.operator_ai,'Hard');
  assert.equal(room1.options.campaign.playing_sources.some(x=>x.role==='RTS'),false);
  assert.equal(room1.options.campaign.playing_sources.find(x=>x.player==='RoleHost')?.role,'FPS1');
  assert.equal(room1.options.campaign.playing_sources.find(x=>x.player==='RoleP2')?.role,'FPS2');

  // P2 joins and claims RTS from AI -> staging observer refreshes and shows P2 as RTS.
  srv.execute(p2,'mid_join',{match_id:match.match_id});
  const p3=sign('RoleP3');
  const p3c0=p3.seq;
  srv.execute(p3,'mid_join_preview',{match_id:match.match_id});
  const p3c1=p3.seq;
  srv.execute(p2,'crew_roles',{
    match_id:match.match_id,frame:30,
    houses:[{house:0,leader_source:0,ai_rts:false,ai_level:0,rts_player:'RoleP2',fps_players:['RoleHost'],standby_players:[]}],
  });
  const refreshed=assertEvent(srv.batch(p3,p3c1).events,'mid_join_room');
  assert.equal(refreshed.options.campaign.playing_sources.find(x=>x.player==='RoleP2')?.role,'RTS');
  assert.equal(refreshed.options.campaign.playing_sources.find(x=>x.player==='RoleHost')?.role,'FPS1');
  assert.ok(p3c0>=0);
});

test('skirmish host yield RTS to AI and leave keeps valid coop options and members 1-to-1',()=>{
  const srv=new Lobby(randomBytes(32),'127.0.0.1:5000','local');
  const sign=nickname=>srv.sessions.get(srv.login({nickname,protocol:4},'local').token);
  const host=sign('SkHost'), p2=sign('SkP2'), p3=sign('SkP3'), viewer=sign('SkViewer');
  srv.execute(host,'create',{channel:{name:'sk-room',kind:41,max_users:6,game_flags:0,ex_info:''}});
  const o=JSON.parse(readFileSync(fixture)).rooms.cooperative;
  o.launch.humans=[o.launch.humans[0]];
  o.launch.humans[0].name='SkHost';
  o.launch.humans[0].raw_slot_index=0;
  delete o.launch.humans[0].slot.crew_leader;
  delete o.launch.humans[0].slot.crew_difficulty;
  o.launch.options.host_rules={coop:{crew_leaders:Array(30).fill(0),ai_levels:Array(30).fill(0),ai_rows:0,operator_rows:1,damage_percent:125,armor_percent:20,rof_percent:150,range_percent:200,switch_seconds:5,death_seconds:10}};
  o.launch.options.host_rules.coop.crew_leaders[0]=1;
  o.launch.opponents=[{raw_slot_index:1,difficulty:'Hard',country:8,country_random:false,color_index:1,color_random:false,start_position:'Auto',team:{Team:1}}];
  o.launch.ai_player_count=1;
  o.launch.humans[0].slot.team={Team:0};
  o.launch.pre_fill_house_roster={
    human_nodes:[{priority:o.launch.humans[0].slot.color_index,source_order:0,observer:false}],
    ai_slots:Array.from({length:8},(_,slot_index)=>({slot_index,valid:slot_index===1})),
    fixed_tail:['Neutral','Special'],
  };
  const mapBytes=Buffer.from('[Basic]\nName=Skirmish\n');
  const mapSha=digest(mapBytes);
  o.map_metadata.source_sha256=mapSha;
  o.map_metadata.byte_length=mapBytes.length;
  srv.execute(host,'options',{options:o});
  srv.execute(host,'map_upload',{digest:mapSha,byte_length:mapBytes.length,offset:0,data:mapBytes.toString('base64url')});
  const proof={revision:host.room.revision,version:'local',rules_digest:'rules',
    map_digest:mapSha,effective_map_digest:o.map_metadata.effective_digest,staging_digest:''};
  srv.execute(host,'map_status',{...proof,status:1});
  srv.execute(host,'ready',{...proof,ready:true});
  srv.execute(host,'start',{...proof,users:['SkHost']});
  const match={match_id:host.room.match.id};
  srv.execute(host,'relay_ready',match);
  srv.execute(host,'latency_ready',{...match,pings:[]});

  srv.execute(p2,'mid_join_preview',{match_id:match.match_id});
  srv.execute(p2,'mid_join',{match_id:match.match_id});
  srv.execute(host,'crew_roles',{
    match_id:match.match_id,frame:10,
    houses:[{house:0,leader_source:0,ai_rts:true,ai_level:1,rts_player:null,fps_players:['SkHost','SkP2'],standby_players:[]}],
  });
  srv.execute(host,'finish',{match_id:match.match_id});
  assert.equal(srv.matches(viewer).matches[0].name,"SkP2's_game");

  const p3c0=p3.seq;
  srv.execute(p3,'mid_join_preview',{match_id:match.match_id});
  const ev=assertEvent(srv.batch(p3,p3c0).events,'mid_join_room');
  assert.equal(ev.members.length,ev.options.launch.humans.length);
  assert.equal(ev.members.some(m=>m.name==='SkHost'),false);
  const coop=ev.options.launch.options.host_rules.coop;
  assert.ok(coop.ai_rows>0);
  assert.equal(coop.ai_rows&coop.operator_rows,0);
  assert.ok(coop.ai_levels.every(n=>n>=0&&n<=2));
});

test('last active player finishing closes room when only staging observers remain',()=>{
  const srv=new Lobby(randomBytes(32),'127.0.0.1:5000','local');
  const sign=nickname=>srv.sessions.get(srv.login({nickname,protocol:4},'local').token);
  const {host,match}=startSoloCampaign(srv,'GhostHost','ghost-room');
  const obs=sign('GhostObs'), viewer=sign('GhostViewer');
  srv.execute(obs,'mid_join_preview',{match_id:match.match_id});
  srv.execute(host,'finish',{match_id:match.match_id});
  assert.equal(srv.rooms.size,0);
  assert.equal(srv.matches(viewer).matches.length,0);
  assert.equal(obs.room,null);
});
