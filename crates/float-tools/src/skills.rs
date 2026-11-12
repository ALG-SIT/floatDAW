//! Shared, bundled production guidance for internal and external agents.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::api::{ToolError, ToolErrorCode, ToolResult};

/// Current version of the bundled production skill package.
pub const PRODUCTION_SKILLS_VERSION: &str = "1.3.0";

const PRODUCTION: &str = include_str!("../skills/production/SKILL.md");
const COMPOSITION: &str = include_str!("../skills/composition/SKILL.md");
const ARRANGEMENT: &str = include_str!("../skills/arrangement/SKILL.md");
const SOUND_SELECTION: &str = include_str!("../skills/sound-selection/SKILL.md");
const EVALUATION: &str = include_str!("../skills/evaluation/SKILL.md");
const MIXING: &str = include_str!("../skills/mixing/SKILL.md");
const DELIVERY: &str = include_str!("../skills/delivery/SKILL.md");

#[derive(Clone, Copy)]
struct Entry {
    id: &'static str,
    name: &'static str,
    description: &'static str,
    children: &'static [&'static str],
    content: &'static str,
}

const ENTRIES: &[Entry] = &[
    Entry {
        id: "production",
        name: "Music production",
        description: "Plan and carry out a complete production task.",
        children: &[
            "composition",
            "arrangement",
            "sound-selection",
            "evaluation",
            "mixing",
            "delivery",
        ],
        content: PRODUCTION,
    },
    Entry {
        id: "composition",
        name: "Composition",
        description: "Develop musical material, harmony, motifs, and form.",
        children: &[],
        content: COMPOSITION,
    },
    Entry {
        id: "arrangement",
        name: "Arrangement",
        description: "Shape roles, register, density, and section development.",
        children: &["sound-selection", "evaluation"],
        content: ARRANGEMENT,
    },
    Entry {
        id: "sound-selection",
        name: "Sound selection",
        description: "Choose instruments, patches, registered local samples, articulation, and sound character.",
        children: &["evaluation", "mixing"],
        content: SOUND_SELECTION,
    },
    Entry {
        id: "evaluation",
        name: "Musical and audio evaluation",
        description: "Gather and interpret structural, audio, and listening evidence.",
        children: &["arrangement", "sound-selection", "mixing"],
        content: EVALUATION,
    },
    Entry {
        id: "mixing",
        name: "Mixing",
        description: "Balance tracks and shape spectrum, dynamics, stereo, and space.",
        children: &["evaluation", "arrangement", "sound-selection"],
        content: MIXING,
    },
    Entry {
        id: "delivery",
        name: "Delivery",
        description: "Verify the whole project and prepare the requested handoff.",
        children: &["evaluation", "mixing"],
        content: DELIVERY,
    },
];

/// Discoverable metadata for a bundled production skill.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProductionSkillSummary {
    /// Stable identifier.
    pub id: String,
    /// Human-readable title.
    pub name: String,
    /// Short routing description.
    pub description: String,
    /// Version of the containing package.
    pub version: String,
    /// Skills this document can route work to.
    pub child_skill_ids: Vec<String>,
    /// BLAKE3 digest of the exact document body, lowercase hex.
    pub content_hash: String,
}

/// Skill metadata and its complete Markdown document.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProductionSkillDocument {
    /// Stable metadata and integrity digest.
    pub summary: ProductionSkillSummary,
    /// Complete Markdown document including YAML frontmatter.
    pub content: String,
}

/// Lists bundled production skills in stable order.
pub fn list_production_skills() -> Vec<ProductionSkillSummary> {
    ENTRIES.iter().map(summary).collect()
}

/// Reads a complete bundled skill by stable ID; unknown IDs are rejected.
pub fn read_production_skill(id: &str) -> ToolResult<ProductionSkillDocument> {
    let entry = ENTRIES.iter().find(|entry| entry.id == id).ok_or_else(|| {
        ToolError::new(
            ToolErrorCode::NotFound,
            "The requested production skill does not exist.",
        )
        .with_detail("skill_id", serde_json::json!(id))
        .with_hint("Call list_production_skills to discover available skill IDs.")
    })?;
    Ok(ProductionSkillDocument {
        summary: summary(entry),
        content: entry.content.to_owned(),
    })
}

fn summary(entry: &Entry) -> ProductionSkillSummary {
    ProductionSkillSummary {
        id: entry.id.to_owned(),
        name: entry.name.to_owned(),
        description: entry.description.to_owned(),
        version: PRODUCTION_SKILLS_VERSION.to_owned(),
        child_skill_ids: entry.children.iter().map(|id| (*id).to_owned()).collect(),
        content_hash: blake3::hash(entry.content.as_bytes()).to_hex().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn registry_links_frontmatter_and_content_hashes_are_consistent() {
        let summaries = list_production_skills();
        let ids: BTreeSet<_> = summaries.iter().map(|item| item.id.clone()).collect();
        assert_eq!(summaries.len(), 7);
        assert_eq!(ids.len(), summaries.len(), "IDs must be unique");
        for item in &summaries {
            assert_eq!(item.version, PRODUCTION_SKILLS_VERSION);
            for child in &item.child_skill_ids {
                assert!(ids.contains(child.as_str()));
            }
            let document = read_production_skill(&item.id).expect("registered document");
            assert_eq!(document.summary, *item);
            assert!(document.content.starts_with("---\n"));
            assert!(document.content.contains("description:"));
            assert_eq!(
                item.content_hash,
                blake3::hash(document.content.as_bytes())
                    .to_hex()
                    .to_string()
            );
        }
    }

    #[test]
    fn unknown_ids_are_not_interpreted_as_paths() {
        let error = read_production_skill("../../Cargo.toml").expect_err("unknown ID");
        assert_eq!(error.code(), ToolErrorCode::NotFound);
    }

    #[test]
    fn root_skill_routes_to_all_stages() {
        let root = read_production_skill("production").expect("root");
        for stage in [
            "composition",
            "arrangement",
            "sound-selection",
            "evaluation",
            "mixing",
            "delivery",
        ] {
            assert!(root.summary.child_skill_ids.iter().any(|id| id == stage));
            assert!(root.content.contains(stage));
        }
    }

    #[test]
    fn production_guidance_honors_operation_availability() {
        let content = read_production_skill("production").unwrap().content;
        assert!(content.contains("制作session操作が公開されている場合"));
        assert!(content.contains("非公開ならschema照会を繰り返さず報告に記録"));
    }

    #[test]
    fn delivery_guidance_honors_operation_availability() {
        let content = read_production_skill("delivery").unwrap().content;
        assert!(content.contains("get_export_artifact`が公開されている場合"));
        assert!(content.contains("回収できない検証項目を報告"));
        assert!(content.contains("最終WAVの測定を省略しない"));
    }

    #[test]
    fn production_guidance_persists_progress_and_binds_measurements_to_evidence() {
        let production = read_production_skill("production").expect("root").content;
        for required in [
            "create_production_session",
            "get_production_session",
            "update_production_session",
            "expected_session_revision",
            "未完了",
            "次の操作",
            "end_turn",
            "settled",
            "実際に返されたツール結果",
        ] {
            assert!(
                production.contains(required),
                "production skill missing {required}"
            );
        }

        for id in [
            "composition",
            "arrangement",
            "sound-selection",
            "evaluation",
            "mixing",
            "delivery",
        ] {
            let content = read_production_skill(id).expect("stage skill").content;
            for required in ["measurement_revision", "range", "fidelity"] {
                assert!(content.contains(required), "{id} skill missing {required}");
            }
        }

        let sound_selection = read_production_skill("sound-selection")
            .expect("sound")
            .content;
        assert!(sound_selection.contains("返却された正確な`preset_id`"));
        assert!(sound_selection.contains("復元"));
        assert!(sound_selection.contains("発音"));
        let delivery = read_production_skill("delivery").expect("delivery").content;
        assert!(delivery.contains("job IDや出力revisionを返した場合"));
        assert!(delivery.contains("full_project_analysis"));
        assert!(delivery.contains("全曲"));
        assert!(delivery.contains("最終WAV"));
    }
}
