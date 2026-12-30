pub mod agent;
pub mod codec;
pub mod config;
pub mod red;
#[cfg_attr(target_os = "macos", path = "../mac/audio.rs")]
#[cfg_attr(target_os = "linux", path = "../linux/audio.rs")]
pub mod wasapi;

/// Control flags are sticky even if Windows coalesces multiple wake events.
pub struct PlayerSignal {
    stop: std::sync::atomic::AtomicBool,
    reset: std::sync::atomic::AtomicBool,
    #[cfg(windows)]
    wake: std::sync::Arc<wasapi::Event>,
}

impl PlayerSignal {
    pub fn new() -> anyhow::Result<Self> {
        Ok(Self {
            stop: false.into(),
            reset: false.into(),
            #[cfg(windows)]
            wake: wasapi::Event::new()?,
        })
    }

    pub fn request_stop(&self) {
        self.stop.store(true, std::sync::atomic::Ordering::Release);
        #[cfg(windows)]
        self.wake.signal();
    }

    pub fn request_reset(&self) {
        self.reset.store(true, std::sync::atomic::Ordering::Release);
        #[cfg(windows)]
        self.wake.signal();
    }
}
