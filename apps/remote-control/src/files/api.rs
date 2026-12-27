use std::{path::PathBuf, sync::{Arc, Weak}};
use tokio::sync::mpsc;

use iroh::EndpointId;
use serde::{Deserialize, Serialize};

// A send is already pending while it waits in the queue or for file policy.
// The worker keeps its ticket until it has published a job or an error.
pub(crate) type QueuedCommand = (FileCommand, Option<Weak<()>>);

#[derive(Clone)]
pub struct FileTransferHandle {
    send: mpsc::UnboundedSender<QueuedCommand>,
    pending: Arc<()>,
}

impl FileTransferHandle {
    pub fn channel() -> (Self, mpsc::UnboundedReceiver<QueuedCommand>) {
        let (send, recv) = mpsc::unbounded_channel();
        (Self { send, pending: Arc::new(()) }, recv)
    }

    pub fn request(&self, command: FileCommand) -> anyhow::Result<()> {
        let ticket = matches!(command, FileCommand::Send { .. } | FileCommand::SendText { .. })
            .then(|| Arc::downgrade(&self.pending));
        self.send.send((command, ticket)).map_err(|_| anyhow::anyhow!("file transfer worker stopped"))
    }

    pub(crate) fn pending_sends(&self) -> bool {
        Arc::weak_count(&self.pending) != 0
    }
}

#[test]
fn update_waits_for_queued_sends_including_policy_checks() {
    let (handle, mut rx) = FileTransferHandle::channel();
    let peer = iroh::SecretKey::generate().public();
    handle.request(FileCommand::Refresh { peer }).unwrap();
    assert!(!handle.pending_sends());
    handle.request(FileCommand::Send { peer, sources: vec!["sample".into()] }).unwrap();
    assert!(handle.pending_sends());
    drop(rx.try_recv().unwrap());
    let in_policy_check = rx.try_recv().unwrap();
    assert!(handle.clone().pending_sends());
    drop(in_policy_check);
    assert!(!handle.pending_sends());
}

#[derive(Debug, Serialize, Deserialize)]
pub enum FileCommand {
    Send { peer: EndpointId, sources: Vec<PathBuf> },
    SendText { peer: EndpointId, text: String },
    Refresh { peer: EndpointId },
    Cancel { peer: EndpointId, job: u128 },
}

impl FileCommand {
    pub(crate) fn peer(&self) -> EndpointId {
        match *self {
            Self::Send { peer, .. } | Self::SendText { peer, .. } | Self::Refresh { peer } | Self::Cancel { peer, .. } => peer,
        }
    }
}

#[derive(Debug)]
pub enum FileUiEvent {
    Jobs { peer: EndpointId, jobs: Vec<TransferSnapshot> },
    Text { from: String, text: String },
    Error { message: String },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TransferSnapshot {
    pub id: u128,
    pub label: String,
    pub bytes_done: u64,
    pub bytes_total: u64,
    pub state: TransferState,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum TransferState {
    Pending,
    Queued,
    Running,
    Interrupted,
    Complete,
    Cancelled,
    Failed,
}
