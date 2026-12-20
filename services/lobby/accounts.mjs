// Private beta: local username/password identities. Never send mail or
// share a credential with another lobby. Node 24, no external modules.
import { DatabaseSync } from 'node:sqlite';
import { createHash, randomBytes, randomUUID, scrypt, timingSafeEqual } from 'node:crypto';
import { promisify } from 'node:util';
import { isAbsolute } from 'node:path';
import { requireOk as check } from './lobby.mjs';

const derive = promisify(scrypt);
const policy = {N:32768, r:8, p:3, maxmem:40*1024*1024};
const clock = () => Math.floor(Date.now()/1000);
const digest = token => createHash('sha256').update(token).digest();
const sameName = (a,b) => a.toLowerCase()===b.toLowerCase();
const validName = v => typeof v==='string' && /^[a-zA-Z0-9_-]{1,24}$/.test(v);
const isPassword = v => typeof v==='string' && /^[ -~]{8,64}$/.test(v);
const validToken = v => typeof v==='string' && /^[a-zA-Z0-9_-]{43}$/.test(v);
function fields(body,names) {
  check(Object.keys(body).every(k=>names.includes(k)));
}

export class Accounts {
  #db;
  #busy=0;
  #rates=new Map();
  #salt=randomBytes(16);
  constructor(path) {
    if (!path || !isAbsolute(path)) throw new Error('An absolute VERA_ACCOUNT_DB path is required');
    this.#db=new DatabaseSync(path);
    this.#db.exec(`
      PRAGMA foreign_keys=ON;
      PRAGMA synchronous=FULL;
      CREATE TABLE IF NOT EXISTS users (
        id TEXT PRIMARY KEY NOT NULL, name TEXT COLLATE NOCASE UNIQUE NOT NULL,
        salt BLOB NOT NULL, scrypt_v1 BLOB NOT NULL
      ) STRICT;
      CREATE TABLE IF NOT EXISTS admissions (
        owner TEXT PRIMARY KEY NOT NULL REFERENCES users(id) ON DELETE CASCADE,
        generation INTEGER NOT NULL
      ) STRICT;
      CREATE TABLE IF NOT EXISTS remembered (
        fingerprint BLOB PRIMARY KEY NOT NULL, owner TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
        until INTEGER NOT NULL
      ) STRICT;
      CREATE INDEX IF NOT EXISTS remembered_owner ON remembered(owner,until);
    `);
    this.#db.prepare('DELETE FROM remembered WHERE until<=?').run(clock());
  }
  close() { this.#db.close(); }
  // Reserve all persistent principals before publishing the first grant.
  // Guests get a fresh UUID on every login and need no durable record.
  reserve(players) {
    const next=this.#db.prepare(`INSERT INTO admissions VALUES (?,1)
      ON CONFLICT(owner) DO UPDATE SET generation=generation+1 RETURNING generation`);
    this.#db.exec('BEGIN IMMEDIATE');
    try {
      const values=players.map(p=>p.registered?next.get(p.id).generation:p.generation+1);
      this.#db.exec('COMMIT');
      return values;
    } catch(e) {
      this.#db.exec('ROLLBACK');
      throw e;
    }
  }
  #user(name) {
    return this.#db.prepare('SELECT id,name,salt,scrypt_v1 FROM users WHERE name=?').get(name);
  }
  #limit(key,count,seconds) {
    const t=clock();
    if(this.#rates.size>=4096){
      for(const [k,v] of this.#rates)if(v.until<=t)this.#rates.delete(k);
    }
    let row=this.#rates.get(key);
    if(!row || row.until<=t){
      check(row || this.#rates.size<4096,'rate_limited',429);
      this.#rates.set(key,row={count:0,until:t+seconds});
    }
    check(++row.count<=count,'rate_limited',429);
  }
  async #hash(password,salt) {
    check(this.#busy<2,'accounts_unavailable',503);
    this.#busy++;
    try { return await derive(password,salt,32,policy); }
    finally { this.#busy--; }
  }
  async #verify(name,password,ip) {
    check(isPassword(password));
    this.#limit('attempt:'+ip,24,60);
    this.#limit('login:'+name.toLowerCase(),10,60);
    const user=this.#user(name);
    // Run the same slow operation for unknown accounts. Re-read after
    // yielding so deletion and name reuse cannot revive an old identity.
    const hash=await this.#hash(password,user?.salt??this.#salt);
    check(user && timingSafeEqual(hash,user.scrypt_v1)
      && this.#user(name)?.id===user.id,'wrong_password',403);
    return user;
  }
  #remember(id) {
    const token=randomBytes(32).toString('base64url');
    this.#db.prepare('INSERT INTO remembered VALUES (?, ?, ?)').run(digest(token),id,clock()+30*86400);
    this.#db.prepare(`DELETE FROM remembered WHERE rowid IN
      (SELECT rowid FROM remembered WHERE owner=? ORDER BY until DESC,rowid DESC LIMIT -1 OFFSET 5)`).run(id);
    return token;
  }
  async login(lobby,body,build,ip) {
    const {nickname:name,protocol}=body;
    check(protocol===4 && lobby.builds.has(build),'upgrade_required',426);
    check(validName(name));
    let user;
    if(Object.hasOwn(body,'password')){
      fields(body,['nickname','protocol','password','remember']);
      check(!Object.hasOwn(body,'remember') || typeof body.remember==='boolean');
      user=await this.#verify(name,body.password,ip);
      check(this.#user(name)?.id===user.id,'wrong_password',403);
    } else if(Object.hasOwn(body,'sign_in_token')){
      fields(body,['nickname','protocol','sign_in_token']);
      check(validToken(body.sign_in_token));
      this.#limit('token:'+ip,60,60);
      user=this.#db.prepare(`SELECT u.id,u.name FROM users AS u JOIN remembered AS r
        ON r.owner=u.id WHERE u.name=? AND r.fingerprint=? AND r.until>?`)
        .get(name,digest(body.sign_in_token),clock());
      check(user,'wrong_password',403);
    } else {
      fields(body,['nickname','protocol']);
      check(!this.#user(name),'name_claimed',403);
    }
    const result=lobby.login({nickname:user?.name??name,protocol},build,user?.id);
    if(user && body.remember===true) {
      try { result.sign_in_token=this.#remember(user.id); }
      catch { lobby.sessions.delete(result.token);check(false,'accounts_unavailable',503); }
    }
    return result;
  }
  async request(lobby,route,body,ip) {
    const {name,password}=body;
    check(validName(name));
    const occupied=()=>[...lobby.sessions.values()].some(s=>sameName(s.name,name));
    if(route==='register'){
      fields(body,['name','password']);
      check(isPassword(password));
      this.#limit('register:'+ip,6,600);
      check(!this.#user(name) && !occupied(),'name_claimed',403);
      const salt=randomBytes(16);
      const hash=await this.#hash(password,salt);
      check(!occupied(),'name_claimed',403);
      const added=this.#db.prepare(`INSERT INTO users VALUES (?,?,?,?)
        ON CONFLICT(name) DO NOTHING`).run(randomUUID(),name,salt,hash);
      check(added.changes===1,'name_claimed',403);
      return {registered:true,name};
    }
    if(route==='forget'){
      fields(body,['name','sign_in_token']);
      check(validToken(body.sign_in_token));
      this.#limit('forget:'+ip,30,60);
      this.#db.prepare(`DELETE FROM remembered WHERE fingerprint=? AND owner IN
        (SELECT id FROM users WHERE name=?)`).run(digest(body.sign_in_token),name);
      return {};
    }
    if(route==='delete'){
      fields(body,['name','password']);
      const user=await this.#verify(name,password,ip);
      check(!occupied(),'account_in_use',409);
      const deleted=this.#db.prepare('DELETE FROM users WHERE id=?').run(user.id);
      check(deleted.changes===1,'wrong_password',403);
      return {name:user.name};
    }
    check(false,'accounts_unavailable',503);
  }
}
