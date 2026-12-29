//! Ordering for ready queues.

use crate::types::TaskId;
use std::cmp::Ordering;
use std::collections::VecDeque;

/// Total order used by ready queues (smaller runs first).
pub trait ReadyQueueSort: Clone + Eq + std::hash::Hash + Send + Sync + 'static {
    /// 16-byte key that sorts lexicographically the same as
    /// [`ReadyQueueSort::cmp_for_ready_queue`].
    fn ready_queue_sort_prefix(&self) -> [u8; 16];

    fn cmp_for_ready_queue(&self, other: &Self) -> Ordering {
        self.ready_queue_sort_prefix()
            .cmp(&other.ready_queue_sort_prefix())
    }
}

/// Insert `id` into `deque` sorted ascending by [`ReadyQueueSort`], stable for equal keys
/// (new id is placed after existing equal keys — FIFO among equals).
pub fn insert_ready_sorted<Id: ReadyQueueSort>(deque: &mut VecDeque<TaskId<Id>>, id: TaskId<Id>) {
    let pos = deque.partition_point(|existing| {
        matches!(
            existing.0.cmp_for_ready_queue(&id.0),
            Ordering::Less | Ordering::Equal
        )
    });
    deque.insert(pos, id);
}

impl ReadyQueueSort for u64 {
    fn ready_queue_sort_prefix(&self) -> [u8; 16] {
        let mut b = [0u8; 16];
        b[0..8].copy_from_slice(&self.to_be_bytes());
        b
    }
}
