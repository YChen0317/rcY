//! A repair already in QUIC must survive an application scheduling stall.
use std::time::Duration;

use bytes::Bytes;
use iroh::{Endpoint, endpoint::presets};
use rc_proto::proto::{FrameHeader, KeyframeStreamHeader, Msg};
use rc_stream::{fec::{FrameEncoder, ShardLayout}, wire::{Ack, Resend, resent_shard}};
use rc_viewer::video_rx::{self, FramePush, RxEvent, Sample};
use tokio::{sync::mpsc, time};

#[tokio::test]
async fn repair_waiting_in_quic_precedes_playout_timeout() {
    time::timeout(Duration::from_secs(10), exercise(0)).await.expect("loopback stalled");
}

#[tokio::test]
async fn repair_behind_a_full_read_batch_preserves_the_chain_and_feedback() {
    // A previously pending read can win select! when the timer also fires.
    // Leave more than one full batch behind even in that case.
    time::timeout(Duration::from_secs(10), exercise(67)).await.expect("loopback stalled");
}

async fn exercise(ahead: u32) {
    const ALPN: &[u8] = b"rc-viewer-repair-test";
    let endpoint = || Endpoint::builder(presets::Minimal)
        .alpns(vec![ALPN.to_vec()])
        .transport_config(rc_net::net::transport_config())
        .clear_ip_transports()
        .bind_addr("127.0.0.1:0").unwrap();
    let server = endpoint().bind().await.unwrap();
    let client = endpoint().bind().await.unwrap();
    let (host, viewer) = tokio::join!(
        async { server.accept().await.unwrap().await.unwrap() },
        client.connect(server.addr(), ALPN)
    );
    let viewer = viewer.unwrap();
    let (ctrl, mut messages) = mpsc::unbounded_channel();
    let (events, rx) = mpsc::unbounded_channel();
    let (frames, mut shown) = mpsc::unbounded_channel();
    let (complete, order) = std::sync::mpsc::channel();
    let (resends, requests) = std::sync::mpsc::channel();
    let reader = video_rx::run(viewer.clone(), ctrl, Some(rx), |d| {
        frames.send(d.frame).unwrap();
        FramePush::Queued
    }, |_| {}, || false, |s| {
        if let Sample::Complete(id) = s { complete.send(id).unwrap(); }
        if let Sample::Resend(id) = s { resends.send(id).unwrap(); }
    });
    tokio::pin!(reader);
    let mut acks = std::collections::BTreeMap::new();
    let drive = async {
        assert_eq!(messages.recv().await, Some(Msg::NeedKey { epoch: 1 }));
        let mut h = FrameHeader { key: true, hevc: false, yuv444: false, width: 64, height: 64, host_us: 0 };
        let mut key = h.to_bytes().to_vec();
        key.extend_from_slice(&[1; 12]);
        let header = KeyframeStreamHeader { epoch: 1, frame: 10, codec: 0, len: key.len() as u32 };
        events.send(RxEvent::Keyframe { header, payload: key.into() }).unwrap();
        assert_eq!(shown.recv().await, Some(10));
        events.send(RxEvent::KeyDecoded { epoch: 1, frame: 10 }).unwrap();
        assert_eq!(messages.recv().await, Some(Msg::KeyReady { epoch: 1, frame: 10 }));
        h.key = false;
        let mut enc = FrameEncoder::new();
        let mut packet = |id| {
            let layout = ShardLayout::new(h.to_bytes().len() + 12, 1200);
            let slab = enc.encode_frame_parts_with_layout(id, 0, &h.to_bytes(), &[2; 12], layout);
            Bytes::copy_from_slice(slab.iter().next().unwrap())
        };
        host.send_datagram(packet(12)).unwrap();
        loop {
            let d = host.read_datagram().await.unwrap();
            if let Some(a) = Ack::parse(&d) {
                assert!(acks.insert(a.frame, a).is_none());
            }
            if let Some(resend) = Resend::parse(&d) {
                assert_eq!(resend.frame, 11);
                assert_eq!(requests.try_recv().unwrap(), resend.frame);
                break;
            }
        }
        Bytes::from(resent_shard(&packet(11)))
    };
    let repair = tokio::select! {
        _ = &mut reader => panic!("reader stopped before resend"),
        repair = drive => repair,
    };
    // Suspend only the application, leaving the QUIC endpoint running. Verify
    // that the missing frame has arrived before crossing the reader deadline.
    if ahead != 0 {
        // 134 shards fit behind a gap without exceeding the desktop's
        // 128-picture burst cap. Confirm they arrived before sending #11.
        let mut enc = FrameEncoder::new();
        let h = FrameHeader { key: false, hevc: false, yuv444: false, width: 64, height: 64, host_us: 0 };
        let layout = ShardLayout::new(h.to_bytes().len() + 104, 96);
        let mut burst = Vec::new();
        for id in 13..13 + ahead {
            let data = enc.encode_frame_parts_with_layout(id, 0, &h.to_bytes(), &[2; 104], layout);
            burst.extend(data.iter().map(Bytes::copy_from_slice));
        }
        assert_eq!(burst.len(), 2 * ahead as usize);
        let received = viewer.stats().frame_rx.datagram;
        assert_eq!(host.send_many_datagrams(&burst).unwrap(), burst.len());
        while viewer.stats().frame_rx.datagram < received + burst.len() as u64 { tokio::task::yield_now().await; }
    }
    let received = viewer.stats().frame_rx.datagram;
    host.send_datagram(repair).unwrap();
    while viewer.stats().frame_rx.datagram == received { tokio::task::yield_now().await; }
    time::sleep(rc_proto::reorder::FRAME_DEADLINE * 2).await;
    for id in 11..13 + ahead {
        tokio::select! {
            _ = &mut reader => panic!("reader stopped during recovery"),
            msg = messages.recv() => panic!("unexpected recovery request: {msg:?}"),
            frame = shown.recv() => assert_eq!(frame, Some(id)),
        }
    }
    assert!(messages.try_recv().is_err());
    // Every assembled picture still has its own ACK. An old peer must see
    // normal masks for the burst and the explicit repair bit for frame 11.
    while acks.len() < ahead as usize + 2 {
        let d = host.read_datagram().await.unwrap();
        if let Some(a) = Ack::parse(&d) {
            assert!(acks.insert(a.frame, a).is_none());
        }
    }
    let assembled: Vec<_> = order.try_iter().collect();
    assert_eq!(assembled.len(), acks.len());
    assert_eq!(assembled.last(), Some(&11));
    for (index, &id) in assembled.iter().enumerate() {
        let recent = &assembled[index.saturating_sub(64)..index];
        let mut prev_mask = 0;
        for bit in 0..32 {
            if recent.contains(&id.wrapping_sub(bit + 1)) { prev_mask |= 1 << bit; }
        }
        assert_eq!(acks[&id], Ack { frame: id, recovered: false, resent: id == 11, prev_mask });
    }
    viewer.close(0u32.into(), b"done");
}
