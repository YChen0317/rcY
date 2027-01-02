//! Host side of the video stream: accounts wire bytes in a single `ByteLedger`,
//! delivers recovery keyframes on `STREAM_KEYFRAME`, and hands datagram shards
//! directly to native QUIC BBRv3 pacing.

use std::{
    collections::{HashMap, VecDeque},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use bytes::Bytes;
use iroh::endpoint::{Connection, VarInt};
use rc_proto::reorder::FRAME_DEADLINE;
use rc_stream::{
    fec::{FrameEncoder, ShardLayout},
    ledger::{ByteLedger, DeliverySample, PathSignal, RtxOnce, VideoGrant},
    wire::{self, Ack, Report, Resend, ShardHeader, T_ACK, T_REPORT, T_RESEND},
};
use tokio::task::AbortHandle;

use crate::{
    net::{self, SEND_BUFFER},
    proto::{HostStats, KeyframeStreamHeader, STREAM_KEYFRAME},
    stats::percentile,
};

pub const REPORT_EVERY: Duration = Duration::from_millis(100);
const PLAYOUT_BUDGET: Duration = Duration::from_millis(80);
const FRAME_TIMEOUT: Duration = Duration::from_millis(500);
const MAX_FRAME_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_DATAGRAM: usize = 1400;
const MIN_PAYLOAD_BYTES: usize = 512;
const MIN_ENCODER_BPS: u64 = 250_000;
const STARTUP_GRACE: Duration = Duration::from_secs(1);
const PRESSURE_HOLD: Duration = Duration::from_millis(500);
const CONTROL_QUEUE_QUIET: Duration = Duration::from_millis(10);
const QUEUE_DELAY: Duration = Duration::from_millis(40);
const RESEND_KEEP: Duration = Duration::from_secs(2);
const RESEND_KEEP_BYTES: usize = 16 << 20;

/// Odd generations block output. Work begun before a privacy switch never becomes valid again.
#[derive(Default)]
pub struct OutputFence {
    generation: AtomicU64,
    pending: AtomicU64,
    closed: AtomicBool,
}

/// While queued, privacy enable owns an independent hold. Resuming an older
/// topology operation changes the generation, never the queued hold count.
pub(crate) struct PrivacyHold(Arc<OutputFence>);

impl Drop for PrivacyHold {
    fn drop(&mut self) { self.0.pending.fetch_sub(1, Ordering::Release); }
}

impl OutputFence {
    pub(crate) fn hold(self: &Arc<Self>) -> PrivacyHold {
        self.pending.fetch_add(1, Ordering::AcqRel);
        PrivacyHold(self.clone())
    }
    pub fn generation(&self) -> u64 { self.generation.load(Ordering::Acquire) }
    pub(crate) fn close(&self) { self.closed.store(true, Ordering::Release); }
    pub fn permits(&self, generation: u64) -> bool {
        generation & 1 == 0 && self.pending.load(Ordering::Acquire) == 0
            && !self.closed.load(Ordering::Acquire) && self.generation() == generation
    }
    pub fn block(&self) -> bool { self.generation.fetch_or(1, Ordering::AcqRel) & 1 == 0 }
    pub fn block_generation(&self, generation: u64) -> Option<u64> {
        let blocked = generation.wrapping_add(1);
        (generation & 1 == 0 && self.generation.compare_exchange(
            generation, blocked, Ordering::AcqRel, Ordering::Acquire,
        ).is_ok()).then_some(blocked)
    }
    pub fn resume(&self) { self.generation.fetch_add(1, Ordering::Release); }
    pub fn resume_verified(&self, blocked: u64, verified: bool) -> bool {
        verified && blocked & 1 != 0 && self.generation.compare_exchange(
            blocked, blocked.wrapping_add(1), Ordering::Release, Ordering::Relaxed,
        ).is_ok()
    }
}

/// Codec changes are ordered within one authenticated stream. Zero is the
/// initial Hello; never exceed capabilities negotiated there.
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CodecPreference {
    pub epoch: u32,
    hevc: bool,
    yuv444: bool,
}

impl CodecPreference {
    pub fn update(&mut self, hevc: bool, yuv444: bool, epoch: u32) -> bool {
        if epoch <= self.epoch { return false; }
        *self = Self { epoch, hevc, yuv444: hevc && yuv444 };
        true
    }

    pub fn allowed(self, hevc: bool, yuv444: bool) -> (bool, bool) {
        let h = hevc && (self.epoch == 0 || self.hevc);
        (h, h && yuv444 && (self.epoch == 0 || self.yuv444))
    }
}

pub enum Plan {
    Skip,
    /// Encode it. `chosen` is the target bitrate.
    Encode { chosen: u32 },
}

#[derive(Default)]
struct Second {
    sent: u64,
    skipped: u64,
    bytes: u64,
    frame_rtt: Vec<f64>,
    host_us: Vec<f64>,
    encode_us: Vec<f64>,
    size_ratio: Vec<f64>,
    queued_max: usize,
    big: Vec<(usize, usize, bool)>,
    resend_requests: u64,
    resent_shards: u64,
}

/// Contiguous FEC shard slab shared with the resend cache.
#[derive(Clone)]
struct PacketSlab {
    slab: Bytes,
    pkt_len: usize,
    count: usize,
}

impl PacketSlab {
    fn new(slab: Bytes, pkt_len: usize) -> Self {
        let count = if pkt_len == 0 { 0 } else { slab.len() / pkt_len };
        Self { slab, pkt_len, count }
    }

    fn len(&self) -> usize { self.count }
    fn byte_len(&self) -> usize { self.slab.len() }

    fn slice_at(&self, i: usize) -> Option<&[u8]> {
        if i >= self.count { return None; }
        let start = i * self.pkt_len;
        Some(&self.slab[start..start + self.pkt_len])
    }

    fn packet(&self, i: usize) -> Option<Bytes> {
        if i >= self.count { return None; }
        let start = i * self.pkt_len;
        Some(self.slab.slice(start..start + self.pkt_len))
    }
}

struct SentEntry {
    frame: u32,
    path_epoch: u64,
    sent_at: Instant,
    deadline: Instant,
    rtx: RtxOnce,
    packets: PacketSlab,
}

/// Recent frames cached for bounded single-round selective retransmission.
#[derive(Default)]
struct Sent {
    generation: u64,
    frames: VecDeque<SentEntry>,
    bytes: usize,
}

impl Sent {
    fn add(&mut self, generation: u64, frame: u32, path_epoch: u64, now: Instant, deadline: Instant, packets: PacketSlab) {
        if self.generation != generation { *self = Self { generation, ..Self::default() }; }
        self.bytes += packets.byte_len();
        self.frames.push_back(SentEntry {
            frame, path_epoch, sent_at: now, deadline, rtx: RtxOnce::default(), packets,
        });
        while let Some(front) = self.frames.front()
            && (now.duration_since(front.sent_at) > RESEND_KEEP || self.bytes > RESEND_KEEP_BYTES)
        {
            self.bytes -= front.packets.byte_len();
            self.frames.pop_front();
        }
    }

    fn entry_mut(&mut self, frame: u32, path_epoch: u64) -> Option<&mut SentEntry> {
        self.frames.iter_mut().rev().find(|e| e.frame == frame && e.path_epoch == path_epoch)
    }
}

impl SentEntry {
    fn repair_deadline(&self, now: Instant, rtt: Duration, pending: bool, selected: usize) -> Instant {
        // A late first shard can hide a missing neighbour just as long
        // as a whole missing frame. Reorder starts its return budget at
        // the request, not the original send. Keep small repairs within
        // the frame timeout and still charge the queue and a full RTT.
        if !pending || !(1..=2).contains(&selected) || rtt >= FRAME_DEADLINE {
            return self.deadline;
        }
        let budget = (rtt.mul_f64(1.5) + rc_proto::reorder::RESEND_SLACK).min(FRAME_DEADLINE);
        self.deadline.max((now + budget).min(self.sent_at + FRAME_TIMEOUT))
    }

    fn wanted(&self, r: &Resend) -> Vec<Bytes> {
        let pick = |p: &[u8]| Bytes::from(wire::resent_shard(p));
        if r.shards.is_empty() {
            let data = self.packets.slice_at(0).and_then(ShardHeader::parse).map_or(0, |(h, _)| h.data as usize);
            (0..data.min(self.packets.len())).filter_map(|i| self.packets.slice_at(i)).map(pick).collect()
        } else {
            r.shards.iter().filter_map(|&i| self.packets.slice_at(i as usize)).map(pick).collect()
        }
    }
}

#[derive(Clone, Copy)]
struct CleanAck {
    frame: u32,
    /// Last contiguous direct ACK, including a serialization-delayed batch.
    through: u32,
    rtt: Duration,
    received: Instant,
}

#[derive(Clone, Copy)]
struct EncoderStart {
    frame: u32,
    at: Instant,
    queued: usize,
    datagram_size: usize,
}

/// Samples taken *before* encoding. A single large picture skews the
/// peak even on a fast path. Only a queue that never drains between
/// plans can prove persistent delay at a lower measured delivery rate.
#[derive(Default)]
struct QueueSamples {
    peak: usize,
    low: usize,
    first: Option<Instant>,
    span: Duration,
}

impl QueueSamples {
    fn record(&mut self, now: Instant, queued: usize) {
        self.peak = self.peak.max(queued);
        if let Some(first) = self.first {
            self.low = self.low.min(queued);
            self.span = now.saturating_duration_since(first);
        } else {
            self.first = Some(now);
            self.low = queued;
        }
    }

    fn delayed(&self, bps: u64, now: Instant) -> bool {
        self.span >= QUEUE_DELAY
            && self.first.is_some_and(|t| now.saturating_duration_since(t) <= REPORT_EVERY * 2)
            && self.low >= 4 * MAX_DATAGRAM
            && self.low as u128 * 8000 >= bps as u128 * QUEUE_DELAY.as_millis()
    }
}

struct State {
    ledger: ByteLedger,
    max_bps: u64,
    last_bw_bps: u64,
    path_epoch: u64,
    pending_grant: Option<VideoGrant>,
    last_plan: Option<EncoderStart>,
    in_flight: HashMap<u32, (Instant, u64)>,
    clean_ack: Option<CleanAck>,
    /// Largest single frame while the ledger is repaying a burst. Never additive.
    burst_bytes: u64,
    frame: u32,
    sent_shard_bytes: u64,
    offered_frames: u64,
    sec: Second,
    /// Layer 2 recovery state: latest requested epoch, highest acked epoch, in-flight recovery
    /// IDR awaiting `KeyReady`, and abort handle for cancelling a stale `STREAM_KEYFRAME` send.
    recovery_epoch: u32,
    recovery_acked_epoch: u32,
    recovery_sent: Option<(u32, u32)>,
    recovery_abort: Option<AbortHandle>,
    red_ctrl: crate::audio::red::RedLevelCtrl,
    started_at: Instant,
    last_tx_at: Option<Instant>,
    tick_queue: QueueSamples,
    tick_tx_bytes: u64,
    last_bw_tick: Instant,
    pressure_until: Option<Instant>,
    overshoot: f64,
}

impl State {
    fn effective_bps(&self, _now: Instant) -> u64 {
        // Reserve 20% wire headroom for QUIC/UDP/shard headers, audio, and encoder VBR overshoot,
        // and back off encoder target proportionally when P-frames persistently overshoot budget.
        let target = ((self.last_bw_bps.saturating_mul(4) / 5) as f64 / self.overshoot) as u64;
        target.clamp(MIN_ENCODER_BPS.min(self.max_bps), self.max_bps)
    }

    fn on_native_bw(&mut self, native_bps: u64, low_rtt_direct: bool, tx_bps: u64, now: Instant) {
        let queued_peak = self.tick_queue.peak;
        let floor = MIN_ENCODER_BPS.min(self.max_bps);
        let wire_cap = self.max_bps.saturating_mul(5) / 4;
        let undersupplied_bps = match self.ledger.signal(now) {
            PathSignal::Undersupplied { media_bps } => Some(media_bps),
            _ => None,
        };
        let capped = undersupplied_bps
            .map_or(native_bps, |u| native_bps.min(u))
            .clamp(floor, wire_cap);
        let in_startup = now.saturating_duration_since(self.started_at) < STARTUP_GRACE
            || (self.recovery_epoch > 0 && self.recovery_acked_epoch == 0);
        // Keep the high threshold for single peaks. A smaller backlog that
        // persists at the measured rate also needs to drain after a rate drop.
        let queue_pressure_bytes = (self.last_bw_bps / 200).max(32_768) as usize;
        // On a short direct path QUIC paces individual bursts. Lower the
        // ledger rate only while a queue persists or delivery falls short.
        // A single large frame must not latch five more low BBR samples.
        let hard_queue = !in_startup && queued_peak >= queue_pressure_bytes
            && (!low_rtt_direct || self.tick_queue.delayed(self.last_bw_bps, now));
        if hard_queue || undersupplied_bps.is_some() {
            self.pressure_until = Some(now + PRESSURE_HOLD);
        } else if low_rtt_direct {
            self.pressure_until = None;
        }
        // A brief radio pause can also leave a small queue on an
        // app-limited link. Only reduce the rate for a smaller backlog
        // while demand reaches the measured capacity. Never extrapolate
        // that sample into five more reductions after the queue drains.
        let delayed = !in_startup && native_bps < self.last_bw_bps && tx_bps >= native_bps
            && self.tick_queue.delayed(native_bps, now);
        let under_pressure = delayed || self.pressure_until.is_some_and(|u| now <= u);
        if capped <= self.last_bw_bps {
            if !under_pressure {
                // App-limited BBRv3 stays at or below last_bw_bps when encoder outputs less than ceiling;
                // relax ceiling smoothly upward whenever the stream is active with an empty send queue.
                if self.last_bw_bps < wire_cap && queued_peak == 0 && tx_bps > 0 {
                    let next = (self.last_bw_bps + (self.last_bw_bps / 25).max(80_000)).min(wire_cap);
                    self.last_bw_bps = next;
                    let epoch = self.path_epoch;
                    self.ledger.set_path(epoch, next, now);
                }
                return;
            }
            if capped < self.last_bw_bps {
                // Damp downward drops to at most -25% per 100 ms tick so a single transient hiccup
                // cannot snap the encoder down to a stale app-limited BBR floor.
                let next = (self.last_bw_bps * 3 / 4).max(capped);
                self.last_bw_bps = next;
                let epoch = self.path_epoch;
                self.ledger.set_path(epoch, next, now);
            }
            return;
        }
        self.last_bw_bps = capped;
        let epoch = self.path_epoch;
        self.ledger.set_path(epoch, capped, now);
    }

    fn start_batch(&mut self, now: Instant, layout: ShardLayout) -> u32 {
        if let Some(plan) = &mut self.last_plan {
            plan.datagram_size = layout.datagram_size();
        }
        self.start_datagram(now, layout.wire_bytes())
    }

    fn start_datagram(&mut self, now: Instant, bytes: usize) -> u32 {
        let f = self.frame;
        self.frame = self.frame.wrapping_add(1);
        if self.last_tx_at.is_none_or(|t| now.saturating_duration_since(t) > PLAYOUT_BUDGET)
            && self.clean_ack.is_none_or(|ack| now.saturating_duration_since(ack.received) > PLAYOUT_BUDGET)
        {
            self.clean_ack = None;
        }
        self.last_tx_at = Some(now);
        // Register before the first send: a loopback or LAN ACK can race the
        // final send_datagram returning to the capture thread.
        self.in_flight.insert(f, (now, bytes as u64));
        f
    }

    fn wire_time(&self, bytes: u64) -> Duration {
        Duration::from_secs_f64(bytes as f64 * 8.0 / self.last_bw_bps as f64)
    }

    fn pending_repair(&self, frame: u32) -> bool {
        self.in_flight.contains_key(&frame) && self.recovery_epoch == self.recovery_acked_epoch
    }

    fn on_ack(&mut self, ack: Ack, now: Instant) {
        if let Some((sent_at, bytes)) = self.in_flight.remove(&ack.frame) && !ack.resent {
            let rtt = now.saturating_duration_since(sent_at);
            self.sec.frame_rtt.push(rtt.as_secs_f64() * 1000.0);
            if self.recovery_sent.is_none() && !ack.recovered
                && self.clean_ack.is_none_or(|a| self.frame.wrapping_sub(ack.frame) < self.frame.wrapping_sub(a.through))
            {
                if rtt <= PLAYOUT_BUDGET {
                    self.clean_ack = Some(CleanAck { frame: ack.frame, through: ack.frame, rtt, received: now });
                    self.burst_bytes = self.burst_bytes.max(bytes);
                } else if let Some(prev) = self.clean_ack
                    && prev.through.wrapping_add(1) == ack.frame
                    && now.saturating_duration_since(prev.received) <= PLAYOUT_BUDGET
                    && self.wire_time(bytes) <= PLAYOUT_BUDGET
                    && rtt.saturating_sub(prev.rtt) <= self.wire_time(bytes)
                {
                    // Serialization alone can push a large frame just past
                    // playout. It has arrived: advance continuity only, never
                    // refresh the last timely sample or add burst credit.
                    self.clean_ack = Some(CleanAck { through: ack.frame, ..prev });
                }
            }
        }
        let mut mask = ack.prev_mask;
        while mask != 0 {
            let bit = mask.trailing_zeros();
            mask &= mask - 1;
            self.in_flight.remove(&ack.frame.wrapping_sub(bit + 1));
        }
    }

    fn normal_window(&self, now: Instant, interval: Duration) -> Duration {
        let elapsed = self.last_tx_at.map_or(Duration::ZERO, |t| now.saturating_duration_since(t));
        elapsed.max(interval).min(PLAYOUT_BUDGET.max(interval))
    }

    fn grant_window(&self, now: Instant, interval: Duration, queued: usize) -> Duration {
        let normal = self.normal_window(now, interval);
        let Some(ack) = self.clean_ack else { return normal };
        if self.pressure_until.is_some_and(|until| now <= until)
            || self.ledger.signal(now) != PathSignal::NoEvidence
        {
            return normal;
        }

        // At 120 fps a healthy 20 ms path can have three pictures in flight.
        // Require a contiguous tail after a direct ACK, always within playout.
        let latest = self.frame.wrapping_sub(1);
        let recent = now.saturating_duration_since(ack.received) <= PLAYOUT_BUDGET;
        let count = latest.wrapping_sub(if recent { ack.through } else { ack.frame });
        if count as usize != self.in_flight.len() {
            return normal;
        }
        // Once the RTT spans several slots, an ACK can fall on either
        // side of a planning tick. One extra slot covers that jitter.
        let limit = if ack.rtt > interval { ack.rtt + interval } else { interval }.min(PLAYOUT_BUDGET);
        let mut largest = 0;
        for (&frame, &(sent, bytes)) in &self.in_flight {
            if latest.wrapping_sub(frame) >= count || now.saturating_duration_since(sent) > limit {
                return normal;
            }
            largest = largest.max(bytes);
        }
        if queued != 0 {
            // Planning precedes submission by the encode time. A single
            // variable-size picture can still be draining at the next
            // plan even though the pair easily fits two frame intervals.
            let Some(plan) = self.last_plan else { return normal };
            let Some(&(sent, bytes)) = self.in_flight.get(&latest) else { return normal };
            let lead = sent.saturating_duration_since(plan.at);
            let age = now.saturating_duration_since(sent);
            let drained = bytes.saturating_sub(queued as u64);
            // Require the previous queue to fit before submission and the
            // newest batch to be leaving at the budgeted rate (within one
            // datagram). Never carry IDR burst credit into a real queue.
            if plan.frame != latest || interval * 2 > PLAYOUT_BUDGET || lead > interval || age >= interval
                || !recent
                || self.wire_time(plan.queued as u64) > lead || self.wire_time(bytes) > interval * 2
                || plan.datagram_size == 0 || queued < plan.datagram_size || drained < plan.datagram_size as u64
                || self.wire_time(drained + plan.datagram_size as u64) < age
            {
                return normal;
            }
            return normal.max(interval + lead);
        }
        // Unconfirmed traffic stays within playout. A single frame already at
        // the viewer can be larger, e.g. an IDR followed by many tiny deltas.
        let window = (interval * 2).max(self.wire_time(largest)).min(PLAYOUT_BUDGET);
        normal.max(window).max(self.wire_time(self.burst_bytes))
    }

    fn frame_grant(&mut self, now: Instant, interval: Duration, queued: usize) -> Option<VideoGrant> {
        // Retire the burst as soon as one ordinary slot covers the debt.
        // The ledger still charges every byte and never banks idle time.
        let normal = self.normal_window(now, interval);
        let grant = if let Some(grant) = self.ledger.frame_grant(now, normal, 0, 0, MIN_PAYLOAD_BYTES) {
            self.burst_bytes = 0;
            grant
        } else {
            let window = self.grant_window(now, interval, queued);
            if window <= normal { return None; }
            self.ledger.frame_grant(now, window, 0, 0, MIN_PAYLOAD_BYTES)?
        };
        self.last_plan = Some(EncoderStart { frame: self.frame, at: now, queued, datagram_size: 0 });
        Some(grant)
    }

    fn retry_recovery(&mut self, key: (u32, u32), stop_after_finish: Option<VarInt>) -> bool {
        // The viewer uses read_exact and can drop its stream before consuming
        // FIN. Its STOP_SENDING(0) can beat KeyReady. Keep the same
        // frame pending: only KeyReady opens the gate, and a truncated body
        // makes the viewer request a new epoch.
        if self.recovery_sent != Some(key) || stop_after_finish == Some(0u32.into()) {
            return false;
        }
        self.recovery_sent = None;
        self.recovery_abort = None;
        true
    }

    fn on_key_ready(&mut self, epoch: u32, frame: u32, now: Instant) {
        if self.recovery_sent != Some((epoch, frame)) { return; }
        self.recovery_acked_epoch = epoch;
        self.recovery_sent = None;
        self.recovery_abort = None;
        // The decoded IDR supersedes every older datagram. Their ACKs may
        // never arrive after a loss, but their bytes stay on the ledger.
        self.in_flight.clear();
        // A matching KeyReady proves the reliable frame already decoded.
        // Its transfer time can exceed playout. Only the *new* unconfirmed
        // deltas must fit playout. A path switch clears the charged burst.
        if self.burst_bytes > 0 && let Some(sent) = self.last_tx_at {
            let rtt = now.saturating_duration_since(sent).min(PLAYOUT_BUDGET);
            self.clean_ack = Some(CleanAck { frame, through: frame, rtt, received: now });
        }
    }
}

pub struct VideoTx {
    output: Arc<OutputFence>,
    conn: Connection,
    rt: tokio::runtime::Handle,
    st: Arc<Mutex<State>>,
    encoder: Mutex<FrameEncoder>,
    sent: Mutex<Sent>,
    wire_sent: AtomicU64,
    key_end: AtomicU64,
    fps: Arc<AtomicU32>,
    want_key: Arc<AtomicBool>,
    pub paused: AtomicBool,
    audio_red_level: Arc<AtomicU8>,
    /// Value-preserving signal flipped to `true` as soon as the first frame is
    /// accepted (`send_replace` retains the value even before any subscriber
    /// attaches).
    first_frame_tx: tokio::sync::watch::Sender<bool>,
}

pub(crate) enum SubmitOutcome {
    Accepted(u32),
    Rejected,
}

impl VideoTx {
    pub fn start(conn: Connection, fps: u32, max_bps: f64, want_key: Arc<AtomicBool>, output: Arc<OutputFence>) -> Arc<Self> {
        let fps = Arc::new(AtomicU32::new(fps.max(1)));
        let audio_red_level = Arc::new(AtomicU8::new(0));
        let (first_frame_tx, _) = tokio::sync::watch::channel(false);
        let now = Instant::now();
        let max_u64 = (max_bps.max(MIN_ENCODER_BPS as f64)) as u64;
        let init_bps = max_u64.saturating_mul(5) / 4;
        let tx = Arc::new(VideoTx {
            output,
            conn,
            rt: tokio::runtime::Handle::current(),
            st: Arc::new(Mutex::new(State {
                ledger: ByteLedger::new(0, init_bps, now, PLAYOUT_BUDGET),
                max_bps: max_u64,
                last_bw_bps: init_bps,
                path_epoch: 0,
                pending_grant: None,
                last_plan: None,
                in_flight: HashMap::new(),
                clean_ack: None,
                burst_bytes: 0,
                frame: 0,
                sent_shard_bytes: 0,
                offered_frames: 0,
                sec: Second::default(),
                recovery_epoch: 0,
                recovery_acked_epoch: 0,
                recovery_sent: None,
                recovery_abort: None,
                red_ctrl: crate::audio::red::RedLevelCtrl::new(),
                started_at: now,
                last_tx_at: None,
                tick_queue: QueueSamples::default(),
                tick_tx_bytes: 0,
                last_bw_tick: now,
                pressure_until: None,
                overshoot: 1.0,
            })),
            encoder: Mutex::new(FrameEncoder::new()),
            sent: Mutex::new(Sent::default()),
            wire_sent: AtomicU64::new(0),
            key_end: AtomicU64::new(0),
            fps,
            want_key,
            paused: AtomicBool::new(false),
            audio_red_level,
            first_frame_tx,
        });
        tokio::spawn(tx.clone().read_feedback());
        tokio::spawn(tx.clone().control());
        tx
    }

    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Relaxed)
    }

    pub fn configure(&self, fps: u32, max_bps: f64) {
        self.fps.store(fps.max(1), Ordering::Relaxed);
        let max_u64 = (max_bps.max(MIN_ENCODER_BPS as f64)) as u64;
        let mut s = self.st.lock().unwrap();
        s.max_bps = max_u64;
        s.last_plan = None;
        s.tick_queue = QueueSamples::default();
        let wire_cap = max_u64.saturating_mul(5) / 4;
        if s.frame == 0 || s.last_bw_bps > wire_cap {
            s.last_bw_bps = wire_cap;
            let epoch = s.path_epoch;
            s.ledger.set_path(epoch, wire_cap, Instant::now());
        }
    }

    /// Viewer requested one reliable recovery keyframe for `epoch` (`0` = plain rekey without epoch advance).
    pub fn on_need_key(&self, epoch: u32) {
        if epoch == 0 {
            self.want_key.store(true, Ordering::Release);
            return;
        }
        let mut s = self.st.lock().unwrap();
        if epoch < s.recovery_epoch {
            return;
        }
        if epoch > s.recovery_epoch {
            s.recovery_epoch = epoch;
            s.recovery_sent = None;
            if let Some(abort) = s.recovery_abort.take() {
                abort.abort();
            }
            self.want_key.store(true, Ordering::Release);
        } else if s.recovery_epoch > s.recovery_acked_epoch && s.recovery_sent.is_none() {
            self.want_key.store(true, Ordering::Release);
        }
    }

    /// Viewer decoded the recovery keyframe; dependent P-frames may resume.
    pub fn on_key_ready(&self, epoch: u32, frame: u32) {
        self.st.lock().unwrap().on_key_ready(epoch, frame, Instant::now());
    }

    /// Viewer nominated a new path epoch: reset Layer 3 observation window and old-epoch debt.
    pub fn set_path_epoch(&self, epoch: u64) {
        let now = Instant::now();
        let mut s = self.st.lock().unwrap();
        if s.path_epoch == epoch {
            return;
        }
        let bps = s.last_bw_bps.min(s.max_bps.saturating_mul(5) / 4);
        s.path_epoch = epoch;
        s.pending_grant = None;
        s.last_plan = None;
        s.in_flight.clear();
        s.clean_ack = None;
        s.burst_bytes = 0;
        s.sent_shard_bytes = 0;
        s.offered_frames = 0;
        s.tick_queue = QueueSamples::default();
        s.tick_tx_bytes = 0;
        s.last_bw_tick = now;
        s.pressure_until = None;
        s.overshoot = 1.0;
        s.ledger.set_path(epoch, bps, now);
        let now_ms = now.saturating_duration_since(s.started_at).as_millis() as u64;
        s.red_ctrl.on_path_change(now_ms);
    }

    fn queued_bytes(&self) -> usize {
        transport_queued(self.conn.datagram_send_buffer_space())
    }

    /// True while a recovery keyframe is awaiting `KeyReady` or the latest datagram keyframe is still queued.
    pub fn key_frame_queued(&self) -> bool {
        {
            let s = self.st.lock().unwrap();
            if s.recovery_sent.is_some() {
                return true;
            }
            if s.recovery_epoch > s.recovery_acked_epoch && s.recovery_sent.is_none() {
                return false;
            }
        }
        let end = self.key_end.load(Ordering::Relaxed);
        if end == 0 {
            return false;
        }
        let queued = self.queued_bytes();
        let total = self.wire_sent.load(Ordering::Relaxed);
        total.saturating_sub(queued as u64) < end
    }

    pub fn bitrate(&self) -> f64 {
        self.st.lock().unwrap().effective_bps(Instant::now()) as f64
    }

    pub fn plan(&self) -> Plan {
        let now = Instant::now();
        let fps = self.fps.load(Ordering::Relaxed).max(1);
        let queued = self.queued_bytes();
        let mut s = self.st.lock().unwrap();
        s.sec.queued_max = s.sec.queued_max.max(queued);
        s.tick_queue.record(now, queued);

        // Layer 2: hold dependent P-frames until the viewer confirms KeyReady.
        if s.recovery_sent.is_some() {
            return Plan::Skip;
        }
        let chosen = s.effective_bps(now).min(u32::MAX as u64) as u32;
        // One recovery IDR is needed on STREAM_KEYFRAME for the active recovery epoch.
        if s.recovery_epoch > s.recovery_acked_epoch && self.want_key.load(Ordering::Relaxed) {
            return Plan::Encode { chosen };
        }

        let interval = Duration::from_secs_f64(1.0 / fps as f64);
        if let Some(grant) = s.frame_grant(now, interval, queued) {
            // Gate frames against real QUIC datagram backlog BEFORE encoding:
            // skipping before encode preserves the encoder reference chain with zero keyframes,
            // and capping datagram keyframes keeps the shared QUIC send buffer from starving control Msg::Pong.
            if queued > 0 {
                if self.want_key.load(Ordering::Relaxed) {
                    if queued >= SEND_BUFFER / 4 {
                        s.sec.skipped += 1;
                        return Plan::Skip;
                    }
                } else {
                    let max = self.conn.max_datagram_size().unwrap_or(1200).min(MAX_DATAGRAM);
                    let admitter = s.ledger.admitter(now, max);
                    let frame_budget = (u64::from(chosen) / (8 * u64::from(fps))) as usize;
                    let expected = frame_budget.min(grant.payload_bytes).max(MIN_PAYLOAD_BYTES);
                    if !admitter.admits(queued, expected, now, now + FRAME_DEADLINE) {
                        s.sec.skipped += 1;
                        return Plan::Skip;
                    }
                }
            }
            s.pending_grant = Some(grant);
            return Plan::Encode { chosen };
        }
        s.sec.skipped += 1;
        Plan::Skip
    }

    pub fn submit(
        &self,
        generation: u64,
        header: crate::proto::FrameHeader,
        body: &[u8],
        budget: usize,
        host_us: u32,
        encode_us: u32,
    ) -> SubmitOutcome {
        if !self.output.permits(generation) || self.paused.load(Ordering::Relaxed) {
            // Encoder DPB already advanced past this frame; force next frame to be an IDR.
            self.key_end.store(0, Ordering::Relaxed);
            self.want_key.store(true, Ordering::Release);
            return SubmitOutcome::Rejected;
        }
        let now = Instant::now();
        let max = self.conn.max_datagram_size().unwrap_or(1200).min(MAX_DATAGRAM);
        let is_key = header.key;
        let hdr = header.to_bytes();
        let payload_len = hdr.len() + body.len();

        // Check if this keyframe answers a Layer 2 NeedKey epoch via STREAM_KEYFRAME.
        let recovery_target = {
            let mut s = self.st.lock().unwrap();
            if is_key && s.recovery_epoch > s.recovery_acked_epoch && s.recovery_sent.is_none() {
                // A rejected header leaves the viewer without an epoch to restart.
                if body.is_empty() || payload_len > rc_viewer::video_rx::MAX_KEYFRAME_BYTES as usize {
                    self.want_key.store(true, Ordering::Release);
                    return SubmitOutcome::Rejected;
                }
                let f = s.frame;
                s.frame = s.frame.wrapping_add(1);
                s.clean_ack = None;
                let epoch = s.recovery_epoch;
                let path_epoch = s.path_epoch;
                s.recovery_sent = Some((epoch, f));
                s.last_tx_at = Some(now);
                let wire_bytes = 1 + KeyframeStreamHeader::SIZE + payload_len;
                s.burst_bytes = wire_bytes as u64;
                s.ledger.charge_sent(path_epoch, now, wire_bytes);
                s.sec.sent += 1;
                s.sec.bytes += payload_len as u64;
                s.sec.host_us.push(host_us as f64);
                s.sec.encode_us.push(encode_us as f64);
                s.sec.size_ratio.push(payload_len as f64 / budget.max(1) as f64);
                Some((epoch, f))
            } else if !is_key && s.recovery_epoch > s.recovery_acked_epoch && s.recovery_sent.is_none() {
                self.want_key.store(true, Ordering::Release);
                return SubmitOutcome::Rejected;
            } else {
                None
            }
        };

        if let Some((epoch, f)) = recovery_target {
            let codec = if !header.hevc { 0 } else if header.yuv444 { 2 } else { 1 };
            let kf_hdr = KeyframeStreamHeader { epoch, codec, frame: f, len: payload_len as u32 };
            let mut payload = Vec::with_capacity(1 + KeyframeStreamHeader::SIZE + payload_len);
            payload.push(STREAM_KEYFRAME);
            payload.extend_from_slice(&kf_hdr.to_bytes());
            payload.extend_from_slice(&hdr);
            payload.extend_from_slice(body);
            let conn = self.conn.clone();
            let output = self.output.clone();
            let st = self.st.clone();
            let want_key = self.want_key.clone();
            let handle = self.rt.spawn(async move {
                let mut stop_after_finish = None;
                if output.permits(generation)
                    && let Ok(mut send) = conn.open_uni().await
                {
                    let _ = send.set_priority(50);
                    if output.permits(generation)
                        && send.write_all(&payload).await.is_ok()
                        && send.finish().is_ok()
                    {
                        match send.stopped().await {
                            Ok(None) => return,
                            Ok(reason) => stop_after_finish = reason,
                            Err(_) => {}
                        }
                    }
                }
                let mut s = st.lock().unwrap();
                if s.retry_recovery((epoch, f), stop_after_finish) {
                    want_key.store(true, Ordering::Release);
                }
            }).abort_handle();
            let mut s = self.st.lock().unwrap();
            if s.recovery_epoch == epoch {
                if let Some(old) = s.recovery_abort.replace(handle) {
                    old.abort();
                }
            } else {
                handle.abort();
            }
            if !*self.first_frame_tx.borrow() {
                let _ = self.first_frame_tx.send_replace(true);
            }
            return SubmitOutcome::Accepted(f);
        }

        // Ordinary datagram frame accounted through ByteLedger (backlog admission ran pre-encode in plan()).
        let data_layout = ShardLayout::new(payload_len, max);
        let rtt_ms = net::selected_path_kind_rtt(&self.conn).1;
        let rtx_window = FRAME_DEADLINE
            .max(Duration::from_secs_f64(rtt_ms.max(0.0) * 3.0 / 1000.0 + 0.08))
            .min(Duration::from_secs(3));
        let deadline = now + rtx_window;
        let (f, path_epoch, mut committed) = {
            let mut s = self.st.lock().unwrap();
            let grant = match s.pending_grant.take() {
                Some(g) => g,
                None => {
                    let fps = self.fps.load(Ordering::Relaxed).max(1);
                    let interval = Duration::from_secs_f64(1.0 / fps as f64);
                    match s.ledger.frame_grant(now, interval, 0, 0, 1) {
                        Some(g) => g,
                        None => {
                            self.key_end.store(0, Ordering::Relaxed);
                            self.want_key.store(true, Ordering::Release);
                            return SubmitOutcome::Rejected;
                        }
                    }
                }
            };
            let Some(committed) = s.ledger.commit_frame(now, grant, data_layout, payload_len) else {
                self.key_end.store(0, Ordering::Relaxed);
                self.want_key.store(true, Ordering::Release);
                return SubmitOutcome::Rejected;
            };
            (s.start_batch(now, committed.layout()), s.path_epoch, committed)
        };

        let layout = committed.layout();
        let encoded = self.encoder.lock().unwrap().encode_frame_parts_with_layout(
            f, path_epoch as u32, &hdr, body, layout,
        );
        let pkt_len = encoded.pkt_len;
        let packets = PacketSlab::new(Bytes::from(encoded.slab), pkt_len);

        let mut sent_shards = 0usize;
        let mut sent_bytes = 0usize;
        for i in 0..packets.len() {
            if !self.output.permits(generation) { break; }
            let Some(p) = packets.packet(i) else { break };
            let len = p.len();
            if self.conn.send_datagram(p).is_err() { break; }
            sent_shards += 1;
            sent_bytes += len;
        }

        {
            let mut s = self.st.lock().unwrap();
            if sent_shards > 0 {
                s.ledger.shards_sent(now, &mut committed, sent_shards);
            }
            if sent_shards != packets.len() {
                s.last_plan = None;
            }
            s.ledger.discard_unsent(committed);
            if sent_shards == 0 {
                s.in_flight.remove(&f);
                s.sec.skipped += 1;
                self.key_end.store(0, Ordering::Relaxed);
                self.want_key.store(true, Ordering::Release);
                return SubmitOutcome::Rejected;
            }
            s.sent_shard_bytes += sent_bytes as u64;
            s.tick_tx_bytes += sent_bytes as u64;
            s.offered_frames += 1;
            s.sec.sent += 1;
            s.sec.bytes += payload_len as u64;
            s.sec.host_us.push(host_us as f64);
            s.sec.encode_us.push(encode_us as f64);
            let ratio = payload_len as f64 / budget.max(1) as f64;
            s.sec.size_ratio.push(ratio);
            if !is_key {
                let sample = ratio.clamp(0.5, 2.0);
                s.overshoot = (s.overshoot * 0.9 + sample * 0.1).clamp(1.0, 2.0);
            }
            if payload_len > 3 * budget {
                s.sec.big.push((payload_len, budget, is_key));
            }
        }

        let wire_total = self.wire_sent.fetch_add(sent_bytes as u64, Ordering::Relaxed) + sent_bytes as u64;
        if is_key {
            self.key_end.store(wire_total, Ordering::Relaxed);
        }
        self.sent.lock().unwrap().add(generation, f, path_epoch, now, deadline, packets);
        if !*self.first_frame_tx.borrow() {
            let _ = self.first_frame_tx.send_replace(true);
        }
        SubmitOutcome::Accepted(f)
    }

    /// Subscribes to the single value-preserving first-frame-accepted signal.
    pub fn subscribe_first_frame(&self) -> tokio::sync::watch::Receiver<bool> {
        self.first_frame_tx.subscribe()
    }

    pub fn take_stats(&self) -> HostStats {
        let now = Instant::now();
        let (sec, rate) = {
            let mut s = self.st.lock().unwrap();
            (std::mem::take(&mut s.sec), s.effective_bps(now) as f64)
        };
        let (cwnd, bw, lost, events) = net::path_congestion(&self.conn).unwrap_or_default();
        let big: Vec<String> = sec
            .big
            .iter()
            .map(|(b, budget, key)| format!("{}{}/{} KB", if *key { "key " } else { "" }, b / 1000, budget / 1000))
            .collect();
        crate::log!(
            "tx {} sent {} skipped, rate {:.1} Mbps, queue max {} KB, window {} KB, BBR estimate {:.1} Mbps, lost pkts {lost}, cc events {events}{}{}",
            sec.sent,
            sec.skipped,
            rate / 1e6,
            sec.queued_max / 1000,
            cwnd / 1000,
            bw.unwrap_or(0) as f64 / 1e6,
            if sec.resend_requests == 0 {
                String::new()
            } else {
                format!(", {} shards sent again for {} requests", sec.resent_shards, sec.resend_requests)
            },
            if big.is_empty() { String::new() } else { format!(", big frames: {}", big.join(", ")) },
        );
        let (path, rtt) = net::selected_path_kind_rtt(&self.conn);
        let due = (sec.sent + sec.skipped).max(1);
        HostStats {
            fps: sec.sent as u16,
            kbps: (sec.bytes * 8 / 1000) as u32,
            skipped_pm: (sec.skipped * 1000 / due) as u16,
            frame_rtt_p50_us: (percentile(&sec.frame_rtt, 50.0) * 1000.0) as u32,
            frame_rtt_p95_us: (percentile(&sec.frame_rtt, 95.0) * 1000.0) as u32,
            host_p50_us: percentile(&sec.host_us, 50.0) as u32,
            host_p95_us: percentile(&sec.host_us, 95.0) as u32,
            encode_p50_us: percentile(&sec.encode_us, 50.0) as u32,
            encode_p95_us: percentile(&sec.encode_us, 95.0) as u32,
            path: path.code(),
            path_rtt_us: (rtt * 1000.0) as u32,
            rate_kbps: (rate / 1000.0) as u32,
            size_p50_pct: pct(percentile(&sec.size_ratio, 50.0)),
            size_max_pct: pct(sec.size_ratio.iter().copied().fold(0.0, f64::max)),
        }
    }

    pub fn audio_red_level(&self) -> Arc<AtomicU8> {
        self.audio_red_level.clone()
    }

    async fn read_feedback(self: Arc<Self>) {
        let mut packets = vec![Bytes::new(); 64];
        while let Ok(n) = self.conn.read_many_datagrams(&mut packets).await {
            self.handle_feedback(&packets[..n]);
        }
    }

    fn handle_feedback(&self, packets: &[Bytes]) {
        for d in packets {
            match d.first() {
                Some(&T_ACK) => {
                    let Some(ack) = Ack::parse(d) else { continue };
                    let mut s = self.st.lock().unwrap();
                    s.on_ack(ack, Instant::now());
                }
                Some(&T_REPORT) => {
                    let Some(r) = Report::parse(d) else { continue };
                    let now = Instant::now();
                    let mut s = self.st.lock().unwrap();
                    let sample = DeliverySample {
                        at: now,
                        report: r,
                        sent_shard_bytes: s.sent_shard_bytes,
                        offered_frames: s.offered_frames,
                        repaired_on_time: r.repaired_on_time,
                    };
                    s.ledger.observe(sample);
                    let now_ms = now.saturating_duration_since(s.started_at).as_millis() as u64;
                    let lost = r.shards_expected.saturating_sub(r.shards_received);
                    s.red_ctrl.on_report(r.shards_expected, lost, r.max_run, now_ms);
                    self.audio_red_level.store(s.red_ctrl.level(), Ordering::Relaxed);
                }
                Some(&T_RESEND) => {
                    let Some(r) = Resend::parse(d) else { continue };
                    let now = Instant::now();
                    let max = self.conn.max_datagram_size().unwrap_or(1200).min(MAX_DATAGRAM);
                    let rtt_ms = net::selected_path_kind_rtt(&self.conn).1;
                    let rtt = Duration::from_secs_f64(rtt_ms.max(1.0) / 1000.0);
                    let (path_epoch, admitter, pending) = {
                        let s = self.st.lock().unwrap();
                        (s.path_epoch, s.ledger.admitter(now, max), s.pending_repair(r.frame))
                    };
                    let queued = self.queued_bytes();
                    let (generation, again) = {
                        let mut sent = self.sent.lock().unwrap();
                        let generation = sent.generation;
                        if !self.output.permits(generation) { continue; }
                        let Some(entry) = sent.entry_mut(r.frame, path_epoch) else { continue };
                        let packets = entry.wanted(&r);
                        let selected_bytes: usize = packets.iter().map(Bytes::len).sum();
                        let deadline = entry.repair_deadline(now, rtt, pending, packets.len());
                        if !admitter.admit_rtx(&mut entry.rtx, queued, selected_bytes, now, deadline, rtt) {
                            continue;
                        }
                        (generation, packets)
                    };
                    let mut resent_shards = 0u64;
                    let mut resent_bytes = 0usize;
                    for p in again {
                        if !self.output.permits(generation) { break; }
                        let len = p.len();
                        if self.conn.send_datagram(p).is_err() { break; }
                        resent_shards += 1;
                        resent_bytes += len;
                    }
                    if resent_bytes > 0 {
                        self.wire_sent.fetch_add(resent_bytes as u64, Ordering::Relaxed);
                        let mut s = self.st.lock().unwrap();
                        s.ledger.charge_sent(path_epoch, now, resent_bytes);
                        s.sent_shard_bytes += resent_bytes as u64;
                        s.tick_tx_bytes += resent_bytes as u64;
                        s.sec.resend_requests += 1;
                        s.sec.resent_shards += resent_shards;
                    }
                }
                _ => {}
            }
        }
    }

    async fn control(self: Arc<Self>) {
        let mut tick = tokio::time::interval(REPORT_EVERY);
        while self.conn.close_reason().is_none() {
            tick.tick().await;
            let path = net::pacing_path(&self.conn);
            let timeout = Duration::from_secs_f64(path.rtt_ms.max(0.0) * 2.0 / 1000.0).clamp(FRAME_TIMEOUT, MAX_FRAME_TIMEOUT);
            let now = Instant::now();
            let mut s = self.st.lock().unwrap();
            let before = s.in_flight.len();
            let rate = s.effective_bps(now).max(1) as f64;
            s.in_flight
                .retain(|_, (at, b)| now.duration_since(*at) < timeout + Duration::from_secs_f64(*b as f64 * 8.0 / rate));
            let now_ms = now.saturating_duration_since(s.started_at).as_millis() as u64;
            if s.in_flight.len() < before {
                s.red_ctrl.on_timeout(now_ms);
            }
            let dt = now.saturating_duration_since(s.last_bw_tick).as_secs_f64();
            s.last_bw_tick = now;
            let tick_bytes = std::mem::take(&mut s.tick_tx_bytes);
            let tx_bps = if dt > 0.0 { (tick_bytes as f64 * 8.0 / dt) as u64 } else { 0 };
            let quiet_for_ctrl_queue = s
                .last_tx_at
                .is_none_or(|t| now.saturating_duration_since(t) >= CONTROL_QUEUE_QUIET);
            // A real zero here also clears the low watermark. When a frame
            // was just submitted we have no sample, not an empty queue.
            if quiet_for_ctrl_queue {
                s.tick_queue.record(now, self.queued_bytes());
            }
            if let Some(native_bps) = path.bw.filter(|&b| b > 0) {
                s.on_native_bw(native_bps, path.low_rtt_direct(), tx_bps, now);
            }
            s.tick_queue = QueueSamples::default();
            let red_lv = s.red_ctrl.tick(now_ms);
            self.audio_red_level.store(red_lv, Ordering::Relaxed);
        }
    }
}

/// noq-proto reserves space for one Datagram even when no payload is queued.
fn transport_queued(space: usize) -> usize {
    const EMPTY_SPACE: usize = SEND_BUFFER - size_of::<noq_proto::Datagram>();
    EMPTY_SPACE.saturating_sub(space)
}

fn pct(ratio: f64) -> u16 {
    if ratio.is_nan() { 0 } else { (ratio * 100.0).min(65535.0) as u16 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fifo_resume_does_not_release_later_enable_or_revive_old_frames() {
        let out = Arc::new(OutputFence::default());
        let initial = out.generation();
        assert!(out.block());
        let one = out.hold();
        let two = out.hold();
        assert!(out.resume_verified(out.generation(), true));
        assert!(!out.permits(out.generation()));
        assert!(out.block());
        out.resume();
        drop(one);
        assert!(!out.permits(out.generation()));
        drop(two);
        assert!(!out.permits(initial));
        assert!(out.permits(out.generation()));
    }

    #[test]
    fn failed_enable_and_disconnect_stay_closed_after_queue_drops() {
        let out = Arc::new(OutputFence::default());
        let held = out.hold();
        assert!(out.block());
        assert!(!out.resume_verified(out.generation(), false));
        drop(held);
        assert!(!out.permits(out.generation()));
        let queued = out.hold();
        out.close();
        out.resume();
        drop(queued);
        assert!(!out.permits(out.generation()));
    }

    #[test]
    fn codec_refuses_stale_epochs_and_cannot_expand_hello() {
        let mut c = CodecPreference::default();
        assert_eq!(c.allowed(true, true), (true, true));
        assert!(c.update(false, true, 2));
        assert!(!c.update(true, true, 1));
        assert!(!c.update(true, true, 2));
        assert_eq!(c.allowed(true, true), (false, false));
        assert!(c.update(true, true, 3));
        assert_eq!(c.allowed(false, true), (false, false));
    }

    #[test]
    fn issue11_privacy_switch_never_revalidates_queued_output() {
        let fence = OutputFence::default();
        let old = fence.generation();
        fence.block();
        let blocked = fence.generation();
        assert!(!fence.permits(old) && !fence.permits(blocked));
        assert!(!fence.resume_verified(blocked, false));
        assert_eq!(fence.generation(), blocked);
        assert!(fence.resume_verified(blocked, true));
        assert!(!fence.permits(old) && !fence.permits(blocked) && fence.permits(fence.generation()));
        fence.block();
        assert!(!fence.resume_verified(blocked, true));
        assert!(!fence.permits(fence.generation()));
    }

    #[test]
    fn transport_queue_counts_payload_only() {
        let empty = SEND_BUFFER - size_of::<noq_proto::Datagram>();
        let threshold = MAX_DATAGRAM * 4;
        for bytes in [0, 1, MAX_DATAGRAM, threshold - 1, threshold, threshold + 1, empty - 1, empty] {
            assert_eq!(transport_queued(empty - bytes), bytes);
        }
        assert_eq!(transport_queued(empty + 1), 0);
        assert_eq!(transport_queued(SEND_BUFFER), 0);
    }

    fn active_state(t0: Instant, bps: u64) -> State {
        State {
            ledger: ByteLedger::new(0, bps, t0, PLAYOUT_BUDGET),
            max_bps: bps,
            last_bw_bps: bps,
            path_epoch: 0,
            pending_grant: None,
            last_plan: None,
            in_flight: HashMap::new(),
            clean_ack: None,
            burst_bytes: 0,
            frame: 0,
            sent_shard_bytes: 0,
            offered_frames: 0,
            sec: Second::default(),
            recovery_epoch: 0,
            recovery_acked_epoch: 0,
            recovery_sent: None,
            recovery_abort: None,
            red_ctrl: crate::audio::red::RedLevelCtrl::new(),
            started_at: t0,
            last_tx_at: Some(t0),
            tick_queue: QueueSamples::default(),
            tick_tx_bytes: 0,
            last_bw_tick: t0,
            pressure_until: None,
            overshoot: 1.0,
        }
    }

    #[test]
    fn issue41_five_minutes_of_lan_video_survive_periodic_bbr_dips() {
        let start = Instant::now();
        let mut s = active_state(start, 25_000_000);
        s.max_bps = 20_000_000;
        let slot = Duration::from_secs_f64(1.0 / 120.0);
        for i in 0..36_000 {
            let now = start + slot * i;
            if i % 12 == 0 {
                // A large frame briefly queued at the start of each probe,
                // then drained before the next control tick.
                let peak = if i % 600 == 0 { 140_000 } else { 0 };
                s.tick_queue.record(now - REPORT_EVERY / 2, peak);
                s.tick_queue.record(now, 0);
                let native = if i % 600 < 72 { 2_000_000 } else { 28_000_000 };
                s.on_native_bw(native, true, 20_000_000, now);
                s.tick_queue = QueueSamples::default();
            }
            let grant = s.frame_grant(now, slot, 0).unwrap_or_else(|| panic!("skipped slot {i}"));
            let len = if i % 2 == 0 { 12_000 } else { 29_000 };
            let layout = ShardLayout::new(len, 1200);
            let mut sent = s.ledger.commit_frame(now, grant, layout, len).unwrap();
            let frame = s.start_datagram(now, layout.wire_bytes());
            s.ledger.shards_sent(now, &mut sent, layout.data_shards());
            s.on_ack(Ack { frame, recovered: false, resent: false, prev_mask: 0 }, now + Duration::from_millis(2));
            assert_eq!(s.effective_bps(now), 20_000_000, "slot {i}");
        }
        assert_eq!(s.frame, 36_000);
    }

    #[test]
    fn issue41_lan_reacts_to_standing_queues_and_releases_pressure_after_drain() {
        let start = Instant::now();
        let mut s = active_state(start, 12_500_000);
        s.max_bps = 10_000_000;
        let t = start + STARTUP_GRACE + REPORT_EVERY;
        s.tick_queue.record(t - QUEUE_DELAY, 90_000);
        s.tick_queue.record(t, 80_000);
        // A full queue can already have stopped the encoder.
        s.on_native_bw(4_000_000, true, 0, t);
        assert_eq!(s.last_bw_bps, 9_375_000);
        s.tick_queue = QueueSamples::default();
        s.tick_queue.record(t + REPORT_EVERY, 0);
        s.on_native_bw(4_000_000, true, 5_000_000, t + REPORT_EVERY);
        assert!(s.last_bw_bps > 9_375_000);
        assert!(s.pressure_until.is_none());
    }

    #[test]
    fn issue41_wireless_random_loss_keeps_repair_budget_and_backlog_response() {
        let start = Instant::now();
        let mut s = active_state(start, 12_500_000);
        s.max_bps = 10_000_000;
        let t = start + STARTUP_GRACE;
        for (i, missing) in [0, 3, 5, 2, 4].into_iter().enumerate() {
            let now = t + REPORT_EVERY * i as u32;
            let n = i as u64;
            s.ledger.observe(DeliverySample {
                at: now, sent_shard_bytes: n * 100_000, offered_frames: n * 6, repaired_on_time: n,
                report: Report {
                    rx_bytes: n * 96_000, valid_frames: n * 6,
                    shards_expected: 100, shards_received: 100 - missing, ..Default::default()
                },
            });
            s.on_native_bw(6_000_000, false, 8_000_000, now);
            assert_eq!(s.effective_bps(now), 10_000_000);
        }
        let now = t + REPORT_EVERY * 5;
        assert!(matches!(s.ledger.signal(now), PathSignal::Repair { missing: 4, expected: 100 }));
        s.tick_queue.record(now, 100_000);
        s.on_native_bw(6_000_000, false, 8_000_000, now);
        assert_eq!(s.last_bw_bps, 9_375_000);
        s.tick_queue = QueueSamples::default();
        s.on_native_bw(6_000_000, false, 8_000_000, now + REPORT_EVERY);
        assert_eq!(s.last_bw_bps, 7_031_250);
    }

    #[test]
    fn issue18_variable_frames_keep_cadence_when_ack_arrives_during_encode() {
        let start = Instant::now();
        let slot = Duration::from_secs_f64(1.0 / 120.0);
        let encode = Duration::from_millis(5);
        let run = |small_ms, large_ms| {
            let mut s = active_state(start, 8_000_000);
            let mut acks = VecDeque::<(Instant, Ack)>::new();
            for i in 0..120 {
                let plan = start + slot * i;
                let mut deliver = |s: &mut State, now| {
                    while acks.front().is_some_and(|&(at, _)| at <= now) {
                        let (at, ack) = acks.pop_front().unwrap();
                        s.on_ack(ack, at);
                    }
                };
                deliver(&mut s, plan);
                let Some(grant) = s.frame_grant(plan, slot, 0) else { continue };
                let sent = plan + encode;
                deliver(&mut s, sent);
                // Two 8.33 ms slots carry 16,666 wire bytes. These frames
                // average 6.38 Mbps of video and fit including shard headers.
                let len = if i % 2 == 0 { 1_300 } else { 12_000 };
                let layout = ShardLayout::new(len, 1200);
                let mut committed = s.ledger.commit_frame(sent, grant, layout, len).unwrap();
                let frame = s.start_datagram(sent, layout.wire_bytes());
                s.ledger.shards_sent(sent, &mut committed, layout.data_shards());
                let rtt = Duration::from_millis(if i % 2 == 0 { small_ms } else { large_ms });
                acks.push_back((sent + rtt, Ack { frame, recovered: false, resent: false, prev_mask: 0 }));
            }
            s.frame
        };
        assert_eq!(run(2, 2), 120);
        assert_eq!(run(5, 5), 120);
        assert_eq!(run(9, 9), 120);
        // Before the first ACK, only the normal slot budget applies.
        assert_eq!(run(20, 20), 119);
        assert_eq!(run(19, 20), 119);
        assert_eq!(run(40, 40), 118);
    }

    #[test]
    fn issue18_draining_a_single_batch_does_not_halve_high_refresh_video() {
        // The 10 Mbps encoder uses a 12.5 Mbps wire budget. At 500 or
        // 550 ns/byte the large frame is still leaving at the next plan,
        // but each pair fits two slots. With 70 ms RTT its ACK arrives
        // after 79.56 or 80.516 ms, on either side of the playout budget.
        let start = Instant::now();
        let slot = Duration::from_secs_f64(1.0 / 120.0);
        for (rtt, ns_per_byte, encode_us) in [
            (50, 500, 5_000), (60, 500, 5_000), (70, 500, 5_000), (70, 550, 5_000),
            // A 7.5 ms encode leaves just one whole datagram drained.
            (60, 500, 7_500), (70, 550, 7_500),
        ] {
            let mut s = active_state(start, 12_500_000);
            s.max_bps = 10_000_000;
            let mut acks = VecDeque::<(Instant, Ack)>::new();
            let mut drained = start;
            let mut packets = VecDeque::<(Instant, usize)>::new();
            let mut peak = 0;
            for i in 0..360 {
                let plan = start + slot * i;
                let mut deliver = |s: &mut State, now| {
                    while acks.front().is_some_and(|&(at, _)| at <= now) {
                        let (at, ack) = acks.pop_front().unwrap();
                        s.on_ack(ack, at);
                    }
                };
                deliver(&mut s, plan);
                while packets.front().is_some_and(|&(at, _)| at <= plan) {
                    packets.pop_front();
                }
                let queued = packets.iter().map(|&(_, len)| len).sum::<usize>();
                peak = peak.max(queued);
                let Some(grant) = s.frame_grant(plan, slot, queued) else { continue };
                let sent = plan + Duration::from_micros(encode_us);
                deliver(&mut s, sent);
                let len = if i % 2 == 0 { 1_950 } else { 18_800 };
                let layout = ShardLayout::new(len, 1200);
                let mut committed = s.ledger.commit_frame(sent, grant, layout, len).unwrap();
                let frame = s.start_batch(sent, layout);
                s.ledger.shards_sent(sent, &mut committed, layout.data_shards());
                let packet = layout.datagram_size();
                for _ in 0..layout.data_shards() {
                    drained = drained.max(sent) + Duration::from_nanos(packet as u64 * ns_per_byte);
                    packets.push_back((drained, packet));
                }
                acks.push_back((drained + Duration::from_millis(rtt),
                    Ack { frame, recovered: false, resent: false, prev_mask: 0 }));
            }
            assert_eq!(peak, 1_195 * if encode_us == 5_000 { 11 } else { 15 });
            // Until the first clean ACK the ordinary one-slot limit applies.
            assert!(s.frame >= 356, "{rtt} ms, {ns_per_byte} ns/B, {encode_us} us: only {} of 360 slots", s.frame);
        }
    }

    #[test]
    fn issue18_a_late_direct_ack_only_proves_continuity() {
        let t = Instant::now();
        let ms = Duration::from_millis;
        let slot = ms(8);
        let direct = |frame| Ack { frame, recovered: false, resent: false, prev_mask: 0 };
        let run = |ack: Ack, delay, bytes| {
            let mut s = active_state(t, 12_500_000);
            s.start_datagram(t, 1_990);
            s.start_datagram(t + slot, bytes);
            s.start_datagram(t + ms(16), 1_990);
            s.on_ack(direct(0), t + ms(70));
            s.start_datagram(t + ms(88), 1_990);
            s.on_ack(ack, t + slot + ms(delay));
            s
        };
        let mut s = run(direct(1), 81, 19_120);
        let sample = s.clean_ack.unwrap();
        assert_eq!((sample.frame, sample.through), (0, 1));
        assert_eq!((sample.received, sample.rtt, s.burst_bytes), (t + ms(70), ms(70), 1_990));
        assert_eq!(s.grant_window(t + ms(89), slot, 0), slot * 2);
        for rejected in [
            run(direct(1), 81, 1_990), // too small to explain the extra time
            run(direct(1), 95, 19_120),
            run(Ack { recovered: true, ..direct(1) }, 81, 19_120),
            run(Ack { resent: true, ..direct(1) }, 81, 19_120),
        ] {
            assert_eq!(rejected.clean_ack.unwrap().through, 0);
        }
        // A still-unconfirmed frame older than playout blocks credit.
        s.start_datagram(t + ms(96), 19_120);
        assert_eq!(s.grant_window(t + ms(97), slot, 0), slot);
    }

    #[test]
    fn issue18_a_stalled_or_backlogged_batch_cannot_extend_the_window() {
        let t = Instant::now();
        let slot = Duration::from_secs_f64(1.0 / 120.0);
        let sent = t + Duration::from_millis(5);
        let now = t + slot;
        let batch = |prior_queue| {
            let mut s = active_state(t, 12_500_000);
            s.frame = 1;
            s.clean_ack = Some(CleanAck { frame: 0, through: 0, rtt: Duration::from_millis(60), received: t });
            assert!(s.frame_grant(t, slot, prior_queue).is_some());
            s.start_batch(sent, ShardLayout::new(18_800, 1200));
            s.ledger.charge_sent(0, sent, 19_120);
            s
        };
        for queued in [1, 13 * 1_195, 19_120, 18_000, 26_000] {
            assert!(batch(0).frame_grant(now, slot, queued).is_none());
        }
        let draining = 11 * 1_195;
        assert!(batch(20_000).frame_grant(now, slot, draining).is_none());
        let mut s = batch(0);
        assert_eq!(s.grant_window(now, slot, draining), slot + (sent - t));
        assert_eq!(s.grant_window(sent + slot, slot, draining), slot);
        let low_fps = Duration::from_millis(100);
        assert_eq!(s.grant_window(now, low_fps, draining), low_fps);
        assert_eq!(s.grant_window(now + PLAYOUT_BUDGET, slot, draining), PLAYOUT_BUDGET);
        s.pressure_until = Some(now);
        assert!(s.frame_grant(now, slot, draining).is_none());
        s.pressure_until = None;
        s.clean_ack = None;
        assert!(s.frame_grant(now, slot, draining).is_none());

        // A second large picture instead of a small one must repay the
        // first: even a fast transport cannot mint a new slot per plan.
        let mut s = batch(0);
        let fast = 5 * 1_195;
        assert!(s.frame_grant(now, slot, fast).is_some());
        let next = ShardLayout::new(19_650, 1200);
        s.start_batch(sent + slot, next);
        s.ledger.charge_sent(0, sent + slot, next.wire_bytes());
        assert_eq!(s.grant_window(now + slot, slot, fast), slot + (sent - t));
        assert!(s.frame_grant(now + slot, slot, fast).is_none());
    }

    #[test]
    fn multi_slot_credit_requires_a_recent_contiguous_tail_even_across_wrap() {
        let start = Instant::now();
        let slot = Duration::from_millis(8);
        let mut s = active_state(start, 8_000_000);
        s.frame = u32::MAX - 2;
        let frames: Vec<_> = (0..5).map(|i| s.start_datagram(start + slot * i, 6_000)).collect();
        let ack = |frame| Ack { frame, recovered: false, resent: false, prev_mask: 0 };
        let now = start + Duration::from_millis(34);
        s.on_ack(ack(frames[1]), now);
        assert_eq!(s.grant_window(now, slot, 0), slot); // still missing the older ACK
        s.on_ack(ack(frames[0]), now);
        assert_eq!(s.grant_window(now, slot, 0), slot * 2);
        assert_eq!(s.grant_window(now, slot, 1), slot);
        let stale = start + Duration::from_millis(51);
        assert_eq!(s.grant_window(stale, slot, 0), s.normal_window(stale, slot));
        s.on_ack(Ack { recovered: true, ..ack(frames[3]) }, now);
        assert_eq!(s.grant_window(now, slot, 0), slot);
    }

    #[test]
    fn recovery_stop_after_exact_read_keeps_the_decoded_frame_eligible() {
        let now = Instant::now();
        let mut s = active_state(now, 8_000_000);
        s.recovery_epoch = 1;
        s.recovery_sent = Some((1, 4));
        assert!(!s.retry_recovery((1, 4), Some(0u32.into())));
        assert_eq!(s.recovery_sent, Some((1, 4)));
        assert_eq!(s.recovery_acked_epoch, 0);
        s.on_key_ready(1, 4, now);
        assert_eq!(s.recovery_acked_epoch, 1);
        assert_eq!(s.recovery_sent, None);

        s.recovery_epoch = 2;
        s.recovery_sent = Some((2, 5));
        assert!(!s.retry_recovery((1, 4), None));
        assert!(s.retry_recovery((2, 5), None)); // write failed before finish
        s.recovery_sent = Some((2, 6));
        assert!(s.retry_recovery((2, 6), Some(1u32.into())));
        assert_eq!(s.recovery_sent, None);
        assert_eq!(s.recovery_acked_epoch, 1);
    }

    #[test]
    fn issue18_decoded_key_does_not_freeze_video_while_repaying_its_bytes() {
        check_key_repayment(Duration::from_millis(2));
        check_key_repayment(Duration::from_millis(20));
    }

    fn check_key_repayment(rtt: Duration) {
        let start = Instant::now();
        let slot = Duration::from_secs_f64(1.0 / 60.0);
        let mut s = active_state(start, 6_250_000);
        s.frame = 2;
        s.in_flight.insert(0, (start - slot, 1_000)); // lost before recovery
        s.recovery_epoch = 1;
        s.recovery_sent = Some((1, 1));
        s.burst_bytes = 400_000;
        s.ledger.charge_sent(0, start, 400_000);
        // KeyReady includes decode time and may cross a capture slot.
        let decoded = start + Duration::from_millis(20);
        s.on_key_ready(1, 0, decoded);
        assert_eq!(s.recovery_sent, Some((1, 1)));
        assert!(s.frame_grant(decoded, slot, 0).is_none());
        s.on_key_ready(1, 1, decoded);
        assert!(s.frame_grant(start + slot * 2, slot, 1).is_none());
        let mut acks = VecDeque::<(Instant, Ack)>::new();
        for i in 2..=60 {
            let now = start + slot * i;
            while acks.front().is_some_and(|&(at, _)| at <= now) {
                let (at, ack) = acks.pop_front().unwrap();
                s.on_ack(ack, at);
            }
            assert!(s.frame_grant(now, slot, 0).is_some(), "skipped slot {i}");
            let frame = s.start_datagram(now, 3_000);
            s.ledger.charge_sent(0, now, 3_000);
            acks.push_back((now + rtt, Ack { frame, recovered: false, resent: false, prev_mask: 0 }));
        }
        assert!(s.burst_bytes < 400_000, "a repaid burst must not subsidize future frames");
    }

    #[test]
    fn a_late_key_ready_resumes_at_the_next_slot_without_erasing_debt() {
        let start = Instant::now();
        let slot = Duration::from_secs_f64(1.0 / 120.0);
        for delay in [80, 81, 100, 500] {
            let mut s = active_state(start, 4_000_000);
            s.frame = 2;
            s.recovery_epoch = 1;
            s.recovery_sent = Some((1, 1));
            s.burst_bytes = 1_000_000;
            s.ledger.charge_sent(0, start, 1_000_000);
            let decoded = start + Duration::from_millis(delay);
            s.on_key_ready(1, 1, decoded);
            let plan = decoded + slot;
            assert!(s.frame_grant(plan, slot, 1).is_none());
            s.pressure_until = Some(plan);
            assert!(s.frame_grant(plan, slot, 0).is_none());
            s.pressure_until = None;
            assert!(s.frame_grant(plan, slot, 0).is_some(), "key decoded after {delay} ms");
            let f = s.start_datagram(plan, 2_000);
            s.ledger.charge_sent(0, plan, 2_000);
            assert!(s.frame_grant(plan + slot, slot, 0).is_some(), "waiting for first delta ACK");
            assert!(s.frame_grant(plan + PLAYOUT_BUDGET + slot, slot, 0).is_none());
            s.on_ack(Ack { frame: f, recovered: false, resent: true, prev_mask: 0 }, plan + PLAYOUT_BUDGET + slot);
            assert!(s.frame_grant(plan + PLAYOUT_BUDGET + slot, slot, 0).is_none());
        }
    }

    #[test]
    fn issue18_large_frames_cannot_stack_burst_allowances() {
        let start = Instant::now();
        let slot = Duration::from_millis(10);
        let mut s = active_state(start, 8_000_000);
        for i in 0..2 {
            let now = start + slot * i;
            assert!(s.frame_grant(now, slot, 0).is_some());
            let frame = s.start_datagram(now, 100_000);
            s.ledger.charge_sent(0, now, 100_000);
            if i == 1 {
                assert!(s.frame_grant(now, slot, 0).is_none());
            }
            s.on_ack(Ack { frame, recovered: false, resent: false, prev_mask: 0 }, now + slot / 2);
        }
        // At 1 MB/s both bursts are still charged. A third needs at least
        // 100 ms of service plus the minimum useful payload.
        assert!(s.frame_grant(start + slot * 10, slot, 0).is_none());
        assert!(s.frame_grant(start + slot * 11, slot, 0).is_some());
        let idle = start + Duration::from_secs(1);
        assert_eq!(s.frame_grant(idle, slot, 0).unwrap().payload_bytes, 80_000);
        assert_eq!(s.burst_bytes, 0);
    }

    #[test]
    fn issue18_one_pending_frame_needs_recent_clean_delivery_and_no_pressure() {
        let start = Instant::now();
        let slot = Duration::from_millis(10);
        let mut s = active_state(start, 8_000_000);
        let frame = s.start_datagram(start, 1_000);
        let clean = Ack { frame, recovered: false, resent: false, prev_mask: 0 };
        s.on_ack(clean, start + slot / 2);
        let sent = start + slot;
        let next = s.start_datagram(sent, 12_000);
        let plan = sent + slot / 2;
        assert_eq!(s.grant_window(plan, slot, 0), slot * 2);
        assert_eq!(s.grant_window(plan, slot, 1), slot);
        let late = sent + slot + Duration::from_millis(1);
        assert_eq!(s.grant_window(late, slot, 0), late - sent);
        s.pressure_until = Some(plan);
        assert_eq!(s.grant_window(plan, slot, 0), slot);
        s.pressure_until = None;
        s.in_flight.insert(20, (start, 1_000));
        assert_eq!(s.grant_window(plan, slot, 0), slot);
        s.in_flight.remove(&20);
        s.on_ack(Ack { frame: next, resent: true, ..clean }, plan);
        assert_eq!(s.grant_window(plan, slot, 0), slot);
    }

    #[test]
    fn clean_delivery_absorbs_variable_frames_but_still_repays_every_byte() {
        // At 8 Mbps a 10 ms slot carries 10 kB. The transport empties in
        // 2 ms, and the next encoder starts only 5 ms after submission.
        let start = Instant::now();
        let slot = Duration::from_millis(10);
        let run = |queued, small| {
            let mut s = active_state(start, 8_000_000);
            let mut bytes = 0;
            for i in 0..100 {
                let plan = start + slot * i;
                if s.frame_grant(plan, slot, queued).is_none() {
                    continue;
                }
                let sent = plan + Duration::from_millis(5);
                let size = if i % 2 == 0 { 17_000 } else { small };
                s.ledger.charge_sent(0, sent, size);
                let frame = s.start_datagram(sent, size);
                let ack = Ack { frame, recovered: false, resent: false, prev_mask: 0 };
                s.on_ack(ack, sent + Duration::from_millis(2));
                bytes += size;
            }
            (s.frame, bytes)
        };
        assert_eq!(run(0, 3_000), (100, 1_000_000));
        assert!(run(1, 3_000).0 < 100, "never extend the window with a real queue");
        let (frames, bytes) = run(0, 17_000);
        assert!(frames < 100);
        assert!(bytes <= 1_000_000 + 20_000 + 17_000, "bounded by rate + window + final encode");
    }

    #[test]
    fn cadence_headroom_rejects_unrelated_acks_repair_and_pressure() {
        let start = Instant::now();
        let slot = Duration::from_millis(10);
        let now = start + Duration::from_millis(5);
        let clean = Ack { frame: 2, recovered: false, resent: false, prev_mask: 0 };
        for ack in [
            Ack { recovered: true, ..clean },
            Ack { resent: true, ..clean },
            Ack { frame: 1, ..clean },
        ] {
            let mut s = active_state(start, 8_000_000);
            s.frame = 3;
            s.in_flight.insert(ack.frame, (start, 100));
            s.on_ack(ack, now);
            assert_eq!(s.grant_window(now, slot, 0), slot);
        }
        let mut s = active_state(start, 8_000_000);
        s.frame = 3;
        s.in_flight.insert(2, (start, 100));
        s.on_ack(clean, now);
        assert_eq!(s.grant_window(now, slot, 0), slot * 2);
        s.in_flight.insert(1, (start, 100));
        assert_eq!(s.grant_window(now, slot, 0), slot);
        s.in_flight.clear();
        s.pressure_until = Some(now);
        assert_eq!(s.grant_window(now, slot, 0), slot);
    }

    #[test]
    fn issue18_a_small_queue_during_a_radio_pause_does_not_latch_a_low_rate() {
        let start = Instant::now();
        let mut s = active_state(start, 12_500_000);
        s.max_bps = 10_000_000;
        // LAN trace with ~1.14 Mbps video, 1.7 Mbps delivery, 25 KB peak.
        // Even sustained jitter need not mean demand exceeds capacity.
        for i in 1..=6 {
            let t = start + STARTUP_GRACE + REPORT_EVERY * i;
            s.tick_queue = QueueSamples::default();
            s.tick_queue.record(t - REPORT_EVERY / 2, 10_000);
            s.tick_queue.record(t, 25_000);
            s.on_native_bw(1_700_000, false, 1_200_000, t);
        }
        assert_eq!(s.effective_bps(start), 10_000_000);
        let t = start + STARTUP_GRACE + REPORT_EVERY * 7;
        s.tick_queue = QueueSamples::default();
        s.tick_queue.record(t - REPORT_EVERY / 2, 10_000);
        s.tick_queue.record(t, 25_000);
        s.on_native_bw(1_700_000, false, 2_000_000, t);
        let after = s.last_bw_bps;
        assert!(after >= 12_500_000 * 3 / 4);
        s.tick_queue = QueueSamples::default();
        for i in 1..=5 {
            s.on_native_bw(1_700_000, false, 1_200_000, t + REPORT_EVERY * i);
            assert!(s.last_bw_bps >= after, "an empty queue must end soft pressure");
        }
    }

    #[test]
    fn issue18_a_standing_queue_uses_the_current_delivery_rate_not_the_old_ceiling() {
        let t0 = Instant::now();
        let t = t0 + STARTUP_GRACE + REPORT_EVERY;
        let mut s = active_state(t0, 12_500_000);
        s.max_bps = 10_000_000;
        // At 5 Mbps a standing 36 KB queue costs 57.6 ms, even though
        // it is below the 62.5 KB threshold at the old 12.5 Mbps ceiling.
        for i in 0..5 {
            let now = t + REPORT_EVERY * i;
            s.tick_queue = QueueSamples::default();
            if i > 0 {
                s.tick_queue.record(now - REPORT_EVERY / 2, 36_000);
            }
            s.tick_queue.record(now, 36_000);
            s.on_native_bw(5_000_000, false, 5_000_000, now);
            if i == 0 {
                assert_eq!(s.last_bw_bps, 12_500_000, "one burst is not a standing queue");
            }
        }
        assert_eq!(s.last_bw_bps, 5_000_000);
    }

    #[test]
    fn issue18_a_gap_behind_a_wireless_stall_can_still_be_repaired_once() {
        let start = Instant::now();
        let ms = Duration::from_millis;
        let mut s = active_state(start, 12_500_000);
        let rtt = ms(96);
        let now = start + ms(285);
        let mut queue = 0;
        // Model the 23 -> 96 ms RTT spike. The viewer saw 1143 then
        // 1150 after 217 ms of silence. A NACK can reach the host past
        // the original 250 ms deadline, with time left for a reply.
        let layout = ShardLayout::new(1600, 1200).with_parity(1);
        let mut encoder = FrameEncoder::new();
        let mut assembler = rc_stream::fec::Assembler::new(rc_proto::reorder::FRAME_LINGER);
        let mut cache = Sent::default();
        s.frame = 1143;
        for step in 0..8 {
            let sent_at = start + ms(step * 8);
            let frame = s.start_batch(sent_at, layout);
            let encoded = encoder.encode_frame_parts_with_layout(frame, 0, &[], &[7; 1600], layout);
            let packets = PacketSlab::new(Bytes::from(encoded.slab), encoded.pkt_len);
            cache.add(0, frame, 0, sent_at, sent_at + FRAME_DEADLINE, packets);
        }
        s.on_ack(Ack { frame: 1150, recovered: false, resent: false, prev_mask: 1 << 6 }, now);
        assert!(!s.in_flight.contains_key(&1143));
        assert!(!s.in_flight.contains_key(&1150));
        for frame in 1144..1150 {
            assert!(cache.entry_mut(frame, 1).is_none());
            let entry = cache.entry_mut(frame, 0).unwrap();
            let request = Resend { frame, shards: vec![] };
            let packets = entry.wanted(&request);
            assert_eq!(packets.len(), 2);
            let admitter = s.ledger.admitter(now, 1200);
            let bytes = packets.iter().map(Bytes::len).sum();
            let end = entry.repair_deadline(now, rtt, s.pending_repair(request.frame), packets.len());
            assert!(admitter.admit_rtx(&mut entry.rtx, queue, bytes, now, end, rtt));
            assert!(!admitter.admit_rtx(&mut entry.rtx, queue, bytes, now, end, rtt));
            let arrival = now + rtt / 2;
            assert!(assembler.push(&packets[0], arrival).is_none());
            let got = assembler.push(&packets[1], arrival).unwrap();
            assert!(got.resent && !got.recovered);
            assert_eq!(got.data, vec![7; 1600]);
            s.ledger.charge_sent(0, now, bytes);
            queue += bytes;
        }
    }

    #[test]
    fn issue18_late_first_shard_does_not_disqualify_a_one_shard_repair() {
        let start = Instant::now();
        let ms = Duration::from_millis;
        let mut s = active_state(start, 12_500_000);
        s.frame = 1522;
        let layout = ShardLayout::new(1603, 1341);
        let frame = s.start_batch(start, layout);
        let encoded = FrameEncoder::new().encode_frame_parts_with_layout(frame, 0, &[], &[7; 1603], layout);
        let mut entry = SentEntry {
            frame, sent_at: start, path_epoch: 0, rtx: RtxOnce::default(),
            deadline: start + FRAME_DEADLINE,
            packets: PacketSlab::new(Bytes::from(encoded.slab), encoded.pkt_len),
        };
        // The first shard arrived about 189 ms late and frame
        // 1523 immediately after. Model a 20 ms trip for the request
        // and a host RTT estimate of 87 ms during the spike.
        let mut assembler = rc_stream::fec::Assembler::new(rc_proto::reorder::FRAME_LINGER);
        assert!(assembler.push(entry.packets.slice_at(0).unwrap(), start + ms(189)).is_none());
        let r = Resend { frame, shards: assembler.wanted(frame).unwrap() };
        assert_eq!(r.shards, [1]);
        let packets = entry.wanted(&r);
        assert_eq!(packets.len(), 1);
        let now = start + ms(212);
        let rtt = ms(87);
        assert_eq!(packets[0].len(), 821);
        let end = entry.repair_deadline(now, rtt, s.pending_repair(r.frame), packets.len());
        let admitter = s.ledger.admitter(now, 1341);
        assert!(admitter.admit_rtx(&mut entry.rtx, 28_000, packets[0].len(), now, end, rtt));
        let got = assembler.push(&packets[0], now + ms(65)).unwrap();
        assert!(got.resent && !got.recovered);
        assert_eq!(got.data, vec![7; 1603]);
        s.recovery_epoch += 1;
        assert!(!s.pending_repair(r.frame));
        s.recovery_acked_epoch = s.recovery_epoch;
        s.on_ack(Ack { frame, recovered: false, resent: true, prev_mask: 0 }, now + rtt);
        assert!(!s.pending_repair(r.frame));
    }

    #[test]
    fn issue18_repair_obeys_original_limits_and_cannot_refresh_itself_forever() {
        let start = Instant::now();
        let ms = Duration::from_millis;
        let s = active_state(start, 12_500_000);
        let now = start + ms(285);
        let rtt = ms(96);
        let mut entry = SentEntry {
            frame: 1144, sent_at: start, path_epoch: 0, rtx: RtxOnce::default(),
            deadline: start + FRAME_DEADLINE,
            packets: PacketSlab::new(Bytes::from(vec![0u8; 2400]), 800),
        };
        // Acknowledged frames, recovery and larger requests retain
        // their existing cutoffs.
        assert_eq!(entry.repair_deadline(now, rtt, false, 2), entry.deadline);
        assert_eq!(entry.repair_deadline(now, rtt, true, 3), entry.deadline);
        let end = entry.repair_deadline(now, rtt, true, 2);
        assert_eq!(end, now + ms(204));
        let admitter = s.ledger.admitter(now, 1200);
        assert!(!admitter.admit_rtx(&mut entry.rtx, 200_000, 1600, now, end, rtt));
        for t in [start + ms(420), start + ms(535)] {
            let end = entry.repair_deadline(t, rtt, true, 2);
            assert_eq!(end, start + FRAME_TIMEOUT);
            assert!(!admitter.admit_rtx(&mut entry.rtx, 0, 1600, t, end, rtt));
        }
        entry.deadline = start + ms(1000);
        assert_eq!(entry.repair_deadline(now, rtt, true, 2), entry.deadline);
    }

    #[test]
    fn issue18_control_recheck_and_resume_discard_stale_queue_pressure() {
        let t = Instant::now();
        let mut q = QueueSamples::default();
        q.record(t, 25_000);
        q.record(t + QUEUE_DELAY, 25_000);
        assert!(q.delayed(5_000_000, t + REPORT_EVERY));
        assert!(!q.delayed(5_000_000, t + Duration::from_secs(1)));
        q.record(t + REPORT_EVERY, 0);
        assert!(!q.delayed(5_000_000, t + REPORT_EVERY));
        assert_eq!(q.peak, 25_000);
    }

    #[test]
    fn issue18_empty_queue_between_peaks_or_an_idle_link_is_not_pressure() {
        let t0 = Instant::now();
        for (tx, low, age) in [(5_000_000, 0, 70), (5_000_000, 24_999, 70),
                               (5_000_000, 36_000, 25), (0, 36_000, 70)] {
            let mut s = active_state(t0, 12_500_000);
            s.max_bps = 10_000_000;
            let t = t0 + STARTUP_GRACE + REPORT_EVERY;
            s.tick_queue.record(t, 36_000);
            s.tick_queue.record(t + Duration::from_millis(10), low);
            s.tick_queue.record(t + Duration::from_millis(age), 36_000);
            s.on_native_bw(5_000_000, false, tx, t + REPORT_EVERY);
            assert_eq!(s.last_bw_bps, 12_500_000);
            assert!(s.pressure_until.is_none());
        }
    }

    #[test]
    fn idle_bbr_decay_does_not_collapse_rate_or_deadlock_low_bps_cadence() {
        let t0 = Instant::now();
        let mut s = active_state(t0, 20_000_000);
        // Static desktop sending 20 fps tiny P-frames (~200 kbps) with empty queue must not crush rate.
        let t1 = t0 + Duration::from_millis(50);
        s.last_tx_at = Some(t1);
        s.on_native_bw(100_000, false, 200_000, t1 + Duration::from_millis(50));
        assert!(s.last_bw_bps >= 20_000_000);
        assert!(s.ledger.frame_grant(t1, s.grant_window(t1, Duration::from_millis(33), 0), 0, 0, MIN_PAYLOAD_BYTES).is_some());

        // Under active backlog (>= 40 ms / 32 KB) after startup grace, BBR drop damps -25%/tick and PRESSURE_HOLD sustains downward tracking.
        let t2 = t0 + STARTUP_GRACE + Duration::from_millis(100);
        let before_drop = s.last_bw_bps;
        s.tick_queue.record(t2, 128_000);
        s.on_native_bw(4_000_000, false, 200_000, t2);
        assert_eq!(s.last_bw_bps, before_drop * 3 / 4);
        let after_first = s.last_bw_bps;
        s.tick_queue = QueueSamples::default();
        s.on_native_bw(3_000_000, false, 200_000, t2 + Duration::from_millis(200));
        assert_eq!(s.last_bw_bps, after_first * 3 / 4);

        // Once PRESSURE_HOLD expires with empty queue, app-limited BBR decay is ignored and ceiling relaxes upward.
        let t3 = t2 + PRESSURE_HOLD + Duration::from_millis(50);
        let before_relax = s.last_bw_bps;
        s.on_native_bw(100_000, false, 200_000, t3);
        assert!(s.last_bw_bps > before_relax);

        // Under sustained real backlog and severe bottleneck, damped drop converges to floor + cadence widening avoids 0 fps deadlock.
        let mut t4 = t3 + Duration::from_millis(100);
        for _ in 0..20 {
            s.tick_queue.record(t4, 64_000);
            s.on_native_bw(5_000, false, 2_000_000, t4);
            t4 += Duration::from_millis(100);
        }
        s.last_tx_at = Some(t4);
        assert_eq!(s.last_bw_bps, MIN_ENCODER_BPS);
        let interval_120 = Duration::from_secs_f64(1.0 / 120.0);
        let t_one = t4 + Duration::from_millis(8);
        assert!(s.ledger.frame_grant(t_one, s.grant_window(t_one, interval_120, 0), 0, 0, MIN_PAYLOAD_BYTES).is_none());
        let t_two = t4 + Duration::from_millis(20);
        assert!(s.ledger.frame_grant(t_two, s.grant_window(t_two, interval_120, 0), 0, 0, MIN_PAYLOAD_BYTES).is_some());

        // PathSignal::Undersupplied also allows downward BBR latching even with queued_peak == 0 and low tx_bps.
        let t5 = t4 + Duration::from_secs(2);
        s.tick_queue = QueueSamples::default();
        s.on_native_bw(10_000_000, false, 200_000, t5);
        assert_eq!(s.last_bw_bps, 10_000_000);
        s.ledger.observe(DeliverySample {
            at: t5, sent_shard_bytes: 0, offered_frames: 0, repaired_on_time: 0,
            report: Report { path_epoch: 0, ..Default::default() },
        });
        s.ledger.observe(DeliverySample {
            at: t5 + Duration::from_millis(100), sent_shard_bytes: 50_000, offered_frames: 3, repaired_on_time: 0,
            report: Report { path_epoch: 0, rx_bytes: 25_000, valid_frames: 2, shards_expected: 10, shards_received: 5, ..Default::default() },
        });
        let t6 = t5 + Duration::from_millis(200);
        s.ledger.observe(DeliverySample {
            at: t6, sent_shard_bytes: 120_000, offered_frames: 6, repaired_on_time: 0,
            report: Report { path_epoch: 0, rx_bytes: 45_000, valid_frames: 3, shards_expected: 10, shards_received: 5, ..Default::default() },
        });
        assert!(matches!(s.ledger.signal(t6), PathSignal::Undersupplied { .. }));
        s.on_native_bw(1_500_000, false, 200_000, t6);
        assert_eq!(s.last_bw_bps, 7_500_000);
    }

    #[tokio::test]
    async fn acked_recovery_epoch_does_not_reenter_recovery_on_normal_keyframe() {
        use iroh::{Endpoint, SecretKey, endpoint::presets};

        const TEST_ALPN: &[u8] = b"rc-video-tx-test";
        let server = Endpoint::builder(presets::Minimal)
            .secret_key(SecretKey::generate())
            .alpns(vec![TEST_ALPN.to_vec()])
            .clear_ip_transports()
            .bind_addr("127.0.0.1:0")
            .unwrap()
            .bind()
            .await
            .unwrap();
        let client = Endpoint::builder(presets::Minimal)
            .secret_key(SecretKey::generate())
            .transport_config(net::transport_config())
            .clear_ip_transports()
            .bind_addr("127.0.0.1:0")
            .unwrap()
            .bind()
            .await
            .unwrap();
        let addr = server.addr();
        let accept = tokio::spawn(async move { server.accept().await.unwrap().await.unwrap() });
        let conn = client.connect(addr, TEST_ALPN).await.unwrap();
        let _peer = accept.await.unwrap();

        let want_key = Arc::new(AtomicBool::new(false));
        let output = Arc::new(OutputFence::default());
        let tx = VideoTx::start(conn, 60, 8_000_000.0, want_key.clone(), output.clone());
        let generation = output.generation();
        let hdr = crate::proto::FrameHeader { key: true, hevc: false, yuv444: false, width: 64, height: 64, host_us: 0 };

        tx.on_need_key(1);
        assert!(want_key.load(Ordering::Acquire));
        assert!(!tx.key_frame_queued());
        assert!(matches!(tx.submit(generation, hdr, &[], 1024, 0, 0), SubmitOutcome::Rejected));
        assert!(!tx.key_frame_queued());
        // Must work from an OS thread outside any Tokio runtime (the real 'capture' thread).
        let tx_cap = tx.clone();
        let SubmitOutcome::Accepted(f1) = std::thread::spawn(move || {
            tx_cap.submit(generation, hdr, &[1u8; 64], 1024, 0, 0)
        })
        .join()
        .unwrap()
        else {
            panic!("recovery keyframe should be accepted");
        };
        assert!(matches!(tx.plan(), Plan::Skip));
        tx.on_key_ready(1, f1);
        want_key.store(false, Ordering::Release);

        // Subsequent normal keyframe must go via datagram path, not re-enter recovery mode.
        let SubmitOutcome::Accepted(_) = tx.submit(generation, hdr, &[2u8; 64], 1024, 0, 0) else {
            panic!("normal keyframe should be accepted");
        };
        assert!(tx.st.lock().unwrap().recovery_sent.is_none());
        assert!(matches!(tx.plan(), Plan::Encode { .. }));

        // A truncated body triggers RestartEpoch at the viewer. The next
        // NeedKey must supersede the stopped stream even without KeyReady.
        tx.on_need_key(2);
        let SubmitOutcome::Accepted(f2) = tx.submit(generation, hdr, &[3; 64], 1024, 0, 0) else { panic!() };
        assert!(!tx.st.lock().unwrap().retry_recovery((2, f2), Some(0u32.into())));
        assert!(matches!(tx.plan(), Plan::Skip));
        tx.on_need_key(3);
        tx.on_key_ready(2, f2);
        assert!(!tx.key_frame_queued());
        assert!(matches!(tx.plan(), Plan::Encode { .. }));
        assert_eq!(tx.st.lock().unwrap().recovery_acked_epoch, 1);
        tx.conn.close(0u32.into(), b"done");
        client.close().await;
    }

    #[tokio::test]
    async fn rejected_post_encode_p_frame_requests_keyframe_to_prevent_artifacting() {
        use iroh::{Endpoint, SecretKey, endpoint::presets};

        const TEST_ALPN: &[u8] = b"rc-video-tx-reject-test";
        let server = Endpoint::builder(presets::Minimal)
            .secret_key(SecretKey::generate())
            .alpns(vec![TEST_ALPN.to_vec()])
            .clear_ip_transports()
            .bind_addr("127.0.0.1:0")
            .unwrap()
            .bind()
            .await
            .unwrap();
        let client = Endpoint::builder(presets::Minimal)
            .secret_key(SecretKey::generate())
            .transport_config(net::transport_config())
            .clear_ip_transports()
            .bind_addr("127.0.0.1:0")
            .unwrap()
            .bind()
            .await
            .unwrap();
        let addr = server.addr();
        let accept = tokio::spawn(async move { server.accept().await.unwrap().await.unwrap() });
        let conn = client.connect(addr, TEST_ALPN).await.unwrap();
        let _peer = accept.await.unwrap();

        let want_key = Arc::new(AtomicBool::new(false));
        let output = Arc::new(OutputFence::default());
        let tx = VideoTx::start(conn, 60, 8_000_000.0, want_key.clone(), output.clone());
        let generation = output.generation();
        let key_hdr = crate::proto::FrameHeader { key: true, hevc: false, yuv444: false, width: 64, height: 64, host_us: 0 };
        let p_hdr = crate::proto::FrameHeader { key: false, ..key_hdr };

        // Frame 0 accepted as reference IDR.
        assert!(matches!(tx.plan(), Plan::Encode { .. }));
        assert!(matches!(tx.submit(generation, key_hdr, &[1u8; 64], 1024, 0, 0), SubmitOutcome::Accepted(0)));
        assert!(!want_key.load(Ordering::Acquire));

        // Encoder plans & encodes P-frame 1, then pause/fence/path-change rejects it post-encode.
        assert!(matches!(tx.plan(), Plan::Encode { .. }));
        tx.paused.store(true, Ordering::Relaxed);
        assert!(matches!(tx.submit(generation, p_hdr, &[2u8; 64], 1024, 0, 0), SubmitOutcome::Rejected));
        // Because encoder DPB already advanced past the rejected P-frame, want_key MUST be set;
        // otherwise the next P-frame gets contiguous frame id 1 and decodes against a stale reference (artifacting).
        assert!(want_key.load(Ordering::Acquire), "post-encode Rejected P-frame must set want_key");

        tx.conn.close(0u32.into(), b"done");
        client.close().await;
    }

    #[test]
    fn zero_loss_active_scene_does_not_ratchet_bitrate_down_and_startup_is_protected() {
        let t0 = Instant::now();
        let mut s = active_state(t0, 20_000_000);
        // Startup grace: tiny initial BBRv3 handshake cwnd estimate during first second must not crush first IDR bitrate.
        s.tick_queue.record(t0, 16_000);
        s.on_native_bw(300_000, false, 12_000_000, t0 + Duration::from_millis(200));
        assert!(s.last_bw_bps >= 10_000_000, "startup BBRv3 estimate crushed bitrate to {}", s.last_bw_bps);

        s.tick_queue = QueueSamples::default();
        // Steady-state 0-loss active scene (tx_bps at 65% of last_bw_bps, queued_peak == 0):
        // app-limited BBRv3 estimate below last_bw_bps must NOT ratchet bitrate down.
        let t1 = t0 + Duration::from_secs(3);
        s.last_bw_bps = 10_000_000;
        s.ledger.set_path(0, 10_000_000, t1);
        for step in 1..=10 {
            let now = t1 + Duration::from_millis(step * 100);
            let tx_bps = s.last_bw_bps * 65 / 100;
            let app_limited_bbr = s.last_bw_bps * 55 / 100;
            s.on_native_bw(app_limited_bbr, false, tx_bps, now);
        }
        assert!(s.last_bw_bps >= 10_000_000, "0-loss app-limited BBR ratcheted bitrate down to {}", s.last_bw_bps);
        assert!(s.last_bw_bps > 10_000_000, "0-loss active scene failed to probe upward past app-limited ceiling");
    }

    #[test]
    fn low_fps_grant_window_does_not_panic() {
        let t0 = Instant::now();
        let s = active_state(t0, 8_000_000);
        // 10 fps => interval = 100ms > PLAYOUT_BUDGET (80ms); must not panic on clamp(min > max).
        let w = s.grant_window(t0 + Duration::from_millis(100), Duration::from_millis(100), 0);
        assert_eq!(w, Duration::from_millis(100));
    }
}
