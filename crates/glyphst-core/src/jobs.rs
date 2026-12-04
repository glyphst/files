use glyphst_sdk::{CancelFlag, JobId, JobRecord, JobStatus};
use std::collections::HashMap;
use std::sync::{Arc, RwLock};

#[derive(Default)]
struct JobStore {
    next_id: u64,
    records: Vec<JobRecord>,
    cancellers: HashMap<JobId, CancelFlag>,
}

/// Thread-safe background job tracker with progress reporting and cooperative cancellation.
#[derive(Clone, Default)]
pub struct JobManager {
    inner: Arc<RwLock<JobStore>>,
}

impl JobManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn create_job(
        &self,
        title: impl Into<String>,
        category: impl Into<String>,
        cancellable: bool,
    ) -> (JobId, CancelFlag, JobRecord) {
        let mut guard = self.inner.write().unwrap();
        guard.next_id += 1;
        let id = JobId(guard.next_id);
        let flag = CancelFlag::new();
        let rec = JobRecord {
            id,
            title: title.into(),
            category: category.into(),
            status: JobStatus::Running {
                progress: None,
                detail: "Running...".into(),
            },
            cancellable,
        };
        guard.records.push(rec.clone());
        if guard.records.len() > 200 {
            guard.records.remove(0);
        }
        if cancellable {
            guard.cancellers.insert(id, flag.clone());
        }
        (id, flag, rec)
    }

    pub fn update_progress(&self, id: JobId, progress: Option<f32>, detail: impl Into<String>) -> Option<JobRecord> {
        let mut guard = self.inner.write().unwrap();
        let rec = guard.records.iter_mut().find(|r| r.id == id)?;
        if rec.status.is_active() {
            rec.status = JobStatus::Running {
                progress: progress.map(|p| p.clamp(0.0, 1.0)),
                detail: detail.into(),
            };
        }
        Some(rec.clone())
    }

    pub fn complete(&self, id: JobId, summary: impl Into<String>) -> Option<JobRecord> {
        let mut guard = self.inner.write().unwrap();
        guard.cancellers.remove(&id);
        let rec = guard.records.iter_mut().find(|r| r.id == id)?;
        if !matches!(rec.status, JobStatus::Cancelled) {
            rec.status = JobStatus::Completed {
                summary: summary.into(),
            };
        }
        Some(rec.clone())
    }

    pub fn fail(&self, id: JobId, error: impl Into<String>) -> Option<JobRecord> {
        let mut guard = self.inner.write().unwrap();
        guard.cancellers.remove(&id);
        let rec = guard.records.iter_mut().find(|r| r.id == id)?;
        if !matches!(rec.status, JobStatus::Cancelled) {
            rec.status = JobStatus::Failed {
                error: error.into(),
            };
        }
        Some(rec.clone())
    }

    pub fn cancel(&self, id: JobId) -> bool {
        let mut guard = self.inner.write().unwrap();
        if let Some(flag) = guard.cancellers.remove(&id) {
            flag.cancel();
            if let Some(rec) = guard.records.iter_mut().find(|r| r.id == id) {
                rec.status = JobStatus::Cancelled;
            }
            true
        } else {
            false
        }
    }

    pub fn clear_finished(&self) {
        let mut guard = self.inner.write().unwrap();
        guard.records.retain(|r| r.status.is_active());
    }

    pub fn list(&self) -> Vec<JobRecord> {
        let guard = self.inner.read().unwrap();
        let mut out = guard.records.clone();
        out.reverse(); // Newest jobs first
        out
    }

    pub fn active_count(&self) -> usize {
        let guard = self.inner.read().unwrap();
        guard.records.iter().filter(|r| r.status.is_active()).count()
    }
}
