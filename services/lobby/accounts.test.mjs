import assert from 'node:assert/strict';
import { randomBytes } from 'node:crypto';
import { mkdtempSync, readFileSync, rmdirSync, unlinkSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { Accounts } from './accounts.mjs';
import { Lobby } from './lobby.mjs';

const ip='127.0.0.1';
const secret=()=>randomBytes(20).toString('hex');
function fixture(t) {
  const dir=mkdtempSync(join(tmpdir(),'redshift-accounts-'));
  const path=join(dir,'accounts.sqlite');
  let accounts=new Accounts(path);
  t.after(()=>{
    accounts.close();
    unlinkSync(path);
    rmdirSync(dir);
  });
  const lobby=new Lobby(randomBytes(32),'127.0.0.1:5000','local');
  return {
    register:(name,password)=>accounts.request(lobby,'register',{name,password},ip),
    change:(route,body)=>accounts.request(lobby,route,body,ip),
    login:(nickname,credentials={})=>accounts.login(lobby,{nickname,protocol:4,...credentials},'local',ip),
    reserve:session=>accounts.reserve([lobby.sessions.get(session.token)])[0],
    logout:session=>lobby.sessions.delete(session.token),
    restart(){
      accounts.close();
      accounts=new Accounts(path);
      lobby.sessions.clear();
    },
    has:value=>readFileSync(path).includes(value),
  };
}

test('registered identity survives a restart, protects its name, and can forget this computer',async t=>{
  const f=fixture(t);
  const name='Alice_2', password=secret();
  assert.deepEqual(await f.register(name,password),{registered:true,name});
  await assert.rejects(f.register('ALICE_2',secret()),{code:'name_claimed'});
  await assert.rejects(f.login('alice_2'),{code:'name_claimed'});
  await assert.rejects(f.login(name,{password:secret()}),{code:'wrong_password'});
  const first=await f.login('alice_2',{password,remember:true});
  assert.equal(first.nickname,name);
  assert.equal(f.reserve(first),1);
  assert.equal(first.sign_in_token.length,43);
  assert.notEqual(first.sign_in_token,first.token);
  assert.ok(!f.has(password) && !f.has(first.sign_in_token));
  await assert.rejects(f.login(name,{password}),{code:'name_unavailable'});
  await assert.rejects(f.change('delete',{name,password}),{code:'account_in_use'});
  f.restart();
  await assert.rejects(f.login(name),{code:'name_claimed'});
  const saved={sign_in_token:first.sign_in_token};
  const restored=await f.login(name,saved);
  assert.equal(restored.player_id,first.player_id);
  assert.equal(f.reserve(restored),2);
  f.logout(restored);
  await f.change('forget',{name,...saved});
  await assert.rejects(f.login(name,saved),{code:'wrong_password'});
  const again=await f.login(name,{password,remember:false});
  assert.equal(again.player_id,first.player_id);
  assert.equal(f.reserve(again),3);
  assert.equal(again.sign_in_token,undefined);
  f.logout(again);
  const fresh=await f.login(name,{password,remember:true});
  f.logout(fresh);
  assert.deepEqual(await f.change('delete',{name,password}),{name});
  await f.register(name,secret());
  await assert.rejects(f.login(name,{sign_in_token:fresh.sign_in_token}),{code:'wrong_password'});
});

test('no takeover of an online guest and only one registration can win a race',async t=>{
  const f=fixture(t);
  const guest=await f.login('Player');
  assert.equal(guest.sign_in_token,undefined);
  await assert.rejects(f.register('PLAYER',secret()),{code:'name_claimed'});
  f.logout(guest);
  const results=await Promise.allSettled(['Player','PLAYER'].map(name=>f.register(name,secret())));
  assert.deepEqual(results.map(r=>r.status==='fulfilled'?'ok':r.reason.code).sort(),['name_claimed','ok']);
});

test('limits and invalid input apply before starting a password hash',async t=>{
  const f=fixture(t);
  for(const name of ['','bad name','a'.repeat(25)]){
    await assert.rejects(f.register(name,secret()),{code:'invalid_request'});
  }
  for(const password of ['short','x'.repeat(65),'contains\nnewline',null]){
    await assert.rejects(f.register('User',password),{code:'invalid_request'});
  }
  await assert.rejects(f.login('User',{password:secret(),sign_in_token:secret()}),{code:'invalid_request'});
  const a=f.register('Bob',secret()), b=f.register('Carol',secret());
  await assert.rejects(f.register('Third',secret()),{code:'accounts_unavailable'});
  await Promise.all([a,b]);
  for(let i=0;i<3;i++) await assert.rejects(f.register('Bob',secret()),{code:'name_claimed'});
  await assert.rejects(f.register('NewUser',secret()),{code:'rate_limited'});
});
