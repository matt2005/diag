// SPDX-License-Identifier: GPL-3.0-only
//! A scripted ELM327 byte stream for tests. Evidence from it is SIMULATED: the
//! replies are hand-written in the shape the adapter sends, not captured from a device.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use opencardev_core::CoreError;
use opencardev_elm327::ByteStream;

/// Replies are handed out in pieces this size, one per read, so every test also
/// crosses read boundaries inside lines.
const CHUNK: usize = 3;

#[derive(Default)]
struct Script {
    /// The adapter's answer to each write, in order. Each write releases the next one.
    /// An empty answer is silence.
    replies: VecDeque<String>,
    /// Released bytes not yet read.
    incoming: VecDeque<Vec<u8>>,
    /// Every write that succeeded, as text.
    written: Vec<String>,
    /// A drop count reported after the write with this index (0-based).
    drop_after: Option<(usize, u32)>,
    /// The count the next `take_dropped_bytes` reports.
    dropped: u32,
    /// When set, every write fails with this error and is not recorded.
    fail_writes: Option<CoreError>,
    /// The write with this index (0-based) is recorded, as if its bytes were taken,
    /// then fails with this error and releases no reply: a flush error after the
    /// bytes were accepted, say.
    fail_at: Option<(usize, CoreError)>,
}

/// The fields are shared, so a test keeps a clone to inspect after the transport has
/// taken ownership of the other.
#[derive(Clone, Default)]
pub(crate) struct ScriptedStream {
    script: Arc<Mutex<Script>>,
}

impl ScriptedStream {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> MutexGuard<'_, Script> {
        self.script.lock().expect("script lock")
    }

    /// Queues the adapter's answer to the next write that has none yet.
    pub(crate) fn then(self, reply: &str) -> Self {
        self.lock().replies.push_back(reply.to_owned());
        self
    }

    /// Bytes that arrive without a write, such as a reply that comes late.
    pub(crate) fn arrive(&self, text: &str) {
        let mut script = self.lock();
        for chunk in text.as_bytes().chunks(CHUNK) {
            script.incoming.push_back(chunk.to_vec());
        }
    }

    /// Reports `count` dropped bytes on the first poll after write number `index`.
    pub(crate) fn drop_after_write(&self, index: usize, count: u32) {
        self.lock().drop_after = Some((index, count));
    }

    pub(crate) fn fail_writes(&self, error: CoreError) {
        self.lock().fail_writes = Some(error);
    }

    /// Makes write number `index` fail once after its bytes are recorded.
    pub(crate) fn fail_write_at(&self, index: usize, error: CoreError) {
        self.lock().fail_at = Some((index, error));
    }

    pub(crate) fn written(&self) -> Vec<String> {
        self.lock().written.clone()
    }
}

impl ByteStream for ScriptedStream {
    fn write(&mut self, bytes: &[u8]) -> Result<(), CoreError> {
        let mut script = self.lock();
        if let Some(error) = &script.fail_writes {
            return Err(error.clone());
        }
        script
            .written
            .push(String::from_utf8_lossy(bytes).into_owned());
        let index = script.written.len() - 1;
        if script.fail_at.as_ref().is_some_and(|(at, _)| *at == index)
            && let Some((_, error)) = script.fail_at.take()
        {
            return Err(error);
        }
        let drop_after = script.drop_after;
        if let Some((at, count)) = drop_after
            && at == index
        {
            script.dropped = count;
        }
        let reply = script.replies.pop_front();
        if let Some(reply) = reply {
            for chunk in reply.as_bytes().chunks(CHUNK) {
                script.incoming.push_back(chunk.to_vec());
            }
        }
        Ok(())
    }

    fn read(&mut self, _timeout: Duration) -> Result<Option<Vec<u8>>, CoreError> {
        let next = self.lock().incoming.pop_front();
        if next.is_none() {
            // A silent adapter: let the caller's clock move on.
            std::thread::sleep(Duration::from_millis(1));
        }
        Ok(next)
    }

    fn take_dropped_bytes(&mut self) -> u32 {
        std::mem::take(&mut self.lock().dropped)
    }
}
