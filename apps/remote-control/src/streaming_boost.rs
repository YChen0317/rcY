//! Windows timer and power policy are process-wide. Lobby viewers and capture
//! sessions can overlap and exit in any order.
use std::sync::{LazyLock, Mutex};

use windows::Win32::System::Threading::{
    GetCurrentProcess, GetPriorityClass, GetProcessInformation, HIGH_PRIORITY_CLASS,
    PROCESS_CREATION_FLAGS, PROCESS_POWER_THROTTLING_CURRENT_VERSION,
    PROCESS_POWER_THROTTLING_EXECUTION_SPEED, PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION,
    PROCESS_POWER_THROTTLING_STATE, ProcessPowerThrottling, SetPriorityClass, SetProcessInformation,
};

/// Balance every successful multimedia timer request, even on an early return.
struct TimerPeriodGuard {
    period_ms: Option<u32>,
}

impl TimerPeriodGuard {
    fn enter(period_ms: u32) -> Self {
        let ok = unsafe { windows::Win32::Media::timeBeginPeriod(period_ms) } == 0;
        Self { period_ms: ok.then_some(period_ms) }
    }
}

impl Drop for TimerPeriodGuard {
    fn drop(&mut self) {
        if let Some(period) = self.period_ms {
            unsafe { windows::Win32::Media::timeEndPeriod(period) };
        }
    }
}

#[derive(Default)]
struct Active {
    sessions: usize,
    hosts: usize,
    previous_power: Option<PROCESS_POWER_THROTTLING_STATE>,
    previous_priority: u32,
}

static ACTIVE: LazyLock<Mutex<Active>> = LazyLock::new(Default::default);

fn power_policy() -> windows::core::Result<PROCESS_POWER_THROTTLING_STATE> {
    let mut policy = PROCESS_POWER_THROTTLING_STATE {
        Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        ..Default::default()
    };
    unsafe {
        GetProcessInformation(
            GetCurrentProcess(), ProcessPowerThrottling,
            (&raw mut policy).cast(), size_of_val(&policy) as u32,
        )?;
    }
    Ok(policy)
}

fn set_power_policy(policy: &PROCESS_POWER_THROTTLING_STATE) -> windows::core::Result<()> {
    unsafe {
        SetProcessInformation(
            GetCurrentProcess(), ProcessPowerThrottling,
            std::ptr::from_ref(policy).cast(), size_of_val(policy) as u32,
        )
    }
}

pub(crate) struct StreamingBoost {
    _timer: TimerPeriodGuard,
    host: bool,
}

impl StreamingBoost {
    pub(crate) fn viewer() -> Self {
        Self::enter(false)
    }

    pub(crate) fn host() -> Self {
        Self::enter(true)
    }

    fn enter(host: bool) -> Self {
        let mut active = ACTIVE.lock().unwrap();
        if active.sessions == 0 {
            // Before Windows 11 22H2 this policy was write-only. Return control
            // to the OS on those systems, as the capture pipeline did.
            let previous = power_policy().unwrap_or(PROCESS_POWER_THROTTLING_STATE {
                Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
                ..Default::default()
            });
            let speed = PROCESS_POWER_THROTTLING_EXECUTION_SPEED;
            let timer = PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION;
            // Older Windows versions reject the background timer flag.
            for mask in [speed | timer, speed] {
                let policy = PROCESS_POWER_THROTTLING_STATE {
                    ControlMask: previous.ControlMask | mask,
                    StateMask: previous.StateMask & !mask,
                    ..previous
                };
                if set_power_policy(&policy).is_ok() {
                    active.previous_power = Some(previous);
                    break;
                }
            }
        }
        active.sessions += 1;
        // Only capture needs the priority boost for the hardware encoder.
        if host {
            if active.hosts == 0 {
                unsafe {
                    let process = GetCurrentProcess();
                    let priority = GetPriorityClass(process);
                    if priority != 0 && SetPriorityClass(process, HIGH_PRIORITY_CLASS).is_ok() {
                        active.previous_priority = priority;
                    }
                }
            }
            active.hosts += 1;
        }
        Self { _timer: TimerPeriodGuard::enter(1), host }
    }
}

impl Drop for StreamingBoost {
    fn drop(&mut self) {
        let mut active = ACTIVE.lock().unwrap();
        if self.host {
            active.hosts -= 1;
            if active.hosts == 0 && active.previous_priority != 0 {
                let priority = PROCESS_CREATION_FLAGS(std::mem::take(&mut active.previous_priority));
                let _ = unsafe { SetPriorityClass(GetCurrentProcess(), priority) };
            }
        }
        active.sessions -= 1;
        if active.sessions == 0 && let Some(previous) = active.previous_power.take() {
            let _ = set_power_policy(&previous);
        }
    }
}

#[test]
fn overlapping_viewers_keep_the_timer_policy_after_capture_stops() {
    let priority = || unsafe { GetPriorityClass(GetCurrentProcess()) };
    let original_priority = priority();
    let original_power = power_policy().ok();
    let first = StreamingBoost::viewer();
    let second = StreamingBoost::viewer();
    assert_eq!(priority(), original_priority);
    assert_eq!(first._timer.period_ms, Some(1));
    assert_eq!(second._timer.period_ms, Some(1));
    let boosted = power_policy().ok();
    if original_power.is_some() {
        let policy = boosted.unwrap();
        let timer = PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION;
        assert_eq!(policy.ControlMask & timer, timer);
        assert_eq!(policy.StateMask & timer, 0);
    }

    let capture = StreamingBoost::host();
    drop(first);
    drop(capture);
    assert_eq!(priority(), original_priority);
    assert_eq!(power_policy().ok(), boosted);
    drop(second);
    assert_eq!(power_policy().ok(), original_power);
}
