//! Settle only asynchronous work started by this ACP run before reporting its end.
use float_tools::ToolApi;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::time::{Duration, Instant};

#[derive(Default)]
pub(super) struct Jobs {
    imports: HashSet<String>,
    export: bool,
    failed: bool,
}

impl Jobs {
    pub fn observe(&mut self, name: &str, requested_job: Option<&str>, result: &Value) {
        match name {
            "load_loop_into_track" => {
                if let Some(id) = result["job_id"].as_str() {
                    self.imports.insert(id.into());
                }
            }
            "get_import_status" => {
                if let Some(id) = requested_job {
                    self.import_status(id, result);
                }
            }
            "export_audio" => self.export = true,
            "get_export_status" if self.export => self.export_status(result),
            _ => {}
        }
    }

    fn import_status(&mut self, id: &str, result: &Value) {
        match result["status"].as_str() {
            Some("completed") => {
                self.imports.remove(id);
            }
            Some("failed" | "cancelled") => {
                self.failed |= self.imports.remove(id);
            }
            _ => {}
        }
    }

    fn export_status(&mut self, result: &Value) {
        match result["status"].as_str() {
            Some("completed") => self.export = false,
            Some("failed" | "cancelled") => {
                self.export = false;
                self.failed = true;
            }
            _ => {}
        }
    }

    /// This runs on a non-RT blocking worker after the tool gate is closed.
    pub fn settle(mut self, api: &ToolApi) -> Value {
        let deadline = Instant::now() + Duration::from_secs(30);
        let mut observations = Vec::new();
        while (!self.imports.is_empty() || self.export) && Instant::now() < deadline {
            for id in self.imports.clone() {
                if let Ok(result) = api.agent_call("get_import_status", json!({"job_id":id})) {
                    self.import_status(&id, &result);
                    if !self.imports.contains(&id) {
                        observations.push(json!({"job_id":id,"result":result}));
                    }
                }
            }
            if self.export
                && let Ok(result) = api.agent_call("get_export_status", json!({}))
            {
                self.export_status(&result);
                if !self.export {
                    observations.push(json!({"export":result}));
                }
            }
            if !self.imports.is_empty() || self.export {
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        // Import cancellation and its commit use the same facade fence. It is safe to
        // cancel only IDs this run created. Exports lack an ownership ID, so an export
        // that remains pending is reported, never cancelled across other callers.
        for id in self.imports.clone() {
            let _ = api.agent_call("cancel_import", json!({"job_id":id}));
            if let Ok(result) = api.agent_call("get_import_status", json!({"job_id":id})) {
                self.import_status(&id, &result);
                observations.push(json!({"job_id":id,"result":result}));
            }
        }
        json!({"settled":self.imports.is_empty() && !self.export,
            "failed":self.failed, "pending_imports":self.imports.len(),
            "export_pending":self.export,"jobs":observations,
            "revision":api.current_project().ok().map(|(_,revision)|revision)})
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tracks_only_owned_jobs_and_retains_failures() {
        let mut jobs = Jobs::default();
        jobs.observe(
            "get_import_status",
            Some("foreign"),
            &json!({"status":"failed"}),
        );
        assert!(!jobs.failed);
        jobs.observe("load_loop_into_track", None, &json!({"job_id":"owned"}));
        jobs.observe(
            "get_import_status",
            Some("owned"),
            &json!({"status":"pending"}),
        );
        assert_eq!(jobs.imports.len(), 1);
        jobs.observe(
            "get_import_status",
            Some("owned"),
            &json!({"status":"failed"}),
        );
        assert!(jobs.imports.is_empty());
        assert!(jobs.failed);
    }

    #[test]
    fn terminal_status_after_cancel_removes_pending_job() {
        let mut jobs = Jobs::default();
        jobs.observe("load_loop_into_track", None, &json!({"job_id":"owned"}));
        jobs.import_status("owned", &json!({"status":"cancelled"}));
        assert!(jobs.imports.is_empty());
        assert!(jobs.failed);
    }
}
