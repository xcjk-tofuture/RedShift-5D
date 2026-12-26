//! Live 100% headless 3-peer E2E test against a real VERA lobby + UDP relay.
//!
//! Run explicitly with:
//! `VERA_E2E_BUILD="1.0.4:<hash>" cargo test -p redshift-5d --lib --features test-focus,tests-app -- live_3peer_mid_join_snapshot_e2e_against_server --ignored --nocapture`

use std::net::{Ipv4Addr, SocketAddrV4};
use std::time::{Duration, Instant};

use base64::Engine;
use serde_json::{Value, json};

use crate::net::live_commands::{LiveCommandMode, LiveCommandSession, StartupAgreement};
use crate::net::mid_join_snapshot::{decode_compressed, encode_compressed};
use crate::net::reliable::{LanConnectionConfig, LanConnections, RetryTiming};
use crate::net::udp::{LanUdpTransport, MidJoinCertificate, OrderingCertificate, UdpBindConfig};
use crate::sim::command::{FpsInput, MidJoinRecord};
use crate::sim::control_authority::{ControlGrant, ControlGrantLevel};
use crate::sim::house_state::HouseState;
use crate::sim::scenario_session::ScenarioGameMode;
use crate::sim::snapshot::mid_join_snapshot::MidJoinLocalIdentity;
use crate::sim::world::{NetworkQueueContext, NetworkQueuePass, Simulation};

const CHUNK_BYTES: usize = 32768;

struct HttpClient {
    agent: ureq::Agent,
    base: String,
    build: String,
    token: Option<String>,
    cursor: u64,
    next_id: u64,
    name: String,
    match_id: Option<String>,
}

impl HttpClient {
    fn login(base: &str, build: &str, nickname: &str) -> Self {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .https_only(base.starts_with("https://"))
            .max_redirects(0)
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(12)))
            .build()
            .into();
        let mut me = Self {
            agent,
            base: base.trim_end_matches('/').to_owned(),
            build: build.to_owned(),
            token: None,
            cursor: 0,
            next_id: 0,
            name: nickname.to_owned(),
            match_id: None,
        };
        let body = json!({"nickname": nickname, "protocol": 4});
        let resp = me.post("/v1/sessions", &body);
        me.token = Some(resp["token"].as_str().expect("session token").to_owned());
        me
    }

    fn post(&self, path: &str, body: &Value) -> Value {
        let mut req = self
            .agent
            .post(&format!("{}{path}", self.base))
            .header("Vera-Build", &self.build)
            .header("Content-Type", "application/json");
        if let Some(tok) = &self.token {
            req = req.header("Authorization", format!("Bearer {tok}"));
        }
        let resp = req
            .send(body.to_string().as_bytes())
            .unwrap_or_else(|e| panic!("POST {path} failed: {e}"));
        let status = resp.status().as_u16();
        let text = resp.into_body().read_to_string().expect("read body");
        assert!(status == 200, "POST {path} HTTP {status}: {text}");
        serde_json::from_str(&text).expect("parse json")
    }

    fn get(&self, path: &str) -> Value {
        let tok = self.token.as_ref().expect("logged in");
        let resp = self
            .agent
            .get(&format!("{}{path}", self.base))
            .header("Vera-Build", &self.build)
            .header("Authorization", format!("Bearer {tok}"))
            .call()
            .unwrap_or_else(|e| panic!("GET {path} failed: {e}"));
        let status = resp.status().as_u16();
        let text = resp.into_body().read_to_string().expect("read body");
        assert!(status == 200, "GET {path} HTTP {status}: {text}");
        serde_json::from_str(&text).expect("parse json")
    }

    fn cmd(&mut self, operation: &str, payload: Value) -> Vec<Value> {
        self.next_id += 1;
        let body = json!({
            "operation": operation,
            "payload": payload,
            "after": self.cursor,
            "request_id": format!("e2e-{}", self.next_id),
        });
        let out = self.post("/v1/commands", &body);
        if let Some(c) = out["cursor"].as_u64() {
            self.cursor = c;
        }
        out["events"].as_array().cloned().unwrap_or_default()
    }

    fn poll(&mut self) -> Vec<Value> {
        let out = self.get(&format!("/v1/events?after={}", self.cursor));
        if let Some(c) = out["cursor"].as_u64() {
            self.cursor = c;
        }
        out["events"].as_array().cloned().unwrap_or_default()
    }

    fn upload_snapshot(&mut self, match_id: &str, request_id: &str, frame: u32, compressed: &[u8]) -> String {
        let digest = crate::util::sha256::sha256_hex(compressed);
        let total = compressed.len();
        let mut offset = 0usize;
        while offset < total {
            let end = (offset + CHUNK_BYTES).min(total);
            let data = base64::engine::general_purpose::URL_SAFE_NO_PAD
                .encode(&compressed[offset..end]);
            self.cmd(
                "snapshot_upload",
                json!({
                    "match_id": match_id,
                    "request_id": request_id,
                    "digest": digest,
                    "frame": frame,
                    "byte_length": total,
                    "offset": offset,
                    "data": data,
                }),
            );
            offset = end;
        }
        digest
    }

    fn download_snapshot(&self, match_id: &str, digest: &str, byte_length: usize) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(byte_length);
        let mut offset = 0usize;
        while offset < byte_length {
            let out = self.get(&format!(
                "/v1/snapshots/{digest}?match_id={match_id}&offset={offset}"
            ));
            let chunk = base64::engine::general_purpose::URL_SAFE_NO_PAD
                .decode(out["data"].as_str().expect("chunk data"))
                .expect("decode chunk");
            offset += chunk.len();
            bytes.extend_from_slice(&chunk);
            if out["complete"].as_bool() == Some(true) {
                break;
            }
        }
        assert_eq!(bytes.len(), byte_length, "snapshot length mismatch");
        assert_eq!(
            crate::util::sha256::sha256_hex(&bytes),
            digest,
            "snapshot sha256 mismatch"
        );
        bytes
    }

    fn cleanup(&mut self) {
        if let Some(mid) = self.match_id.take() {
            let _ = self.agent.post(&format!("{}/v1/commands", self.base))
                .header("Vera-Build", &self.build)
                .header("Content-Type", "application/json")
                .header("Authorization", format!("Bearer {}", self.token.as_deref().unwrap_or("")))
                .send(json!({"operation":"finish","payload":{"match_id":mid},"after":self.cursor,"request_id":"cleanup-fin"}).to_string().as_bytes());
        }
        if let Some(tok) = self.token.take() {
            let _ = self.agent.post(&format!("{}/v1/commands", self.base))
                .header("Vera-Build", &self.build)
                .header("Content-Type", "application/json")
                .header("Authorization", format!("Bearer {tok}"))
                .send(json!({"operation":"logout","payload":{},"after":self.cursor,"request_id":"cleanup-out"}).to_string().as_bytes());
        }
    }
}

impl Drop for HttpClient {
    fn drop(&mut self) {
        self.cleanup();
    }
}

fn find_event<'a>(events: &'a [Value], kind: &str) -> Option<&'a Value> {
    events
        .iter()
        .find(|e| e["kind"].as_str() == Some(kind))
        .map(|e| &e["payload"])
}

fn wall_bucket() -> u32 {
    crate::app::match_runtime::frame_pacer::wall_clock_bucket()
}

fn open_relay_transport(
    relay_grant: &Value,
    match_id: &str,
    player_id: &str,
    mid_join_cert_b64: Option<&str>,
) -> (LanUdpTransport, OrderingCertificate) {
    let addr: SocketAddrV4 = relay_grant["address"].as_str().unwrap().parse().unwrap();
    let ticket = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(relay_grant["ticket"].as_str().unwrap())
        .unwrap();
    let key: [u8; 32] = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(relay_grant["packet_key"].as_str().unwrap())
        .unwrap()
        .try_into()
        .unwrap();
    let payload_key: [u8; 32] = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(relay_grant["payload_key"].as_str().unwrap())
        .unwrap()
        .try_into()
        .unwrap();
    let cert_bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(relay_grant["ordering_certificate"].as_str().unwrap())
        .unwrap();
    let parsed_cert = OrderingCertificate::parse(&cert_bytes).expect("parse VO cert");
    assert!(!match_id.is_empty() && !player_id.is_empty());

    let mut connections = LanConnections::new(
        LanConnectionConfig {
            max_peers: crate::skirmish_launch::NETWORK_PLAYER_SLOT_COUNT - 1,
            ..Default::default()
        },
        RetryTiming {
            retry_delta: 15,
            max_retries: u32::MAX,
            timeout: 600,
        },
    );
    if mid_join_cert_b64.is_some() {
        connections
            .add_peer(0, crate::net::udp::relay_peer_endpoint(0).unwrap())
            .expect("register host peer for mid-join");
    }
    let any = SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0);
    let mut transport = LanUdpTransport::bind(
        UdpBindConfig {
            primary: any,
            alternate: any,
        },
        connections,
    )
    .expect("bind udp");
    transport
        .enable_relay(addr, &ticket, key, payload_key)
        .expect("enable relay");
    transport
        .set_ordering_certificate(cert_bytes)
        .expect("set ordering cert");
    if let Some(mj) = mid_join_cert_b64 {
        let mj_bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(mj)
            .unwrap();
        let _ = MidJoinCertificate::parse(&mj_bytes).expect("parse VMJ1 cert");
        transport
            .set_mid_join_certificate(mj_bytes)
            .expect("set mid_join cert");
    }
    let deadline = Instant::now() + Duration::from_secs(15);
    while !transport.relay_ready() {
        assert!(Instant::now() < deadline, "relay admission timed out");
        transport.service(wall_bucket());
        std::thread::sleep(Duration::from_millis(15));
    }
    (transport, parsed_cert)
}

fn build_e2e_world() -> (
    Simulation,
    crate::rules::ruleset::RuleSet,
    crate::rules::overlay_types::OverlayTypeRegistry,
    crate::sim::intern::InternedId,
    u64,
    u64,
) {
    let rules = crate::rules::ruleset::RuleSet::from_ini(&crate::rules::ini_parser::IniFile::from_str(
        "[General]\n\
         [Countries]\n0=Americans\n1=Russians\n\
         [VehicleTypes]\n0=MTNK\n1=FV\n\
         [MTNK]\nStrength=300\nSpeed=5\nROT=6\nTurret=yes\nSpeedType=Track\nMovementZone=Normal\nLocomotor={4A582741-9839-11d1-B709-00A024DDAFD1}\n\
         [FV]\nStrength=200\nSpeed=8\nROT=6\nTurret=yes\nSpeedType=Wheel\nMovementZone=Normal\nLocomotor={4A582741-9839-11d1-B709-00A024DDAFD1}\n",
    ))
    .expect("parse e2e rules");
    let registry = rules.overlay_registry().clone();
    let mut host = Simulation::with_seed(42);
    let owner = host.intern("Americans");
    let enemy = host.intern("Russians");
    host.register_house(HouseState::new(owner, 0, None, true, 0, 10_000));
    host.register_house(HouseState::new(enemy, 1, None, false, 0, 10_000));
    host.session_mut_for_test().set_game_mode(ScenarioGameMode::Wol);
    host.session_mut_for_test().game_options_mut_for_test().short_game = false;
    host.session_mut_for_test().set_current_house_for_test(Some(owner));
    host.session_mut_for_test()
        .install_shared_house_sources_for_test(vec![0], Some(0));
    host.session_mut_for_test().install_network_timing(10);
    host.session_mut_for_test().install_network_command_timing(
        0,
        std::num::NonZeroU8::new(1).unwrap(),
        [0],
    );
    host.install_control_grants(vec![ControlGrant {
        source: 0,
        house: 1,
        level: ControlGrantLevel::UnitsOnly,
    }])
    .expect("campaign grants");
    let tank_a = host.spawn_object("MTNK", owner, 12, 12, 0, &rules).unwrap();
    let tank_b = host.spawn_object("FV", owner, 16, 12, 0, &rules).unwrap();
    let _enemy_tank = host.spawn_object("MTNK", enemy, 24, 24, 0, &rules).unwrap();
    (host, rules, registry, owner, tank_a, tank_b)
}

struct E2eNetworkBoundary<'a> {
    live: &'a mut LiveCommandSession,
    now: u32,
}

impl crate::sim::world::NetworkCommandBoundary for E2eNetworkBoundary<'_> {
    fn exchange_commands(
        &mut self,
        context: NetworkQueueContext,
        queues: &mut crate::sim::world::NetworkCommandQueues<'_>,
    ) -> Result<Option<NetworkQueuePass>, crate::sim::world::NetworkCommandError> {
        self.live
            .poll(queues, context, 10, self.now, self.now.wrapping_shl(4), 0)
            .map(Some)
            .map_err(|e| crate::sim::world::NetworkCommandError::Unavailable(e.to_string()))
    }

    fn record_frame_checksum(&mut self, _frame: u32, _checksum: u32) {}

    fn compare_frame_info(
        &self,
        _record: &crate::sim::command::CommandRecord,
        _current_frame: i32,
    ) -> Result<bool, crate::sim::world::NetworkCommandError> {
        Ok(true)
    }
}

fn step_peer_live(
    sim: &mut Simulation,
    live: &mut LiveCommandSession,
    rules: &crate::rules::ruleset::RuleSet,
) -> bool {
    let now = wall_bucket();
    live.service_transport(now);
    let mut boundary = E2eNetworkBoundary { live, now };
    let mut effects =
        crate::sim::world::FrameEffects::empty().with_network_commands(&mut boundary);
    let out = if sim.pending_network_wait() {
        sim.resume_network_wait(rules, &mut effects)
    } else {
        sim.advance_app_frame(
            &[],
            rules,
            15,
            crate::sim::world::TickLane::Ordinary,
            &mut effects,
        )
    }
    .expect("step_peer_live");
    !out.network_waiting
}

#[test]
#[ignore]
fn live_3peer_mid_join_snapshot_e2e_against_server() {
    let build = std::env::var("VERA_E2E_BUILD").expect("VERA_E2E_BUILD required");
    let lobby = std::env::var("VERA_E2E_LOBBY")
        .unwrap_or_else(|_| "https://47.108.255.31".to_owned());
    let fixture_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/lobby/options.json");
    let fixture: Value = serde_json::from_str(
        &std::fs::read_to_string(&fixture_path).expect("read lobby fixture"),
    )
    .expect("parse fixture");

    let suffix = format!("{:08x}", wall_bucket());
    let host_name = format!("E2H_{suffix}");
    let p2_name = format!("E22_{suffix}");
    let p3_name = format!("E23_{suffix}");
    let p4_name = format!("E24_{suffix}");
    let room_name = format!("E2R_{suffix}");
    let room_key = format!("k{suffix}");

    let mut host = HttpClient::login(&lobby, &build, &host_name);
    let mut p2 = HttpClient::login(&lobby, &build, &p2_name);
    let mut p3 = HttpClient::login(&lobby, &build, &p3_name);
    let mut p4 = HttpClient::login(&lobby, &build, &p4_name);
    let host_id = host.name.clone();

    host.cmd(
        "create",
        json!({"channel":{"kind":41,"name":room_name,"max_users":5,"game_flags":8192,"ex_info":""},"key":room_key}),
    );

    let mut opts = fixture["rooms"]["cooperative"].clone();
    let map_sha = crate::util::sha256::sha256_hex(b"e2e-campaign-map-placeholder");
    {
        let l = opts["launch"].as_object_mut().unwrap();
        let mut h0 = l["humans"][0].clone();
        h0["name"] = json!(host_name);
        h0["raw_slot_index"] = json!(0);
        h0["slot"].as_object_mut().unwrap().remove("crew_leader");
        h0["slot"].as_object_mut().unwrap().remove("crew_difficulty");
        l["humans"] = json!([h0]);
        l["options"].as_object_mut().unwrap().remove("host_rules");
        l["ai_player_count"] = json!(0);
        l["opponents"] = json!([]);
        l["selected_map_file"] = json!("ALL01UMD.MAP");
        let md = opts["map_metadata"].as_object_mut().unwrap();
        md["player_capacity"] = json!(5);
        md["source_sha256"] = json!(map_sha);
        md["byte_length"] = json!(1024);
        let eff = md["effective_digest"].as_str().unwrap().to_owned();
        opts["observer_row"] = Value::Null;
        opts["cooperative_campaign"] = Value::Null;
        opts["campaign"] = json!({
            "series": "RS5D_YR_ALL",
            "stage": "ALL01UMD",
            "player_limit": 5,
            "manifest_sha256": "1".repeat(64),
            "map_sha256": map_sha,
            "effective_map_digest": eff,
            "difficulty": 1,
            "attempt": 1,
            "carry_over": {"globals": null, "countdown_frames": null, "map_stage": null, "houses": []},
            "playing_sources": [{"player": host_name, "role": "RTS"}],
        });
    }
    let opt_evs = host.cmd("options", json!({"options": opts}));
    let revision = find_event(&opt_evs, "options").unwrap()["revision"].as_u64().unwrap();
    let eff = opts["map_metadata"]["effective_digest"].as_str().unwrap().to_owned();
    let proof = json!({
        "revision": revision,
        "version": build,
        "rules_digest": "e2e-rules",
        "map_digest": map_sha,
        "effective_map_digest": eff,
        "staging_digest": "",
    });
    host.cmd("map_status", json!({"revision":revision,"version":build,"rules_digest":"e2e-rules","map_digest":map_sha,"effective_map_digest":eff,"staging_digest":"","status":1}));
    host.cmd("ready", json!({"revision":revision,"version":build,"rules_digest":"e2e-rules","map_digest":map_sha,"effective_map_digest":eff,"staging_digest":"","ready":true}));
    let mut start_payload = proof.clone();
    start_payload["users"] = json!([host_name]);
    let start_evs = host.cmd("start", start_payload);
    let game_started = find_event(&start_evs, "game_started").expect("game_started").clone();
    let match_id = game_started["match_id"].as_str().unwrap().to_owned();
    host.match_id = Some(match_id.clone());

    let (host_transport, host_cert) = open_relay_transport(&game_started["relay"], &match_id, &host_id, None);
    let _ = host.cmd("relay_ready", json!({"match_id": match_id}));
    let lat_evs = host.cmd("latency_ready", json!({"match_id": match_id, "pings": []}));
    assert!(find_event(&lat_evs, "timing_confirmed").is_some(), "missing timing_confirmed");

    let (mut host_sim, rules, _registry, owner, tank_a, tank_b) = build_e2e_world();
    let seed = game_started["seed"].as_u64().unwrap() as u32;
    let frame_rate = std::num::NonZeroU32::new(1).unwrap();
    let agreement = StartupAgreement::new(
        [(0u8, 0i8)],
        [0u8],
        seed,
        10,
        host_cert.tick_hz,
        frame_rate,
        host_sim.state_hash(),
        0,
        &build,
        "e2e-rules",
    )
    .expect("startup agreement");
    let mut host_live = LiveCommandSession::new(
        agreement.clone(),
        host_transport,
        0,
        seed,
        frame_rate,
        LiveCommandMode::Wol,
        Some(host_cert),
    )
    .expect("host live session");

    // 1) Host plays 180 real ticks over live UDP 47.108.255.31:5000.
    let t_start = Instant::now();
    let deadline = Instant::now() + Duration::from_secs(30);
    while host_sim.session().binary_frame() <= 180 {
        assert!(Instant::now() < deadline, "host timed out at frame {}", host_sim.session().binary_frame());
        if !step_peer_live(&mut host_sim, &mut host_live, &rules) {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    println!("[E2E] Host reached frame {} in {} ms", host_sim.session().binary_frame(), t_start.elapsed().as_millis());

    // 1b) Host yields RTS to AI over live UDP and reports live crew_roles to lobby.
    let yield_rec = host_sim
        .encode_crew_role_swap_record(crate::sim::command::CrewRoleSwapAction::YieldRtsToAi)
        .expect("host encode YieldRtsToAi");
    assert!(host_sim.issue_local_command(crate::sim::command::CommandEnvelope::synchronized(
        yield_rec,
        host_sim.session().tick(),
    )));
    let yield_deadline = Instant::now() + Duration::from_secs(15);
    while host_sim.local_crew_role_summary().is_some_and(|s| !s.rts_is_ai) {
        assert!(Instant::now() < yield_deadline, "YieldRtsToAi timed out");
        if !step_peer_live(&mut host_sim, &mut host_live, &rules) {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    let crew_report = host_sim.live_crew_houses_report();
    assert!(crew_report.iter().any(|h| h.ai_rts), "host crew report must show ai_rts=true");
    let _ = host.cmd(
        "crew_roles",
        json!({
            "match_id": match_id,
            "frame": host_sim.session().binary_frame().saturating_sub(1),
            "houses": crew_report.iter().map(|h| json!({
                "house": h.house_index,
                "leader_source": h.leader_source,
                "ai_rts": h.ai_rts,
                "ai_level": h.ai_level,
                "rts_player": h.rts_source.map(|_| host_name.clone()),
                "fps_players": h.fps_sources.iter().map(|_| host_name.clone()).collect::<Vec<_>>(),
                "standby_players": h.standby_sources.iter().map(|_| host_name.clone()).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
        }),
    );

    // 2) P2 calls mid_join_preview -> verifies AI RTS & 3/4 open FPS, and NO premature snapshot_request.
    let p2_prev_evs = p2.cmd("mid_join_preview", json!({"match_id": match_id, "key": room_key}));
    let p2_room = find_event(&p2_prev_evs, "mid_join_room").expect("p2 mid_join_room").clone();
    assert_eq!(p2_room["options"]["campaign"]["operator_ai"].as_str(), Some("Hard"), "yielded RTS must show operator_ai=Hard");
    assert_eq!(p2_room["houses"][0]["open_fps"].as_u64(), Some(3), "yielded host occupies 1 FPS seat -> 3 open");
    assert!(!p2_room["options"]["campaign"]["playing_sources"].as_array().unwrap().iter().any(|p| p["role"] == "RTS"));
    assert_eq!(p2_room["members"].as_array().unwrap().len(), p2_room["options"]["launch"]["humans"].as_array().unwrap().len());
    assert!(
        find_event(&host.poll(), "snapshot_request").is_none(),
        "mid_join_preview must NOT prematurely trigger snapshot_request before joiner loads map"
    );

    // 3) P2 joins match, finishes loading, then sends post-load `request_snapshot` -> Host uploads fresh snapshot!
    let p2_join_evs = p2.cmd("mid_join", json!({"match_id": match_id, "key": room_key}));
    let p2_started = find_event(&p2_join_evs, "mid_join_started").expect("p2 mid_join_started").clone();
    p2.match_id = Some(match_id.clone());
    assert!(
        find_event(&host.poll(), "snapshot_request").is_none(),
        "mid_join must NOT prematurely trigger snapshot_request before post-load request_snapshot"
    );
    let _ = p2.cmd("request_snapshot", json!({"match_id": match_id}));
    let snap_req = find_event(&host.poll(), "snapshot_request").expect("host must receive snapshot_request after post-load request_snapshot").clone();
    let req_id = snap_req["request_id"].as_str().unwrap().to_owned();
    let cp = host_live.last_dispatched_checkpoint().expect("host checkpoint").clone();
    let snap_frame = cp.committed_frame;
    let compressed = encode_compressed(&host_sim, &cp).expect("encode live snapshot");
    let up_t0 = Instant::now();
    let digest = host.upload_snapshot(&match_id, &req_id, snap_frame, &compressed);
    println!(
        "[E2E] Host uploaded fresh post-load snapshot frame={snap_frame}, bytes={} (sha256={}) in {} ms",
        compressed.len(),
        &digest[..12],
        up_t0.elapsed().as_millis()
    );

    let p2_evs = p2.poll();
    let avail = find_event(&p2_evs, "snapshot_available").expect("p2 must receive snapshot_available").clone();
    assert_eq!(avail["digest"].as_str().unwrap(), digest);
    let dl_t0 = Instant::now();
    let dl_bytes = p2.download_snapshot(&match_id, &digest, compressed.len());
    println!("[E2E] P2 downloaded snapshot in {} ms", dl_t0.elapsed().as_millis());
    let p2_src = p2_started["joined_source"].as_u64().unwrap() as u8;
    let p2_sender = MidJoinRecord::sim_sender_for_relay_source(p2_src).unwrap();
    let (p2_transport, p2_cert) = open_relay_transport(
        &p2_started["relay"],
        &match_id,
        &p2_name,
        p2_started["relay"]["mid_join_certificate"].as_str(),
    );
    let mut p2_live = LiveCommandSession::new(
        agreement.clone(),
        p2_transport,
        p2_src as i8,
        seed,
        frame_rate,
        LiveCommandMode::Wol,
        Some(p2_cert),
    )
    .expect("p2 live session");
    let pkg = decode_compressed(&dl_bytes).expect("decode snapshot for p2");
    let (mut p2_sim, _) = pkg
        .world
        .restore_for_mid_join(
            &rules,
            host_sim.resolved_terrain().cloned(),
            host_sim.terrain_speed_config().clone(),
            MidJoinLocalIdentity {
                local_sim_sender: p2_sender,
                target_house_index: 0,
                fallback_followed_house: Some("Americans".to_owned()),
            },
        )
        .expect("restore p2 snapshot");
    p2_live.restore_from_checkpoint(pkg.sequenced).expect("restore p2 checkpoint");
    assert_eq!(p2_sim.session().binary_frame(), snap_frame + 1);
    println!("[E2E] P2 restored straight to frame {}", p2_sim.session().binary_frame());

    // 4) Sync Host + P2 over live UDP until P2 joins, possesses tank_a, and moves.
    let p2_tail_start = p2_sim.session().binary_frame();
    let mut p2_caught_up_frame: Option<u32> = None;
    let phase1_target = host_sim.session().binary_frame() + 45;
    let mut p2_sent_possess = false;
    let mut p2_sent_move = false;
    let mut host_joined_notices = Vec::new();
    let p1_deadline = Instant::now() + Duration::from_secs(30);
    while host_sim.session().binary_frame() < phase1_target
        || p2_sim.session().binary_frame() < phase1_target
    {
        assert!(Instant::now() < p1_deadline, "phase1 sync timed out: H={}, P2={}", host_sim.session().binary_frame(), p2_sim.session().binary_frame());
        if host_sim.session().binary_frame() < phase1_target {
            step_peer_live(&mut host_sim, &mut host_live, &rules);
            host_joined_notices.extend(host_sim.take_mid_join_notices());
        }
        if p2_sim.session().binary_frame() < phase1_target {
            let p2_done = step_peer_live(&mut p2_sim, &mut p2_live, &rules);
            if p2_caught_up_frame.is_none() && !p2_live.restoring_match() {
                p2_caught_up_frame = Some(p2_sim.session().binary_frame());
            }
            if p2_done && !p2_sent_possess && p2_sim.network_local_fps_source() == Some(p2_sender) && !p2_live.restoring_match() {
                let rec = p2_sim.encode_fps_possess_record(owner, Some(tank_a)).unwrap();
                assert!(p2_sim.issue_local_command(crate::sim::command::CommandEnvelope::synchronized(rec, p2_sim.session().tick())));
                p2_sent_possess = true;
            } else if p2_done && p2_sent_possess && !p2_sent_move {
                if let Some(mv) = p2_sim.encode_fps_input_record(owner, tank_a, FpsInput::Move { x: 1.0, z: 0.0, facing: 0 }) {
                    assert!(p2_sim.issue_local_command(crate::sim::command::CommandEnvelope::synchronized(mv, p2_sim.session().tick())));
                    p2_sent_move = true;
                }
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let p2_tail = p2_caught_up_frame.expect("p2 caught up") - p2_tail_start;
    assert!(p2_tail < 60, "p2 replayed too many tail frames: {p2_tail}");
    assert!(p2_sent_move, "expected P2 committed FPS move");
    assert!(host_joined_notices.contains(&p2_sender), "host missing join notice for P2 ({p2_sender}): {host_joined_notices:?}");
    assert_eq!(host_sim.state_hash(), p2_sim.state_hash(), "Host vs P2 state_hash mismatch at frame {phase1_target}");

    // 5) Host EXITS the match while P2 stays alive, and immediately creates a new room with the original room_name!
    let host_exit = host_sim.encode_exit_record(owner).expect("host exit record");
    assert!(host_sim.issue_local_command(crate::sim::command::CommandEnvelope::synchronized(
        host_exit,
        host_sim.session().tick(),
    )));
    let mut p2_saw_host_leave = false;
    let host_dep_deadline = Instant::now() + Duration::from_secs(15);
    while !p2_saw_host_leave && Instant::now() < host_dep_deadline {
        if !host_sim.quit_requested() {
            step_peer_live(&mut host_sim, &mut host_live, &rules);
        }
        step_peer_live(&mut p2_sim, &mut p2_live, &rules);
        if p2_sim.take_departed_senders().contains(&0) {
            p2_saw_host_leave = true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(p2_saw_host_leave, "P2 did not observe Host departure");
    let _ = host.cmd("finish", json!({"match_id": match_id}));
    host.match_id = None;
    let _ = host.cmd(
        "create",
        json!({"channel":{"kind":41,"name":room_name,"max_users":5,"game_flags":8192,"ex_info":""},"key":room_key}),
    );

    // Confirm lobby renamed P2's ongoing match so there is NO duplicate room name!
    let p3_matches = p3.get("/v1/matches");
    let m_entry = p3_matches["matches"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["match_id"].as_str() == Some(match_id.as_str()))
        .expect("ongoing match must still be listed after host leaves");
    assert_ne!(
        m_entry["name"].as_str(),
        Some(room_name.as_str()),
        "ongoing match must be renamed after host creates a new room with the original name"
    );
    println!("[E2E] After host left, match renamed to {:?}", m_entry["name"]);

    // 6) P3 previews & joins AFTER Host left -> post-load `request_snapshot` triggers P2 as donor!
    let p3_prev_evs = p3.cmd("mid_join_preview", json!({"match_id": match_id, "key": room_key}));
    let p3_room = find_event(&p3_prev_evs, "mid_join_room").expect("p3 mid_join_room after host left").clone();
    assert_eq!(p3_room["options"]["campaign"]["operator_ai"].as_str(), Some("Hard"));
    assert_eq!(p3_room["members"].as_array().unwrap().len(), p3_room["options"]["launch"]["humans"].as_array().unwrap().len());
    assert!(!p3_room["members"].as_array().unwrap().iter().any(|m| m["name"] == host_name), "departed host must not appear in mid_join_room members");

    let p3_join_evs = p3.cmd("mid_join", json!({"match_id": match_id, "key": room_key}));
    let p3_started = find_event(&p3_join_evs, "mid_join_started").expect("p3 mid_join_started").clone();
    p3.match_id = Some(match_id.clone());

    // Simulate P3 loading map/3D assets for 2.2s while P2 keeps playing live ticks over UDP!
    let load_end = Instant::now() + Duration::from_millis(2200);
    while Instant::now() < load_end {
        step_peer_live(&mut p2_sim, &mut p2_live, &rules);
        std::thread::sleep(Duration::from_millis(10));
    }
    let _ = p3.cmd("request_snapshot", json!({"match_id": match_id}));
    let p2_poll = p2.poll();
    let req2 = find_event(&p2_poll, "snapshot_request")
        .expect("P2 must receive snapshot_request as new donor after 2s TTL + host departure");
    let req2_id = req2["request_id"].as_str().unwrap().to_owned();
    let cp2 = p2_live.last_dispatched_checkpoint().expect("p2 checkpoint").clone();
    let c2 = encode_compressed(&p2_sim, &cp2).expect("encode p2 snapshot");
    let p3_digest = p2.upload_snapshot(&match_id, &req2_id, cp2.committed_frame, &c2);
    println!("[E2E] P2 acted as snapshot donor after host left (frame={}, {} bytes)", cp2.committed_frame, c2.len());
    let p3_avail = find_event(&p3.poll(), "snapshot_available").expect("p3 snapshot_available").clone();
    assert_eq!(p3_avail["digest"].as_str().unwrap(), p3_digest);
    let p3_dl = p3.download_snapshot(&match_id, &p3_digest, c2.len());
    let p3_src = p3_started["joined_source"].as_u64().unwrap() as u8;
    let p3_sender = MidJoinRecord::sim_sender_for_relay_source(p3_src).unwrap();
    let (p3_transport, p3_cert) = open_relay_transport(
        &p3_started["relay"],
        &match_id,
        &p3_name,
        p3_started["relay"]["mid_join_certificate"].as_str(),
    );
    let mut p3_live = LiveCommandSession::new(
        agreement.clone(),
        p3_transport,
        p3_src as i8,
        seed,
        frame_rate,
        LiveCommandMode::Wol,
        Some(p3_cert),
    )
    .expect("p3 live session");
    let pkg3 = decode_compressed(&p3_dl).expect("decode snapshot for p3");
    let (mut p3_sim, _) = pkg3
        .world
        .restore_for_mid_join(
            &rules,
            p2_sim.resolved_terrain().cloned(),
            p2_sim.terrain_speed_config().clone(),
            MidJoinLocalIdentity {
                local_sim_sender: p3_sender,
                target_house_index: 0,
                fallback_followed_house: Some("Americans".to_owned()),
            },
        )
        .expect("restore p3 snapshot");
    p3_live.restore_from_checkpoint(pkg3.sequenced).expect("restore p3 checkpoint");

    let p3_tail_start = p3_sim.session().binary_frame();
    let mut p3_caught_up_frame: Option<u32> = None;
    let mut target_frame = p2_sim.session().binary_frame() + 60;
    let mut p3_sent_possess = false;
    let mut p3_sent_move = false;
    let mut p2_joined_notices = Vec::new();
    let run_deadline = Instant::now() + Duration::from_secs(45);
    while p2_sim.session().binary_frame() < target_frame
        || p3_sim.session().binary_frame() < target_frame
        || p3_live.restoring_match()
        || !p3_sent_move
    {
        if (p3_live.restoring_match() || !p3_sent_move)
            && p2_sim.session().binary_frame() >= target_frame
        {
            target_frame = p2_sim.session().binary_frame() + 20;
        }
        assert!(
            Instant::now() < run_deadline,
            "post-host-leave sync timed out: P2={}, P3={}, restoring={}, target={target_frame}",
            p2_sim.session().binary_frame(),
            p3_sim.session().binary_frame(),
            p3_live.restoring_match(),
        );
        if p2_sim.session().binary_frame() < target_frame {
            step_peer_live(&mut p2_sim, &mut p2_live, &rules);
            p2_joined_notices.extend(p2_sim.take_mid_join_notices());
        }
        if p3_sim.session().binary_frame() < target_frame {
            let p3_done = step_peer_live(&mut p3_sim, &mut p3_live, &rules);
            if p3_caught_up_frame.is_none() && !p3_live.restoring_match() {
                p3_caught_up_frame = Some(p3_sim.session().binary_frame());
            }
            if p3_done && !p3_sent_possess && p3_sim.network_local_fps_source() == Some(p3_sender) && !p3_live.restoring_match() {
                let rec = p3_sim.encode_fps_possess_record(owner, Some(tank_b)).unwrap();
                assert!(p3_sim.issue_local_command(crate::sim::command::CommandEnvelope::synchronized(rec, p3_sim.session().tick())));
                p3_sent_possess = true;
            } else if p3_done && p3_sent_possess && !p3_sent_move {
                if let Some(mv) = p3_sim.encode_fps_input_record(owner, tank_b, FpsInput::Move { x: 0.0, z: 1.0, facing: 0x4000 }) {
                    assert!(p3_sim.issue_local_command(crate::sim::command::CommandEnvelope::synchronized(mv, p3_sim.session().tick())));
                    p3_sent_move = true;
                }
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }

    let p3_tail = p3_caught_up_frame.expect("p3 caught up") - p3_tail_start;
    assert!(p3_tail < 120 && p3_tail < p3_tail_start, "p3 replayed too many tail frames: {p3_tail} (started from {p3_tail_start})");
    assert!(!p3_sim.quit_requested(), "p3 must not set quit_requested when replaying host EXIT before its own Join frame");
    assert!(p3_sent_move, "expected P3 committed FPS move");
    assert!(p2_joined_notices.contains(&p3_sender), "P2 missing join notice for P3 ({p3_sender}): {p2_joined_notices:?}");
    assert_eq!(p2_sim.state_hash(), p3_sim.state_hash(), "P2 vs P3 state_hash mismatch at frame {target_frame}");

    // 6b) 4th peer (P4) joins via post-load `request_snapshot`, syncs with P2+P3 (3 live simultaneous peers)!
    let _ = p4.cmd("mid_join_preview", json!({"match_id": match_id, "key": room_key}));
    let p4_join_evs = p4.cmd("mid_join", json!({"match_id": match_id, "key": room_key}));
    let p4_started = find_event(&p4_join_evs, "mid_join_started").expect("p4 mid_join_started").clone();
    p4.match_id = Some(match_id.clone());
    let p4_req_evs = p4.cmd("request_snapshot", json!({"match_id": match_id}));
    let p4_dl = if let Some(avail) = find_event(&p4_req_evs, "snapshot_available") {
        let d = avail["digest"].as_str().unwrap();
        let len = avail["byte_length"].as_u64().unwrap() as usize;
        p4.download_snapshot(&match_id, d, len)
    } else {
        let p2_poll4 = p2.poll();
        let req4 = find_event(&p2_poll4, "snapshot_request")
            .expect("P2 must receive snapshot_request for P4");
        let req4_id = req4["request_id"].as_str().unwrap().to_owned();
        let cp4 = p2_live.last_dispatched_checkpoint().expect("p2 checkpoint for p4").clone();
        let c4 = encode_compressed(&p2_sim, &cp4).expect("encode p2 snapshot for p4");
        let d4 = p2.upload_snapshot(&match_id, &req4_id, cp4.committed_frame, &c4);
        let p4_poll4 = p4.poll();
        let avail4 = find_event(&p4_poll4, "snapshot_available").expect("p4 snapshot_available");
        assert_eq!(avail4["digest"].as_str().unwrap(), d4);
        p4.download_snapshot(&match_id, &d4, c4.len())
    };
    let p4_src = p4_started["joined_source"].as_u64().unwrap() as u8;
    let p4_sender = MidJoinRecord::sim_sender_for_relay_source(p4_src).unwrap();
    let (p4_transport, p4_cert) = open_relay_transport(
        &p4_started["relay"],
        &match_id,
        &p4_name,
        p4_started["relay"]["mid_join_certificate"].as_str(),
    );
    let mut p4_live = LiveCommandSession::new(
        agreement,
        p4_transport,
        p4_src as i8,
        seed,
        frame_rate,
        LiveCommandMode::Wol,
        Some(p4_cert),
    )
    .expect("p4 live session");
    let pkg4 = decode_compressed(&p4_dl).expect("decode snapshot for p4");
    let (mut p4_sim, _) = pkg4
        .world
        .restore_for_mid_join(
            &rules,
            p2_sim.resolved_terrain().cloned(),
            p2_sim.terrain_speed_config().clone(),
            MidJoinLocalIdentity {
                local_sim_sender: p4_sender,
                target_house_index: 0,
                fallback_followed_house: Some("Americans".to_owned()),
            },
        )
        .expect("restore p4 snapshot");
    p4_live.restore_from_checkpoint(pkg4.sequenced).expect("restore p4 checkpoint");
    let p4_tail_start = p4_sim.session().binary_frame();
    let mut p4_caught_up_frame: Option<u32> = None;
    let mut p4_target = p2_sim.session().binary_frame() + 45;
    let p4_deadline = Instant::now() + Duration::from_secs(45);
    while p2_sim.session().binary_frame() < p4_target
        || p3_sim.session().binary_frame() < p4_target
        || p4_sim.session().binary_frame() < p4_target
        || p4_live.restoring_match()
    {
        if p4_live.restoring_match() && p2_sim.session().binary_frame() >= p4_target {
            p4_target = p2_sim.session().binary_frame() + 20;
        }
        assert!(
            Instant::now() < p4_deadline,
            "4-peer sync timed out: P2={}, P3={}, P4={}, restoring={}, target={p4_target}",
            p2_sim.session().binary_frame(),
            p3_sim.session().binary_frame(),
            p4_sim.session().binary_frame(),
            p4_live.restoring_match(),
        );
        if p2_sim.session().binary_frame() < p4_target {
            step_peer_live(&mut p2_sim, &mut p2_live, &rules);
        }
        if p3_sim.session().binary_frame() < p4_target {
            step_peer_live(&mut p3_sim, &mut p3_live, &rules);
        }
        if p4_sim.session().binary_frame() < p4_target {
            step_peer_live(&mut p4_sim, &mut p4_live, &rules);
            if p4_caught_up_frame.is_none() && !p4_live.restoring_match() {
                p4_caught_up_frame = Some(p4_sim.session().binary_frame());
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let p4_tail = p4_caught_up_frame.expect("p4 caught up") - p4_tail_start;
    assert!(p4_tail < 120, "p4 replayed too many tail frames: {p4_tail}");
    assert_eq!(p2_sim.state_hash(), p3_sim.state_hash(), "P2 vs P3 hash mismatch after P4 join");
    assert_eq!(p2_sim.state_hash(), p4_sim.state_hash(), "P2 vs P4 hash mismatch after P4 join");

    // 7) Verify P3 departure propagates cleanly over live UDP Relay (guarded for quit_requested).
    let exit_rec = p3_sim.encode_exit_record(owner).expect("encode exit record");
    assert!(p3_sim.issue_local_command(crate::sim::command::CommandEnvelope::synchronized(
        exit_rec,
        p3_sim.session().tick(),
    )));
    let mut p2_departed = Vec::new();
    let dep_deadline = Instant::now() + Duration::from_secs(10);
    while !p2_departed.contains(&p3_sender) && Instant::now() < dep_deadline {
        step_peer_live(&mut p2_sim, &mut p2_live, &rules);
        step_peer_live(&mut p4_sim, &mut p4_live, &rules);
        if !p3_sim.quit_requested() {
            step_peer_live(&mut p3_sim, &mut p3_live, &rules);
        }
        p2_departed.extend(p2_sim.take_departed_senders());
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        p2_departed.contains(&p3_sender),
        "P3 departure ({p3_sender}) missing on P2: p2={p2_departed:?}"
    );
    println!(
        "[E2E 4-PEER PASS] frame={p4_target} p2_tail={p2_tail} p3_tail={p3_tail} p4_tail={p4_tail} state_hash={:#018x} host_left_ok=true renamed={:?} p2_joins={p2_joined_notices:?} departed={p2_departed:?}",
        p2_sim.state_hash(),
        m_entry["name"]
    );
}
