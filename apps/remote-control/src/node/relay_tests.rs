//! A real public-only Meet without contacting a public service.
use super::*;
use iroh::{RelayMap, RelayMode, dns::{BoxIter, DnsError, DnsResolver, Resolver, TxtRecordData}, endpoint::presets::Minimal};
use iroh_relay::server::{RelayConfig, Server, ServerConfig};
use std::net::{Ipv4Addr, Ipv6Addr};

type Lookup<T> = std::pin::Pin<Box<dyn Future<Output = Result<BoxIter<T>, DnsError>> + Send>>;

#[derive(Debug)]
struct Loopback;
impl Resolver for Loopback {
    fn lookup_ipv4(&self, _: String) -> Lookup<Ipv4Addr> {
        Box::pin(async { Ok(Box::new(std::iter::once(Ipv4Addr::LOCALHOST)) as BoxIter<_>) })
    }
    fn lookup_ipv6(&self, _: String) -> Lookup<Ipv6Addr> {
        Box::pin(async { Ok(Box::new(std::iter::empty()) as BoxIter<_>) })
    }
    fn lookup_txt(&self, _: String) -> Lookup<TxtRecordData> {
        Box::pin(async { Ok(Box::new(std::iter::empty()) as BoxIter<_>) })
    }
    fn clear_cache(&self) {}
    fn reset(&self) -> Box<dyn Resolver> { Box::new(Self) }
}

fn welcome() -> Msg {
    Msg::MeetWelcome {
        name: "test".into(), home: String::new(), event: meet::EVENT_NONE,
        platform: proto::PLATFORM_WINDOWS, form: proto::FORM_UNKNOWN,
        version: String::new(), direct_wan_candidates: vec![],
    }
}

#[derive(Clone, Copy)]
enum Reply { Accept, Refuse, Superseded, Forgotten, ExpiredLanForgotten, SupersededForgotten }

#[tokio::test]
async fn connected_relays_track_a_kept_non_home_and_its_disconnect() -> Result<()> {
    let start = || async {
        let mut config = ServerConfig::default();
        config.relay = Some(RelayConfig::new((Ipv4Addr::LOCALHOST, 0)));
        let server = Server::spawn(config).await?;
        let url: RelayUrl = format!("http://{}/", server.http_addr().unwrap()).parse()?;
        anyhow::Ok((server, url))
    };
    let ((a, first), (b, second)) = tokio::try_join!(start(), start())?;
    let relays = [first.clone(), second.clone()].map(|url| iroh::RelayConfig::from(url).keep_connected());
    let ep = Endpoint::builder(Minimal).clear_ip_transports()
        .relay_mode(RelayMode::Custom(RelayMap::from_iter(relays))).bind().await?;
    tokio::time::timeout(Duration::from_secs(15), async {
        ep.online().await;
        while ep.connected_relays().len() != 2 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }).await?;
    let home = net::home_relay(&ep).context("connected home")?;
    let (keep, stop) = if home == first { (a, b) } else {
        assert_eq!(home, second);
        (b, a)
    };
    stop.shutdown().await?;
    tokio::time::timeout(Duration::from_secs(10), async {
        while ep.connected_relays() != [home.clone()] {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }).await?;
    assert_eq!(net::home_relay(&ep), Some(home));
    ep.close().await;
    keep.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn established_public_meet_recovers_over_fresh_lan() -> Result<()> {
    run("public-lan-upgrade", Reply::Accept).await
}

#[tokio::test]
async fn rejected_lan_meet_keeps_public_connection() -> Result<()> {
    run("public-lan-refuse", Reply::Refuse).await
}

#[tokio::test]
async fn superseded_lan_meet_cannot_replace_current_connection() -> Result<()> {
    run("public-lan-superseded", Reply::Superseded).await
}

#[tokio::test]
async fn forgotten_on_lan_upgrade_revokes_trust_and_ends_public_talk() -> Result<()> {
    run("public-lan-forgotten", Reply::Forgotten).await
}

#[tokio::test]
async fn expiring_a_lan_hint_does_not_discard_a_current_revocation() -> Result<()> {
    run("public-lan-expired-forgotten", Reply::ExpiredLanForgotten).await
}

#[tokio::test]
async fn superseded_lan_refusal_cannot_revoke_current_trust() -> Result<()> {
    run("public-lan-stale-forgotten", Reply::SupersededForgotten).await
}

async fn run(name: &str, reply: Reply) -> Result<()> {
    let dir = super::super::handoff_tests::temp_dir(name);
    std::fs::write(dir.join("settings.txt"), "public_relays=0\nlan_visible=1\n")?;
    let mut opts = test_options();
    opts.key = dir.join("device.key");
    opts.lan = false;
    #[cfg(win_mac_desktop)]
    { opts.manage_vdisplays = false; }
    let node = Node::start(opts).await?;
    let result = tokio::time::timeout(Duration::from_secs(20), exercise(&node.sh, reply)).await;
    node.stop().await;
    std::fs::remove_dir_all(dir)?;
    result?
}

async fn exercise(sh: &Arc<Shared>, reply: Reply) -> Result<()> {
    let mut config = ServerConfig::default();
    config.relay = Some(RelayConfig::new((Ipv4Addr::LOCALHOST, 0)));
    let server = Server::spawn(config).await?;
    let host = net::public_relays()[0].host_str().unwrap().to_string();
    let relay: RelayUrl = format!("http://{host}:{}/", server.http_addr().unwrap().port()).parse()?;
    let builder = || Endpoint::builder(Minimal).clear_ip_transports()
        .transport_config(net::meet_transport_config())
        .path_selector(Arc::new(rc_net::select::Prefer::new(|u| net::public_index(u).is_some())))
        .dns_resolver(DnsResolver::custom(Loopback))
        .relay_mode(RelayMode::Custom(RelayMap::from_iter([iroh::RelayConfig::from(relay.clone())])))
        .alpns(vec![meet::ALPN.to_vec()]);
    // The old listener still answers hellos but can't migrate its connection to
    // a replacement listener with the same device key and new QUIC state.
    let key = SecretKey::generate();
    let id = key.public();
    let old = builder().secret_key(key.clone()).bind().await?;
    let lan = Endpoint::builder(Minimal).clear_ip_transports().bind_addr("127.0.0.1:0")?
        .secret_key(key).relay_mode(RelayMode::Disabled).alpns(vec![meet::ALPN.to_vec()]).bind().await?;
    let fresh = lan.bound_sockets()[0];
    let client = builder().secret_key(sh.secret.clone()).bind_addr("127.0.0.1:0")?.bind().await?;
    let original = std::mem::replace(&mut *sh.ep.write().unwrap(), client.clone());
    original.close().await;
    tokio::join!(client.online(), old.online());
    let target = net::dial_addr(id, &[], &[relay]);
    let (out, incoming) = tokio::join!(client.connect(target, meet::ALPN), async { old.accept().await.unwrap().await });
    let mut conn = out?;
    let public = conn.clone();
    let incoming = incoming?;
    let old_reply = tokio::spawn(async move {
        while let Some((_, send)) = meet::next_hi(&incoming).await? {
            meet::answer(send, &welcome()).await?;
        }
        anyhow::Ok(())
    });
    let wake = {
        let mut st = sh.st.lock().unwrap();
        st.store.add(id).auto_accept = true;
        let p = st.peers.entry(id).or_insert_with(Peer::new);
        p.running = true;
        p.wake.clone()
    };
    let mut changes = sh.generation.subscribe();
    let owner = sh.clone();
    let mut task = tokio::spawn(async move { talk(&owner, id, &mut conn, &wake, 0).await });
    loop {
        changes.changed().await?;
        let mut st = sh.st.lock().unwrap();
        let p = st.peers.get_mut(&id).unwrap();
        if p.public_since.is_some() {
            p.public_since = Some(Instant::now() - Duration::from_secs(11));
            sh.path_status(&mut st, &id);
            assert_eq!(st.peers[&id].status, Status::Unreachable);
            let (probe, kick) = st.peers.get_mut(&id).unwrap().observe_lan(fresh, super::super::state::LanMeet::RelayOnly);
            assert!(probe && kick);
            sh.ensure(&mut st, id);
            client.try_direct_addr(id, fresh);
            break;
        }
    }
    let recovery = tokio::time::timeout(Duration::from_secs(5), async {
        let incoming = lan.accept().await.context("LAN listener closed")?.await?;
        let (hi, send) = meet::next_hi(&incoming).await?.context("no LAN hello")?;
        assert!(matches!(hi, Msg::MeetHi { token: None, event: meet::EVENT_NONE, .. }));
        if matches!(reply, Reply::Superseded | Reply::SupersededForgotten) {
            sh.st.lock().unwrap().peers.get_mut(&id).unwrap().redial += 1;
        }
        if matches!(reply, Reply::ExpiredLanForgotten) {
            sh.st.lock().unwrap().peers.get_mut(&id).unwrap().lan = None;
        }
        let response = match reply {
            Reply::Accept | Reply::Superseded => welcome(),
            Reply::Refuse => Msg::MeetRefuse { reason: meet::REFUSE_UNKNOWN },
            Reply::Forgotten | Reply::ExpiredLanForgotten | Reply::SupersededForgotten =>
                Msg::MeetRefuse { reason: meet::REFUSE_FORGOTTEN },
        };
        changes.borrow_and_update();
        meet::answer(send, &response).await?;
        if matches!(reply, Reply::Forgotten | Reply::ExpiredLanForgotten) {
            // The peer clears its deletion marker after this one reply.
            incoming.closed().await;
            {
                let st = sh.st.lock().unwrap();
                assert!(st.store.get(&id).is_none());
                assert!(st.peers[&id].conn.is_none());
                assert_eq!(st.peers[&id].status, Status::Refused(meet::REFUSE_FORGOTTEN));
            }
            assert!((&mut task).await?, "peer_loop must retire the public Meet as refused");
            return Ok(());
        }
        if !matches!(reply, Reply::Accept) {
            // Wait for the candidate to be discarded; a late welcome cannot
            // close the original authenticated connection or publish a route.
            incoming.closed().await;
            let (hi, _) = {
                let st = sh.st.lock().unwrap();
                let p = &st.peers[&id];
                assert!(st.store.get(&id).is_some_and(|d| d.auto_accept));
                assert_eq!(p.conn.as_ref().unwrap().stable_id(), public.stable_id());
                assert_eq!(p.status, Status::Unreachable);
                sh.hello(&st, &id)
            };
            assert!(matches!(meet::ask(&public, &hi).await?, Msg::MeetWelcome { .. }));
            return Ok(());
        }
        loop {
            changes.changed().await?;
            let st = sh.st.lock().unwrap();
            let p = &st.peers[&id];
            if matches!(p.status, Status::Online { path: PathKind::Direct, .. }) {
                let active = p.conn.as_ref().unwrap();
                assert_eq!(active.remote_id(), id);
                assert_eq!(net::direct_addr(active), Some(fresh));
                assert!(p.public_since.is_none());
                return anyhow::Ok(());
            }
        }
    }).await;
    task.abort();
    old_reply.abort();
    old.close().await;
    lan.close().await;
    server.shutdown().await?;
    recovery.context("the established public Meet did not complete the LAN upgrade check in 5 s")?
}
