//! Transient toast queue and leak-protected background task board backed by
//! `bitefoundry-tui-chrome`.

use std::time::Instant;

pub use bitefoundry_tui_chrome::toast::{
    TaskEntry as TaskStatus, TaskState, Toast, ToastLevel as ToastKind, ToastQueue,
    STALE_TASK_AFTER,
};

/// Background task status tracker delegating to [`bitefoundry_tui_chrome::TaskBoard`]
/// (including its 120s [`STALE_TASK_AFTER`] leak guard) while preserving Teams'
/// `(label, Option<String>)` completion API.
#[derive(Debug, Default, Clone)]
pub struct TaskBoard(bitefoundry_tui_chrome::TaskBoard);

impl TaskBoard {
    pub fn begin(&mut self, label: impl Into<String>) {
        let label = label.into();
        self.0.start(label.clone(), label);
    }

    pub fn finish(&mut self, label: &str, error: Option<String>) {
        match error {
            Some(err) => self.0.fail(label, err),
            None => self.0.finish(label),
        }
    }

    pub fn first_running(&self) -> Option<&TaskStatus> {
        self.0.first_running()
    }

    pub fn last(&self) -> Option<&TaskStatus> {
        self.0.last()
    }

    pub fn prune_stale(&mut self, now: Instant) -> usize {
        self.0.prune_stale(now)
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn toasts_expire_in_order() {
        let mut queue = ToastQueue::new();
        queue.info("a");
        queue.info("b");
        assert_eq!(queue.current().unwrap().message, "b");
        queue.tick(Instant::now());
        assert_eq!(queue.len(), 2);
    }

    #[test]
    fn toasts_deduplicate_active_same_kind_and_message() {
        let mut queue = ToastQueue::new();
        let older = Instant::now() - Duration::from_secs(3);
        queue.push(Toast {
            message: "Sync failed".to_string(),
            level: ToastKind::Error,
            created_at: older,
            ttl: Duration::from_secs(4),
        });
        assert_eq!(queue.len(), 1);

        // Same kind + same message refreshes `created_at` in place without adding a duplicate.
        queue.error("Sync failed");
        assert_eq!(queue.len(), 1);
        assert!(queue.current().unwrap().created_at > older);

        // Same message with a different kind is kept distinct.
        queue.info("Sync failed");
        assert_eq!(queue.len(), 2);

        // Different message of same kind is also added.
        queue.error("Another error");
        assert_eq!(queue.len(), 3);
    }

    #[test]
    fn toasts_next_expiry_tracks_earliest_deadline() {
        let mut queue = ToastQueue::new();
        assert!(queue.next_expiry().is_none());

        let t0 = Instant::now();
        queue.push(Toast {
            message: "later".to_string(),
            level: ToastKind::Info,
            created_at: t0,
            ttl: Duration::from_secs(6),
        });
        queue.push(Toast {
            message: "earlier".to_string(),
            level: ToastKind::Success,
            created_at: t0,
            ttl: Duration::from_secs(2),
        });
        assert_eq!(queue.next_expiry(), Some(t0 + Duration::from_secs(2)));

        queue.tick(t0 + Duration::from_secs(2));
        assert_eq!(queue.len(), 1);
        assert_eq!(queue.next_expiry(), Some(t0 + Duration::from_secs(6)));

        queue.tick(t0 + Duration::from_secs(6));
        assert!(queue.is_empty());
        assert!(queue.next_expiry().is_none());
    }

    #[test]
    fn task_board_tracks_running_done_and_stale_guard() {
        let mut board = TaskBoard::default();
        board.begin("history");
        assert_eq!(board.first_running().unwrap().label, "history");
        board.finish("history", None);
        assert!(board.first_running().is_none());
        assert_eq!(board.last().unwrap().state, TaskState::Done);

        board.begin("orphan");
        assert_eq!(
            board.prune_stale(Instant::now() + STALE_TASK_AFTER + Duration::from_secs(1)),
            1
        );
        assert!(board.first_running().is_none());
    }
}
