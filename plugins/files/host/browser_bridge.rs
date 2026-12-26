//! One private pipe pair per browser process. The lobby owns the selected
//! profile's node (possibly in-process); a child must never fall back to the
//! default profile or receive the proxy secret on its command line.
use crate::theme::{ThemeAxes, ThemePref};
use anyhow::{Context, Result, anyhow, ensure};
use std::{
    io::{BufRead, BufReader, Write},
    sync::mpsc::{self, RecvTimeoutError},
    time::{Duration, Instant},
};
use tokio::sync::{oneshot, watch};

type Reply = Result<String, String>;
type Appearance = (ThemePref, ThemeAxes);

// The lobby supplies the resolved mode, including when following the OS.
// Older lobbies send an empty check reply, leaving startup settings in force.
fn appearance(light: bool, axes: ThemeAxes) -> String {
    let mode = if light { ThemePref::Light } else { ThemePref::Dark };
    format!("{} {}", mode.as_str(), axes.as_str())
}

fn parse_appearance(reply: &str) -> Option<Appearance> {
    let (mode, axes) = reply.split_once(' ')?;
    let mode = ThemePref::parse(mode);
    if mode == ThemePref::Auto {
        return None;
    }
    Some((mode, ThemeAxes::parse(axes)?))
}

#[cfg(win_mac_desktop)]
pub(super) fn launch(
    key: &std::path::Path,
    peer: iroh::EndpointId,
    name: &str,
    authorized: impl Fn() -> bool,
    proxy: impl Fn() -> Result<String>,
) -> Result<()> {
    use std::process::{Command, Stdio};
    let mut child = Command::new(crate::install::live_exe()?)
        .arg("browse-files")
        .arg(peer.to_string())
        .arg("--key")
        .arg(key)
        .arg("--name")
        .arg(name)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let result = serve(
        BufReader::new(child.stdout.take().expect("piped stdout")),
        child.stdin.take().expect("piped stdin"),
        authorized,
        proxy,
        || appearance(crate::theme::light(), crate::theme::axes()),
    );
    // The child's stdin has now closed, including on revocation and IO errors.
    // Only this background thread waits for the child (also reaps it on macOS).
    let status = child.wait()?;
    ensure!(status.success(), "browser exited: {status}");
    match result {
        Err(e)
            if e.downcast_ref::<std::io::Error>()
                .is_some_and(|e| e.kind() == std::io::ErrorKind::BrokenPipe) =>
        {
            Ok(())
        }
        other => other,
    }
}

fn serve(
    input: impl BufRead,
    mut output: impl Write,
    authorized: impl Fn() -> bool,
    proxy: impl Fn() -> Result<String>,
    theme: impl Fn() -> String,
) -> Result<()> {
    for command in input.lines() {
        let command = command?;
        if !authorized() {
            break;
        }
        let reply: Reply = match command.as_str() {
            "proxy" => proxy().map_err(|e| format!("{e:#}")),
            // Check pairing during long transfers, even when both windows
            // are minimized. This only reads the current lobby snapshot.
            "check" => Ok(theme()),
            _ => anyhow::bail!("unexpected browser request"),
        };
        writeln!(output, "{}", serde_json::to_string(&reply)?)?;
    }
    Ok(())
}

#[derive(Clone)]
pub(super) struct Bridge {
    requests: mpsc::SyncSender<oneshot::Sender<Reply>>,
    status: watch::Receiver<Option<Appearance>>,
}

impl Bridge {
    pub(super) fn channel() -> (
        Self,
        mpsc::Receiver<oneshot::Sender<Reply>>,
        watch::Sender<Option<Appearance>>,
    ) {
        // The remote pane and one transfer can request a proxy concurrently.
        let (requests, rx) = mpsc::sync_channel(2);
        let (guard, status) = watch::channel(None);
        (Self { requests, status }, rx, guard)
    }

    pub(super) fn start(repaint: impl Fn() + Send + 'static) -> Result<Self> {
        let (bridge, rx, guard) = Self::channel();
        std::thread::Builder::new()
            .name("browser-access".into())
            .spawn(move || {
                let _ = relay(rx, std::io::stdin().lock(), std::io::stdout(), |next| {
                    if *guard.borrow() != Some(next) {
                        guard.send_replace(Some(next));
                        repaint();
                    }
                });
                drop(guard);
                repaint();
            })?;
        Ok(bridge)
    }

    pub(super) fn closed(&self) -> bool {
        self.status.has_changed().is_err()
    }

    pub(super) fn take_appearance(&mut self) -> Option<Appearance> {
        if self.status.has_changed().ok()? {
            return *self.status.borrow_and_update();
        }
        None
    }

    pub(super) async fn revoked(&mut self) {
        // Appearance changes keep the connection alive. Only EOF revokes access.
        while self.status.changed().await.is_ok() {}
    }

    pub(super) async fn proxy(&self) -> Result<String> {
        use crate::i18n::tr;
        let (send, recv) = oneshot::channel();
        self.requests
            .try_send(send)
            .map_err(|_| anyhow!(tr("大厅暂不可用", "Lobby unavailable")))?;
        tokio::time::timeout(Duration::from_secs(5), recv)
            .await
            .context(tr("大厅响应超时", "Lobby did not respond"))??
            .map_err(anyhow::Error::msg)
    }
}

fn relay(
    requests: mpsc::Receiver<oneshot::Sender<Reply>>,
    mut input: impl BufRead,
    mut output: impl Write,
    mut update: impl FnMut(Appearance),
) -> Result<()> {
    // A steady stream of small files must not postpone the next theme check.
    let mut check = Instant::now();
    loop {
        let request = if Instant::now() >= check {
            None
        } else {
            match requests.recv_timeout(check.saturating_duration_since(Instant::now())) {
                Ok(sender) if sender.is_closed() => continue,
                Ok(sender) => Some(sender),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => return Ok(()),
            }
        };
        writeln!(output, "{}", if request.is_some() { "proxy" } else { "check" })?;
        output.flush()?;
        let mut line = String::new();
        if input.read_line(&mut line)? == 0 {
            return Ok(());
        }
        let reply = serde_json::from_str(&line)?;
        if let Some(sender) = request {
            let _ = sender.send(reply);
        } else {
            check = Instant::now() + Duration::from_secs(1);
            if let Ok(value) = reply
                && let Some(next) = parse_appearance(&value)
            {
                update(next);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn revoked_peer_never_receives_another_grant() -> Result<()> {
        let checks = std::cell::Cell::new(0);
        let mut replies = Vec::new();
        serve(
            &b"proxy\ncheck\nproxy\n"[..],
            &mut replies,
            || {
                checks.set(checks.get() + 1);
                checks.get() < 3
            },
            || Ok("local grant".into()),
            String::new,
        )?;
        assert_eq!(String::from_utf8(replies)?, "{\"Ok\":\"local grant\"}\n{\"Ok\":\"\"}\n");
        Ok(())
    }

    #[test]
    fn check_carries_the_lobby_palette_and_leaves_proxy_grants_alone() -> Result<()> {
        let axes = ThemeAxes {
            hue: 302,
            ..ThemeAxes::DEFAULT
        };
        let (bridge, requests, _guard) = Bridge::channel();
        let (reply, mut result) = oneshot::channel();
        bridge.requests.try_send(reply).unwrap();
        let mut replies = Vec::new();
        serve(
            &b"check\nproxy\n"[..],
            &mut replies,
            || true,
            || Ok(appearance(true, ThemeAxes::DEFAULT)),
            || appearance(false, axes),
        )?;
        let mut seen = vec![];
        let mut commands = Vec::new();
        drop(bridge);
        relay(requests, &replies[..], &mut commands, |next| seen.push(next))?;
        assert_eq!(commands, b"check\nproxy\n");
        assert_eq!(seen, [(ThemePref::Dark, axes)]);
        assert_eq!(result.try_recv()?.unwrap(), appearance(true, ThemeAxes::DEFAULT));
        assert_eq!(parse_appearance(""), None);
        assert_eq!(parse_appearance("light invalid"), None);
        Ok(())
    }

    #[tokio::test]
    async fn switching_theme_does_not_revoke_an_active_transfer() {
        let (mut bridge, _requests, guard) = Bridge::channel();
        let mut transfer = bridge.clone();
        let mut revoked = std::pin::pin!(transfer.revoked());
        let mut ctx = std::task::Context::from_waker(std::task::Waker::noop());
        for mode in [ThemePref::Dark, ThemePref::Light] {
            let next = (mode, ThemeAxes::DEFAULT);
            guard.send_replace(Some(next));
            assert!(revoked.as_mut().poll(&mut ctx).is_pending());
            assert_eq!(bridge.take_appearance(), Some(next));
            assert_eq!(bridge.take_appearance(), None);
        }
        drop(guard);
        assert!(revoked.as_mut().poll(&mut ctx).is_ready());
        assert!(bridge.closed());
    }

    #[tokio::test]
    async fn navigation_and_transfer_can_request_separate_grants_together() {
        let (bridge, requests, _guard) = Bridge::channel();
        let mut first = std::pin::pin!(bridge.proxy());
        let mut second = std::pin::pin!(bridge.proxy());
        let mut ctx = std::task::Context::from_waker(std::task::Waker::noop());
        assert!(first.as_mut().poll(&mut ctx).is_pending());
        assert!(second.as_mut().poll(&mut ctx).is_pending());
        requests.try_recv().unwrap().send(Ok("one".into())).unwrap();
        requests.try_recv().unwrap().send(Ok("two".into())).unwrap();
        assert_eq!(first.await.unwrap(), "one");
        assert_eq!(second.await.unwrap(), "two");
    }

    #[tokio::test]
    async fn stalled_lobby_does_not_block_cancellation() {
        let (mut bridge, _pending, guard) = Bridge::channel();
        let reader = bridge.clone();
        let task = async {
            tokio::select! {
                biased;
                _ = reader.proxy() => panic!("stalled proxy returned"),
                _ = bridge.revoked() => {}
            }
        };
        drop(guard);
        tokio::time::timeout(Duration::from_millis(100), task).await.unwrap();
        assert!(bridge.closed());
    }
}
