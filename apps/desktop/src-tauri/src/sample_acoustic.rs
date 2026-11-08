//! Versioned acoustic candidates. Similarity is not a probability.
use crate::sound_embedding::{SoundEmbedding, SoundEmbeddingSpace};
use serde_json::{Value, json};

pub(crate) const TAXONOMY_VERSION: u32 = 1;
pub(crate) const PROMPT_VERSION: u32 = 1;
pub(crate) const TAG_VERSION: u32 = 1;
/// Fixed audio descriptions, passed through the existing Retrieval-query task.
/// Broad, deliberately incomplete vocabulary; top matches are NOT classifications.
pub(crate) const LABELS: [(&str, &str, &str); 12] = [
    (
        "genre",
        "electronic",
        "Electronic dance music with synthesizers, electronic drums and a repeating dance beat.",
    ),
    (
        "genre",
        "hip_hop",
        "Hip hop music with a grooving sampled drum beat, bass and rhythmic syncopation.",
    ),
    (
        "genre",
        "rock",
        "Rock music with electric guitars, bass guitar and a live drum kit.",
    ),
    (
        "genre",
        "jazz",
        "Jazz music with improvised acoustic instruments, swinging drums and rich chords.",
    ),
    (
        "genre",
        "classical",
        "Classical music played by acoustic orchestral instruments or solo piano.",
    ),
    (
        "genre",
        "ambient",
        "Ambient music with slowly evolving sustained textures and spacious atmospheric sounds.",
    ),
    (
        "mood",
        "energetic",
        "Music that sounds energetic, driving, lively and rhythmically intense.",
    ),
    (
        "mood",
        "calm",
        "Music that sounds calm, gentle, relaxed and peaceful.",
    ),
    (
        "mood",
        "dark",
        "Music that sounds dark, ominous, tense and unsettling.",
    ),
    (
        "mood",
        "bright",
        "Music that sounds bright, cheerful, playful and uplifting.",
    ),
    (
        "mood",
        "melancholic",
        "Music that sounds melancholic, wistful, sad and reflective.",
    ),
    (
        "mood",
        "dreamy",
        "Music that sounds dreamy, floating, ethereal and spacious.",
    ),
];

pub(crate) fn needs_refresh(analysis: &Value) -> bool {
    let tag = &analysis["acoustic_candidates"];
    tag["tag_version"] != TAG_VERSION
        || tag["taxonomy_version"] != TAXONOMY_VERSION
        || tag["prompt_version"] != PROMPT_VERSION
}

pub(crate) fn valid_label(axis: &str, label: &str) -> bool {
    label == "unknown" || LABELS.iter().any(|(a, l, _)| *a == axis && *l == label)
}

fn valid_vector(vector: &SoundEmbedding, space: &SoundEmbeddingSpace) -> bool {
    vector.matches_space(space)
        && vector.dimensions == 768
        && vector.vector.len() == 768
        && vector.normalization == "l2"
        && vector.space_profile == "float-sound-search-v1"
        && vector.vector.iter().all(|v| v.is_finite())
        && (vector
            .vector
            .iter()
            .map(|v| f64::from(*v).powi(2))
            .sum::<f64>()
            - 1.0)
            .abs()
            < 0.002
}

pub(crate) fn unknown(reason: &str) -> Value {
    json!({"tag_version":TAG_VERSION, "taxonomy_version":TAXONOMY_VERSION,
        "prompt_version":PROMPT_VERSION, "text_task":"Retrieval-query",
        "source":"audio_embedding", "status":"unknown", "genre":[], "mood":[],
        "uncertainty_reason":reason})
}

pub(crate) fn derive(
    analysis: &Value,
    audio: Option<&SoundEmbedding>,
    space: Option<&SoundEmbeddingSpace>,
    labels: &[SoundEmbedding],
) -> Value {
    let mut result = unknown("audio_embedding_missing");
    let Some(space) = space else {
        return unknown("model_space_unavailable");
    };
    result["space"] = json!({"model_id":space.model_id,"revision":space.revision,"profile":space.profile,"dimensions":space.dimensions,"normalization":space.normalization});
    let Some(audio) = audio else {
        return result;
    };
    result["audio_preprocessing"] = json!(audio.preprocessing);
    let reason = if !valid_vector(audio, space)
        || audio.prompt.is_some()
        || audio.preprocessing.as_deref()
            != Some(float_sound_embedding::preprocess::PREPROCESSING_PROFILE)
    {
        Some("stale_or_invalid_audio_embedding")
    } else if analysis["rms"].as_f64().is_none() || analysis["duration_seconds"].as_f64().is_none()
    {
        Some("analysis_unavailable")
    } else if analysis["rms"].as_f64().is_some_and(|v| v <= 1e-6) {
        Some("silence")
    } else if analysis["duration_seconds"]
        .as_f64()
        .is_some_and(|v| v < 2.0)
        || analysis["musical"]["sample_kind"]["value"] == "oneshot"
    {
        Some("short_or_oneshot_context")
    } else if labels.len() != LABELS.len() || labels.iter().any(|v| !valid_vector(v, space)) {
        Some("label_vectors_unavailable_or_invalid")
    } else {
        None
    };
    if let Some(reason) = reason {
        result["uncertainty_reason"] = json!(reason);
        return result;
    }
    result["audio_preprocessing"] = json!(audio.preprocessing);
    result["audio_scope"] = json!({"duration_seconds":analysis["duration_seconds"],"preprocessing":audio.preprocessing,"note":"embedding preprocessing windows/mean, not per-event labels"});
    for axis in ["genre", "mood"] {
        let mut scores = LABELS
            .iter()
            .zip(labels)
            .filter(|((a, _, _), _)| *a == axis)
            .map(|((_, label, _), text)| {
                (
                    *label,
                    audio
                        .vector
                        .iter()
                        .zip(&text.vector)
                        .map(|(a, b)| a * b)
                        .sum::<f32>(),
                )
            })
            .collect::<Vec<_>>();
        scores.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(b.0)));
        // Numerical degeneracy guard only. No empirically calibrated rejection threshold.
        if scores[0].1 <= 0.0 || scores[0].1 - scores.last().unwrap().1 <= 1e-6 {
            result[axis] = json!([]);
        } else {
            result[axis] = json!(
                scores
                    .into_iter()
                    .take(2)
                    .filter(|(_, s)| *s > 0.0)
                    .map(|(label, similarity)| json!({"label":label,"similarity":similarity}))
                    .collect::<Vec<_>>()
            );
        }
    }
    if result["genre"].as_array().is_some_and(|v| !v.is_empty())
        || result["mood"].as_array().is_some_and(|v| !v.is_empty())
    {
        result["status"] = json!("candidate");
        result["uncertainty_reason"] = json!(
            "uncalibrated_fixed_taxonomy_ranking; alternatives are not facts; empty axis is unknown"
        );
    } else {
        result["uncertainty_reason"] = json!("degenerate_or_nonpositive_similarities");
    }
    result
}

/// Revalidate stored results on every public read; old JSON never becomes a negative fact.
pub(crate) fn visible(
    analysis: &Value,
    audio: Option<&SoundEmbedding>,
    space: Option<&SoundEmbeddingSpace>,
) -> Value {
    let tag = &analysis["acoustic_candidates"];
    let Some(audio) = audio else {
        return unknown("audio_embedding_missing");
    };
    let Some(space) = space else {
        return unknown("model_space_unavailable");
    };
    if !valid_vector(audio, space)
        || audio.prompt.is_some()
        || audio.preprocessing.as_deref()
            != Some(float_sound_embedding::preprocess::PREPROCESSING_PROFILE)
    {
        return unknown("stale_or_invalid_audio_embedding");
    }
    let expected_space = json!({"model_id":space.model_id,"revision":space.revision,"profile":space.profile,"dimensions":space.dimensions,"normalization":space.normalization});
    if tag["tag_version"] != TAG_VERSION
        || tag["taxonomy_version"] != TAXONOMY_VERSION
        || tag["prompt_version"] != PROMPT_VERSION
        || tag["space"] != expected_space
        || tag["source"] != "audio_embedding"
        || tag["audio_preprocessing"] != json!(audio.preprocessing)
    {
        return unknown("missing_or_stale_tag_metadata");
    }
    tag.clone()
}

pub(crate) fn matches(tag: &Value, genre: Option<&str>, mood: Option<&str>) -> bool {
    [("genre", genre), ("mood", mood)]
        .into_iter()
        .all(|(axis, label)| {
            let Some(label) = label else {
                return true;
            };
            let candidates = tag[axis]
                .as_array()
                .filter(|_| tag["status"] == "candidate" && tag["source"] == "audio_embedding");
            if label == "unknown" {
                return candidates.is_none_or(|v| v.is_empty());
            }
            candidates.is_some_and(|v| v.iter().any(|c| c["label"] == label))
        })
}

/// At most twelve short text inferences per refresh, never audio re-embedding.
/// Cache identity includes exact descriptions, task, taxonomy, versions and space.
pub(crate) fn label_vectors(
    config_dir: &std::path::Path,
    space: &SoundEmbeddingSpace,
) -> Result<Vec<SoundEmbedding>, crate::sound_embedding::SoundEmbeddingError> {
    let path = config_dir.join("sound-library/acoustic-label-vectors.json");
    let identity = json!({"taxonomy_version":TAXONOMY_VERSION,"prompt_version":PROMPT_VERSION,"task":"Retrieval-query","labels":LABELS});
    let cached = std::fs::metadata(&path)
        .ok()
        .filter(|m| m.len() <= 512 * 1024)
        .and_then(|_| std::fs::read(&path).ok())
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok());
    if let Some(cache) = cached.filter(|c| c["identity"] == identity)
        && let Ok(vectors) = serde_json::from_value::<Vec<SoundEmbedding>>(cache["vectors"].clone())
        && vectors.len() == LABELS.len()
        && vectors
            .iter()
            .all(|v| valid_vector(v, space) && v.prompt.as_deref() == Some("Retrieval-query"))
    {
        return Ok(vectors);
    }
    let vectors = LABELS
        .iter()
        .map(|(_, _, prompt)| crate::sound_embedding::embed_label_text_for(config_dir, prompt))
        .collect::<Result<Vec<_>, _>>()?;
    if vectors.iter().any(|v| !valid_vector(v, space)) {
        return Err(crate::sound_embedding::SoundEmbeddingError {
            code: "invalid_model_output".into(),
            message: "label vector space mismatch".into(),
        });
    }
    if let Ok(bytes) = serde_json::to_vec(&json!({"identity":identity,"vectors":vectors})) {
        let temporary = path.with_extension("json.tmp");
        if std::fs::create_dir_all(path.parent().unwrap()).is_ok()
            && std::fs::write(&temporary, bytes).is_ok()
        {
            let _ = std::fs::rename(&temporary, &path);
        }
    }
    Ok(vectors)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn vector(index: usize) -> SoundEmbedding {
        let mut vector = vec![0.0; 768];
        vector[index] = 1.0;
        SoundEmbedding {
            space_profile: "float-sound-search-v1".into(),
            vector,
            model_id: "google/embeddinggemma-2".into(),
            revision: "test".into(),
            dimensions: 768,
            normalization: "l2".into(),
            prompt: None,
            preprocessing: Some(float_sound_embedding::preprocess::PREPROCESSING_PROFILE.into()),
        }
    }
    #[test]
    fn preprocessing_mismatch_must_not_publish_candidates() {
        let mut audio = vector(0);
        audio.preprocessing = Some("obsolete-preprocessing".into());
        let space = SoundEmbeddingSpace::from(&audio);
        let mut labels = vec![vector(1); 12];
        labels[0] = vector(0);
        labels[6] = vector(0);
        assert_eq!(
            derive(
                &json!({"duration_seconds":4.0,"rms":0.2}),
                Some(&audio),
                Some(&space),
                &labels
            )["status"],
            "unknown"
        );
    }
    #[test]
    fn invalid_missing_short_stale_and_degenerate_are_unknown_not_negatives() {
        let audio = vector(0);
        let space = SoundEmbeddingSpace::from(&audio);
        let analysis = json!({"duration_seconds":4.0,"rms":0.2});
        let mut labels = vec![vector(1); 12];
        labels[0] = vector(0);
        labels[6] = vector(0);
        let mut wrong_dimension = audio.clone();
        wrong_dimension.vector.pop();
        let mut zero = audio.clone();
        zero.vector.fill(0.0);
        let mut stale = audio.clone();
        stale.revision = "different".into();
        for bad in [&wrong_dimension, &zero, &stale] {
            let tag = derive(&analysis, Some(bad), Some(&space), &labels);
            assert_eq!(tag["status"], "unknown");
            assert!(matches(&tag, Some("unknown"), None));
            assert!(!matches(&tag, Some("jazz"), None));
        }
        for (a, e, s, l) in [
            (analysis.clone(), None, Some(&space), labels.clone()),
            (analysis.clone(), Some(&audio), None, labels.clone()),
            (analysis.clone(), Some(&audio), Some(&space), vec![]),
            (
                json!({"duration_seconds":1.0,"rms":0.2}),
                Some(&audio),
                Some(&space),
                labels.clone(),
            ),
            (
                json!({"duration_seconds":4.0,"rms":0.2,"musical":{"sample_kind":{"value":"oneshot"}}}),
                Some(&audio),
                Some(&space),
                labels.clone(),
            ),
            (
                analysis.clone(),
                Some(&audio),
                Some(&space),
                vec![audio.clone(); 12],
            ),
        ] {
            assert_eq!(derive(&a, e, s, &l)["status"], "unknown");
        }
        let mut tagged = analysis.clone();
        tagged["acoustic_candidates"] = derive(&analysis, Some(&audio), Some(&space), &labels);
        for field in ["tag_version", "taxonomy_version", "prompt_version"] {
            let mut changed = tagged.clone();
            changed["acoustic_candidates"][field] = json!(0);
            assert_eq!(
                visible(&changed, Some(&audio), Some(&space))["status"],
                "unknown"
            );
            assert!(needs_refresh(&changed));
        }
        assert_eq!(
            visible(&tagged, Some(&stale), Some(&space))["status"],
            "unknown"
        );
        assert!(matches(
            &json!({"source":"filename","status":"candidate","genre":[{"label":"jazz"}]}),
            Some("unknown"),
            None
        ));
    }
    #[test]
    fn label_cache_reuses_exact_space_offline_and_invalidates_prompt_revision_dimension() {
        let dir = tempfile::tempdir().unwrap();
        let space = SoundEmbeddingSpace::from(&vector(0));
        let mut labels = vec![vector(0); 12];
        for label in &mut labels {
            label.prompt = Some("Retrieval-query".into());
            label.preprocessing = None;
            label.vector.fill(1.0 / 768.0_f32.sqrt());
        }
        let identity = json!({"taxonomy_version":TAXONOMY_VERSION,"prompt_version":PROMPT_VERSION,"task":"Retrieval-query","labels":LABELS});
        let path = dir.path().join("sound-library/acoustic-label-vectors.json");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let cache = json!({"identity":identity,"vectors":labels});
        std::fs::write(&path, serde_json::to_vec(&cache).unwrap()).unwrap();
        assert_eq!(label_vectors(dir.path(), &space).unwrap(), labels);
        for mutation in ["prompt", "revision", "dimension"] {
            let mut invalid = cache.clone();
            match mutation {
                "prompt" => invalid["identity"]["prompt_version"] = json!(0),
                "revision" => invalid["vectors"][0]["revision"] = json!("different"),
                _ => invalid["vectors"][0]["vector"] = json!([1.0]),
            };
            std::fs::write(&path, serde_json::to_vec(&invalid).unwrap()).unwrap();
            assert!(
                label_vectors(dir.path(), &space).is_err(),
                "missing model must fail quickly, not return incompatible cache"
            );
        }
    }
    #[test]
    fn unknown_silence_survives_public_read_and_old_json_is_unknown() {
        let audio = vector(0);
        let space = SoundEmbeddingSpace::from(&audio);
        let mut analysis = json!({"duration_seconds":4.0,"rms":0.0});
        analysis["acoustic_candidates"] = derive(&analysis, Some(&audio), Some(&space), &[]);
        assert_eq!(
            visible(&analysis, Some(&audio), Some(&space))["uncertainty_reason"],
            "silence"
        );
        assert_eq!(
            visible(&json!({}), Some(&audio), Some(&space))["status"],
            "unknown"
        );
    }
    #[test]
    fn valid_same_space_vectors_yield_candidates_not_facts() {
        let audio = vector(0);
        let mut labels = vec![vector(1); 12];
        labels[0] = vector(0);
        labels[6] = vector(0);
        let result = derive(
            &json!({"duration_seconds":4.0,"rms":0.2,"musical":{"sample_kind":{"value":"loop"}}}),
            Some(&audio),
            Some(&SoundEmbeddingSpace::from(&audio)),
            &labels,
        );
        assert_eq!(result["status"], "candidate");
        assert_eq!(result["genre"][0]["label"], "electronic");
        assert_eq!(result["genre"][0]["similarity"], 1.0);
        assert!(result["genre"][0].get("confidence").is_none());
        assert!(
            result["uncertainty_reason"]
                .as_str()
                .unwrap()
                .contains("uncalibrated")
        );
    }
}
