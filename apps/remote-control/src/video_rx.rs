//! Desktop video queue and diagnostics. Transport, repair and ordering live in rc-viewer.

use std::{
    sync::{Arc, Mutex, atomic::{AtomicBool, Ordering}},
    time::{Duration, Instant},
};

use iroh::endpoint::Connection;
pub use rc_proto::reorder::Delivered;
use rc_viewer::video_rx::{self, FramePush, Sample};
use tokio::sync::mpsc;

use crate::proto::Msg;

#[derive(Default)]
pub struct RxCounters {
    pub frames: u64,
    pub bytes: u64,
    /// Video shard bytes entering assembly (excludes audio/probe/keepalives).
    pub rx_shard_bytes: u64,
    /// Non-empty reordered pictures handed to the decode queue.
    pub ready_frames: u64,
    /// Local decoder backpressure caused recovery, independent of packet loss.
    pub queue_overflows: u64,
    pub recovered: u64,
    pub key_requests: u64,
    pub lost: u64,
    /// Frames that never had enough shards (from the FEC assembler).
    pub failed: u64,
    /// Datagrams dropped by `--sim-loss`.
    pub sim_dropped: u64,
    /// Frames asked for again, and of those completed in time.
    pub resend_asked: u64,
    pub resend_saved: u64,
    /// Parity shards per 100 data shards of the largest frame.
    pub fec_pct: u32,
    largest: u16,
}

const FRAME_QUEUE_CAP: usize = 8;
// At even 240 fps the ninth normally spaced picture is over 33 ms after
// the first. Repair or network jitter can release a whole chain at once.
// Give that burst room without waiting to fill it or relaxing the byte cap.
const BURST_WINDOW: Duration = Duration::from_millis(32);
// Wi-Fi delivered 97 pictures within one such window at 120 fps (#18).
const BURST_FRAME_CAP: usize = 128;
// On jittery links, 8–10 pictures often arrive together after 70–100 ms
// of silence. Use at most half a 100 ms gap for follow-up refreshes.
const PACED_BURST: Duration = Duration::from_millis(50);
const STEADY_FRESH: Duration = Duration::from_millis(16);
const FRAME_QUEUE_BYTE_CAP: usize = 8 * 1024 * 1024;

/// A waitable swap chain may give successive pictures their own refresh.
/// Full screen and streams faster than the screen normally replace pending
/// pictures. They only need this after an actual gap in delivery.
#[derive(Clone, Copy, Default)]
pub struct FramePacing {
    hz: u16,
    own_refresh: bool,
}

impl FramePacing {
    #[cfg(any(windows, test))]
    pub const fn new(hz: u16, own_refresh: bool) -> Self {
        Self { hz, own_refresh }
    }

    fn tail(self, remaining: Duration, ready: bool) -> usize {
        if self.hz <= 1 { return 0; }
        // Windows also reports 59 Hz for nominal 60 Hz monitors.
        let normal = usize::from((self.hz / 60).clamp(1, 3));
        let steady = if self.own_refresh && self.hz >= 59 { normal } else { 0 };
        if remaining.is_zero() { return steady; }
        let limit = (normal * 4).min(FRAME_QUEUE_CAP);
        // Before the DXGI wait, decode only what is already unavoidable.
        // At the actual refresh, shrink the backlog as slots run out so
        // expiry doesn't discard an entire burst at once.
        if !ready { return limit; }
        let slots = remaining.as_nanos() * u128::from(self.hz) / 1_000_000_000;
        limit.min(steady + slots as usize)
    }
}

/// Wakeable queue between `video_rx::run` and `view::render_loop`: lets window
/// resize / quit events wake the renderer immediately instead of waiting on a
/// 30 ms `mpsc::recv_timeout`.
#[derive(Default)]
pub struct FrameQueue {
    inner: Mutex<FrameQueueState>,
    cv: std::sync::Condvar,
}

#[derive(Default)]
struct FrameQueueState {
    generation: u64,
    first_idr: Option<Instant>,
    frames: Vec<Delivered>,
    burst_until: Option<Instant>,
    last_push: Option<Instant>,
    pace_until: Option<Instant>,
    queued_bytes: usize,
    woken: bool,
    closed: bool,
}

impl FrameQueueState {
    fn burst_remaining(&self, now: Instant) -> Duration {
        self.pace_until.map_or(Duration::ZERO, |end| end.saturating_duration_since(now))
    }

    #[cfg(any(windows, test))]
    fn needs_burst_refresh(&self, pacing: FramePacing, now: Instant) -> bool {
        let remaining = self.burst_remaining(now);
        !remaining.is_zero() && pacing.tail(remaining, true) > 0
            && self.frames.first().is_some_and(|f| !f.header.key && now.saturating_duration_since(f.complete_at) < PACED_BURST)
    }

    // A waitable swap chain can use the last few pictures of a burst on
    // successive refreshes. Never wait for additional frames, retain a key,
    // or play through a stale backlog. The decoder still gets every delta.
    fn drain_into(&mut self, out: &mut Vec<Delivered>, pacing: FramePacing, ready: Option<Instant>, now: Instant) {
        let n = self.frames.len();
        let mut take = n;
        let remaining = self.burst_remaining(now);
        let tail = pacing.tail(remaining, ready.is_some());
        if tail > 0 && self.frames.first().is_some_and(|f| !f.header.key) && !self.closed {
            let max_age = if remaining.is_zero() { STEADY_FRESH } else { PACED_BURST };
            let fresh = |t| now.saturating_duration_since(t) < max_age;
            // Repair can reverse completion order. Decode through the last
            // stale picture and choose a fresh one to present, preserving
            // any newer, still timely successors for the next refresh.
            let suffix = self.frames.iter().rev().take(tail + 1).take_while(|f| fresh(f.complete_at)).count();
            let need_picture = suffix != n || !ready.is_some_and(fresh);
            take -= suffix.saturating_sub(usize::from(need_picture)).min(tail);
            // A second wave of arrivals filled every extra slot during the
            // wait for refresh. Advance one picture now instead of carrying
            // the full burst delay into continuous delivery. A single burst
            // followed by silence still has all its original refreshes.
            let steady = pacing.tail(Duration::ZERO, true);
            if take == 0 && n == tail && steady > 0 && tail > steady
                && let Some(at) = ready
                && now.saturating_duration_since(at) >= STEADY_FRESH
                && self.frames[0].complete_at >= at
                && self.frames[n - 1].complete_at.saturating_duration_since(at).as_nanos()
                    * u128::from(pacing.hz) >= 1_000_000_000
            {
                take = 1;
            }
        }
        // A burst must not pin a slow decoder in one long batch. Give a
        // superseding keyframe, a reconnect or a close a chance between batches.
        take = take.min(FRAME_QUEUE_CAP);
        if take < n {
            out.extend(self.frames.drain(..take));
            self.queued_bytes -= out.iter().map(|f| f.data.len()).sum::<usize>();
            // A full decode batch consumed within this window outpaces even
            // 240 fps. A second check that takes nothing is not progress.
            if take > 0 { self.burst_until = Some(now + BURST_WINDOW); }
            return;
        }
        std::mem::swap(&mut self.frames, out);
        self.burst_until = None;
        self.queued_bytes = 0;
    }
}

impl FrameQueue {
    /// Start a reader generation before spawning it. An aborted older reader may still be in push.
    pub fn reset_generation(&self) -> u64 {
        let mut s = self.inner.lock().unwrap();
        s.generation = s.generation.checked_add(1).expect("reader generation exhausted");
        s.first_idr = None;
        s.frames.clear();
        s.burst_until = None;
        s.last_push = None;
        s.pace_until = None;
        s.queued_bytes = 0;
        s.generation
    }

    /// Original completion time, even if another keyframe superseded the first before rendering.
    pub fn first_idr_at(&self) -> Option<Instant> {
        self.inner.lock().unwrap().first_idr
    }

    pub fn push(&self, f: Delivered) -> bool {
        matches!(self.push_inner(None, f), FramePush::Queued)
    }

    fn push_inner(&self, generation: Option<u64>, f: Delivered) -> FramePush {
        self.push_at(generation, f, Instant::now())
    }

    fn push_at(&self, generation: Option<u64>, f: Delivered, now: Instant) -> FramePush {
        let mut s = self.inner.lock().unwrap();
        if s.closed || generation.is_some_and(|g| g != s.generation) {
            return FramePush::Closed;
        }
        if f.header.key {
            if !f.data.is_empty() { s.first_idr.get_or_insert(f.complete_at); }
            // Always accept the recovery key, even if it alone exceeds the byte budget.
            s.frames.clear();
            s.burst_until = None;
            s.queued_bytes = 0;
        } else if s.queued_bytes + f.data.len() > FRAME_QUEUE_BYTE_CAP
            || s.frames.len() >= BURST_FRAME_CAP
            || (s.frames.len() >= FRAME_QUEUE_CAP && s.burst_until.is_none_or(|end| now >= end))
        {
            return FramePush::DroppedPFrame;
        }
        if f.header.key {
            s.pace_until = None;
        } else if let Some(prev) = s.last_push && s.frames.is_empty() {
            let gap = now.saturating_duration_since(prev);
            if gap >= BURST_WINDOW {
                // A first update after idle is not evidence of jitter.
                s.pace_until = (gap <= PACED_BURST * 4).then_some(now + PACED_BURST.min(gap / 2));
            }
        }
        s.last_push = Some(now);
        // A retained picture can predate a new burst. Allow 4 ms per
        // remaining normal slot, measured from actual insertion (assembly
        // order can reverse on repair). Once full, arrivals cannot extend it.
        if s.frames.len() < FRAME_QUEUE_CAP {
            let slots = FRAME_QUEUE_CAP - s.frames.len();
            let end = now + BURST_WINDOW * slots as u32 / FRAME_QUEUE_CAP as u32;
            s.burst_until = Some(s.burst_until.map_or(end, |prev| prev.max(end)));
        }
        s.queued_bytes += f.data.len();
        s.frames.push(f);
        self.cv.notify_one();
        FramePush::Queued
    }

    pub fn wake(&self) {
        let mut s = self.inner.lock().unwrap();
        s.woken = true;
        self.cv.notify_one();
    }

    pub fn close(&self) {
        let mut s = self.inner.lock().unwrap();
        s.closed = true;
        self.cv.notify_all();
    }

    /// Blocks until at least one frame arrives, `wake()` is called, the queue
    /// closes, or `timeout` elapses. Reuses `out` across bounded decode batches.
    /// Returns `false` once closed and empty.
    /// A drain contains at most one keyframe, at the front: `push` drops its predecessors.
    #[cfg(any(not(windows), test))]
    pub fn take_wait_into(&self, timeout: Duration, out: &mut Vec<Delivered>) -> bool {
        self.take_for_present(timeout, out, FramePacing::default()).is_some()
    }

    /// Leave fresh deltas for upcoming refreshes. Snapshot the
    /// generation with the batch so a reconnect during decode or DXGI wait
    /// cannot mix pictures from different readers.
    pub fn take_for_present(&self, timeout: Duration, out: &mut Vec<Delivered>, pacing: FramePacing) -> Option<u64> {
        out.clear();
        let mut s = self.inner.lock().unwrap();
        if s.frames.is_empty() && !s.woken && !s.closed && !timeout.is_zero() {
            let (guard, _) = self.cv.wait_timeout(s, timeout).unwrap();
            s = guard;
        }
        s.woken = false;
        if s.frames.is_empty() && s.closed {
            return None;
        }
        s.drain_into(out, pacing, None, Instant::now());
        Some(s.generation)
    }

    /// Blocks until at least one frame arrives, `wake()` is called, the queue
    /// closes, or `timeout` elapses. Returns `None` once closed and empty.
    /// A drain contains at most one keyframe, at the front: `push` drops its predecessors.
    #[cfg(any(target_os = "macos", test))]
    pub fn take_wait(&self, timeout: Duration) -> Option<Vec<Delivered>> {
        let mut out = Vec::new();
        self.take_wait_into(timeout, &mut out).then_some(out)
    }

    /// A ready swap chain can catch up several decode batches before one
    /// present. Snapshot the batch count so new arrivals cannot starve it.
    /// Return whether a burst needs its own refresh, or None if interrupted.
    #[cfg(any(windows, test))]
    pub fn catch_up(
        &self,
        generation: u64,
        out: &mut Vec<Delivered>,
        pacing: FramePacing,
        mut ready: Instant,
        mut decode: impl FnMut(&mut Vec<Delivered>) -> Option<Instant>,
    ) -> Option<bool> {
        let mut s = self.inner.lock().unwrap();
        let batches = s.frames.len().div_ceil(FRAME_QUEUE_CAP);
        for _ in 0..batches {
            if s.closed || s.generation != generation { return None; }
            out.clear();
            s.drain_into(out, pacing, Some(ready), Instant::now());
            if out.is_empty() { break; }
            drop(s);
            ready = decode(out)?;
            s = self.inner.lock().unwrap();
        }
        if s.closed || s.generation != generation { return None; }
        Some(s.needs_burst_refresh(pacing, Instant::now()))
    }
}

/// Runs until the connection closes. Decodable frames go to `frames`; key
/// frame requests go to the control stream writer through `ctrl`.
/// `sim` drops some received video datagrams (for tests).
pub fn run(
    conn: Connection,
    frames: Arc<FrameQueue>,
    first_video: Arc<AtomicBool>,
    ctrl: mpsc::UnboundedSender<Msg>,
    rx_events: Option<mpsc::UnboundedReceiver<video_rx::RxEvent>>,
    counters: Arc<Mutex<RxCounters>>,
    sim: Option<crate::lossim::LossSim>,
    audio: Option<mpsc::UnboundedSender<bytes::Bytes>>,
    referee: Option<mpsc::UnboundedSender<rc_net::referee::DeliverySnapshot>>,
) -> impl Future<Output = ()> {
    let generation = frames.reset_generation();
    run_reader(conn, frames, generation, first_video, ctrl, rx_events, counters, sim, audio, referee)
}

#[allow(clippy::too_many_arguments)]
async fn run_reader(
    conn: Connection,
    frames: Arc<FrameQueue>,
    generation: u64,
    first_video: Arc<AtomicBool>,
    ctrl: mpsc::UnboundedSender<Msg>,
    rx_events: Option<mpsc::UnboundedReceiver<video_rx::RxEvent>>,
    counters: Arc<Mutex<RxCounters>>,
    mut sim: Option<crate::lossim::LossSim>,
    audio: Option<mpsc::UnboundedSender<bytes::Bytes>>,
    referee: Option<mpsc::UnboundedSender<rc_net::referee::DeliverySnapshot>>,
) {
    let mut last_first: Option<u32> = None;
    let mut first = Some(first_video);
    video_rx::run(
        conn,
        ctrl,
        rx_events,
        |f| {
            let non_empty = !f.data.is_empty();
            let result = frames.push_inner(Some(generation), f);
            if matches!(result, FramePush::Queued) {
                if non_empty {
                    counters.lock().unwrap().ready_frames += 1;
                }
                if let Some(flag) = first.take() {
                    flag.store(true, Ordering::Relaxed);
                }
            } else if matches!(result, FramePush::DroppedPFrame) {
                counters.lock().unwrap().queue_overflows += 1;
            }
            result
        },
        |d| {
            if let Some(a) = &audio {
                let _ = a.send(d);
            }
        },
        || {
            let drop = sim.as_mut().is_some_and(|s| s.drop_next());
            if drop {
                counters.lock().unwrap().sim_dropped += 1;
            }
            drop
        },
        |sample| match sample {
            Sample::Shard(h, len) => {
                {
                    let mut k = counters.lock().unwrap();
                    k.rx_shard_bytes += len as u64;
                    if (h.index == 0 || h.index == h.data) && h.data >= k.largest {
                        k.largest = h.data;
                        k.fec_pct = h.parity as u32 * 100 / h.data.max(1) as u32;
                    }
                }
                if crate::trace::on() && last_first.is_none_or(|f| h.frame > f) {
                    last_first = Some(h.frame);
                    crate::trace::mark(h.frame, "first_shard", None);
                }
            }
            Sample::Complete(frame) => crate::trace::mark(frame, "complete", None),
            Sample::Resend(frame) => crate::trace::mark(frame, "resend", None),
            Sample::Picture { frame, host_us, bytes, recovered } => {
                if crate::trace::on() {
                    crate::trace::value(frame, "host_us", host_us as i64);
                    crate::trace::value(frame, "bytes", bytes as i64);
                }
                let mut k = counters.lock().unwrap();
                k.frames += 1;
                k.bytes += bytes as u64;
                k.recovered += recovered as u64;
            }
            Sample::Recovered(after, still) => crate::log!(
                "video: key frame {} ms after the loss was noticed, picture still for {} ms",
                after.as_millis(),
                still.map_or(0, |s| s.as_millis())
            ),
            Sample::Loss { missing: Some(f), asked: true } => crate::log!("video: frame {f} lost, asking for a key frame"),
            Sample::Loss { missing: Some(f), asked: false } => crate::log!("video: frame {f} lost, key frame asked for shortly before"),
            Sample::Loss { missing: None, .. } => crate::log!("video: asking for a key frame again"),
            Sample::Report {
                key_requests,
                lost,
                resend_asked,
                resend_saved,
                failed,
                path_epoch,
                rx_bytes_delta,
                span,
            } => {
                {
                    let mut k = counters.lock().unwrap();
                    k.key_requests += key_requests;
                    k.lost += lost;
                    k.resend_asked += resend_asked;
                    k.resend_saved += resend_saved;
                    k.failed += failed as u64;
                }
                if let Some(ref_tx) = &referee {
                    let _ = ref_tx.send(rc_net::referee::DeliverySnapshot {
                        path_epoch: path_epoch as u32,
                        offered_bytes: rx_bytes_delta,
                        rx_bytes: rx_bytes_delta,
                        valid_frames: 0,
                        offered_frames: 0,
                        span,
                        control_ok: true,
                    });
                }
            }
        },
    ).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::FrameHeader;

    const WINDOW_60: FramePacing = FramePacing::new(60, true);
    const WINDOW_165: FramePacing = FramePacing::new(165, true);

    fn mk_frame(frame: u32, key: bool) -> Delivered {
        Delivered {
            epoch: 0,
            header: FrameHeader {
                key,
                hevc: false,
                yuv444: false,
                width: 1920,
                height: 1080,
                host_us: 0,
            },
            data: bytes::Bytes::new(),
            complete_at: Instant::now(),
            frame,
        }
    }

    fn idr(frame: u32, complete_at: Instant) -> Delivered {
        Delivered { data: bytes::Bytes::from_static(b"IDR"), complete_at, ..mk_frame(frame, true) }
    }

    #[test]
    fn issue18_repaired_burst_keeps_the_whole_reference_chain() {
        use rc_proto::{proto::KeyframeStreamHeader, reorder::Reorder};

        let t = Instant::now();
        let mut reorder = Reorder::default();
        reorder.rtt = Duration::from_millis(80);
        assert_eq!(reorder.tick(t), Some(Msg::NeedKey { epoch: 1 }));
        let key = idr(0, t);
        let payload = [key.header.to_bytes().as_slice(), &key.data].concat();
        let header = KeyframeStreamHeader { epoch: 1, frame: 0, codec: 0, len: payload.len() as u32 };
        reorder.keyframe_received(header, payload.into(), t).unwrap();
        assert_eq!(reorder.key_decoded(1, 0), Some(Msg::KeyReady { epoch: 1, frame: 0 }));

        // One late packet holds back ten complete frames at 120 fps.
        let mut batch = Vec::new();
        let slot = Duration::from_secs_f64(1.0 / 120.0);
        for i in 2..=11 {
            let at = t + slot * i;
            reorder.on_shard(1, i, at);
            reorder.push_into(Delivered { epoch: 1, complete_at: at, ..mk_frame(i, false) }, at, &mut batch);
            if i == 2 {
                assert_eq!(reorder.resends(at + Duration::from_millis(3)), [1]);
            }
        }
        assert!(batch.is_empty());
        let repaired = t + slot * 12;
        assert_eq!(reorder.tick(repaired), None);
        reorder.push_into(Delivered { epoch: 1, complete_at: repaired, ..mk_frame(1, false) }, repaired, &mut batch);
        let q = FrameQueue::default();
        for f in batch {
            let i = f.frame;
            assert!(matches!(q.push_at(None, f, repaired), FramePush::Queued), "lost frame {i} after successful repair");
        }
        let mut frames = q.take_wait(Duration::ZERO).unwrap();
        assert_eq!(frames.len(), FRAME_QUEUE_CAP);
        frames.extend(q.take_wait(Duration::ZERO).unwrap());
        assert!(frames.iter().map(|f| f.frame).eq(1..=11));
    }

    #[test]
    fn first_idr_is_recorded_at_ingress_before_superseding_keys_render() {
        let q = FrameQueue::default();
        let a = Instant::now();
        let b = a + Duration::from_millis(1);
        assert!(q.push(mk_frame(0, true)));
        assert_eq!(q.first_idr_at(), None);
        assert!(q.push(idr(1, a)));
        assert!(q.push(idr(2, b)));
        assert_eq!(q.first_idr_at(), Some(a));
        let frames = q.take_wait(Duration::ZERO).unwrap();
        assert_eq!(frames.len(), 1);
        assert_eq!((frames[0].frame, frames[0].complete_at), (2, b));
    }

    #[test]
    fn reconnect_discards_queued_frames_and_rejects_late_old_reader() {
        let q = FrameQueue::default();
        let t = Instant::now();
        let old = q.reset_generation();
        assert!(matches!(q.push_inner(Some(old), idr(1, t)), FramePush::Queued));
        let new = q.reset_generation();
        assert!(matches!(q.push_inner(Some(old), idr(2, t)), FramePush::Closed));
        assert_eq!(q.first_idr_at(), None);
        assert!(q.take_wait(Duration::ZERO).unwrap().is_empty());
        let later = t + Duration::from_secs(1);
        assert!(matches!(q.push_inner(Some(new), idr(3, later)), FramePush::Queued));
        assert!(matches!(q.push_inner(Some(old), idr(4, t)), FramePush::Closed));
        assert_eq!(q.first_idr_at(), Some(later));
        assert_eq!(q.take_wait(Duration::ZERO).unwrap()[0].frame, 3);
    }

    #[test]
    fn paced_drains_preserve_fresh_deltas_and_catch_up_after_a_slow_present() {
        let t = Instant::now();
        let q = FrameQueue::default();
        let delta = |frame| Delivered {
            complete_at: t, data: bytes::Bytes::from_static(b"P"), ..mk_frame(frame, false)
        };
        for i in 1..=7 { assert!(q.push(delta(i))); }
        let mut state = q.inner.lock().unwrap();
        let mut drain = |at, ready| {
            let mut batch = Vec::new();
            state.drain_into(&mut batch, WINDOW_165, ready, at);
            assert_eq!(state.queued_bytes, state.frames.len());
            batch.into_iter().map(|f| f.frame).collect::<Vec<_>>()
        };
        // Decode every reference, leaving two pictures for upcoming refreshes.
        assert_eq!(drain(t, None), [1, 2, 3, 4, 5]);
        assert!(drain(t, Some(t)).is_empty());
        assert_eq!(drain(t + Duration::from_millis(6), None), [6]);
        assert_eq!(drain(t + Duration::from_millis(12), None), [7]);
        drop(state);

        for i in 8..=10 { assert!(q.push(delta(i))); }
        let mut batch = Vec::new();
        q.inner.lock().unwrap().drain_into(&mut batch, WINDOW_165, Some(t), t + Duration::from_millis(20));
        assert!(batch.iter().map(|f| f.frame).eq(8..=10));
        assert!(q.push(delta(11)));
        assert!(q.push(idr(12, t)));
        assert!(q.take_for_present(Duration::ZERO, &mut batch, WINDOW_165).is_some());
        assert!(batch.iter().map(|f| f.frame).eq([12]));
        assert!(q.push(delta(13)));
        assert!(q.take_for_present(Duration::ZERO, &mut batch, WINDOW_165).is_some());
        assert!(batch.iter().map(|f| f.frame).eq([13]));
    }

    #[test]
    fn a_real_delivery_gap_only_paces_the_fresh_part_of_the_following_burst() {
        let t = Instant::now();
        let q = FrameQueue::default();
        let push = |i, at| {
            let f = Delivered { complete_at: at, ..mk_frame(i, false) };
            assert!(matches!(q.push_at(None, f, at), FramePush::Queued));
        };
        let drain = |at| {
            let mut batch = Vec::new();
            q.inner.lock().unwrap().drain_into(&mut batch, WINDOW_165, None, at);
            batch.into_iter().map(|f| f.frame).collect::<Vec<_>>()
        };
        push(0, t);
        assert_eq!(drain(t), [0]);
        let next = t + Duration::from_millis(90);
        for i in 1..=9 { push(i, next); }
        assert_eq!(drain(next), [1]);
        assert_eq!(drain(next + Duration::from_millis(24)), [2]);
        // Do not drag a stalled renderer through the rest of the burst.
        assert_eq!(drain(next + Duration::from_millis(51)), [3, 4, 5, 6, 7, 8, 9]);
        let idle = next + Duration::from_secs(1);
        for i in 10..=14 { push(i, idle); }
        assert_eq!(drain(idle), [10, 11, 12]);
        q.reset_generation();
        let rejoined = idle + Duration::from_millis(70);
        for i in 15..=19 { push(i, rejoined); }
        assert_eq!(drain(rejoined), [15, 16, 17]);
    }

    #[test]
    fn fullscreen_and_faster_streams_only_reserve_refreshes_after_a_gap() {
        let t = Instant::now();
        let burst = t + Duration::from_millis(80);
        assert_eq!(FramePacing::new(59, true).tail(Duration::ZERO, true), 1);
        assert_eq!(FramePacing::default().tail(PACED_BURST, false), 0);
        for hz in [59, 60, 120, 165] {
            let pacing = FramePacing::new(hz, false);
            let q = FrameQueue::default();
            let push = |i, at| {
                let f = Delivered { complete_at: at, ..mk_frame(i, false) };
                assert!(matches!(q.push_at(None, f, at), FramePush::Queued));
            };
            let mut batch = Vec::new();
            for i in 0..3 { push(i, t); }
            {
                let mut s = q.inner.lock().unwrap();
                s.drain_into(&mut batch, pacing, None, t);
                assert_eq!(batch.len(), 3);
                assert!(!s.needs_burst_refresh(pacing, t));
            }
            for i in 3..10 { push(i, burst); }
            let mut s = q.inner.lock().unwrap();
            batch.clear();
            s.drain_into(&mut batch, pacing, None, burst);
            let ready = batch.last().unwrap().complete_at;
            batch.clear();
            s.drain_into(&mut batch, pacing, Some(ready), burst);
            assert!(s.needs_burst_refresh(pacing, burst));
            assert_eq!(s.frames.len(), (usize::from(hz) * 40 / 1000).min(6));
            // No whole refresh remains in the budget. Return to latest
            // picture mode without making the last picture wait.
            let end = burst + Duration::from_millis(39);
            batch.clear();
            s.drain_into(&mut batch, pacing, Some(ready), end);
            assert_eq!(batch.last().unwrap().frame, 9);
            assert!(s.frames.is_empty());
            assert!(!s.needs_burst_refresh(pacing, end));
        }
    }

    #[test]
    fn issue18_windowed_burst_expires_without_skipping_the_fresh_suffix() {
        // Recorded at 165 Hz. After a 66.4 ms gap, the old 33.2 ms cutoff
        // jumped from frame 359 straight to 366 at the 35.8 ms refresh.
        let q = FrameQueue::default();
        let t = Instant::now();
        let start = t + Duration::from_micros(66_400);
        let push = |frame, at| {
            let f = Delivered { complete_at: at, ..mk_frame(frame, false) };
            assert!(matches!(q.push_at(None, f, at), FramePush::Queued));
        };
        push(352, t);
        assert_eq!(q.take_wait(Duration::ZERO).unwrap()[0].frame, 352);
        let arrivals = [0, 100, 100, 100, 100, 200, 200, 200, 200, 200, 10_000, 15_700, 21_300, 31_500, 43_300, 49_700];
        let mut next = 0;
        let mut decoded = Vec::new();
        let mut shown = Vec::new();
        for us in [1_400, 2_100, 10_300, 16_300, 22_400, 28_500, 35_800, 44_400, 50_200, 56_600] {
            while next < arrivals.len() && arrivals[next] <= us {
                push(353 + next as u32, start + Duration::from_micros(arrivals[next]));
                next += 1;
            }
            let now = start + Duration::from_micros(us);
            let mut s = q.inner.lock().unwrap();
            let mut batch = Vec::new();
            s.drain_into(&mut batch, WINDOW_165, None, now);
            let ready = batch.last().unwrap().complete_at;
            decoded.extend(batch.drain(..).map(|f| f.frame));
            s.drain_into(&mut batch, WINDOW_165, Some(ready), now);
            let selected = batch.last().map_or(ready, |f| f.complete_at);
            let limit = if us < 33_200 { PACED_BURST } else { Duration::from_millis(16) };
            assert!(now.duration_since(selected) < limit);
            decoded.extend(batch.iter().map(|f| f.frame));
            shown.push(*decoded.last().unwrap());
        }
        assert!(decoded.into_iter().eq(353..=368));
        assert_eq!(shown, [355, 356, 358, 360, 362, 363, 365, 366, 367, 368]);
    }

    #[test]
    fn a_full_paced_tail_advances_only_after_a_new_wave_of_arrivals() {
        let t = Instant::now();
        let ms = |n| t + Duration::from_millis(n);
        let take = |n, remaining: u64, ready, first, latest| {
            let mut s = FrameQueueState { pace_until: Some(ms(20 + remaining)), ..Default::default() };
            for id in 1..=n {
                let complete_at = ms(if id == n { latest } else { first });
                s.frames.push(Delivered { complete_at, ..mk_frame(id, false) });
            }
            let mut out = Vec::new();
            s.drain_into(&mut out, WINDOW_165, Some(ms(ready)), ms(20));
            assert!(out.iter().chain(&s.frames).map(|f| f.frame).eq(1..=n));
            out.len()
        };
        assert_eq!(take(5, 20, 0, 0, 18), 1);
        assert_eq!(take(5, 20, 0, 0, 0), 0); // same burst
        assert_eq!(take(4, 20, 0, 0, 18), 0); // spare refresh
        assert_eq!(take(5, 20, 8, 8, 18), 0); // still fresh
        assert_eq!(take(5, 20, 3, 1, 18), 0); // reordered repair
        assert_eq!(take(2, 0, 8, 8, 18), 0); // steady-state tail
        let fullscreen = FramePacing::new(60, false);
        let mut s = FrameQueueState { pace_until: Some(ms(40)), ..Default::default() };
        s.frames.push(Delivered { complete_at: ms(18), ..mk_frame(1, false) });
        let mut out = Vec::new();
        s.drain_into(&mut out, fullscreen, Some(t), ms(20));
        assert!(out.is_empty());
        assert!(s.needs_burst_refresh(fullscreen, ms(20)));
    }

    #[test]
    fn one_refresh_catches_up_a_stale_burst_without_chasing_new_arrivals() {
        let q = FrameQueue::default();
        let now = Instant::now();
        let old = now - Duration::from_millis(80);
        let delta = |i| Delivered { complete_at: old, ..mk_frame(i, false) };
        for i in 0..97 {
            assert!(matches!(q.push_at(None, delta(i), now), FramePush::Queued));
        }
        let mut batch = Vec::new();
        let generation = q.take_for_present(Duration::ZERO, &mut batch, WINDOW_60).unwrap();
        let mut decoded: Vec<_> = batch.drain(..).map(|f| f.frame).collect();
        assert_eq!(q.catch_up(generation, &mut batch, WINDOW_60, old, |frames| {
            assert!(frames.len() <= FRAME_QUEUE_CAP);
            decoded.extend(frames.drain(..).map(|f| f.frame));
            Some(old)
        }), Some(false));
        assert_eq!(decoded.len(), 97);
        assert!(decoded.into_iter().eq(0..97));

        for i in 100..116 {
            assert!(matches!(q.push_at(None, delta(i), now), FramePush::Queued));
        }
        let mut calls = 0;
        assert_eq!(q.catch_up(generation, &mut batch, WINDOW_60, old, |frames| {
            calls += 1;
            if calls == 1 { assert!(q.push(idr(120, now))); }
            assert_eq!(frames[0].frame, if calls == 1 { 100 } else { 120 });
            if calls == 2 { assert!(q.push(delta(121))); }
            Some(old)
        }), Some(false));
        assert_eq!(calls, 2);
        assert_eq!(q.take_wait(Duration::ZERO).unwrap()[0].frame, 121);

        for i in 130..146 {
            assert!(matches!(q.push_at(None, delta(i), now), FramePush::Queued));
        }
        assert!(q.catch_up(generation, &mut batch, FramePacing::default(), old, |_| {
            q.reset_generation();
            assert!(q.push(idr(150, now)));
            Some(old)
        }).is_none());
        assert_eq!(q.take_wait(Duration::ZERO).unwrap()[0].frame, 150);
    }

    #[test]
    fn a_reconnect_during_the_swap_chain_wait_preserves_the_new_readers_key() {
        let q = FrameQueue::default();
        let now = Instant::now();
        let mut batch = Vec::new();
        assert!(q.push(idr(1, now)));
        let generation = q.take_for_present(Duration::ZERO, &mut batch, WINDOW_60).unwrap();
        q.reset_generation();
        assert!(q.catch_up(generation, &mut batch, WINDOW_60, now, |_| unreachable!()).is_none());
        assert!(q.push(idr(2, now)));
        assert!(q.catch_up(generation, &mut batch, WINDOW_60, now, |_| unreachable!()).is_none());
        assert_eq!(q.take_wait(Duration::ZERO).unwrap()[0].frame, 2);
    }

    #[test]
    fn late_repair_does_not_pace_an_already_stale_tail() {
        let now = Instant::now();
        let old = now - Duration::from_millis(80);
        for ready in [None, Some(now)] {
            let q = FrameQueue::default();
            if ready.is_none() {
                assert!(q.push(Delivered { complete_at: now, ..mk_frame(1, false) }));
            }
            for i in 2..=3 {
                assert!(q.push(Delivered { complete_at: old, ..mk_frame(i, false) }));
            }
            let mut batch = Vec::new();
            q.inner.lock().unwrap().drain_into(&mut batch, WINDOW_165, ready, now);
            assert_eq!(batch.last().unwrap().frame, 3);
        }
    }

    #[test]
    fn frame_limit_drops_only_the_incoming_delta() {
        let q = FrameQueue::default();
        let start = Instant::now();
        let push = |i| q.push_at(None, mk_frame(i, i == 0), start + Duration::from_secs_f64(i as f64 / 240.0));
        for i in 0..FRAME_QUEUE_CAP as u32 {
            assert!(matches!(push(i), FramePush::Queued));
        }
        let overflow = FRAME_QUEUE_CAP as u32;
        assert!(matches!(push(overflow), FramePush::DroppedPFrame));
        let frames = q.take_wait(Duration::ZERO).unwrap();
        assert!(frames.iter().map(|f| f.frame).eq(0..overflow));
    }

    #[test]
    fn a_retained_tail_does_not_age_a_later_burst() {
        let t = Instant::now();
        let q = FrameQueue::default();
        for i in 0..3 {
            let f = Delivered { complete_at: t, ..mk_frame(i, false) };
            assert!(matches!(q.push_at(None, f, t), FramePush::Queued));
        }
        let mut batch = Vec::new();
        q.inner.lock().unwrap().drain_into(&mut batch, WINDOW_60, None, t);
        assert_eq!(batch.len(), 2);
        // A single picture was left for the next refresh. A new burst
        // arrived 45 ms later while the presenter was still blocked.
        let next = t + Duration::from_millis(45);
        for i in 3..=32 {
            let at = next + Duration::from_micros((i - 3) as u64 * 100);
            assert!(matches!(q.push_at(None, mk_frame(i, false), at), FramePush::Queued), "frame {i}");
        }
        assert!(matches!(q.push_at(None, mk_frame(33, false), next + BURST_WINDOW), FramePush::DroppedPFrame));
    }

    #[test]
    fn slow_decode_still_trips_backpressure_and_a_key_replaces_the_partial_batch() {
        let q = FrameQueue::default();
        let t = Instant::now();
        let delta = |i| Delivered { data: bytes::Bytes::from_static(b"P"), ..mk_frame(i, false) };
        for i in 0..97 {
            assert!(matches!(q.push_at(None, delta(i), t), FramePush::Queued));
        }
        let mut batch = Vec::new();
        let drain = t + BURST_WINDOW / 2;
        q.inner.lock().unwrap().drain_into(&mut batch, FramePacing::default(), None, drain);
        assert_eq!(batch.len(), FRAME_QUEUE_CAP);
        assert!(matches!(q.push_at(None, delta(97), t + BURST_WINDOW), FramePush::Queued));
        let stalled = drain + BURST_WINDOW;
        assert!(matches!(q.push_at(None, delta(98), stalled), FramePush::DroppedPFrame));
        assert!(matches!(q.push_at(None, idr(99, stalled), stalled), FramePush::Queued));
        assert!(q.take_wait(Duration::ZERO).unwrap().iter().map(|f| f.frame).eq([99]));
    }

    #[test]
    fn bursts_have_a_hard_limit_and_a_fresh_window_after_drain_reconnect_or_key() {
        let q = FrameQueue::default();
        let start = Instant::now();
        for pass in 0..4 {
            let now = start + BURST_WINDOW * pass;
            match pass {
                1 => {
                    let mut drained = 0;
                    while let Some(batch) = q.take_wait(Duration::ZERO) {
                        if batch.is_empty() { break; }
                        assert!(batch.len() <= FRAME_QUEUE_CAP);
                        drained += batch.len();
                    }
                    assert_eq!(drained, BURST_FRAME_CAP);
                }
                2 => {
                    // Privacy popouts must discard the entire previous scope, even mid-burst.
                    assert_eq!(q.take_wait(Duration::ZERO).unwrap().len(), FRAME_QUEUE_CAP);
                    q.reset_generation();
                    assert!(q.take_wait(Duration::ZERO).unwrap().is_empty());
                    assert_eq!(q.first_idr_at(), None);
                }
                _ => {}
            }
            for i in 0..BURST_FRAME_CAP as u32 {
                let f = mk_frame(i, pass == 3 && i == 0);
                assert!(matches!(q.push_at(None, f, now), FramePush::Queued));
            }
            let extra = mk_frame(BURST_FRAME_CAP as u32, false);
            assert!(matches!(q.push_at(None, extra, now), FramePush::DroppedPFrame));
        }
    }

    #[test]
    fn byte_limit_accounts_for_the_batch_and_resets_after_drain_and_reconnect() {
        let q = FrameQueue::default();
        let data = bytes::Bytes::from(vec![0; FRAME_QUEUE_BYTE_CAP / 2]);
        let half = |i| Delivered { data: data.clone(), ..mk_frame(i, false) };
        assert!(q.push(half(1)));
        assert!(q.push(half(2)));
        let extra = Delivered { data: bytes::Bytes::from_static(b"x"), ..mk_frame(3, false) };
        assert!(matches!(q.push_inner(None, extra), FramePush::DroppedPFrame));
        assert!(q.take_wait(Duration::ZERO).unwrap().iter().map(|f| f.frame).eq([1, 2]));
        assert!(q.push(half(4)));
        q.reset_generation();
        assert!(q.push(half(5)));
        assert!(q.push(half(6)));
    }

    #[test]
    fn oversized_key_replaces_backlog_and_next_key_resets_byte_budget() {
        let q = FrameQueue::default();
        let data = bytes::Bytes::from(vec![0; FRAME_QUEUE_BYTE_CAP + 1]);
        let t = Instant::now();
        assert!(q.push(idr(1, t)));
        assert!(q.push(Delivered { data: data.clone(), ..idr(2, t + Duration::from_millis(1)) }));
        let delta = |i| Delivered { data: data.slice(..1), ..mk_frame(i, false) };
        assert!(matches!(q.push_inner(None, delta(3)), FramePush::DroppedPFrame));
        assert_eq!(q.first_idr_at(), Some(t));
        assert!(q.push(idr(4, t)));
        assert!(q.push(delta(5)));
        assert!(q.take_wait(Duration::ZERO).unwrap().iter().map(|f| f.frame).eq([4, 5]));
    }

    #[test]
    fn frame_queue_clears_superseded_frames_on_keyframe() {
        let q = FrameQueue::default();
        assert!(q.push(mk_frame(1, true)));
        assert!(q.push(mk_frame(2, false)));
        assert!(q.push(mk_frame(3, false)));
        // Keyframe supersedes all older queued frames.
        assert!(q.push(mk_frame(4, true)));
        // Subsequent delta frames stay behind the new keyframe.
        assert!(q.push(mk_frame(5, false)));

        let batch = q.take_wait(Duration::ZERO).expect("queue open");
        let ids: Vec<u32> = batch.iter().map(|f| f.frame).collect();
        assert_eq!(ids, vec![4, 5]);

        // Pushing P-frames without a keyframe preserves all of them in order.
        assert!(q.push(mk_frame(6, false)));
        assert!(q.push(mk_frame(7, false)));
        let batch = q.take_wait(Duration::ZERO).expect("queue open");
        let ids: Vec<u32> = batch.iter().map(|f| f.frame).collect();
        assert_eq!(ids, vec![6, 7]);
        assert!(q.take_wait(Duration::ZERO).expect("queue open").is_empty());

        // Back-to-back keys after a fresh drain retain only the latest.
        assert!(q.push(mk_frame(8, true)));
        assert!(q.push(mk_frame(9, true)));
        let batch = q.take_wait(Duration::ZERO).expect("queue open");
        assert_eq!(batch.len(), 1);
        assert_eq!(batch[0].frame, 9);
        assert!(batch[0].header.key);

        q.close();
        assert!(!q.push(mk_frame(10, true)));
        assert!(q.take_wait(Duration::ZERO).is_none());
    }
}
