use std::collections::HashSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TaskId(pub u64);

pub struct TimerEntry{
    pub id: TaskId,
    pub deadline_ns: u64,
    pub interval_ns: Option<u64>,
}

///handwritten binary min-heap keyed on monotonic nanosecond deadlines
pub struct TimerHeap{
    heap: Vec<TimerEntry>,
    cancelled: HashSet<TaskId>,
    next_id: u64,
}

impl TimerHeap{
    pub fn new() -> Self{
        Self{
            heap: Vec::new(),
            cancelled: HashSet::new(),
            next_id: 1,
        }
    }

    pub fn schedule(&mut self, deadline_ns: u64, interval_ns: Option<u64>) -> TaskId {
        let id = TaskId(self.next_id);
        self.next_id = self.next_id.wrapping_add(1).max(1);
        self.push_entry(TimerEntry {
            id,
            deadline_ns,
            interval_ns,
        });
        id
    }

    pub fn reschedule_existing(&mut self, id: TaskId, deadline_ns: u64, interval_ns: Option<u64>) {
        if self.cancelled.contains(&id) {
            return;
        }

        self.push_entry(TimerEntry{
            id,
            deadline_ns,
            interval_ns,
        });
    }

    pub fn cancel(&mut self, id: TaskId) -> bool {
        self.cancelled.insert(id)
    }

    pub fn is_cancelled(&self, id: TaskId) -> bool {
        self.cancelled.contains(&id)
    }

    /// milliseconds until the earliest active timer expires, or `None` if no timers are active.
    pub fn next_timeout_ms(&mut self, now_ns: u64) -> Option<u32> {
        self.discard_cancelled_top();
        let top = self.heap.first()?;
        if top.deadline_ns <= now_ns {
            Some(0)
        } else {
            let diff_ns = top.deadline_ns - now_ns;
            // Round up to avoid waking 1ms early and spinning.
            let diff_ms = (diff_ns + 999_999) / 1_000_000;
            Some(diff_ms.min(u32::MAX as u64 - 1) as u32)
        }
    }

    /// Pop the earliest active timer if its deadline is at or before `now_ns`.
    pub fn pop_due(&mut self, now_ns: u64) -> Option<TimerEntry> {
        self.discard_cancelled_top();
        let top = self.heap.first()?;
        if top.deadline_ns <= now_ns {
            self.pop_min()
        } else {
            None
        }
    }

    pub fn active_hint(&mut self) -> usize {
        self.discard_cancelled_top();
        self.heap.len()
    }

    fn discard_cancelled_top(&mut self) {
        while let Some(top) = self.heap.first() {
            if self.cancelled.contains(&top.id) {
                let removed = self.pop_min().unwrap();
                self.cancelled.remove(&removed.id);
            } else {
                break;
            }
        }
    }

    fn push_entry(&mut self, entry: TimerEntry) {
        self.heap.push(entry);
        let idx = self.heap.len() - 1;
        self.sift_up(idx);
    }

    fn pop_min(&mut self) -> Option<TimerEntry> {
        if self.heap.is_empty() {
            return None;
        }
        let last = self.heap.len() - 1;
        self.heap.swap(0, last);
        let min = self.heap.pop();
        if !self.heap.is_empty() {
            self.shift_down(0);
        }
        min
    }

    fn sift_up(&mut self, mut idx: usize) {
        while idx > 0 {
            let parent = (idx-1)/2;
            if self.heap[idx].deadline_ns < self.heap[parent].deadline_ns {
                self.heap.swap(idx, parent);
                idx = parent;

            } else {
                break;
            }
        }
    }

    fn shift_down(&mut self, mut idx: usize) {
        let len = self.heap.len();
        loop{
            let left = 2 * idx + 1;
            let right = 2 * idx + 2;
            let mut smallest = idx;

            if left < len && self.heap[left].deadline_ns < self.heap[smallest].deadline_ns {
                smallest = left;
            }
            if right < len && self.heap[right].deadline_ns < self.heap[smallest].deadline_ns {
                smallest = right;
            }
            if smallest != idx {
                self.heap.swap(idx, smallest);
                idx = smallest;
            } else {
                break;
            }
        }
    }

}

impl Default for TimerHeap {
    fn default() -> Self {
        Self::new()
    }
}