//! Deterministic AI-partner routing with Jev for ambiguous requests.

use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::ai_provider::{AiProvider, AiProviderKind};
use crate::secrets::RedactedSecret;

const MIN_ROUTE_CONFIDENCE: f64 = 0.45;
const NOUL_THRESHOLD: f64 = 0.5;
const OFFICIAL_JEV_HOST: &str = "api.typesafe.ai";
const OFFICIAL_JEV_PATH: &str = "/v1/systemone";

/// High-level response behavior selected before expensive context is assembled.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ResponseMode {
    /// Answer without project data or editing tools.
    AnswerOnly,
    /// Answer using relevant project state, without proposing a mutation.
    AnswerWithProjectContext,
    /// Offer an editable CommandBus proposal.
    ProposeProjectEdit,
    /// Ask the user for information needed to answer safely.
    AskClarifyingQuestion,
}

/// Where a routing decision came from. This is safe to expose in diagnostics.
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RouteSource {
    /// Clear project references and edit requests were classified by local rules.
    Deterministic,
    /// Jev classified a request that did not match a deterministic rule.
    Jev,
    /// Routing was unavailable or too uncertain, so project context was retained safely.
    #[default]
    Fallback,
}

/// Minimal context/tool loading plan. Every field maps to an app-owned capability.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct RoutePlan {
    /// Selected response behavior.
    pub mode: ResponseMode,
    /// Include tempo, sample rate, track count and selected IDs.
    pub project_summary: bool,
    /// Include the selected track and clip details.
    pub selection_detail: bool,
    /// Include all tracks and clips.
    pub timeline_structure: bool,
    /// Include the installed built-in plug-in catalog.
    pub plugin_catalog: bool,
    /// Include the action registry.
    pub action_catalog: bool,
    /// Expose the Batch schema/tool to the answer provider.
    pub command_schema: bool,
    /// Secret-free route provenance code for diagnostics and UI.
    #[serde(default)]
    pub source: RouteSource,
    /// Stable, secret-free explanation code for the selected route.
    #[serde(default)]
    pub reason: String,
    /// Jev's mode confidence, when Jev made the decision.
    #[serde(default)]
    pub confidence: Option<f64>,
}

impl RoutePlan {
    /// Conservative no-router fallback: useful answer context, no mutation capability.
    pub fn conservative() -> Self {
        Self {
            mode: ResponseMode::AnswerWithProjectContext,
            project_summary: true,
            selection_detail: true,
            timeline_structure: false,
            plugin_catalog: false,
            action_catalog: false,
            command_schema: false,
            source: RouteSource::Fallback,
            reason: "fallback_project_context".to_owned(),
            confidence: None,
        }
    }

    /// Whether the provider may return a project-edit proposal.
    pub fn allows_proposal(&self) -> bool {
        self.mode == ResponseMode::ProposeProjectEdit && self.command_schema
    }

    fn normalize(mut self) -> Self {
        match self.mode {
            ResponseMode::AnswerOnly | ResponseMode::AskClarifyingQuestion => {
                self.project_summary = false;
                self.selection_detail = false;
                self.timeline_structure = false;
                self.plugin_catalog = false;
                self.action_catalog = false;
                self.command_schema = false;
            }
            ResponseMode::AnswerWithProjectContext => {
                self.command_schema = false;
            }
            ResponseMode::ProposeProjectEdit => {
                self.project_summary = true;
                self.selection_detail = true;
                self.action_catalog = true;
                self.command_schema = true;
            }
        }
        self
    }
}

/// Optional Jev configuration resolved from app settings and the secret manager.
pub struct JevConfig<'a> {
    /// System One endpoint.
    pub endpoint: &'a str,
    /// Model identifier.
    pub model: &'a str,
    /// Redacted API credential.
    pub secret: &'a RedactedSecret,
}

/// Routes one prompt with Jev when available, otherwise with the answer provider.
#[allow(clippy::too_many_arguments)]
pub async fn route_prompt(
    prompt: &str,
    has_project: bool,
    has_track_selection: bool,
    has_clip_selection: bool,
    jev: Option<JevConfig<'_>>,
    _provider: &dyn AiProvider,
    _provider_kind: &AiProviderKind,
    _provider_endpoint: &str,
    _provider_model: &str,
    _provider_secret: Option<&RedactedSecret>,
    _timeout: Duration,
) -> RoutePlan {
    if let Some(plan) =
        deterministic_route(prompt, has_project, has_track_selection, has_clip_selection)
    {
        return plan.normalize();
    }

    if let Some(config) = jev {
        match route_with_jev(
            prompt,
            has_project,
            has_track_selection,
            has_clip_selection,
            config,
            Duration::from_secs(8),
        )
        .await
        {
            Ok(plan) => {
                return plan.normalize();
            }
            Err(error) => {
                let mut fallback =
                    fallback_for(has_project, has_track_selection, has_clip_selection);
                fallback.reason = if error.contains("confidence was too low") {
                    "fallback_jev_low_confidence".to_owned()
                } else {
                    "fallback_jev_unavailable".to_owned()
                };
                return fallback.normalize();
            }
        }
    }

    let fallback = fallback_for(has_project, has_track_selection, has_clip_selection);
    fallback.normalize()
}

/// Classifies clear project-dependent requests without a model call.
///
/// `None` means the request is ambiguous enough to use Jev, when configured.
pub fn deterministic_route(
    prompt: &str,
    has_project: bool,
    has_track_selection: bool,
    has_clip_selection: bool,
) -> Option<RoutePlan> {
    let prompt = strip_quoted_spans(&prompt.to_lowercase());
    let prompt = normalize_english_apostrophes(&prompt);
    let is_instructional_question = contains_any(
        &prompt,
        &[
            "how do i ",
            "how can i ",
            "how to ",
            "how should i ",
            "what should i ",
            "どうやって",
            "どうすれば",
            "どうしたら",
            "すればいいですか",
            "するには",
            "方法を",
            "方法は",
            "したほうがいい",
            "かどうか",
            "迷っています",
            "迷っている",
            "迷っていて",
            "悩んでいます",
            "悩んでいる",
            "検討しています",
            "検討している",
            "unsure whether",
            "not sure whether",
            "wondering whether",
            "considering whether",
            "not sure",
            "unsure",
            "uncertain",
            "undecided",
        ],
    );
    let asks_for_advice = english_advice_request(&prompt)
        || contains_any(
            &prompt,
            &[
                "アドバイスしてください",
                "アドバイスください",
                "アドバイスをください",
                "助言してください",
                "助言ください",
                "助言をください",
                "アドバイスをお願いします",
                "アドバイスをもらえますか",
                "アドバイスをいただけますか",
                "アドバイスいただけますか",
                "アドバイスお願いします",
                "助言をお願いします",
                "ご意見をください",
                "相談してください",
                "相談に乗って",
                "相談したい",
                "相談に乗ってください",
                "相談してもいいですか",
                "意見を聞かせて",
                "どう思いますか",
                "どう思う？",
                "any advice",
                "what do you think",
                "could you share your thoughts",
            ],
        );
    let asks_for_edit = contains_any(
        &prompt,
        &[
            "追加して",
            "追加してください",
            "追加したい",
            "加えて",
            "作って",
            "作成して",
            "作成してください",
            "制作して",
            "制作してください",
            "変更して",
            "変更してください",
            "調整して",
            "調整してください",
            "調整したい",
            "整えて",
            "整えてください",
            "整えたい",
            "バランスを取って",
            "バランスを整えて",
            "バランスを調整して",
            "下げて",
            "上げて",
            "削除して",
            "消して",
            "移動して",
            "並べ替えて",
            "編集して",
            "生成して",
            "組んで",
            "入れて",
            "配置して",
            "配置してください",
            "提案して",
            "please add",
            "add a ",
            "add the ",
            "create ",
            "change ",
            "modify ",
            "adjust ",
            "set the ",
            "lower ",
            "raise ",
            "remove ",
            "delete ",
            "move ",
            "arrange ",
            "compose ",
            "generate ",
            "insert ",
            "place ",
        ],
    ) || english_mix_imperative(&prompt)
        || has_explicit_edit_clause(&prompt);
    let conditional_existing_project_guard = contains_any(
        &prompt,
        &[
            "既存曲なら変更しない",
            "既存の曲なら変更しない",
            "既存曲の場合は変更しない",
            "if this is an existing song, do not change",
            "if the project already has a song, do not change",
        ],
    );
    let has_explicit_edit_clause = has_explicit_edit_clause(&prompt);
    let asks_for_edit = asks_for_edit
        && (!(prompt.contains('?') || prompt.contains('？')) || has_explicit_edit_clause);
    let explicitly_forbids_edit = !conditional_existing_project_guard
        && contains_any(
            &prompt,
            &[
                "編集はしない",
                "編集はせず",
                "編集しないで",
                "変更はしない",
                "変更せず",
                "変更しないで",
                "do not edit",
                "don't edit",
                "without editing",
                "do not change",
                "don't change",
                "without changing",
                "no edits",
            ],
        );
    let project_reference = contains_any(
        &prompt,
        &[
            "このプロジェクト",
            "現在のプロジェクト",
            "この曲",
            "現在の曲",
            "楽曲",
            "トラック",
            "クリップ",
            "テンポ",
            "bpm",
            "アレンジ",
            "ミックス",
            "選択中",
            "選択した",
            "エフェクト",
            "音源",
            "全体",
            "timeline",
            "project",
            "current song",
            "this song",
            "track",
            "clip",
            "tempo",
            "arrangement",
            "mix",
            "selected",
            "plugin",
            "effect",
            "gain",
            "volume",
            "pan",
            "mute",
            "solo",
            "fader",
            "ゲイン",
            "音量",
            "パン",
            "ミュート",
            "ソロ",
            "フェーダー",
        ],
    );
    let mixer_parameter = contains_any(
        &prompt,
        &[
            "gain",
            "volume",
            "pan",
            "mute",
            "solo",
            "fader",
            "ゲイン",
            "音量",
            "パン",
            "ミュート",
            "ソロ",
            "フェーダー",
        ],
    );
    let explicit_mixer_edit = mixer_parameter
        && contains_any(
            &prompt,
            &["db", "にして", "にする", "に設定", "を設定", "set to"],
        );
    let asks_for_edit = asks_for_edit || explicit_mixer_edit;
    let explicit_current_project_reference = contains_any(
        &prompt,
        &[
            "このプロジェクト",
            "現在のプロジェクト",
            "この曲",
            "現在の曲",
            "このトラック",
            "このクリップ",
            "選択中",
            "選択した",
            "this project",
            "current project",
            "this song",
            "current song",
            "this mix",
            "this track",
            "this clip",
            "selected",
        ],
    );

    if ((is_instructional_question || asks_for_advice) && !has_explicit_edit_clause)
        && !explicit_current_project_reference
    {
        return Some(RoutePlan {
            mode: ResponseMode::AnswerOnly,
            project_summary: false,
            selection_detail: false,
            timeline_structure: false,
            plugin_catalog: false,
            action_catalog: false,
            command_schema: false,
            source: RouteSource::Deterministic,
            reason: "general_how_to_question".to_owned(),
            confidence: None,
        });
    }

    if asks_for_edit
        && (!is_instructional_question || has_explicit_edit_clause)
        && (!asks_for_advice || has_explicit_edit_clause)
        && !explicitly_forbids_edit
    {
        let plan = if has_project {
            RoutePlan {
                mode: ResponseMode::ProposeProjectEdit,
                project_summary: true,
                selection_detail: has_track_selection || has_clip_selection,
                timeline_structure: contains_any(
                    &prompt,
                    &[
                        "全体",
                        "すべてのトラック",
                        "アレンジ",
                        "構成",
                        "arrangement",
                        "all tracks",
                        "whole song",
                    ],
                ),
                plugin_catalog: contains_any(
                    &prompt,
                    &[
                        "エフェクト",
                        "プラグイン",
                        "音源",
                        "シンセ",
                        "楽器",
                        "リバーブ",
                        "コンプ",
                        "effect",
                        "plugin",
                        "instrument",
                        "synth",
                        "reverb",
                        "compressor",
                        "delay",
                        "eq",
                    ],
                ),
                action_catalog: true,
                command_schema: true,
                source: RouteSource::Deterministic,
                reason: "explicit_edit_request".to_owned(),
                confidence: None,
            }
        } else {
            RoutePlan {
                mode: ResponseMode::AskClarifyingQuestion,
                project_summary: false,
                selection_detail: false,
                timeline_structure: false,
                plugin_catalog: false,
                action_catalog: false,
                command_schema: false,
                source: RouteSource::Deterministic,
                reason: "no_active_project".to_owned(),
                confidence: None,
            }
        };
        return Some(plan.normalize());
    }

    if project_reference {
        return Some(RoutePlan {
            mode: ResponseMode::AnswerWithProjectContext,
            project_summary: true,
            selection_detail: has_track_selection || has_clip_selection,
            timeline_structure: contains_any(
                &prompt,
                &[
                    "全体",
                    "すべて",
                    "構成",
                    "アレンジ",
                    "all tracks",
                    "whole song",
                    "arrangement",
                    "timeline",
                ],
            ),
            plugin_catalog: false,
            action_catalog: false,
            command_schema: false,
            source: RouteSource::Deterministic,
            reason: "explicit_project_reference".to_owned(),
            confidence: None,
        });
    }

    None
}

fn contains_any(text: &str, terms: &[&str]) -> bool {
    terms.iter().any(|term| text.contains(term))
}

pub(crate) fn normalize_english_apostrophes(text: &str) -> String {
    text.replace(['’', '‘'], "'")
}

fn has_explicit_edit_clause(text: &str) -> bool {
    const EDIT_MARKERS: &[&str] = &[
        "追加して",
        "追加してください",
        "加えて",
        "作って",
        "作成して",
        "作成してください",
        "変更して",
        "変更してください",
        "調整して",
        "調整してください",
        "整えて",
        "整えてください",
        "バランスを取って",
        "バランスを整えて",
        "下げて",
        "上げて",
        "削除して",
        "消して",
        "移動して",
        "並べ替えて",
        "編集して",
        "生成して",
        "配置して",
        "please add",
        "add a ",
        "add the ",
        "create ",
        "change ",
        "modify ",
        "adjust ",
        "set the ",
        "lower ",
        "raise ",
        "remove ",
        "delete ",
        "move ",
        "arrange ",
        "compose ",
        "generate ",
        "insert ",
        "place ",
        "apply ",
    ];
    const DESIRE_MARKERS: &[&str] = &[
        "したい",
        "たいです",
        "たいのですが",
        "したく",
        "i want to ",
        "i'd like to ",
        "i would like to ",
        "i hope to ",
    ];
    const INSTRUCTIONAL_MARKERS: &[&str] = &[
        "how do i ",
        "how can i ",
        "how to ",
        "how should i ",
        "what should i ",
        "どうやって",
        "どうすれば",
        "どうしたら",
        "すればいいですか",
        "するには",
        "方法を",
        "方法は",
        "したほうがいい",
    ];

    split_request_clauses(text).into_iter().any(|clause| {
        let is_question = clause.ends_with(['?', '？']);
        let clause = clause.trim_end_matches(['.', ';', '?', '!', '。', '；', '？', '！']);
        let normalized = clause.trim().to_lowercase();
        let advice_clause = english_advice_request(&normalized)
            || contains_any(
                clause,
                &["アドバイス", "助言", "相談", "どう思う", "意見をください"],
            ) && contains_any(
                clause,
                &[
                    "ください",
                    "お願いします",
                    "してください",
                    "乗って",
                    "したい",
                    "もらえますか",
                    "いただけますか",
                ],
            );
        (!is_question
            && contains_any(clause, EDIT_MARKERS)
            && !contains_any(clause, DESIRE_MARKERS)
            && !contains_any(clause, INSTRUCTIONAL_MARKERS)
            && !contains_any(clause, &["いいか", "かどうか"])
            && !advice_clause
            && (has_anchored_english_edit(&normalized)
                || contains_any(
                    clause,
                    &[
                        "追加して",
                        "追加してください",
                        "加えて",
                        "作って",
                        "作成して",
                        "作成してください",
                        "変更して",
                        "変更してください",
                        "調整して",
                        "調整してください",
                        "整えて",
                        "整えてください",
                        "バランスを取って",
                        "バランスを整えて",
                        "下げて",
                        "上げて",
                        "削除して",
                        "消して",
                        "移動して",
                        "並べ替えて",
                        "編集して",
                        "生成して",
                        "配置して",
                    ],
                )))
            || (!is_question && english_mix_imperative(clause))
    })
}

pub(crate) fn split_request_clauses(text: &str) -> Vec<String> {
    let mut clauses = Vec::new();
    for sentence in text.split_inclusive(['.', ';', '?', '!', '。', '；', '？', '！']) {
        let question = sentence.ends_with(['?', '？']);
        let sentence = sentence.trim_end_matches(['.', ';', '?', '!', '。', '；', '？', '！']);
        let mut parts = sentence
            .split([',', '，', '、'])
            .flat_map(|part| part.split(" and then "))
            .flat_map(|part| part.split(" and "))
            .flat_map(|part| part.split(" then "))
            .flat_map(|part| {
                part.split("その後")
                    .flat_map(|part| part.split("それから"))
                    .flat_map(|part| part.split("そして"))
            })
            .map(str::to_owned)
            .collect::<Vec<_>>();
        if question {
            let last_is_advice = parts.last().is_some_and(|last| {
                let last = last
                    .trim()
                    .strip_prefix("then ")
                    .unwrap_or(last.trim())
                    .trim();
                (english_advice_request(last)
                    || (contains_any(last, &["アドバイス", "助言", "feedback", "advice"])
                        && contains_any(last, &["ください", "お願いします", "offer", "give"])))
                    && !contains_any(last, &["whether", "should i", "いいか", "かどうか"])
            });
            if last_is_advice {
                if let Some(last) = parts.last_mut() {
                    last.push('?');
                }
            } else {
                for part in &mut parts {
                    part.push('?');
                }
            }
        }
        clauses.extend(parts);
    }
    clauses
}

fn has_anchored_english_edit(clause: &str) -> bool {
    const ENGLISH_EDIT_VERBS: &[&str] = &[
        "please add ",
        "add a ",
        "add the ",
        "create ",
        "change ",
        "modify ",
        "adjust ",
        "set the ",
        "lower ",
        "raise ",
        "remove ",
        "delete ",
        "move ",
        "arrange ",
        "compose ",
        "generate ",
        "insert ",
        "place ",
        "apply ",
    ];
    let clause = clause.trim();
    let clause = clause.strip_prefix("then ").unwrap_or(clause).trim();
    ENGLISH_EDIT_VERBS
        .iter()
        .any(|verb| clause.starts_with(verb))
}

fn english_advice_request(text: &str) -> bool {
    const REQUEST_VERBS: &[&str] = &["give", "offer", "provide", "share", "advise", "recommend"];
    const ADVICE_WORDS: &[&str] = &[
        "advice",
        "feedback",
        "guidance",
        "recommendation",
        "recommendations",
        "thoughts",
    ];
    const REQUEST_FRAMES: &[&[&str]] = &[
        &["could", "you"],
        &["can", "you"],
        &["would", "you"],
        &["will", "you"],
        &["what", "would", "you"],
        &["what", "do", "you"],
        &["please"],
    ];

    text.split(['.', ';', '?', '!', '\n']).any(|clause| {
        let words: Vec<_> = clause
            .split_whitespace()
            .map(|word| word.trim_matches(|ch: char| !ch.is_ascii_alphanumeric() && ch != '\''))
            .collect();
        const DESIRE_FRAMES: &[&[&str]] = &[
            &["i", "would", "like"],
            &["i'd", "like"],
            &["i", "want"],
            &["i", "need"],
            &["i", "could", "use"],
            &["could", "use"],
        ];
        let noun_framed_desire = words.iter().enumerate().any(|(start, _)| {
            DESIRE_FRAMES.iter().any(|frame| {
                let end = start + frame.len();
                words.get(start..end) == Some(*frame)
                    && words
                        .iter()
                        .skip(end)
                        .copied()
                        .take(6)
                        .skip_while(|word| {
                            matches!(
                                *word,
                                "some" | "a" | "an" | "the" | "any" | "your" | "good" | "helpful"
                            )
                        })
                        .take(1)
                        .any(|word| ADVICE_WORDS.contains(&word))
            })
        });
        if noun_framed_desire {
            return true;
        }
        words.iter().enumerate().any(|(verb_index, verb)| {
            if !REQUEST_VERBS.contains(verb) {
                return false;
            }
            let framed = REQUEST_FRAMES.iter().any(|frame| {
                verb_index >= frame.len() && &words[verb_index - frame.len()..verb_index] == *frame
            });
            let imperative = verb_index == 0;
            let verb = *verb;
            if (verb == "advise" || verb == "recommend") && (framed || imperative) {
                return true;
            }
            let object = words
                .iter()
                .skip(verb_index + 1)
                .any(|word| ADVICE_WORDS.contains(word));
            (framed || imperative) && object
        })
    })
}

fn english_mix_imperative(prompt: &str) -> bool {
    let prompt = prompt.trim();
    let prompt = prompt
        .strip_prefix("please ")
        .unwrap_or(prompt)
        .trim_start();
    [
        "mix the tracks",
        "mix this song",
        "mix the song",
        "mix this track",
        "mix the track",
    ]
    .iter()
    .any(|verb_phrase| {
        prompt.strip_prefix(verb_phrase).is_some_and(|rest| {
            let rest = rest.trim().trim_matches(['.', ',', '!']).trim();
            if rest.is_empty() || matches!(rest, "please" | "now" | "together" | "please now") {
                return true;
            }
            mix_suffix_is_request(rest)
        })
    })
}

fn mix_suffix_is_request(suffix: &str) -> bool {
    let words: Vec<_> = suffix
        .split_whitespace()
        .map(|word| word.trim_matches(|ch: char| !ch.is_alphanumeric() && ch != '\''))
        .collect();
    let has_conditional = words
        .iter()
        .any(|word| matches!(*word, "if" | "when" | "unless" | "whenever"));
    !suffix
        .chars()
        .any(|ch| matches!(ch, '?' | '？' | ';' | '；' | '!' | '！'))
        && (has_conditional
            || !words
                .iter()
                .any(|word| matches!(*word, "should" | "would" | "could" | "can" | "will")))
        && !words.iter().any(|word| {
            matches!(
                *word,
                "is" | "are"
                    | "means"
                    | "mean"
                    | "was"
                    | "were"
                    | "does"
                    | "do"
                    | "did"
                    | "has"
                    | "have"
                    | "sounds"
                    | "works"
                    | "refers"
                    | "explains"
                    | "don't"
                    | "dont"
                    | "not"
                    | "without"
            )
        })
}

pub(crate) fn strip_quoted_spans(text: &str) -> String {
    let mut output = String::with_capacity(text.len());
    let mut closing = None;
    let mut previous = None;
    let chars: Vec<_> = text.chars().collect();
    for (index, ch) in chars.iter().copied().enumerate() {
        if let Some(end) = closing {
            let apostrophe_in_word = matches!(end, '\'' | '’')
                && previous.is_some_and(char::is_alphanumeric)
                && chars
                    .get(index + 1)
                    .is_some_and(|next| next.is_alphanumeric());
            if ch == end && !apostrophe_in_word {
                closing = None;
                output.push(' ');
            }
            previous = Some(ch);
            continue;
        }
        let next = chars.get(index + 1).copied();
        let single_quote = ch == '\''
            && !previous.is_some_and(char::is_alphanumeric)
            && next.is_some_and(char::is_alphanumeric);
        let end = match ch {
            '"' | '`' => Some(ch),
            '“' => Some('”'),
            '‘' => Some('’'),
            '「' => Some('」'),
            '『' => Some('』'),
            '\'' if single_quote => Some('\''),
            _ => None,
        };
        if let Some(end) = end {
            closing = Some(end);
            output.push(' ');
        } else {
            output.push(ch);
        }
        previous = Some(ch);
    }
    output
}

fn fallback_for(
    has_project: bool,
    has_track_selection: bool,
    has_clip_selection: bool,
) -> RoutePlan {
    if !has_project {
        return RoutePlan {
            mode: ResponseMode::AnswerOnly,
            project_summary: false,
            selection_detail: false,
            timeline_structure: false,
            plugin_catalog: false,
            action_catalog: false,
            command_schema: false,
            source: RouteSource::Fallback,
            reason: "fallback_no_project".to_owned(),
            confidence: None,
        };
    }
    RoutePlan {
        selection_detail: has_track_selection || has_clip_selection,
        reason: "fallback_project_context".to_owned(),
        ..RoutePlan::conservative()
    }
}

#[derive(Deserialize)]
struct JevResponse {
    answers: std::collections::HashMap<String, JevAnswer>,
}

#[derive(Deserialize)]
struct JevAnswer {
    choice: Option<ResponseMode>,
    confidence: Option<f64>,
    noul: Option<f64>,
}

async fn route_with_jev(
    prompt: &str,
    has_project: bool,
    has_track_selection: bool,
    has_clip_selection: bool,
    config: JevConfig<'_>,
    timeout: Duration,
) -> Result<RoutePlan, String> {
    validate_jev_endpoint(config.endpoint)?;
    let state = serde_json::json!({
        "user_prompt": prompt,
        "has_project": has_project,
        "has_selected_track": has_track_selection,
        "has_selected_clip": has_clip_selection,
    });
    let questions = serde_json::json!({
        "mode": {
            "type": "choice",
            "instructions": "Which response behavior best satisfies `user_prompt`? Choose editing only when the user asks to change the DAW project, not when they ask how or why.",
            "criteria": {
                "answer_only": "General conversation or a question answerable without current project state.",
                "answer_with_project_context": "A question whose answer depends on the current project, track, clip, arrangement, or available sound tools, but does not request a change.",
                "propose_project_edit": "The user asks to create, modify, remove, arrange, mix, or otherwise change the DAW project.",
                "ask_clarifying_question": "The request cannot be answered or safely proposed without asking for missing intent or scope."
            }
        },
        "project_summary": { "type": "noul", "instructions": "Does answering `user_prompt` require the current project's tempo, sample rate, track count, or selected IDs?" },
        "selection_detail": { "type": "noul", "instructions": "Does answering `user_prompt` require details of the currently selected track or clip?" },
        "timeline_structure": { "type": "noul", "instructions": "Does answering `user_prompt` require the full track and clip arrangement?" },
        "plugin_catalog": { "type": "noul", "instructions": "Does answering `user_prompt` require the available plug-in or instrument catalog?" },
        "action_catalog": { "type": "noul", "instructions": "Does satisfying `user_prompt` require knowing which project-edit actions Float DAW supports?" },
        "command_schema": { "type": "noul", "instructions": "Does `user_prompt` request an actual project edit that should be returned as a validated command proposal?" }
    });
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(timeout)
        .build()
        .map_err(|error| format!("Failed to build Jev client: {error}"))?;
    let response = client
        .post(config.endpoint)
        .bearer_auth(config.secret.as_str())
        .json(&serde_json::json!({ "model": config.model, "state": state, "questions": questions }))
        .send()
        .await
        .map_err(|error| format!("Jev routing request failed: {error}"))?;
    if !response.status().is_success() {
        return Err(format!("Jev routing returned HTTP {}", response.status()));
    }
    let response: JevResponse = response
        .json()
        .await
        .map_err(|_| "Jev routing returned an invalid response".to_owned())?;
    plan_from_jev_answers(&response.answers)
}

fn validate_jev_endpoint(endpoint: &str) -> Result<(), String> {
    crate::ai_provider::validate_endpoint(endpoint, true, false, false)?;
    let url = reqwest::Url::parse(endpoint).map_err(|_| "Invalid Jev endpoint".to_owned())?;
    if url.host_str() != Some(OFFICIAL_JEV_HOST)
        || url.port_or_known_default() != Some(443)
        || url.path() != OFFICIAL_JEV_PATH
        || url.query().is_some()
    {
        return Err(
            "Jev credentials may only be sent to the official TypeSafe endpoint".to_owned(),
        );
    }
    Ok(())
}

/// Selects a child production Skill using the full workflow document and prompt.
/// Callers must gate this on the user's explicit Jev cloud consent.
pub(crate) async fn select_production_skill(
    prompt: &str,
    root_skill: &str,
    skill_documents: &[serde_json::Value],
    endpoint: &str,
    model: &str,
    secret: &RedactedSecret,
    timeout: Duration,
) -> Result<Option<String>, String> {
    validate_jev_endpoint(endpoint)?;
    let candidates: Vec<_> = skill_documents
        .iter()
        .filter(|skill| {
            skill
                .pointer("/summary/id")
                .and_then(serde_json::Value::as_str)
                != Some("production")
        })
        .collect();
    if candidates.is_empty() {
        return Ok(None);
    }
    let state = serde_json::json!({
        "user_request": prompt,
        "production_skill": root_skill,
        "available_skills": candidates,
    });
    if serde_json::to_vec(&state).map_or(true, |bytes| bytes.len() > 120_000) {
        return Err("Production skill routing context exceeded its size limit".into());
    }
    let questions = serde_json::json!({
        "skill_id": {
            "type": "choice",
            "instructions": "Choose the most relevant next skill according to the full production workflow and user request. Return an empty string when no child skill is needed yet.",
            "criteria": candidates.iter().map(|skill| {
                let id = skill.pointer("/summary/id").and_then(serde_json::Value::as_str).unwrap_or("");
                let description = skill.pointer("/summary/description").and_then(serde_json::Value::as_str).unwrap_or("");
                (id.to_owned(), description.to_owned())
            }).collect::<std::collections::HashMap<_, _>>()
        }
    });
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(timeout.min(Duration::from_secs(8)))
        .build()
        .map_err(|error| format!("Failed to build Jev client: {error}"))?;
    let response = client
        .post(endpoint)
        .bearer_auth(secret.as_str())
        .json(&serde_json::json!({"model": model, "state": state, "questions": questions}))
        .send()
        .await
        .map_err(|error| format!("Jev skill routing request failed: {error}"))?;
    if !response.status().is_success() {
        return Err(format!(
            "Jev skill routing returned HTTP {}",
            response.status()
        ));
    }
    #[derive(Deserialize)]
    struct SkillAnswer {
        choice: Option<String>,
        confidence: Option<f64>,
    }
    #[derive(Deserialize)]
    struct SkillResponse {
        answers: std::collections::HashMap<String, SkillAnswer>,
    }
    let response: SkillResponse = response
        .json()
        .await
        .map_err(|_| "Jev skill routing returned an invalid response".to_owned())?;
    let answer = response
        .answers
        .get("skill_id")
        .ok_or("Jev response omitted skill_id")?;
    if answer.confidence.unwrap_or(0.0) < MIN_ROUTE_CONFIDENCE {
        return Err("Jev skill routing confidence was too low".into());
    }
    let Some(id) = answer.choice.as_deref() else {
        return Ok(None);
    };
    if id.is_empty() {
        return Ok(None);
    }
    if candidates.iter().any(|skill| {
        skill
            .pointer("/summary/id")
            .and_then(serde_json::Value::as_str)
            == Some(id)
    }) {
        Ok(Some(id.to_owned()))
    } else {
        Err("Jev selected a skill outside the supplied registry".into())
    }
}

fn plan_from_jev_answers(
    answers: &std::collections::HashMap<String, JevAnswer>,
) -> Result<RoutePlan, String> {
    let mode = answers.get("mode").ok_or("Jev response omitted mode")?;
    if mode.confidence.unwrap_or(0.0) < MIN_ROUTE_CONFIDENCE {
        return Err("Jev routing confidence was too low".to_owned());
    }
    let enabled = |id: &str| {
        answers
            .get(id)
            .and_then(|answer| answer.noul)
            .unwrap_or(0.0)
            >= NOUL_THRESHOLD
    };
    Ok(RoutePlan {
        mode: mode.choice.ok_or("Jev mode answer was invalid")?,
        project_summary: enabled("project_summary"),
        selection_detail: enabled("selection_detail"),
        timeline_structure: enabled("timeline_structure"),
        plugin_catalog: enabled("plugin_catalog"),
        action_catalog: enabled("action_catalog"),
        command_schema: enabled("command_schema"),
        source: RouteSource::Jev,
        reason: "jev_classified_ambiguous_request".to_owned(),
        confidence: mode.confidence,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proposal_routes_force_required_capabilities() {
        let plan = RoutePlan {
            mode: ResponseMode::ProposeProjectEdit,
            project_summary: false,
            selection_detail: false,
            timeline_structure: false,
            plugin_catalog: false,
            action_catalog: false,
            command_schema: false,
            source: RouteSource::Deterministic,
            reason: "test".to_owned(),
            confidence: None,
        }
        .normalize();
        assert!(plan.project_summary);
        assert!(plan.selection_detail);
        assert!(plan.action_catalog);
        assert!(plan.command_schema);
        assert!(plan.allows_proposal());
    }

    #[test]
    fn clear_project_question_uses_context_without_a_model_router() {
        let plan = deterministic_route(
            "このプロジェクトのテンポとトラック数は？",
            true,
            false,
            false,
        )
        .unwrap();
        assert_eq!(plan.mode, ResponseMode::AnswerWithProjectContext);
        assert!(plan.project_summary);
        assert!(!plan.command_schema);
        assert_eq!(plan.source, RouteSource::Deterministic);
        assert_eq!(plan.reason, "explicit_project_reference");
    }

    #[test]
    fn deterministic_project_routing_is_table_driven() {
        let cases = [
            (
                "このプロジェクトのテンポとトラック数は？",
                true,
                ResponseMode::AnswerWithProjectContext,
            ),
            (
                "What's the current song tempo?",
                true,
                ResponseMode::AnswerWithProjectContext,
            ),
            (
                "現在の曲にリバーブを追加してください",
                true,
                ResponseMode::ProposeProjectEdit,
            ),
            (
                "この曲のミックスを調整したい",
                true,
                ResponseMode::ProposeProjectEdit,
            ),
            (
                "選択中のトラックの音量バランスを整えてください",
                true,
                ResponseMode::ProposeProjectEdit,
            ),
            (
                "この曲のミックスを調整する方法を教えてください",
                true,
                ResponseMode::AnswerWithProjectContext,
            ),
            (
                "How can I adjust this song's mix?",
                true,
                ResponseMode::AnswerWithProjectContext,
            ),
            (
                "How should I improve this song? Then apply your changes.",
                true,
                ResponseMode::ProposeProjectEdit,
            ),
            (
                "この曲をどうすればいいですか？その後、この曲の音量を下げてください。",
                true,
                ResponseMode::ProposeProjectEdit,
            ),
            (
                "この曲のミックスを調整したいのですが、どうすればいいですか？",
                true,
                ResponseMode::AnswerWithProjectContext,
            ),
            (
                "この曲のミックスを調整したいので、アドバイスしてください。",
                true,
                ResponseMode::AnswerWithProjectContext,
            ),
            (
                "Adjust this song's mix. Give me feedback after the change.",
                true,
                ResponseMode::ProposeProjectEdit,
            ),
            (
                "Adjust this song's mix, then give me feedback?",
                true,
                ResponseMode::ProposeProjectEdit,
            ),
            (
                "Lower Bass, then give me feedback.",
                true,
                ResponseMode::ProposeProjectEdit,
            ),
            (
                "Lower Bass and then give me feedback.",
                true,
                ResponseMode::ProposeProjectEdit,
            ),
            (
                "Lower Bass, could you advise me whether I should?",
                true,
                ResponseMode::AnswerOnly,
            ),
            (
                "Could you advise me whether I should lower Bass in this song?",
                true,
                ResponseMode::AnswerWithProjectContext,
            ),
            (
                "Mix this song, if possible?",
                true,
                ResponseMode::AnswerWithProjectContext,
            ),
            (
                "Can you add a bass track, adjust the kick, and export?",
                true,
                ResponseMode::AnswerWithProjectContext,
            ),
            (
                "Give me advice before I lower Bass in this song.",
                true,
                ResponseMode::AnswerWithProjectContext,
            ),
            (
                "Please advise me whether to lower Bass in this song.",
                true,
                ResponseMode::AnswerWithProjectContext,
            ),
            (
                "この曲の音量を下げていいかアドバイスをください。",
                true,
                ResponseMode::AnswerWithProjectContext,
            ),
            (
                "How should I improve this song? Then lower Bass by 2 dB.",
                true,
                ResponseMode::ProposeProjectEdit,
            ),
            (
                "調整方法を教えてください。その後、音量を下げてください。",
                true,
                ResponseMode::ProposeProjectEdit,
            ),
            (
                "この曲のミックスを調整してください。変更後にアドバイスをください。",
                true,
                ResponseMode::ProposeProjectEdit,
            ),
            (
                "この曲のミックスを調整してください、変更後にアドバイスをください。",
                true,
                ResponseMode::ProposeProjectEdit,
            ),
            (
                "この曲をミックスしたいです。助言をください。",
                true,
                ResponseMode::AnswerWithProjectContext,
            ),
            (
                "この曲のミックスを調整したいのですが、どう思いますか？",
                true,
                ResponseMode::AnswerWithProjectContext,
            ),
            (
                "この曲のミックスを調整したいかどうか迷っています",
                true,
                ResponseMode::AnswerWithProjectContext,
            ),
            (
                "I want to adjust this song's mix, but I'm not sure.",
                true,
                ResponseMode::AnswerWithProjectContext,
            ),
            (
                "この曲のミックスを調整したいかどうか迷っています。その後、Bassを2 dB下げてください。",
                true,
                ResponseMode::ProposeProjectEdit,
            ),
            (
                "I want to adjust this song's mix, but I'm not sure. Then lower Bass by 2 dB.",
                true,
                ResponseMode::ProposeProjectEdit,
            ),
            (
                "この曲をミックスしたいので、相談に乗ってください。",
                true,
                ResponseMode::AnswerWithProjectContext,
            ),
            (
                "この曲のミックスを調整したいです。アドバイスください。",
                true,
                ResponseMode::AnswerWithProjectContext,
            ),
            (
                "I want to adjust this song's mix. Could you advise?",
                true,
                ResponseMode::AnswerWithProjectContext,
            ),
            (
                "I want to mix this song; any advice?",
                true,
                ResponseMode::AnswerWithProjectContext,
            ),
            (
                "I want to adjust this song's mix; could you offer some advice?",
                true,
                ResponseMode::AnswerWithProjectContext,
            ),
            (
                "I want to adjust this song's mix; could you provide detailed feedback?",
                true,
                ResponseMode::AnswerWithProjectContext,
            ),
            (
                "I want to adjust this song's mix; please share some guidance.",
                true,
                ResponseMode::AnswerWithProjectContext,
            ),
            (
                "I'd like some advice before I lower Bass in this song.",
                true,
                ResponseMode::AnswerWithProjectContext,
            ),
            (
                "For this mix I'd like some advice before I lower Bass.",
                true,
                ResponseMode::AnswerWithProjectContext,
            ),
            (
                "I would like helpful guidance before I adjust this song's mix.",
                true,
                ResponseMode::AnswerWithProjectContext,
            ),
            (
                "I want to adjust this song's mix, following the advice in my notes.",
                true,
                ResponseMode::ProposeProjectEdit,
            ),
            (
                "Mix this song following the advice in my notes.",
                true,
                ResponseMode::ProposeProjectEdit,
            ),
            (
                "この曲のミックスを調整したいです。参考記事のアドバイスを踏まえて進めてください。",
                true,
                ResponseMode::ProposeProjectEdit,
            ),
            (
                "この曲のミックスを調整したいので、どうすればよいか教えてください。",
                true,
                ResponseMode::AnswerWithProjectContext,
            ),
            ("Mix the tracks", true, ResponseMode::ProposeProjectEdit),
            ("Mix this song", true, ResponseMode::ProposeProjectEdit),
            (
                "Please mix this song.",
                true,
                ResponseMode::ProposeProjectEdit,
            ),
            (
                "Mix this song for streaming",
                true,
                ResponseMode::ProposeProjectEdit,
            ),
            (
                "Mix the tracks with more vocal clarity",
                true,
                ResponseMode::ProposeProjectEdit,
            ),
            (
                "Mix the tracks with more space around the lead vocal",
                true,
                ResponseMode::ProposeProjectEdit,
            ),
            (
                "Mix the tracks with clear vocals and warm bass",
                true,
                ResponseMode::ProposeProjectEdit,
            ),
            (
                "Mix this song for streaming and radio",
                true,
                ResponseMode::ProposeProjectEdit,
            ),
            (
                "Mix this song if possible",
                true,
                ResponseMode::ProposeProjectEdit,
            ),
            (
                "Mix the tracks when you can",
                true,
                ResponseMode::ProposeProjectEdit,
            ),
            (
                "Mix this song with Vocal/日本語 reference",
                true,
                ResponseMode::ProposeProjectEdit,
            ),
            (
                "Mix this song with the singer's reference",
                true,
                ResponseMode::ProposeProjectEdit,
            ),
            (
                "Mix this song for streaming at -14 LUFS",
                true,
                ResponseMode::ProposeProjectEdit,
            ),
            (
                "Mix this song to -14 LUFS",
                true,
                ResponseMode::ProposeProjectEdit,
            ),
            (
                "Mix the tracks at -14 LUFS",
                true,
                ResponseMode::ProposeProjectEdit,
            ),
            (
                "Mix the tracks using parallel compression",
                true,
                ResponseMode::ProposeProjectEdit,
            ),
            (
                "Mix the tracks with vocal clarity",
                true,
                ResponseMode::ProposeProjectEdit,
            ),
            (
                "Mix this song for streaming?",
                true,
                ResponseMode::AnswerWithProjectContext,
            ),
            (
                "Mix this song, but don’t change anything.",
                true,
                ResponseMode::AnswerWithProjectContext,
            ),
            (
                "Mix this song; ‘don’t change anything’ is an example phrase.",
                true,
                ResponseMode::ProposeProjectEdit,
            ),
            (
                "Mix this song for streaming？",
                true,
                ResponseMode::AnswerWithProjectContext,
            ),
            (
                "Mix this song if possible?",
                true,
                ResponseMode::AnswerWithProjectContext,
            ),
            (
                "Mix this song for streaming is a common request.",
                true,
                ResponseMode::AnswerWithProjectContext,
            ),
            (
                "Mix the tracks with more vocal clarity means emphasizing the vocal.",
                true,
                ResponseMode::AnswerWithProjectContext,
            ),
            (
                "Mix the tracks with more vocal clarity sounds better.",
                true,
                ResponseMode::AnswerWithProjectContext,
            ),
            (
                "Mix this song for streaming, but don't change anything.",
                true,
                ResponseMode::AnswerWithProjectContext,
            ),
            (
                "Mix this song for streaming and do not change anything.",
                true,
                ResponseMode::AnswerWithProjectContext,
            ),
            (
                "How should I mix this song?",
                true,
                ResponseMode::AnswerWithProjectContext,
            ),
            (
                "Mix the tracks is a phrase from a tutorial; what does it mean?",
                true,
                ResponseMode::AnswerWithProjectContext,
            ),
            (
                "Don't mix the tracks; explain their balance.",
                true,
                ResponseMode::AnswerWithProjectContext,
            ),
            (
                "How do I balance the selected track?",
                true,
                ResponseMode::AnswerWithProjectContext,
            ),
            (
                "Why should I mix the tracks this way?",
                true,
                ResponseMode::AnswerWithProjectContext,
            ),
            (
                "Don't mix the tracks; explain their balance.",
                true,
                ResponseMode::AnswerWithProjectContext,
            ),
            (
                "この曲のミックスを調整して。編集はしないで、結果を説明してください。",
                true,
                ResponseMode::AnswerWithProjectContext,
            ),
            (
                "Add a bass track",
                false,
                ResponseMode::AskClarifyingQuestion,
            ),
            ("How do I add a bass track?", true, ResponseMode::AnswerOnly),
            (
                "このプロジェクトにどうやってリバーブを追加しますか？",
                true,
                ResponseMode::AnswerWithProjectContext,
            ),
            (
                "現在のプロジェクトを分析して改善優先順位を提案してください。編集はせず、実在する情報だけを根拠に答えてください。",
                true,
                ResponseMode::AnswerWithProjectContext,
            ),
            (
                "Review this project and suggest priorities without editing it.",
                true,
                ResponseMode::AnswerWithProjectContext,
            ),
            (
                "空のプロジェクトなら16小節の曲を制作してください。既存曲なら変更しないでください。",
                true,
                ResponseMode::ProposeProjectEdit,
            ),
        ];

        for (prompt, has_project, expected_mode) in cases {
            let route = deterministic_route(prompt, has_project, false, false)
                .unwrap_or_else(|| panic!("expected deterministic route for prompt: {prompt}"));
            assert_eq!(route.mode, expected_mode, "prompt: {prompt}");
            if expected_mode != ResponseMode::ProposeProjectEdit {
                assert!(!route.command_schema, "prompt: {prompt}");
            }
        }
    }

    #[test]
    fn jev_choice_confidence_and_context_probabilities_are_distinct() {
        let cases = [(0.44, false), (0.45, true), (0.90, true)];
        for (confidence, accepted) in cases {
            let answers = std::collections::HashMap::from([
                (
                    "mode".to_owned(),
                    JevAnswer {
                        choice: Some(ResponseMode::AnswerWithProjectContext),
                        confidence: Some(confidence),
                        noul: None,
                    },
                ),
                (
                    "project_summary".to_owned(),
                    JevAnswer {
                        choice: None,
                        confidence: None,
                        noul: Some(0.72),
                    },
                ),
                (
                    "selection_detail".to_owned(),
                    JevAnswer {
                        choice: None,
                        confidence: None,
                        noul: Some(0.49),
                    },
                ),
            ]);
            let result = plan_from_jev_answers(&answers);
            assert_eq!(result.is_ok(), accepted, "confidence: {confidence}");
            if let Ok(route) = result {
                assert_eq!(route.confidence, Some(confidence));
                assert!(route.project_summary);
                assert!(!route.selection_detail);
            }
        }
    }

    #[test]
    fn clear_edit_request_gets_proposal_capabilities_without_router_call() {
        let plan =
            deterministic_route("現在の曲にReverbを追加してください", true, false, false).unwrap();
        assert_eq!(plan.mode, ResponseMode::ProposeProjectEdit);
        assert!(plan.command_schema);
        assert!(plan.action_catalog);
        assert!(plan.plugin_catalog);
        assert_eq!(plan.reason, "explicit_edit_request");
    }

    #[test]
    fn quoted_edit_language_does_not_become_an_edit_request() {
        assert_eq!(strip_quoted_spans("‘don’t show me the plan’"), "  ");
        assert_eq!(
            normalize_english_apostrophes("don’t change"),
            "don't change"
        );
        assert!(
            deterministic_route(
                "『ミックスを調整したい』という依頼の意味を説明してください",
                true,
                false,
                false
            )
            .is_none()
        );
        assert!(
            deterministic_route(
                "'mix the tracks' is a phrase from a tutorial; what does it mean?",
                true,
                false,
                false
            )
            .is_none()
        );
        assert!(
            deterministic_route(
                "‘Mix this song’ is a phrase from a tutorial; what does it mean?",
                true,
                false,
                false
            )
            .is_none()
        );
        assert!(
            deterministic_route(
                "This song uses ‘mix the tracks’ as a lyric; explain the phrase.",
                true,
                false,
                false
            )
            .unwrap()
            .mode
                != ResponseMode::ProposeProjectEdit
        );
    }

    #[test]
    fn edit_request_without_a_project_asks_for_one() {
        let plan = deterministic_route("Add a bass track", false, false, false).unwrap();
        assert_eq!(plan.mode, ResponseMode::AskClarifyingQuestion);
        assert!(!plan.command_schema);
        assert_eq!(plan.reason, "no_active_project");
    }

    #[test]
    fn ambiguous_requests_fall_back_to_project_context_not_generation_router() {
        let plan = fallback_for(true, false, false);
        assert_eq!(plan.mode, ResponseMode::AnswerWithProjectContext);
        assert!(plan.project_summary);
        assert!(!plan.command_schema);
        assert_eq!(plan.source, RouteSource::Fallback);
        assert_eq!(plan.reason, "fallback_project_context");
    }

    #[test]
    fn answer_only_routes_never_load_project_or_edit_capabilities() {
        let plan = RoutePlan {
            mode: ResponseMode::AnswerOnly,
            project_summary: true,
            selection_detail: true,
            timeline_structure: true,
            plugin_catalog: true,
            action_catalog: true,
            command_schema: true,
            source: RouteSource::Deterministic,
            reason: "test".to_owned(),
            confidence: None,
        }
        .normalize();
        assert_eq!(
            plan,
            RoutePlan {
                mode: ResponseMode::AnswerOnly,
                project_summary: false,
                selection_detail: false,
                timeline_structure: false,
                plugin_catalog: false,
                action_catalog: false,
                command_schema: false,
                source: RouteSource::Deterministic,
                reason: "test".to_owned(),
                confidence: None,
            }
        );
    }

    #[test]
    fn jev_credentials_are_restricted_to_the_official_endpoint() {
        assert!(validate_jev_endpoint("https://api.typesafe.ai/v1/systemone").is_ok());
        assert!(validate_jev_endpoint("https://example.com/v1/systemone").is_err());
        assert!(validate_jev_endpoint("https://api.typesafe.ai.evil.test/v1/systemone").is_err());
        assert!(validate_jev_endpoint("https://api.typesafe.ai/v1/systemone?redirect=1").is_err());
    }
}
