//! One datagram reader per connection. Playback queues, audio sinks and diagnostics
//! belong to the endpoint, but ACK timing, repair and ordering do not.

use std::{
    collections::{HashMap, VecDeque},
    time::{Duration, Instant},
};

use bytes::Bytes;
use iroh::endpoint::Connection;
use rc_proto::{
    proto::{FrameHeader, KeyframeStreamHeader, Msg},
    reorder::{Delivered, FRAME_LINGER, REPORT_EVERY, Reorder},
};
use rc_stream::{
    fec::Assembler,
    wire::{self, Ack, Resend, ShardHeader, T_AUDIO, T_AUDIO_RED},
};
use tokio::sync::mpsc;

pub const MAX_KEYFRAME_BYTES: u32 = 16 * 1024 * 1024;
const READ_BATCH: usize = 64;
// A repair can sit behind an entire burst (97 frames on the #18 LAN,
// often two shards per frame). Take a bounded snapshot, never re-poll
// a busy socket until it's empty or wait for another packet.
const DEADLINE_BATCH: usize = READ_BATCH * 4;

pub async fn read_keyframe_stream(
    recv: &mut iroh::endpoint::RecvStream,
) -> Result<(KeyframeStreamHeader, Bytes), Option<u32>> {
    let mut hdr = [0u8; KeyframeStreamHeader::SIZE];
    if recv.read_exact(&mut hdr).await.is_err() {
        let _ = recv.stop(0u32.into());
        return Err(None);
    }
    let Some(header) = KeyframeStreamHeader::parse(&hdr, MAX_KEYFRAME_BYTES) else {
        let _ = recv.stop(0u32.into());
        return Err(None);
    };
    let mut payload = vec![0u8; header.len as usize];
    if recv.read_exact(&mut payload).await.is_err() {
        let _ = recv.stop(0u32.into());
        return Err(Some(header.epoch));
    }
    Ok((header, payload.into()))
}

pub enum FramePush {
    Queued,
    DroppedPFrame,
    Closed,
}

/// Reliable keyframe stream and lifecycle events fed into `video_rx::run` so it
/// stays the single owner of `Reorder` and `Assembler`.
pub enum RxEvent {
    Keyframe { header: KeyframeStreamHeader, payload: Bytes },
    KeyDecoded { epoch: u32, frame: u32 },
    /// Restart recovery; when `Some(epoch)`, only restart if that epoch is still active.
    RestartEpoch(Option<u32>),
    ExpectPathEpoch(u64),
    PathEpoch(u64),
}

/// Synchronous taps for tracing and counters, not a second media queue.
pub enum Sample {
    Shard(ShardHeader, usize),
    Complete(u32),
    Resend(u32),
    Picture { frame: u32, host_us: u32, bytes: usize, recovered: bool },
    Recovered(Duration, Option<Duration>),
    Loss { missing: Option<u32>, asked: bool },
    Report {
        key_requests: u64,
        lost: u64,
        resend_asked: u64,
        resend_saved: u64,
        failed: u16,
        path_epoch: u64,
        rx_bytes_delta: u64,
        span: Duration,
    },
}

struct Pictures {
    asm: Assembler,
    ro: Reorder,
    recent_acked: VecDeque<u32>,
    /// Tracks `(path_epoch, repaired)` for assembled frames until `push()` confirms they are queued.
    assembled_meta: HashMap<(u32, u32), (u64, bool)>,
}

impl Pictures {
    fn new() -> Self {
        Self {
            asm: Assembler::new(FRAME_LINGER),
            ro: Reorder::default(),
            recent_acked: VecDeque::with_capacity(64),
            assembled_meta: HashMap::new(),
        }
    }

    fn expire(&mut self, now: Instant) {
        self.asm.set_linger(self.ro.frame_linger());
        self.asm.expire(now);
    }

    fn push(
        &mut self,
        datagram: &[u8],
        now: Instant,
        out: &mut Vec<Delivered>,
        ack: impl FnOnce(Ack),
        sample: &mut impl FnMut(Sample),
    ) {
        if let Some((h, _)) = ShardHeader::parse(datagram)
            && self.asm.accepts_path_epoch(u64::from(h.path_epoch))
        {
            sample(Sample::Shard(h, datagram.len()));
        }
        let Some(c) = self.asm.push_with_progress(datagram, now, |frame| {
            self.ro.on_shard(self.ro.epoch(), frame, now);
        }) else { return };
        sample(Sample::Complete(c.frame));
        let mut prev_mask = 0u32;
        for &f in &self.recent_acked {
            let diff = c.frame.wrapping_sub(f);
            if (1..=32).contains(&diff) {
                prev_mask |= 1u32 << (diff - 1);
            }
        }
        if self.recent_acked.len() == 64 {
            self.recent_acked.pop_front();
        }
        self.recent_acked.push_back(c.frame);
        // ACK assembly, not playout: out-of-order frames can wait for their predecessors.
        ack(Ack { frame: c.frame, recovered: c.recovered, resent: c.resent, prev_mask });

        let Some((header, body)) = FrameHeader::parse(&c.data) else { return };
        let bytes = c.data.len();
        let body_at = bytes - body.len();
        let epoch = self.ro.epoch();
        self.assembled_meta.insert((epoch, c.frame), (c.path_epoch, c.recovered || c.resent));
        sample(Sample::Picture { frame: c.frame, host_us: header.host_us, bytes, recovered: c.recovered });
        let d = Delivered {
            epoch,
            frame: c.frame,
            header,
            data: Bytes::from_owner(self.asm.pooled_data(c.data)).slice(body_at..),
            complete_at: now,
        };
        self.ro.push_into(d, now, out);
    }

    fn note_queued(&mut self, epoch: u32, frame: u32) {
        if let Some((path_epoch, repaired)) = self.assembled_meta.remove(&(epoch, frame)) {
            self.asm.note_valid_frame(path_epoch, repaired);
        }
    }

    fn clear_meta(&mut self) {
        self.assembled_meta.clear();
    }
}

// When a timer fires, check for packets already buffered by QUIC before
// discarding a partial frame or abandoning its reference chain. Do not
// wait for another packet or let a busy path defer a timer indefinitely.
async fn ready_batch<E>(read: impl std::future::Future<Output = Result<usize, E>>) -> Result<usize, E> {
    tokio::select! {
        biased;
        result = read => result,
        _ = std::future::ready(()) => Ok(0),
    }
}

pub async fn run(
    conn: Connection,
    ctrl: mpsc::UnboundedSender<Msg>,
    mut rx_events: Option<mpsc::UnboundedReceiver<RxEvent>>,
    mut push: impl FnMut(Delivered) -> FramePush,
    mut audio: impl FnMut(Bytes),
    mut drop_shard: impl FnMut() -> bool,
    mut sample: impl FnMut(Sample),
) {
    let mut first_idr_since = Some(Instant::now());
    let mut rx = Pictures::new();
    let mut tick = tokio::time::interval(REPORT_EVERY);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut delivered = Vec::new();
    let mut prev_key_requests = 0u64;
    let mut prev_lost = 0u64;
    let mut prev_resends = (0u64, 0u64);
    let mut prev_report_epoch: Option<u64> = None;
    let mut prev_rx_bytes = 0u64;
    let mut prev_report_at: Option<Instant> = None;
    let mut packets = vec![Bytes::new(); DEADLINE_BATCH];
    let mut acks = Vec::with_capacity(READ_BATCH);
    enum Wake { Data(usize), Deadline, Report }
    loop {
        // Both timers stop while there is nothing to look for or report.
        let now = Instant::now();
        let deadline = rx.ro.next_deadline(now);
        let reporting = deadline.is_some() || rx.asm.has_partials();
        let wake = if deadline.is_some_and(|d| d <= now) {
            Wake::Deadline
        } else { tokio::select! {
            n = conn.read_many_datagrams(&mut packets[..READ_BATCH]) => match n {
                Ok(n) => Wake::Data(n),
                Err(_) => return,
            },
            ev = async {
                match rx_events.as_mut() {
                    Some(rx) => rx.recv().await,
                    None => std::future::pending().await,
                }
            } => {
                let Some(ev) = ev else {
                    rx_events = None;
                    continue;
                };
                let now = Instant::now();
                match ev {
                    RxEvent::Keyframe { header, payload } => {
                        let bytes = payload.len();
                        if let Some(d) = rx.ro.keyframe_received(header, payload, now) {
                            sample(Sample::Picture {
                                frame: d.frame,
                                host_us: d.header.host_us,
                                bytes,
                                recovered: false,
                            });
                            delivered.push(d);
                            if !deliver_frames(&mut rx, &ctrl, &mut delivered, &mut first_idr_since, &mut push, now) {
                                return;
                            }
                        }
                    }
                    RxEvent::KeyDecoded { epoch, frame } => {
                        if let Some(msg) = rx.ro.key_decoded(epoch, frame) {
                            let _ = ctrl.send(msg);
                        }
                        if let Some((after, still)) = rx.ro.recovered.take() {
                            sample(Sample::Recovered(after, still));
                        }
                    }
                    RxEvent::RestartEpoch(target_epoch) => {
                        let epoch = target_epoch.unwrap_or_else(|| rx.ro.epoch());
                        if let Some(msg) = rx.ro.restart_epoch(epoch) {
                            rx.clear_meta();
                            let _ = ctrl.send(msg);
                            sample(Sample::Loss { missing: None, asked: true });
                        }
                    }
                    RxEvent::ExpectPathEpoch(epoch) => {
                        rx.asm.expect_path_epoch(epoch);
                    }
                    RxEvent::PathEpoch(epoch) => {
                        rx.asm.set_path_epoch(epoch);
                        let cur = rx.asm.path_epoch();
                        rx.assembled_meta.retain(|_, (pe, _)| *pe == cur);
                    }
                }
                continue;
            }
            _ = tokio::time::sleep_until(deadline.unwrap_or(now).into()), if deadline.is_some() => Wake::Deadline,
            _ = tick.tick(), if reporting => Wake::Report,
        }};
        let count = match wake {
            Wake::Data(n) => n,
            // Start the reliable key handshake before reading any deltas.
            Wake::Deadline if rx.ro.next().is_none() => 0,
            _ => match ready_batch(conn.read_many_datagrams(&mut packets)).await {
                Ok(n) => n,
                Err(_) => return,
            },
        };
        for batch in packets[..count].chunks_mut(READ_BATCH) {
            for packet in batch {
                let d = std::mem::take(packet);
                if matches!(d.first(), Some(&T_AUDIO | &T_AUDIO_RED)) {
                    audio(d);
                    continue;
                }
                if !wire::is_shard(&d) || drop_shard() { continue; }
                let now = Instant::now();
                let ack = |a: Ack| acks.push(Bytes::copy_from_slice(&a.encode()));
                rx.push(&d, now, &mut delivered, ack, &mut sample);
                if !deliver_frames(&mut rx, &ctrl, &mut delivered, &mut first_idr_since, &mut push, now) {
                    flush_acks(&conn, &mut acks);
                    return;
                }
                if let Some((after, still)) = rx.ro.recovered.take() {
                    sample(Sample::Recovered(after, still));
                }
            }
            flush_acks(&conn, &mut acks);
        }
        match wake {
            Wake::Data(_) => {}
            Wake::Deadline => run_deadline(&mut rx, &conn, &ctrl, Instant::now(), &mut sample),
            Wake::Report => {
                let now = Instant::now();
                rx.ro.rtt = Duration::from_secs_f64(rc_net::net::selected_path(&conn).1.max(0.0) / 1000.0);
                // Both timers may have elapsed while the reader was asleep.
                // Register a due repair before expiring its partial shards.
                if rx.ro.next_deadline(now).is_some_and(|d| d <= now) {
                    run_deadline(&mut rx, &conn, &ctrl, now, &mut sample);
                }
                // Shards sent again must still find their frame.
                rx.expire(now);
                let r = rx.asm.take_report();
                if r.shards_expected > 0 {
                    let _ = conn.send_datagram(r.encode().into());
                }
                let (rx_bytes_delta, span) = if prev_report_epoch == Some(r.path_epoch) {
                    (
                        r.rx_bytes.saturating_sub(prev_rx_bytes),
                        prev_report_at
                            .map_or(REPORT_EVERY, |at| now.saturating_duration_since(at))
                            .min(REPORT_EVERY * 2),
                    )
                } else {
                    (r.rx_bytes, REPORT_EVERY)
                };
                prev_report_epoch = Some(r.path_epoch);
                prev_rx_bytes = r.rx_bytes;
                prev_report_at = Some(now);
                sample(Sample::Report {
                    key_requests: rx.ro.key_requests - prev_key_requests,
                    lost: rx.ro.lost - prev_lost,
                    resend_asked: rx.ro.resend_asked - prev_resends.0,
                    resend_saved: rx.ro.resend_saved - prev_resends.1,
                    failed: r.frames_failed,
                    path_epoch: r.path_epoch,
                    rx_bytes_delta,
                    span,
                });
                prev_key_requests = rx.ro.key_requests;
                prev_lost = rx.ro.lost;
                prev_resends = (rx.ro.resend_asked, rx.ro.resend_saved);
            }
        }
    }
}

// Only group ACKs for packets already present in this read. One driver wake
// suffices, but every frame still carries its own RTT sample and repair bits.
fn flush_acks(conn: &Connection, acks: &mut Vec<Bytes>) {
    match acks.len() {
        0 => {}
        1 => { let _ = conn.send_datagram(acks.pop().unwrap()); }
        _ => {
            let _ = conn.send_many_datagrams(acks);
            acks.clear();
        }
    }
}

fn deliver_frames(
    rx: &mut Pictures,
    ctrl: &mpsc::UnboundedSender<Msg>,
    delivered: &mut Vec<Delivered>,
    first_idr_since: &mut Option<Instant>,
    push: &mut impl FnMut(Delivered) -> FramePush,
    now: Instant,
) -> bool {
    for f in delivered.drain(..) {
        let epoch = f.epoch;
        let frame = f.frame;
        // Assembly time is carried by the reordered frame. Report it only
        // after the decoder queue accepted a complete keyframe, once per reader.
        let first_idr = first_idr_since.filter(|_| f.header.key && !f.data.is_empty())
            .map(|start| (start, f.frame, f.complete_at));
        match push(f) {
            FramePush::Queued => {
                rx.note_queued(epoch, frame);
                if let Some((start, frame, assembled)) = first_idr {
                    *first_idr_since = None;
                    tracing::info!(frame, assembled_us = assembled.duration_since(start).as_micros() as u64,
                        queued_us = start.elapsed().as_micros() as u64, "first_idr_assembled");
                }
            }
            FramePush::DroppedPFrame => {
                // The frames after it cannot be decoded either.
                if let Some(msg) = rx.ro.mark_need_key(epoch, now) {
                    rx.clear_meta();
                    let _ = ctrl.send(msg);
                }
                break;
            }
            FramePush::Closed => return false,
        }
    }
    true
}

fn run_deadline(
    rx: &mut Pictures,
    conn: &Connection,
    ctrl: &mpsc::UnboundedSender<Msg>,
    now: Instant,
    sample: &mut impl FnMut(Sample),
) {
    for f in rx.ro.resends(now) {
        if let Some(shards) = rx.asm.wanted(f)
            && conn.send_datagram(Resend { frame: f, shards }.encode().into()).is_ok()
        {
            sample(Sample::Resend(f));
        }
    }
    let lost = rx.ro.lost;
    let prev_next = rx.ro.next();
    let asked_msg = rx.ro.tick(now);
    let asked = asked_msg.is_some();
    if let Some(msg) = asked_msg {
        rx.clear_meta();
        let _ = ctrl.send(msg);
    }
    if rx.ro.lost > lost || asked {
        let missing = (rx.ro.lost > lost).then(|| prev_next.unwrap_or(0));
        sample(Sample::Loss { missing, asked });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rc_stream::fec::{FrameEncoder, ShardLayout};

    fn make_keyframe_stream(epoch: u32, frame: u32, body: &[u8]) -> (KeyframeStreamHeader, Bytes) {
        let fh = FrameHeader { key: true, hevc: false, yuv444: false, width: 640, height: 480, host_us: frame };
        let mut payload = fh.to_bytes().to_vec();
        payload.extend_from_slice(body);
        let h = KeyframeStreamHeader { epoch, codec: 0, frame, len: payload.len() as u32 };
        (h, Bytes::from(payload))
    }

    fn start_epoch(rx: &mut Pictures, now: Instant) -> u32 {
        let Some(Msg::NeedKey { epoch }) = rx.ro.tick(now) else {
            panic!("expected initial NeedKey");
        };
        let (kh, payload) = make_keyframe_stream(epoch, 10, &[10u8; 12]);
        let key = rx.ro.keyframe_received(kh, payload, now).expect("keyframe accepted");
        assert_eq!((key.epoch, key.frame), (epoch, 10));
        assert_eq!(rx.ro.key_decoded(epoch, 10), Some(Msg::KeyReady { epoch, frame: 10 }));
        epoch
    }

    #[test]
    fn queued_repair_precedes_a_late_timeout_without_waiting_for_new_packets() {
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let t = Instant::now();
        let mut rx = Pictures::new();
        start_epoch(&mut rx, t);
        rx.ro.rtt = Duration::from_millis(10);
        let h = FrameHeader { key: false, hevc: false, yuv444: false, width: 64, height: 64, host_us: 11 };
        let layout = ShardLayout::new(h.to_bytes().len() + 12, 1200);
        let mut enc = FrameEncoder::new();
        let mut packet = |f| {
            let encoded = enc.encode_frame_parts_with_layout(f, 0, &h.to_bytes(), &[1; 12], layout);
            Bytes::copy_from_slice(encoded.iter().next().unwrap())
        };
        let mut out = Vec::new();
        rx.push(&packet(12), t, &mut out, |_| {}, &mut |_| {});
        assert_eq!(rx.ro.resends(t + Duration::from_millis(3)), [11]);
        let wake = t + Duration::from_millis(79);
        assert!(rx.ro.next_deadline(wake).unwrap() < wake);
        // A repair reached the socket before the reader was scheduled again.
        let mut buf = [Bytes::new()];
        let n = rt.block_on(ready_batch(async {
            buf[0] = packet(11);
            Ok::<_, ()>(1)
        })).unwrap();
        for d in &buf[..n] { rx.push(d, wake, &mut out, |_| {}, &mut |_| {}); }
        assert_eq!(rx.ro.tick(wake), None);
        assert_eq!(out.iter().map(|d| d.frame).collect::<Vec<_>>(), [11, 12]);
        assert_eq!((rx.ro.lost, rx.ro.resend_saved), (0, 1));
        assert_eq!(rt.block_on(ready_batch(std::future::pending::<Result<usize, ()>>())), Ok(0));
        assert_eq!(rt.block_on(ready_batch(std::future::ready(Err("closed")))), Err("closed"));
    }

    #[test]
    fn issue18_a_partial_tail_survives_the_measured_radio_pause() {
        let t = Instant::now();
        let ms = |n| t + Duration::from_millis(n);
        let mut rx = Pictures::new();
        start_epoch(&mut rx, t);
        rx.ro.rtt = Duration::from_millis(30);
        let h = FrameHeader { key: false, hevc: false, yuv444: false, width: 64, height: 64, host_us: 4700 };
        let hdr = h.to_bytes();
        let body = vec![1; 11_729 - hdr.len()];
        let mut enc = FrameEncoder::new();
        let encoded = enc.encode_frame_parts_with_layout(11, 0, &hdr, &body, ShardLayout::new(11_729, 1341));
        let mut packets = encoded.iter();
        let mut out = Vec::new();
        assert_eq!(packets.len(), 9);
        for packet in packets.by_ref().take(8) {
            rx.push(packet, t, &mut out, |_| panic!("partial ACK"), &mut |_| {});
        }
        assert_eq!(rx.ro.resends(ms(50)), [11]);
        assert_eq!(rx.asm.wanted(11).unwrap(), [8]);
        // In the LAN trace, 276.5 ms separated the first shard from the rest.
        // No newer frame arrived during that interval. Thirty more
        // complete deltas followed immediately, all depending on it.
        rx.expire(ms(250));
        assert_eq!(rx.ro.tick(ms(250)), None);
        let last = wire::resent_shard(packets.next().unwrap());
        rx.push(&last, ms(277), &mut out, |ack| assert!(ack.resent), &mut |_| {});
        for frame in 12..=41 {
            let next = enc.encode_frame_parts_with_layout(frame, 0, &hdr, &[1], ShardLayout::new(hdr.len() + 1, 1341));
            rx.push(&next[0], ms(278), &mut out, |_| {}, &mut |_| {});
        }
        assert!(out.iter().map(|d| d.frame).eq(11..=41));
        assert_eq!((rx.ro.lost, rx.ro.resend_saved), (0, 1));
    }

    #[test]
    fn tail_repair_keeps_partial_shards_until_the_playout_deadline() {
        let t = Instant::now();
        let ms = |n| t + Duration::from_millis(n);
        let mut rx = Pictures::new();
        start_epoch(&mut rx, t);
        rx.ro.rtt = Duration::from_millis(50);
        let h = FrameHeader { key: false, hevc: false, yuv444: false, width: 64, height: 64, host_us: 11 };
        let layout = ShardLayout::new(h.to_bytes().len() + 12, wire::SHARD_HDR + 12);
        let mut encoder = FrameEncoder::new();
        let encoded = encoder.encode_frame_parts_with_layout(11, 0, &h.to_bytes(), &[1; 12], layout);
        let mut packets = encoded.iter();
        let mut out = Vec::new();
        let first = packets.next().unwrap();
        rx.push(first, t, &mut out, |_| panic!("partial ACK"), &mut |_| {});
        rx.push(first, ms(49), &mut out, |_| panic!("duplicate ACK"), &mut |_| {});
        assert_eq!(rx.ro.resends(ms(50)), [11]);
        rx.ro.rtt = Duration::from_millis(10);
        rx.expire(ms(165));
        assert_eq!(rx.ro.tick(ms(170)), None);
        rx.push(packets.next().unwrap(), ms(170), &mut out, |_| {}, &mut |_| {});
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].frame, 11);
        assert_eq!(rx.ro.next_deadline(ms(170)), None);
    }

    #[test]
    fn ack_recovered_frame_and_reorder_before_playout() {
        let now = Instant::now();
        let mut rx = Pictures::new();
        let epoch = start_epoch(&mut rx, now);
        let mut encoder = FrameEncoder::new();
        let mut acks = Vec::new();
        let mut delivered = Vec::new();
        for frame in [11u32, 13, 12] {
            let header = FrameHeader { key: frame == 11, hevc: false, yuv444: false, width: 640, height: 480, host_us: frame };
            let body = [frame as u8; 12];
            let data_only = ShardLayout::new(header.to_bytes().len() + body.len(), wire::SHARD_HDR + 12);
            // Frame 11 gets parity so we can drop one data shard and verify RS recovery.
            let layout = if frame == 11 {
                assert_eq!(data_only.data_shards(), 2);
                data_only.with_parity(2)
            } else {
                data_only
            };
            let encoded = encoder.encode_frame_parts_with_layout(frame, 0, &header.to_bytes(), &body, layout);
            let shards: Vec<&[u8]> = encoded.iter().collect();
            for (i, pkt) in shards.into_iter().enumerate() {
                if frame == 11 && i == 0 {
                    continue;
                }
                rx.push(pkt, now, &mut delivered, |a| acks.push(a), &mut |_| {});
            }
            if frame == 13 {
                assert_eq!(acks[1].frame, 13);
                assert_eq!(acks[1].prev_mask, 0b10);
                assert_eq!(delivered.len(), 1);
            }
        }
        assert_eq!(acks[2].prev_mask, 1);
        assert_eq!(delivered.iter().map(|d| (d.epoch, d.frame)).collect::<Vec<_>>(), [(epoch, 11), (epoch, 12), (epoch, 13)]);
        for d in delivered {
            assert_eq!(d.header.host_us, d.frame);
            assert_eq!(&d.data[..], &[d.frame as u8; 12]);
            rx.note_queued(d.epoch, d.frame);
        }
        let report = rx.asm.take_report();
        assert_eq!(report.valid_frames, 3);
        assert_eq!(report.repaired_on_time, 1);
    }

    #[test]
    fn keyframe_stream_and_stale_path_epoch_filtering() {
        let now = Instant::now();
        let mut rx = Pictures::new();
        rx.asm.set_path_epoch(5);
        assert_eq!(rx.ro.tick(now), Some(Msg::NeedKey { epoch: 1 }));

        // Stale recovery epoch keyframe is ignored.
        let (stale_kh, stale_payload) = make_keyframe_stream(0, 1, &[1u8; 8]);
        assert!(rx.ro.keyframe_received(stale_kh, stale_payload, now).is_none());

        // Matching epoch keyframe requires key_decoded to emit KeyReady and open P-frame gate.
        let (kh, payload) = make_keyframe_stream(1, 1, &[1u8; 8]);
        let key = rx.ro.keyframe_received(kh, payload, now).expect("current epoch keyframe");
        assert_eq!(key.frame, 1);
        assert_eq!(rx.ro.key_decoded(1, 1), Some(Msg::KeyReady { epoch: 1, frame: 1 }));

        // Stale path_epoch datagram is ignored by Assembler; current path_epoch completes.
        let mut enc = FrameEncoder::new();
        let fh = FrameHeader { key: false, hevc: false, yuv444: false, width: 64, height: 64, host_us: 2 };
        let body = [2u8; 12];
        let layout = ShardLayout::new(fh.to_bytes().len() + body.len(), wire::SHARD_HDR + 12);
        let stale = enc.encode_frame_parts_with_layout(2, 4, &fh.to_bytes(), &body, layout);
        let mut out = Vec::new();
        for pkt in stale.iter() {
            rx.push(pkt, now, &mut out, |_| panic!("stale path_epoch must not ack"), &mut |_| {});
        }
        assert!(out.is_empty());

        let cur = enc.encode_frame_parts_with_layout(2, 5, &fh.to_bytes(), &body, layout);
        let mut acks = Vec::new();
        for pkt in cur.iter() {
            rx.push(pkt, now, &mut out, |a| acks.push(a), &mut |_| {});
        }
        assert_eq!(acks.len(), 1);
        assert_eq!(out.len(), 1);
        rx.note_queued(out[0].epoch, out[0].frame);
        let r = rx.asm.take_report();
        assert_eq!((r.path_epoch, r.valid_frames), (5, 1));
    }
}
