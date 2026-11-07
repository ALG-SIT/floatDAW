//! Run-local evidence for the router's conditional sample obligation.
//! Musical suitability belongs to the model; membership and actual reads do not.
use std::collections::BTreeSet;

use serde_json::Value;

#[derive(Default)]
pub(super) struct Consideration {
    pub required: bool,
    searched: bool,
    needs_broader_query: bool,
    unavailable: bool,
    candidates: BTreeSet<String>,
    inspected: BTreeSet<String>,
    loaded: BTreeSet<String>,
    pub satisfied: bool,
    pub repair_sent: bool,
}

impl Consideration {
    pub fn new(required: bool) -> Self {
        Self {
            required,
            ..Self::default()
        }
    }
    pub fn observe(&mut self, name: &str, args: &Value, result: Option<&Value>) {
        match name {
            "search_loop_library" => {
                // Only actual results establish empty/unavailable evidence;
                // invalid calls and model assertions cannot discharge the obligation.
                if args["query"].as_str().is_none_or(|s| s.trim().is_empty()) {
                    return;
                }
                if let Some(rows) = result.and_then(|r| r["results"].as_array()) {
                    self.searched = true;
                    self.needs_broader_query = rows.is_empty()
                        && args
                            .get("filters")
                            .and_then(Value::as_object)
                            .is_some_and(|filters| !filters.is_empty());
                    self.unavailable =
                        result.is_some_and(|r| r["degraded"] == true && rows.is_empty());
                    self.candidates.extend(
                        rows.iter()
                            .filter_map(|r| r["id"].as_str().map(str::to_owned)),
                    );
                }
            }
            "inspect_loop_library_item" => {
                if let Some(id) = result.and_then(|r| r["id"].as_str())
                    && self.candidates.contains(id)
                    && args["id"].as_str() == Some(id)
                {
                    self.inspected.insert(id.to_owned());
                }
            }
            "load_loop_into_track" => {
                if result.and_then(|r| r["job_id"].as_str()).is_some()
                    && let Some(id) = args["id"].as_str()
                    && self.inspected.contains(id)
                {
                    self.loaded.insert(id.to_owned());
                }
            }
            _ => {}
        }
    }

    pub fn feedback(&self) -> String {
        if self.needs_broader_query {
            return "Not run: the filtered search was empty, which does not establish that the registered library lacks fitting material. Make one bounded search_loop_library query for the same musical role with limit 3 and omit filters (in particular loop/oneshot); inspect a promising returned ID. If that broader search is also empty, a grounded empty decision is allowed. Do not run unrelated searches.".into();
        }
        if !self.searched && !self.unavailable {
            return "Not run: this open musical role requires candidate consideration before edits. Call search_loop_library with a concise musical query and limit 3; then inspect a promising returned ID. Do not change existing instruments or delete parts to add a new one.".into();
        }
        if !self.candidates.is_empty() && self.inspected.is_empty() {
            return format!(
                "Not run: search succeeded but no returned candidate was inspected. Next call inspect_loop_library_item with one promising id from {:?}. Choose for the requested musical role, not the highest score alone. After inspection choose a fitting stable-ID load or a grounded not_adopted decision; do not repeat project reads instead.",
                self.candidates.iter().take(3).collect::<Vec<_>>()
            );
        }
        "Not complete: candidate consideration exists. For a non-adoption finish, provide sample_decision {choice:not_adopted, candidate_id:the inspected ID, reason:observed musical mismatch}; for an actual empty/unavailable search use choice empty/unavailable and its observed reason. A successful inspected stable-ID load already evidences adoption; poll the import to terminal and read back the clip before finish.".into()
    }

    pub fn considered(&self) -> bool {
        !self.required
            || (!self.needs_broader_query
                && (self.unavailable
                    || (self.searched
                        && (self.candidates.is_empty() || !self.inspected.is_empty()))))
    }

    pub fn accept(&mut self, decision: &Value) -> bool {
        if !self.required {
            return true;
        }
        if !self.considered() {
            return false;
        }
        let reason = decision["reason"]
            .as_str()
            .is_some_and(|s| !s.trim().is_empty());
        let id = decision["candidate_id"].as_str().unwrap_or_default();
        // Actual inspected-ID adoption is stronger evidence than repeating a
        // decision in prose/JSON; settling still verifies the import terminal.
        self.satisfied = !self.loaded.is_empty()
            || match decision["choice"].as_str() {
                Some("adopted") => self.loaded.contains(id),
                Some("not_adopted") => reason && self.inspected.contains(id),
                Some("empty") => reason && self.searched && self.candidates.is_empty(),
                Some("unavailable") => reason && self.unavailable,
                _ => false,
            };
        self.satisfied
    }
}

pub(super) const INSTRUCTION: &str = "[Harness] This route has an open musical role that may benefit from registered samples. Before project edits, make one bounded search_loop_library query (limit 3) for that role, then inspect a promising returned ID with inspect_loop_library_item (unless results are empty or the search is unavailable). If a filtered search is empty, make just one broader query for the same role without filters before declaring empty. Decide fit from actual duration, format, level and musical evidence, not similarity or filename alone. Do not force an unsuitable import or change the requested instrument. If fitting, discover load_loop_into_track/get_import_status with find_tools, load the inspected stable ID at the intended position using current revision, poll to terminal and read back the clip. For non-adoption, at finish supply sample_decision: {choice: adopted|not_adopted|empty|unavailable, candidate_id: the actually inspected ID when applicable, reason: musical rationale grounded in that observation}. A bare prose excuse or MIDI-only completion is insufficient. For not_adopted, explain the observed mismatch and permitted alternative. Do not delete or replace existing parts merely to add a new part. In Draft mode describe the candidate without importing. If unable to obtain evidence, ask_user rather than claim completion.";

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn consideration_requires_actual_search_inspection_and_grounded_decision() {
        let mut c = Consideration {
            required: true,
            ..Default::default()
        };
        let no = json!({"choice":"not_adopted","candidate_id":"loop:a","reason":"Too long for the requested fill"});
        assert!(!c.accept(&no));
        c.observe(
            "search_loop_library",
            &json!({"query":"dry drum loop"}),
            Some(&json!({"results":[{"id":"loop:a"}]})),
        );
        assert!(!c.accept(&no));
        c.observe(
            "inspect_loop_library_item",
            &json!({"id":"loop:invented"}),
            Some(&json!({"id":"loop:invented"})),
        );
        assert!(!c.accept(&no));
        c.observe(
            "inspect_loop_library_item",
            &json!({"id":"loop:a"}),
            Some(&json!({"id":"loop:a","analysis":{"duration_seconds":8}})),
        );
        assert!(c.considered());
        assert!(!c.accept(&json!({"choice":"adopted","candidate_id":"loop:a"})));
        assert!(c.accept(&no));
        c.observe(
            "load_loop_into_track",
            &json!({"id":"loop:a"}),
            Some(&json!({"job_id":"j"})),
        );
        assert!(c.accept(&json!({"choice":"adopted","candidate_id":"loop:a"})));
        // Import completion is independently verified by the existing settling harness.
        assert!(
            c.accept(&json!({"choice":"adopted","reason":"Inspected and loaded the fitting loop"})),
            "actual observed adoption must not depend on repeating its ID in finish"
        );
    }

    #[test]
    fn consideration_filtered_empty_requires_one_bounded_broader_query() {
        let mut c = Consideration::new(true);
        c.observe(
            "search_loop_library",
            &json!({"query":"light shaker groove","filters":{"sample_kind":"oneshot"}}),
            Some(&json!({"results":[]})),
        );
        assert!(
            !c.considered(),
            "a narrow empty search is not evidence the registered library lacks fitting loops"
        );
        assert!(!c.accept(&json!({"choice":"empty","reason":"No hits"})));
        c.observe(
            "search_loop_library",
            &json!({"query":"light shaker groove","limit":3}),
            Some(&json!({"results":[{"id":"loop:shaker"}]})),
        );
        assert!(
            !c.considered(),
            "the broader candidate still needs inspection"
        );
        c.observe(
            "inspect_loop_library_item",
            &json!({"id":"loop:shaker"}),
            Some(&json!({"id":"loop:shaker"})),
        );
        assert!(c.considered());
    }

    #[test]
    fn consideration_empty_and_unavailable_must_be_observed_not_asserted() {
        for unavailable in [false, true] {
            let mut c = Consideration {
                required: true,
                ..Default::default()
            };
            let decision = json!({"choice":if unavailable {"unavailable"} else {"empty"},"reason":"No usable candidate returned"});
            assert!(!c.accept(&decision));
            let empty = json!({"results":[], "degraded":unavailable});
            c.observe(
                "search_loop_library",
                &json!({"query":"shaker"}),
                Some(&empty),
            );
            assert!(c.accept(&decision));
        }
    }
}
