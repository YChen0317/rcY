//! A repair already in QUIC must survive an application scheduling stall.
use std::time::Duration;

use bytes::Bytes;
use iroh::{Endpoint, endpoint::presets};
use rc_proto::proto::{FrameHeader, KeyframeStreamHeader, Msg};
use rc_stream::{fec::{FrameEncoder, ShardLayout}, wire::Resend};
use rc_viewer::video_rx::{self, FramePush, RxEvent};
use tokio::{sync::mpsc, time};

#[tokio::test]
async fn repair_waiting_in_quic_precedes_playout_timeout() {
    time::timeout(Duration::from_secs(10), exercise()).await.expect("loopback stalled");
}

async fn exercise() {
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
    let reader = video_rx::run(viewer.clone(), ctrl, Some(rx), |d| {
        frames.send(d.frame).unwrap();
        FramePush::Queued
    }, |_| {}, || false, |_| {});
    tokio::pin!(reader);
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
            if let Some(resend) = Resend::parse(&d) {
                assert_eq!(resend.frame, 11);
                break;
            }
        }
        packet(11)
    };
    let repair = tokio::select! {
        _ = &mut reader => panic!("reader stopped before resend"),
        repair = drive => repair,
    };
    // Suspend only the application, leaving the QUIC endpoint running. Verify
    // that the missing frame has arrived before crossing the reader deadline.
    let received = viewer.stats().frame_rx.datagram;
    host.send_datagram(repair).unwrap();
    while viewer.stats().frame_rx.datagram == received { tokio::task::yield_now().await; }
    time::sleep(rc_proto::reorder::FRAME_DEADLINE).await;
    for id in [11, 12] {
        tokio::select! {
            _ = &mut reader => panic!("reader stopped during recovery"),
            msg = messages.recv() => panic!("unexpected recovery request: {msg:?}"),
            frame = shown.recv() => assert_eq!(frame, Some(id)),
        }
    }
    assert!(messages.try_recv().is_err());
    viewer.close(0u32.into(), b"done");
}
