use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use tern_bot::engine::LocalEngine;
use tern_bot::gateway::{GatewayConfig, dispatch_gateway_rpc, spawn_gateway_server};
use tern_bot::headless::{HeadlessExecFn, HeadlessExecOutput};
use tern_bot::paths::Paths;
use tern_bot::staff_sandbox::{
    audit_now_entry, append_staff_audit_log, evaluate_command_policy, evaluate_path_access,
    force_staff_thread_key, is_bot_allowed_for_principal, is_hard_restricted_bot,
    materialize_omp_sandbox_extension,
    sign_principal_headers, verify_principal_headers, wrap_untrusted_staff_envelope,
};
use tern_bot::transport::HostTransport;
use tern_bot::transport::gateway::{GatewayHostConfig, ScopedGatewayTransport};
use tern_bot_proto::{
    BotAgent, BotRole, ChatTurnStreamEvent, ChatTurnStreamRequest, CreateBotInput,
    GatewayPrincipal, HostTransportKind, RpcRequest, RpcResponse,
};
use tungstenite::Message;
use tungstenite::client::IntoClientRequest;

fn tmp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "tern_bot_gw_{tag}_{}",
        uuid::Uuid::new_v4().simple()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn now_sec() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

fn lead_principal() -> GatewayPrincipal {
    GatewayPrincipal {
        user_id: "usr_lead".into(),
        email: "lead@studio.local".into(),
        display_name: "Trưởng Kênh".into(),
        roles: vec!["channel_lead".into()],
        trust_tier: "internal_restricted".into(),
        is_owner: false,
        allowed_nodes: vec!["TTKK1".into()],
        allowed_bots: vec!["TTKK1/video-channel-loi-co-nhan".into()],
        allowed_ops: vec!["gateway:connect".into(), "tern:chat".into()],
        exp: now_sec() + 3600,
    }
}

fn owner_principal() -> GatewayPrincipal {
    GatewayPrincipal {
        user_id: "usr_owner".into(),
        email: "vthuan1889@gmail.com".into(),
        display_name: "Thuan Vo".into(),
        roles: vec!["owner".into()],
        trust_tier: "owner_full".into(),
        is_owner: true,
        allowed_nodes: vec!["*".into()],
        allowed_bots: vec!["*".into()],
        allowed_ops: vec!["*".into()],
        exp: now_sec() + 3600,
    }
}

fn seed_studio_bots(eng: &LocalEngine, work_a: &PathBuf, work_b: &PathBuf) {
    fs::create_dir_all(work_a).unwrap();
    fs::create_dir_all(work_b).unwrap();
    eng.set_local_host_name("TTKK1");
    eng.create_bot(CreateBotInput {
        host: "TTKK1".into(),
        name: "Tĩnh Thư Tử Vân".into(),
        slug: Some("video-channel-loi-co-nhan".into()),
        purpose: "Main channel bot".into(),
        template: None,
        agent: Some("omp".into()),
        model: None,
        effort: None,
        role: Some(BotRole::WorkerBot),
        default_cwd: None,
        working_dirs: vec![work_a.to_string_lossy().to_string()],
    })
    .unwrap();
    eng.create_bot(CreateBotInput {
        host: "TTKK1".into(),
        name: "Đường Xưa".into(),
        slug: Some("video-duong-xua-may-trang".into()),
        purpose: "Other channel bot".into(),
        template: None,
        agent: Some("omp".into()),
        model: None,
        effort: None,
        role: Some(BotRole::WorkerBot),
        default_cwd: None,
        working_dirs: vec![work_b.to_string_lossy().to_string()],
    })
    .unwrap();
    eng.create_bot(CreateBotInput {
        host: "TTKK1".into(),
        name: "KKAuto".into(),
        slug: Some("kkauto".into()),
        purpose: "Restricted auto bot".into(),
        template: None,
        agent: Some("omp".into()),
        model: None,
        effort: None,
        role: Some(BotRole::WorkerBot),
        default_cwd: None,
        working_dirs: vec![],
    })
    .unwrap();
    eng.create_bot(CreateBotInput {
        host: "TTKK1".into(),
        name: "KKVideo".into(),
        slug: Some("kkvideo".into()),
        purpose: "Restricted video bot".into(),
        template: None,
        agent: Some("omp".into()),
        model: None,
        effort: None,
        role: Some(BotRole::WorkerBot),
        default_cwd: None,
        working_dirs: vec![],
    })
    .unwrap();
}

#[test]
fn hmac_principal_and_hard_restricted_bots_fail_closed() {
    let secret = "node-secret-ttkk1-test";
    let p = lead_principal();
    let (b64, sig) = sign_principal_headers(&p, secret).unwrap();

    let decoded = verify_principal_headers(&b64, &sig, secret, now_sec()).unwrap();
    assert_eq!(decoded.user_id, "usr_lead");
    assert_eq!(decoded.email, "lead@studio.local");

    assert!(verify_principal_headers(&b64, &sig, "wrong-secret", now_sec()).is_err());
    assert!(verify_principal_headers(&format!("{b64}x"), &sig, secret, now_sec()).is_err());
    let mut bad_sig = sig.clone();
    bad_sig.replace_range(0..2, if bad_sig.starts_with("aa") { "bb" } else { "aa" });
    assert!(verify_principal_headers(&b64, &bad_sig, secret, now_sec()).is_err());
    assert!(verify_principal_headers(&b64, &sig, secret, p.exp + 1).is_err());

    assert!(is_hard_restricted_bot("kkauto"));
    assert!(is_hard_restricted_bot("TTKK1/KKVIDEO"));
    assert!(!is_hard_restricted_bot("video-channel-loi-co-nhan"));

    // Producer with wildcard allowed_bots still cannot touch kkauto/kkvideo or wildcard nodes
    let mut producer = lead_principal();
    producer.roles = vec!["producer".into()];
    producer.allowed_bots = vec!["*".into()];
    assert!(is_bot_allowed_for_principal(
        &producer,
        "TTKK1",
        "video-channel-loi-co-nhan"
    ));
    assert!(!is_bot_allowed_for_principal(&producer, "TTKK1", "kkauto"));
    assert!(!is_bot_allowed_for_principal(&producer, "TTKK1", "kkvideo"));
    assert!(!is_bot_allowed_for_principal(
        &producer,
        "TT-PC-2",
        "video-channel-loi-co-nhan"
    ));

    let mut fake_wild_node = producer.clone();
    fake_wild_node.allowed_nodes = vec!["*".into()];
    assert!(!is_bot_allowed_for_principal(
        &fake_wild_node,
        "TTKK1",
        "video-channel-loi-co-nhan"
    ));

    // Owner has full access
    let owner = owner_principal();
    assert!(is_bot_allowed_for_principal(&owner, "TTKK1", "kkauto"));
    assert!(is_bot_allowed_for_principal(&owner, "TT-PC-2", "core-config"));
}

#[test]
fn staff_sandbox_rejects_shell_expansions_in_commands_and_omp_hook() {
    let dir = tmp_dir("sandbox-expansion");
    let work_dir = dir.join("studio").join("loi-co-nhan");
    let bot_home = dir.join(".tern-bots").join("bots").join("video-channel-loi-co-nhan");
    fs::create_dir_all(&work_dir).unwrap();
    fs::create_dir_all(&bot_home).unwrap();
    let wdirs = vec![work_dir.to_string_lossy().to_string()];
    let blocked = [
        "cat $HOME/secret.txt",
        "cat ${HOME}/secret.txt",
        "echo $(whoami)",
        "echo `whoami`",
        "type %USERPROFILE%\\secret.txt",
        "powershell -NoProfile -Command $env:USERPROFILE",
    ];
    for cmd in blocked {
        assert!(
            evaluate_command_policy(cmd, &wdirs, &bot_home).is_err(),
            "expected shell expansion to be rejected: {cmd}"
        );
    }
    assert!(
        evaluate_command_policy("lib3d.cmd search --query lantern", &wdirs, &bot_home).is_ok()
    );

    let paths = Paths::resolve(Some(&dir)).unwrap();
    let principal = lead_principal();
    let ext = materialize_omp_sandbox_extension(
        &paths,
        "chat_expansion",
        &principal,
        "video-channel-loi-co-nhan",
        &wdirs,
        &bot_home,
    )
    .unwrap();
    let script = fs::read_to_string(ext).unwrap();
    assert!(
        script.contains("shell_expansion"),
        "omp sandbox hook must reject shell expansions"
    );
}

#[test]
fn staff_sandbox_path_and_command_confinement_blocks_secrets_and_outside_dirs() {
    let dir = tmp_dir("sandbox");
    let work_dir = dir.join("studio").join("loi-co-nhan");
    let other_dir = dir.join("studio").join("duong-xua");
    let bot_home = dir.join(".tern-bots").join("bots").join("video-channel-loi-co-nhan");
    fs::create_dir_all(work_dir.join("out")).unwrap();
    fs::create_dir_all(&other_dir).unwrap();
    fs::create_dir_all(&bot_home).unwrap();

    let wdirs = vec![work_dir.to_string_lossy().to_string()];
    let ok_file = work_dir.join("out").join("ep1.mp4");
    assert!(evaluate_path_access(&ok_file.to_string_lossy(), &wdirs, &bot_home).is_ok());

    // Traversal outside working_dirs -> blocked
    let escape = work_dir.join("..").join("duong-xua").join("secret.txt");
    assert!(evaluate_path_access(&escape.to_string_lossy(), &wdirs, &bot_home).is_err());

    // Outside working_dirs -> blocked
    assert!(evaluate_path_access(&other_dir.join("plan.md").to_string_lossy(), &wdirs, &bot_home).is_err());

    // Bot Home / SOUL.md / MEMORY.md / .ssh / .env / KKAuto -> blocked even if passed
    assert!(evaluate_path_access(&bot_home.join("SOUL.md").to_string_lossy(), &wdirs, &bot_home).is_err());
    assert!(evaluate_path_access("~/.ssh/id_ed25519", &wdirs, &bot_home).is_err());
    assert!(evaluate_path_access(&work_dir.join(".env.local").to_string_lossy(), &wdirs, &bot_home).is_err());
    assert!(evaluate_path_access("C:\\Developer\\KKAuto\\secrets.json", &wdirs, &bot_home).is_err());
    assert!(evaluate_path_access("C:\\Developer\\KKVideo\\db.sqlite", &wdirs, &bot_home).is_err());

    // Empty working_dirs fails closed
    assert!(evaluate_path_access(&ok_file.to_string_lossy(), &[], &bot_home).is_err());

    // Command policy: readonly lib3d/music allowed, destructive/chaining/secrets blocked
    assert!(
        evaluate_command_policy("lib3d.cmd search --query lantern", &wdirs, &bot_home).is_ok()
    );
    assert!(
        evaluate_command_policy("D:\\Developer\\Studio\\labs\\music\\_tools\\music.cmd list", &wdirs, &bot_home).is_ok()
    );
    assert!(
        evaluate_command_policy("lib3d.cmd search x && cat ~/.ssh/id_rsa", &wdirs, &bot_home).is_err()
    );
    assert!(evaluate_command_policy("type C:\\Developer\\KKAuto\\.env", &wdirs, &bot_home).is_err());
    assert!(
        evaluate_command_policy(
            &format!("cat {}", bot_home.join("MEMORY.md").display()),
            &wdirs,
            &bot_home
        )
        .is_err()
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn gateway_rpc_whitelist_thread_isolation_envelope_and_banned_admin_rpcs() {
    let dir = tmp_dir("rpc");
    let paths = Paths::resolve(Some(&dir)).unwrap();
    let eng = Arc::new(LocalEngine::open(paths.clone()).unwrap());
    let work_a = dir.join("studio").join("loi-co-nhan");
    let work_b = dir.join("studio").join("duong-xua");
    seed_studio_bots(&eng, &work_a, &work_b);

    let lead = lead_principal();
    let owner = owner_principal();

    // Staff bots.list only returns allowed studio bot, clears home_chat_id
    let list_resp = dispatch_gateway_rpc(
        &eng,
        "TTKK1",
        &lead,
        RpcRequest {
            id: "1".into(),
            method: "bots.list".into(),
            params: json!({}),
        },
        None,
    );
    assert!(list_resp.ok);
    let bots = list_resp.result.unwrap()["bots"].as_array().unwrap().clone();
    assert_eq!(bots.len(), 1);
    assert_eq!(bots[0]["slug"], "video-channel-loi-co-nhan");
    assert!(bots[0]["home_chat_id"].is_null());

    // Owner sees all 4 bots including kkauto & kkvideo
    let owner_list = dispatch_gateway_rpc(
        &eng,
        "TTKK1",
        &owner,
        RpcRequest {
            id: "2".into(),
            method: "bots.list".into(),
            params: json!({}),
        },
        None,
    );
    assert_eq!(owner_list.result.unwrap()["bots"].as_array().unwrap().len(), 4);

    // Every banned admin / out-of-scope RPC returns 403 forbidden
    for banned in [
        "bots.create",
        "bots.delete",
        "bots.update",
        "bots.set_paused",
        "bots.read_home",
        "bots.write_home",
        "bots.prepare_open_chat",
        "memory.list",
        "memory.add",
        "skills.sync",
        "runs.create",
        "tasks.create",
        "workers.start",
        "auto.create",
        "groups.create",
        "connectors.create",
        "mail.send",
        "items.set",
        "items.reassign",
        "daemon.shutdown",
        "unknown.method",
    ] {
        let r = dispatch_gateway_rpc(
            &eng,
            "TTKK1",
            &lead,
            RpcRequest {
                id: "b".into(),
                method: banned.into(),
                params: json!({ "slug": "video-channel-loi-co-nhan", "file": "SOUL.md", "content": "x" }),
            },
            None,
        );
        assert!(!r.ok, "expected {banned} to fail for staff");
        assert_eq!(r.error.unwrap().code, "forbidden", "wrong code for {banned}");
    }

    // Attempt to resolve "home" thread -> forced to staff:usr_lead:*
    assert_eq!(force_staff_thread_key("usr_lead", Some("home")), "staff:usr_lead:chat");
    let resolved = dispatch_gateway_rpc(
        &eng,
        "TTKK1",
        &lead,
        RpcRequest {
            id: "res".into(),
            method: "bots.resolve_thread_chat".into(),
            params: json!({
                "slug": "video-channel-loi-co-nhan",
                "thread_key": "item:99",
                "title": "Test Staff Topic"
            }),
        },
        None,
    );
    assert!(resolved.ok);
    let chat = &resolved.result.unwrap()["chat"];
    let tk = chat["thread_key"].as_str().unwrap();
    assert!(tk.starts_with("staff:usr_lead:"), "got thread_key={tk}");

    // Another staff member cannot see usr_lead's thread chat in bots.list_chats
    let mut other_staff = lead.clone();
    other_staff.user_id = "usr_other".into();
    other_staff.email = "other@studio.local".into();
    let other_chats = dispatch_gateway_rpc(
        &eng,
        "TTKK1",
        &other_staff,
        RpcRequest {
            id: "oc".into(),
            method: "bots.list_chats".into(),
            params: json!({ "slug": "video-channel-loi-co-nhan" }),
        },
        None,
    );
    assert!(other_chats.ok);
    assert_eq!(other_chats.result.unwrap()["chats"].as_array().unwrap().len(), 0);

    // Chat turn stream executes with Untrusted Envelope + OMP sandbox extension + audit log
    let captured_prompt = Arc::new(Mutex::new(String::new()));
    let captured_args = Arc::new(Mutex::new(Vec::<String>::new()));
    let captured_cwd = Arc::new(Mutex::new(String::new()));
    let cp = Arc::clone(&captured_prompt);
    let ca = Arc::clone(&captured_args);
    let cc = Arc::clone(&captured_cwd);
    let mock_exec: HeadlessExecFn = Arc::new(move |spec, _timeout| {
        *cp.lock().unwrap() = spec.initial_prompt.clone().unwrap_or_default();
        *ca.lock().unwrap() = spec.args.clone();
        *cc.lock().unwrap() = spec.cwd.clone();
        Ok(HeadlessExecOutput {
            status: 0,
            stdout: json!({
                "session_id": "11111111-2222-3333-4444-555555555555",
                "response": "Đã xử lý ep1 trong working_dirs!"
            })
            .to_string(),
            stderr: String::new(),
        })
    });

    let turn_resp = dispatch_gateway_rpc(
        &eng,
        "TTKK1",
        &lead,
        RpcRequest {
            id: "turn".into(),
            method: "bots.chat_turn_stream".into(),
            params: json!({
                "slug": "video-channel-loi-co-nhan",
                "topic": "ep1",
                "prompt": "Kiểm tra ep1 giúp tôi"
            }),
        },
        Some(&mock_exec),
    );
    assert!(turn_resp.ok, "turn failed: {:?}", turn_resp.error);
    let turn_val = turn_resp.result.unwrap();
    assert_eq!(turn_val["thread_key"], "staff:usr_lead:ep1");
    assert_eq!(
        turn_val["provider_session_id"],
        "11111111-2222-3333-4444-555555555555"
    );

    let got_prompt = captured_prompt.lock().unwrap().clone();
    assert!(got_prompt.contains("[Staff Input: lead@studio.local | role=channel_lead | thread=staff:usr_lead:ep1"));
    assert!(got_prompt.contains("cấm sửa SOUL.md/MEMORY.md"));
    assert!(got_prompt.contains("Kiểm tra ep1 giúp tôi"));

    let got_args = captured_args.lock().unwrap().clone();
    assert!(
        got_args.windows(2).any(|w| w[0] == "--extension" && w[1].contains("staff-sandbox")),
        "missing staff-sandbox extension in args: {got_args:?}"
    );
    assert_eq!(captured_cwd.lock().unwrap().as_str(), work_a.to_string_lossy().as_ref());

    let audit_raw = fs::read_to_string(paths.root.join("runtime").join("staff-audit.jsonl")).unwrap();
    assert!(audit_raw.contains("lead@studio.local"));
    assert!(audit_raw.contains("chat_turn"));

    // Sanity check untrusted envelope helper & audit helper directly
    assert_eq!(
        wrap_untrusted_staff_envelope(&owner, "raw", "home", &[]),
        "raw"
    );
    append_staff_audit_log(
        &paths,
        &audit_now_entry("TTKK1", &lead, "video-channel-loi-co-nhan", "manual_check", true, "ok"),
    )
    .unwrap();

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn live_loopback_gateway_http_ws_and_scoped_transport_e2e() {
    let dir = tmp_dir("live");
    let paths = Paths::resolve(Some(&dir)).unwrap();
    let eng = Arc::new(LocalEngine::open(paths.clone()).unwrap());
    let work_a = dir.join("studio").join("loi-co-nhan");
    let work_b = dir.join("studio").join("duong-xua");
    seed_studio_bots(&eng, &work_a, &work_b);

    let secret = "live-node-secret-ttkk1";
    let mock_exec: HeadlessExecFn = Arc::new(|_spec, _| {
        Ok(HeadlessExecOutput {
            status: 0,
            stdout: json!({
                "session_id": "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee",
                "response": "Streaming OK"
            })
            .to_string(),
            stderr: String::new(),
        })
    });

    let mut gw = spawn_gateway_server(
        Arc::clone(&eng),
        GatewayConfig {
            listen: "127.0.0.1:0".into(),
            secret: secret.into(),
            node_id: "TTKK1".into(),
            custom_exec: Some(mock_exec),
        },
    )
    .unwrap();

    let lead = lead_principal();
    let (p_hdr, sig_hdr) = sign_principal_headers(&lead, secret).unwrap();

    // 1. /healthz works (200) & /rpc without headers fails closed (401)
    let hz = ureq::get(&format!("{}/healthz", gw.base_url())).call().unwrap();
    assert_eq!(hz.status(), 200);
    let hz_json: Value = hz.into_json().unwrap();
    assert_eq!(hz_json["node_id"], "TTKK1");

    let unauth_rpc = ureq::post(&format!("{}/rpc", gw.base_url()))
        .send_json(json!({ "id": "1", "method": "bots.list", "params": {} }));
    assert!(matches!(unauth_rpc, Err(ureq::Error::Status(401, _))));

    // 2. external_mcp_only -> 403 fail-closed
    let mut ext = lead.clone();
    ext.trust_tier = "external_mcp_only".into();
    let (ep, esig) = sign_principal_headers(&ext, secret).unwrap();
    let ext_rpc = ureq::post(&format!("{}/rpc", gw.base_url()))
        .set("X-Studio-Principal", &ep)
        .set("X-Studio-Principal-Sig", &esig)
        .send_json(json!({ "id": "e1", "method": "bots.list", "params": {} }));
    assert!(matches!(ext_rpc, Err(ureq::Error::Status(403, _))));

    // 3. Direct HTTP /rpc with signed lead headers
    let ok_rpc = ureq::post(&format!("{}/rpc", gw.base_url()))
        .set("X-Studio-Principal", &p_hdr)
        .set("X-Studio-Principal-Sig", &sig_hdr)
        .send_json(json!({ "id": "2", "method": "bots.list", "params": {} }))
        .unwrap();
    let ok_val: RpcResponse = ok_rpc.into_json().unwrap();
    assert!(ok_val.ok);
    let bots_arr = ok_val.result.unwrap()["bots"].as_array().unwrap().clone();
    assert_eq!(bots_arr.len(), 1);
    assert_eq!(bots_arr[0]["slug"], "video-channel-loi-co-nhan");

    // 4. Direct HTTP /chat/stream -> NDJSON events
    let stream_res = ureq::post(&format!("{}/chat/stream", gw.base_url()))
        .set("X-Studio-Principal", &p_hdr)
        .set("X-Studio-Principal-Sig", &sig_hdr)
        .send_json(serde_json::to_value(ChatTurnStreamRequest {
            slug: "video-channel-loi-co-nhan".into(),
            chat_id: None,
            thread_key: None,
            topic: Some("vo-ep".into()),
            prompt: "Chào bot qua /chat/stream".into(),
            title: None,
        }).unwrap())
        .unwrap();
    let ndjson = stream_res.into_string().unwrap();
    let events: Vec<ChatTurnStreamEvent> = ndjson
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert!(events.iter().any(|e| matches!(e, ChatTurnStreamEvent::Started { thread_key, .. } if thread_key == "staff:usr_lead:vo-ep")));
    assert!(events.iter().any(|e| matches!(e, ChatTurnStreamEvent::Delta { text } if text.contains("Streaming OK"))));
    assert!(events.iter().any(|e| matches!(e, ChatTurnStreamEvent::Done { .. })));

    // 5. WebSocket /ws round-trip + forged WS handshake rejected (401)
    let ws_url = format!("ws://{}/ws", gw.addr);
    let mut bad_ws_req = ws_url.clone().into_client_request().unwrap();
    bad_ws_req
        .headers_mut()
        .insert("X-Studio-Principal", "e30".parse().unwrap());
    bad_ws_req
        .headers_mut()
        .insert("X-Studio-Principal-Sig", "deadbeef".parse().unwrap());
    assert!(tungstenite::connect(bad_ws_req).is_err());

    let mut good_ws_req = ws_url.into_client_request().unwrap();
    good_ws_req
        .headers_mut()
        .insert("X-Studio-Principal", p_hdr.parse().unwrap());
    good_ws_req
        .headers_mut()
        .insert("X-Studio-Principal-Sig", sig_hdr.parse().unwrap());
    let (mut ws, _) = tungstenite::connect(good_ws_req).unwrap();
    ws.send(Message::Text(
        json!({ "id": "ws1", "method": "ping", "params": {} })
            .to_string()
            .into(),
    ))
    .unwrap();
    let reply = match ws.read().unwrap() {
        Message::Text(t) => serde_json::from_str::<RpcResponse>(t.as_str()).unwrap(),
        other => panic!("unexpected ws msg: {other:?}"),
    };
    assert!(reply.ok);
    assert_eq!(reply.result.unwrap()["node_id"], "TTKK1");
    let _ = ws.close(None);

    // 6. ScopedGatewayTransport through a tiny loopback Hub proxy injecting HMAC headers
    let proxy_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let proxy_addr = proxy_listener.local_addr().unwrap();
    let target_url = gw.base_url();
    let p_clone = p_hdr.clone();
    let s_clone = sig_hdr.clone();
    let proxy_handle = std::thread::spawn(move || {
        // Handle 2 proxied requests (bots.list + forbidden bots.delete)
        for _ in 0..2 {
            let Ok((mut client_s, _)) = proxy_listener.accept() else { break };
            let mut reader = BufReader::new(client_s.try_clone().unwrap());
            let mut first = String::new();
            if reader.read_line(&mut first).unwrap_or(0) == 0 {
                continue;
            }
            let path = first.split_whitespace().nth(1).unwrap_or("/rpc").to_string();
            let mut content_len = 0usize;
            loop {
                let mut hline = String::new();
                let n = reader.read_line(&mut hline).unwrap_or(0);
                if n == 0 || hline == "\r\n" || hline == "\n" {
                    break;
                }
                if let Some((k, v)) = hline.trim().split_once(':')
                    && k.trim().eq_ignore_ascii_case("content-length")
                {
                    content_len = v.trim().parse().unwrap_or(0);
                }
            }
            let mut body_buf = vec![0u8; content_len];
            if content_len > 0 {
                let _ = reader.read_exact(&mut body_buf);
            }
            let body = String::from_utf8_lossy(&body_buf).to_string();
            let resp = ureq::post(&format!("{target_url}{path}"))
                .set("X-Studio-Principal", &p_clone)
                .set("X-Studio-Principal-Sig", &s_clone)
                .set("Content-Type", "application/json")
                .send_string(&body);
            let (status, resp_body) = match resp {
                Ok(r) => (r.status(), r.into_string().unwrap_or_default()),
                Err(ureq::Error::Status(st, r)) => (st, r.into_string().unwrap_or_default()),
                Err(e) => (502, e.to_string()),
            };
            let out = format!(
                "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{resp_body}",
                resp_body.len()
            );
            let _ = client_s.write_all(out.as_bytes());
            let _ = client_s.flush();
        }
    });

    let cfg = GatewayHostConfig {
        name: "TTKK1".into(),
        url: format!("http://{proxy_addr}"),
        token: "sbot_test_token".into(),
    };
    let transport = ScopedGatewayTransport::from_config(&cfg);
    assert_eq!(transport.transport_kind(), HostTransportKind::ScopedGateway);
    let tr_res = transport
        .call("bots.list", json!({}), Duration::from_secs(5))
        .unwrap();
    assert_eq!(tr_res["bots"].as_array().unwrap().len(), 1);
    let tr_forbidden = transport
        .call("bots.delete", json!({ "slug": "video-channel-loi-co-nhan" }), Duration::from_secs(5))
        .unwrap_err();
    assert!(tr_forbidden.starts_with("forbidden:"), "got {tr_forbidden}");

    let _ = proxy_handle.join();
    gw.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn verify_gateway_transport_helper_compiles_with_agent_enum() {
    assert_eq!(BotAgent::Omp.as_str(), "omp");
}
