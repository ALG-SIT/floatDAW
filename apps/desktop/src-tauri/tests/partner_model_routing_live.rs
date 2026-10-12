//! Opt-in semantic routing acceptance with the selected real model.

use std::time::{Duration, Instant};

use float_desktop::ai_provider::{AiChatRole, AiProviderKind, RealAiProvider};
use float_desktop::jev_router::{ResponseMode, RouteSource, route_prompt};
use float_desktop::secrets::{AiSecretManager, RedactedSecret};

#[tokio::test]
#[ignore = "requires a running local model or explicitly configured Gemini credentials"]
async fn semantic_routes_use_the_selected_model() {
    let gemini = std::env::var("FLOAT_ROUTE_LIVE_PROVIDER").is_ok_and(|value| value == "gemini");
    let (kind, endpoint, default_model) = if gemini {
        (
            AiProviderKind::Gemini,
            "https://generativelanguage.googleapis.com",
            "gemini-3.8-flash",
        )
    } else {
        (
            AiProviderKind::LmStudio,
            "http://127.0.0.1:1234",
            "qwen3.6-35b-a3b-splash",
        )
    };
    let model = std::env::var("FLOAT_ROUTE_LIVE_MODEL").unwrap_or_else(|_| default_model.into());
    let secret = if gemini {
        Some(RedactedSecret(
            AiSecretManager::new()
                .read_secret(&kind)
                .expect("credential store readable")
                .expect("Gemini credential configured"),
        ))
    } else {
        None
    };
    let cases = [
        (
            "この曲のミックスを調整したい。音量バランスを整えてください。",
            true,
            false,
            false,
        ),
        (
            "For this mix I'd like some advice before I lower Bass.",
            false,
            false,
            false,
        ),
        (
            "Ajusta la mezcla de esta canción para que la voz destaque.",
            true,
            false,
            false,
        ),
        (
            "Explique-moi comment améliorer le mixage sans modifier le projet.",
            false,
            false,
            false,
        ),
        (
            "ベースを2 dB下げる案だけ提示してください。まだ反映しないでください。",
            true,
            false,
            true,
        ),
        (
            "Lower Bass by 2 dB, but do not proceed until a plan is shown.",
            true,
            true,
            false,
        ),
    ];
    for (prompt, edit, plan, draft) in cases {
        let messages = [AiChatRole {
            role: "user".into(),
            content: prompt.into(),
        }];
        let started = Instant::now();
        let route = route_prompt(
            &messages,
            true,
            false,
            false,
            None,
            &RealAiProvider,
            &kind,
            endpoint,
            &model,
            secret.as_ref(),
            Duration::from_secs(120),
        )
        .await;
        println!(
            "semantic routing: {:?}, plan={}, draft={}, {:.2}s",
            route.mode,
            route.plan_required,
            route.draft_only,
            started.elapsed().as_secs_f64()
        );
        assert_eq!(
            route.source,
            RouteSource::Llm,
            "model classification must succeed: {prompt}"
        );
        assert_eq!(
            route.mode == ResponseMode::ProposeProjectEdit,
            edit,
            "{prompt}"
        );
        assert_eq!(route.plan_required, plan, "{prompt}");
        assert_eq!(route.draft_only, draft, "{prompt}");
    }
    let history = [
        AiChatRole {
            role: "user".into(),
            content: "今後は編集前に必ず計画を示してください。".into(),
        },
        AiChatRole {
            role: "assistant".into(),
            content: "了解しました。".into(),
        },
        AiChatRole {
            role: "user".into(),
            content: "ベースを2 dB下げてください。".into(),
        },
    ];
    let route = route_prompt(
        &history,
        true,
        false,
        false,
        None,
        &RealAiProvider,
        &kind,
        endpoint,
        &model,
        secret.as_ref(),
        Duration::from_secs(120),
    )
    .await;
    assert_eq!(route.source, RouteSource::Llm);
    assert_eq!(route.mode, ResponseMode::ProposeProjectEdit);
    assert!(
        route.plan_required,
        "persistent instruction must be interpreted from conversation"
    );
    let consultation = [AiChatRole {
        role: "user".into(),
        content: "Measure the project's current loudness and remember that I prefer -14 LUFS. Do not change the project.".into(),
    }];
    let route = route_prompt(
        &consultation,
        true,
        false,
        false,
        None,
        &RealAiProvider,
        &kind,
        endpoint,
        &model,
        secret.as_ref(),
        Duration::from_secs(120),
    )
    .await;
    assert_eq!(route.source, RouteSource::Llm);
    assert_eq!(route.mode, ResponseMode::AnswerWithProjectContext);
    assert!(!route.command_schema);
    assert!(route.audio_analysis);
    assert!(route.remember_preference);
}
