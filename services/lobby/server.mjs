import http from 'node:http';
import {readFileSync} from 'node:fs';
import {isIP,isIPv4} from 'node:net';
import {Accounts} from './accounts.mjs';
import {Lobby,requireOk as check} from './lobby.mjs';

// The state directory belongs to the service account. Fail closed if the
// database is absent from configuration or cannot be read.
process.umask(0o077);
const env=process.env;
const hex=readFileSync(env.CREDENTIALS_DIRECTORY+'/relay-ticket-key','utf8').trim();
const [ip,port,...extra]=(env.RELAY_ADDRESS??'').split(':');
if(!/^[\da-f]{64}$/i.test(hex)||!isIPv4(ip)||!/^\d+$/.test(port)||!+port||+port>65535||extra.length||!env.VERA_BUILD)
  throw new Error('Bad lobby configuration');
const accounts=new Accounts(env.VERA_ACCOUNT_DB);
const lobby=new Lobby(Buffer.from(hex,'hex'),env.RELAY_ADDRESS,env.VERA_BUILD,env.VERA_PREVIOUS_BUILD,env.VERA_LEGACY_BUILD,accounts);
// Keep the previously distributed same-version client available in isolated rooms.
if(env.VERA_PREVIOUS_PATCH) lobby.builds.add(env.VERA_PREVIOUS_PATCH);
// Explicit rollout pins keep older releases in their own room pools.
for (const [k, pin] of Object.entries(env)) {
  if (!k.startsWith('VERA_COMPAT_') || !pin) continue;
  if (!/^\d+\.\d+\.\d+:[0-9a-f]{64}$/.test(pin)) throw new Error("Invalid client build pin");
  lobby.builds.add(pin);
}
setInterval(()=>lobby.sweep(),5000).unref();

async function body(req,limit=65536) {
  let n=0;const data=[];
  for await(const chunk of req){n+=chunk.length;check(n<=limit,'too_large',413);data.push(chunk);}
  const value=JSON.parse(Buffer.concat(data).toString('utf8'));
  check(value && typeof value==='object' && !Array.isArray(value));
  return value;
}
const server=http.createServer({requestTimeout:10000,headersTimeout:7000,maxHeaderSize:8192},async(req,res)=>{
  let op='http';
  const send=(status,v)=>{
    res.writeHead(status,{'Content-Type':'application/json','Cache-Control':'no-store'});
    res.end(JSON.stringify(v));
  };
  try{
    const {pathname:path,searchParams:q}=new URL(req.url,'http://localhost');
    const post=req.method==='POST';
    check(post||req.method==='GET');
    if(path==='/healthz')return send(200,{status:'ok'});
    if(path==='/v1/stats')return send(200,{online:lobby.sessions.size,in_game:[...lobby.sessions.values()].filter(s=>s.room?.match).length,open_games:lobby.list(41).channels.length,games_24h:0,games_total:0});
    if(post&&(path==='/v1/sessions'||path.startsWith('/v1/accounts/'))){
      // Only loopback nginx can reach this listener. It overwrites X-Real-IP.
      const peer=req.headers['x-real-ip'];
      const ip=typeof peer==='string'&&isIP(peer)?peer:req.socket.remoteAddress;
      op='login';
      const input=await body(req,2048);
      if(path==='/v1/sessions'){
        return send(200,await accounts.login(lobby,input,req.headers['vera-build'],ip));
      }
      op='account';
      const route=path.slice('/v1/accounts/'.length);
      return send(200,await accounts.request(lobby,route,input,ip));
    }
    const s=lobby.sessions.get(/^Bearer ([A-Za-z0-9_-]{43})$/.exec(req.headers.authorization??'')?.[1]);
    check(s,'unauthorized',401);
    s.seen=Math.floor(Date.now()/1000);
    if(post&&path==='/v1/commands'){
      const b=await body(req);
      if(/^[a-z_]{1,25}$/.test(b.operation))op=b.operation;
      const limit={start:6,renew_relay:8,chat:30,create:10,mid_join:10,mid_join_preview:20}[op];
      if(Number.isInteger(limit)){
        s.rate??=new Map();
        const recent=(s.rate.get(op)??[]).filter(t=>t>s.seen-60);
        check(recent.length<limit,'rate_limited',429);
        s.rate.set(op,[...recent,s.seen]);
      }
      const batch=lobby.command(s,b);
      if(['create','join','mid_join_preview','mid_join','start','relay_ready','latency_ready','finish','renew_relay','leave'].includes(op))
        console.info(op,s.room?.match?.stage??'idle',s.room?.players.size??0);
      return send(200,batch);
    }
    if(!post){
      if(path==='/v1/channels')return send(200,lobby.list(Number(q.get('kind')),s));
      if(path==='/v1/events')return send(200,lobby.batch(s,Number(q.get('after'))));
      if(path==='/v1/matches')return send(200,lobby.matches(s));
      const m=/^\/v1\/maps\/([a-f0-9]{64})$/.exec(path);
      if(m)return send(200,lobby.map(s,m[1],Number(q.get('offset'))));
      const snap=/^\/v1\/snapshots\/([a-f0-9]{64})$/.exec(path);
      if(snap)return send(200,lobby.snapshot(s,snap[1],q.get('match_id'),Number(q.get('offset'))));
    }
    return send(404,{error:{code:'not_found',message:'Not available in this playtest.'}});
  }catch(e){
    const status=Number.isInteger(e.status)?e.status:400;
    const code=e.status?e.code:'invalid_request';
    console.warn('rejected',op,status,code);
    // Allow the client to translate these codes. Never echo request fields
    // or a database error in the response or service journal.
    send(status,{error:{code}});
  }
});
server.listen(8787,'127.0.0.1');
