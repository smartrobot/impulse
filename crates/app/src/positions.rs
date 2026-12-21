//! The positions of the current session and the rules the walkthrough
//! follows: what to measure next, when Finish is allowed, what may be
//! deleted.

use avrcal_sources::PositionReport;
use serde::Serialize;
use std::collections::BTreeMap;

/// Audyssey MultEQ measures up to eight positions; the app uses the same
/// limit for every source.
pub const MAX_POSITIONS: u32 = 8;

#[derive(Debug, Clone, PartialEq, Serialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
pub enum PositionState {
    Ok,
    /// Measured, with checks that failed but do not block Finish.
    Warnings,
    /// No usable responses: re-measure or delete.
    Failed,
}

#[derive(Debug, Clone, Serialize, ts_rs::TS)]
pub struct PositionView {
    pub position: u32,
    pub state: PositionState,
    pub report: PositionReport,
}

#[derive(Debug, Default)]
pub struct Positions {
    entries: BTreeMap<u32, PositionView>,
    restore_blocked: bool,
}

impl Positions {
    /// Record (or replace) a position. A report saying the receiver was not
    /// restored blocks further measuring until [`Self::ack_restore`].
    pub fn record(&mut self, report: PositionReport) {
        let state = if report.failed.is_some() {
            PositionState::Failed
        } else if report.warnings.is_empty() {
            PositionState::Ok
        } else {
            PositionState::Warnings
        };
        if report.receiver_restored == Some(false) {
            self.restore_blocked = true;
        }
        self.entries.insert(report.position, PositionView { position: report.position, state, report });
    }

    /// The lowest unused position, or `None` when all are used.
    pub fn next_position(&self) -> Option<u32> {
        (0..MAX_POSITIONS).find(|p| !self.entries.contains_key(p))
    }

    pub fn contains(&self, position: u32) -> bool {
        self.entries.contains_key(&position)
    }

    pub fn is_failed(&self, position: u32) -> bool {
        self.entries.get(&position).is_some_and(|v| v.state == PositionState::Failed)
    }

    /// Something measured, nothing failed, receiver not left unrestored.
    pub fn can_finish(&self) -> bool {
        !self.entries.is_empty()
            && !self.restore_blocked
            && self.entries.values().all(|v| v.state != PositionState::Failed)
    }

    /// Forget a position. Position 0, the main listening position, can only
    /// be re-measured.
    pub fn delete(&mut self, position: u32) -> Result<(), String> {
        if position == 0 {
            return Err("position 0 is the main listening position; it can only be re-measured".into());
        }
        self.entries.remove(&position).map(|_| ()).ok_or_else(|| format!("position {position} is not measured"))
    }

    /// `(old, new)` for the kept positions, in order, numbered from 0.
    pub fn renumbering(&self) -> Vec<(u32, u32)> {
        self.entries.keys().enumerate().map(|(new, &old)| (old, new as u32)).collect()
    }

    pub fn restore_blocked(&self) -> bool {
        self.restore_blocked
    }

    /// A run outside the positions (the level check) left the receiver unrestored.
    pub fn block_restore(&mut self) {
        self.restore_blocked = true;
    }

    /// The user has checked the receiver after a failed restore.
    pub fn ack_restore(&mut self) {
        self.restore_blocked = false;
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.restore_blocked = false;
    }

    pub fn views(&self) -> Vec<PositionView> {
        self.entries.values().cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use avrcal_sources::{ChannelStatus, PositionReport};

    fn report(position: u32) -> PositionReport {
        PositionReport {
            position,
            channels: vec![ChannelStatus { id: "FL".into(), measured: true, note: None }],
            warnings: vec![],
            failed: None,
            receiver_restored: None,
            peak_dbfs: None,
        }
    }

    #[test]
    fn next_position_fills_gaps_and_stops_at_eight() {
        let mut p = Positions::default();
        assert_eq!(p.next_position(), Some(0));
        for i in [0, 1, 3] {
            p.record(report(i));
        }
        assert_eq!(p.next_position(), Some(2));
        for i in 0..MAX_POSITIONS {
            p.record(report(i));
        }
        assert_eq!(p.next_position(), None);
    }

    #[test]
    fn failed_or_restore_blocked_prevents_finish() {
        let mut p = Positions::default();
        assert!(!p.can_finish(), "nothing measured");
        p.record(report(0));
        assert!(p.can_finish());
        p.record(PositionReport { failed: Some("analysis failed".into()), ..report(1) });
        assert!(!p.can_finish());
        assert_eq!(p.views()[1].state, PositionState::Failed);
        p.record(report(1));
        assert!(p.can_finish(), "re-measured");
        p.record(PositionReport { receiver_restored: Some(false), ..report(2) });
        assert!(p.restore_blocked() && !p.can_finish());
        p.ack_restore();
        assert!(!p.restore_blocked() && p.can_finish());
    }

    #[test]
    fn warnings_do_not_prevent_finish() {
        let mut p = Positions::default();
        p.record(PositionReport { warnings: vec!["FL: reversed polarity".into()], ..report(0) });
        assert_eq!(p.views()[0].state, PositionState::Warnings);
        assert!(p.can_finish());
    }

    #[test]
    fn position_zero_cannot_be_deleted() {
        let mut p = Positions::default();
        p.record(report(0));
        p.record(report(1));
        assert!(p.delete(0).unwrap_err().contains("re-measured"));
        p.delete(1).unwrap();
        assert_eq!(p.views().len(), 1);
    }

    #[test]
    fn renumbering_closes_gaps() {
        let mut p = Positions::default();
        for i in [0, 2, 3] {
            p.record(report(i));
        }
        assert_eq!(p.renumbering(), [(0, 0), (2, 1), (3, 2)]);
    }
}
