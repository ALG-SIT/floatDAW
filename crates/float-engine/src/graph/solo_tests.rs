//! リターンバスのSoloと、直接Solo・グループ・Muteの優先順位。
//!
//! 各送り元は定数を鳴らす。A=1、B=4、C=16、グループ内のM1=2、M2=8。
//! 音量が足し算で読めるので、どの経路が生きているかを出力値から判定できる。
use super::*;
use float_core::{
    AudioClipContent, Clip, ClipFades, ClipId, Db, MediaAsset, MediaStorageMode, MixerState,
    ProjectId, ProjectMeta, SendRoute, Track, TrackMixState, TrackOutputGroup,
};

const FRAMES: usize = 64;

fn tid(n: u128) -> TrackId {
    TrackId::from_uuid(uuid::Uuid::from_u128(0xe0_0000 + n))
}
fn mid(n: u128) -> MediaId {
    MediaId::from_uuid(uuid::Uuid::from_u128(0xe0_1000 + n))
}

const A: u128 = 1;
const B: u128 = 2;
const C: u128 = 3;
const M1: u128 = 4;
const M2: u128 = 5;
const R1: u128 = 10;
const R2: u128 = 11;
const G: u128 = 12;
const MASTER: u128 = 20;

fn level(id: u128) -> f32 {
    match id {
        A => 1.0,
        B => 4.0,
        C => 16.0,
        M1 => 2.0,
        M2 => 8.0,
        _ => 0.0,
    }
}

fn source(id: u128) -> Track {
    let clip = Clip::new(
        ClipId::from_uuid(uuid::Uuid::from_u128(0xe0_2000 + id)),
        ClipPlacement::Absolute {
            start: SampleTime::ZERO,
        },
        ClipExtent::samples(FRAMES as i64).unwrap(),
        ClipContent::Audio(
            AudioClipContent::new(mid(id), SampleTime::ZERO, FRAMES as i64, StretchMode::None)
                .unwrap(),
        ),
        ClipFades::default(),
        Db::UNITY,
    )
    .unwrap();
    Track::from_parts(
        tid(id),
        TrackKind::Audio,
        format!("source {id}"),
        vec![clip],
        vec![],
        vec![],
        TrackMixState::default(),
    )
}

fn bus(id: u128) -> Track {
    Track::new(tid(id), TrackKind::Bus, format!("bus {id}"))
}

fn send(source: u128, destination: u128, pre_fader: bool) -> SendRoute {
    SendRoute {
        source: tid(source),
        destination: tid(destination),
        gain: Db::UNITY,
        enabled: true,
        pre_fader,
        source_output: None,
        destination_input: None,
    }
}

/// A/B/C が R1 へ、A が R2 へセンドする。B は Pre、ほかは Post。
fn returns_rig() -> (Project, PlaybackMedia) {
    rig(
        vec![source(A), source(B), source(C), bus(R1), bus(R2)],
        vec![
            send(A, R1, false),
            send(B, R1, true),
            send(C, R1, false),
            send(A, R2, false),
        ],
        vec![],
    )
}

/// グループ G（M1, M2）と、M1 の Post センドを受ける R1。
fn group_rig() -> (Project, PlaybackMedia) {
    rig(
        vec![source(M1), source(M2), bus(G), bus(R1)],
        vec![send(M1, R1, false)],
        vec![TrackOutputGroup {
            bus: tid(G),
            members: vec![tid(M1), tid(M2)],
            collapsed: false,
        }],
    )
}

fn rig(
    tracks: Vec<Track>,
    sends: Vec<SendRoute>,
    groups: Vec<TrackOutputGroup>,
) -> (Project, PlaybackMedia) {
    let ids: Vec<u128> = tracks
        .iter()
        .filter(|track| track.kind() == TrackKind::Audio)
        .map(|track| track.id().as_uuid().as_u128() - 0xe0_0000)
        .collect();
    let project = Project::new(
        ProjectMeta::new(
            1,
            ProjectId::from_uuid(uuid::Uuid::from_u128(0xe0_9999)),
            48_000,
            TempoMap::constant(48_000, 120.0).unwrap(),
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap(),
        tracks,
        MixerState::with_sends(None, sends),
        ids.iter()
            .map(|id| {
                MediaAsset::new(
                    mid(*id),
                    None,
                    format!("media/{id}.wav"),
                    format!("solo-fixture-{id}"),
                    MediaStorageMode::ProxyOnlyRecovered,
                )
            })
            .collect(),
    )
    .unwrap()
    .with_track_groups(groups)
    .unwrap();
    let media = ids
        .iter()
        .map(|id| {
            (
                mid(*id),
                MediaBuffer::new(Arc::<[f32]>::from(vec![level(*id); FRAMES]), 1, 48_000).unwrap(),
            )
        })
        .collect::<PlaybackMedia>();
    (project, media)
}

fn with(project: &Project, edit: impl Fn(&mut Project)) -> Project {
    let mut next = project.clone();
    edit(&mut next);
    next
}

fn set(project: &mut Project, id: u128, solo: Option<bool>, mute: Option<bool>) {
    let track = project
        .tracks_mut()
        .iter_mut()
        .find(|track| track.id() == tid(id))
        .unwrap();
    if let Some(solo) = solo {
        track.set_solo(solo);
    }
    if let Some(mute) = mute {
        track.set_mute(mute);
    }
}

fn soloed(project: &Project, ids: &[u128]) -> Project {
    with(project, |project| {
        for id in ids {
            set(project, *id, Some(true), None);
        }
    })
}

fn block_level(output: &[f32]) -> f32 {
    let first = output[0];
    assert!(
        output.iter().all(|sample| *sample == first),
        "出力は全フレーム同じ値のはず: {output:?}"
    );
    first
}

/// 初回コンパイルの出力レベル。
fn compiled_level(project: &Project, media: &PlaybackMedia) -> f32 {
    let graph = GraphCompiler::new().compile(project, media, 1).unwrap();
    let mut output = [0.0_f32; FRAMES * 2];
    graph.render_offline_block(0, &mut output);
    block_level(&output)
}

/// 無Soloのグラフを作り、再生中の更新（update_parameters / update_mix_parameters）
/// だけで `project` の状態へ移した出力レベル。
fn updated_level(base: &Project, project: &Project, media: &PlaybackMedia, mix_only: bool) -> f32 {
    let graph = GraphCompiler::new().compile(base, media, 1).unwrap();
    let applied = if mix_only {
        graph.update_mix_parameters(project)
    } else {
        graph.update_parameters(project)
    };
    assert!(applied, "グラフ形状が同じなら再コンパイルなしで更新できる");
    let mut output = [0.0_f32; FRAMES * 2];
    graph.render_offline_block(0, &mut output);
    block_level(&output)
}

fn assert_level(
    project: &Project,
    media: &PlaybackMedia,
    base: &Project,
    expected: f32,
    why: &str,
) {
    assert_eq!(
        compiled_level(project, media),
        expected,
        "初回コンパイル: {why}"
    );
    for mix_only in [false, true] {
        assert_eq!(
            updated_level(base, project, media, mix_only),
            expected,
            "再生中の更新(mix_only={mix_only}): {why}"
        );
    }
}

#[test]
fn no_solo_plays_every_direct_output_and_every_send() {
    let (project, media) = returns_rig();
    // 直接 21、R1 = A+B+C = 21、R2 = A = 1。
    assert_level(&project, &media, &project, 43.0, "Soloなし");
}

#[test]
fn soloing_a_return_bus_plays_only_its_send_component() {
    let (base, media) = returns_rig();
    // Pre/Postどちらのセンドも生きる。A・B・Cの直接出力とR2は止まる。
    assert_level(
        &soloed(&base, &[R1]),
        &media,
        &base,
        21.0,
        "R1だけSolo: センド成分(A+B+C)だけ",
    );
    assert_level(
        &soloed(&base, &[R2]),
        &media,
        &base,
        1.0,
        "R2だけSolo: R2へのセンド(A)だけ",
    );
}

#[test]
fn multiple_return_solos_are_a_union() {
    let (base, media) = returns_rig();
    assert_level(&soloed(&base, &[R1, R2]), &media, &base, 22.0, "R1+R2");
}

#[test]
fn explicit_mute_beats_solo() {
    let (base, media) = returns_rig();
    // Soloしたバス自身をMute: バスの出力は止まり、ほかも止まったまま。
    let muted_return = with(&soloed(&base, &[R1]), |project| {
        set(project, R1, None, Some(true));
    });
    assert_level(
        &muted_return,
        &media,
        &base,
        0.0,
        "MuteしたリターンへのSoloは無音",
    );

    // 送り元A をMute: Post センドは止まる（Mute優先）。Bの Pre センドとCは生きる。
    let muted_source = with(&soloed(&base, &[R1]), |project| {
        set(project, A, None, Some(true));
    });
    assert_level(
        &muted_source,
        &media,
        &base,
        20.0,
        "AをMute: 送りの A 成分だけ消える",
    );

    // 送り元BをMute: Pre センドは Mute を越えて届く（従来どおり）。
    let muted_pre = with(&soloed(&base, &[R1]), |project| {
        set(project, B, None, Some(true));
    });
    assert_level(
        &muted_pre,
        &media,
        &base,
        21.0,
        "Preセンドは送り元のMuteを越える",
    );
}

#[test]
fn return_solo_with_a_direct_solo_keeps_both_and_silences_other_returns() {
    let (base, media) = returns_rig();
    // A の直接出力(1) + R2(A=1)。R1 はSoloでないので止まる。
    assert_level(&soloed(&base, &[A, R2]), &media, &base, 2.0, "A + R2");
    // A の直接出力(1) + R1(A+B+C=21)。B,C の直接出力は止まるが送りは R1 に届く。
    assert_level(&soloed(&base, &[A, R1]), &media, &base, 22.0, "A + R1");
}

#[test]
fn direct_solo_keeps_the_legacy_behavior() {
    let (base, media) = returns_rig();
    // Aの直接(1) + R1(A の Post 1 + B の Pre 4。Cの Post は止まる) + R2(A=1)。
    assert_level(&soloed(&base, &[A]), &media, &base, 7.0, "A直接Solo");
}

#[test]
fn return_solo_silences_group_buses_unless_a_member_is_soloed() {
    let (base, media) = group_rig();
    assert_level(
        &base,
        &media,
        &base,
        2.0 + 8.0 + 2.0,
        "Soloなし: G(M1+M2) + R1(M1)",
    );
    // R1 だけ: メンバーの直接出力とGは止まり、R1にはM1のPostセンドが届く。
    assert_level(&soloed(&base, &[R1]), &media, &base, 2.0, "R1だけSolo");
    // M1 + R1: M1 はG経由で鳴り、M2 はGへ届かない。
    assert_level(
        &soloed(&base, &[M1, R1]),
        &media,
        &base,
        2.0 + 2.0,
        "M1 + R1: M2 は止まる",
    );
    // Gだけ（直接Solo）: 従来どおり G(M1+M2) と、鳴っているM1のセンドを受けるR1。
    assert_level(
        &soloed(&base, &[G]),
        &media,
        &base,
        10.0 + 2.0,
        "Gだけ直接Solo",
    );
}

#[test]
fn return_solo_keeps_group_sends_alive() {
    // グループ G（M1, M2）自身が R1 へセンドする。メンバーのセンドはない。
    let (base, media) = rig(
        vec![source(M1), source(M2), bus(G), bus(R1)],
        vec![send(G, R1, false)],
        vec![TrackOutputGroup {
            bus: tid(G),
            members: vec![tid(M1), tid(M2)],
            collapsed: false,
        }],
    );
    assert_level(&base, &media, &base, 20.0, "Soloなし: G(10) + R1(10)");
    // R1 だけ: G のマスター出力は止まるが、G のセンドは R1 へ M1+M2 を届ける。
    assert_level(
        &soloed(&base, &[R1]),
        &media,
        &base,
        10.0,
        "R1だけSolo: Gのセンド成分(M1+M2)だけ",
    );
    // M1 + R1: G は M1 だけを受けて鳴り、そのセンドも M1 だけ。
    assert_level(
        &soloed(&base, &[M1, R1]),
        &media,
        &base,
        2.0 + 2.0,
        "M1 + R1: M2 は G へ届かない",
    );
    let solo_r1 = soloed(&base, &[R1]);
    // オフラインの準備（warmup・state reset）が使うコンパイル済みの到達判定も同じ。
    let graph = GraphCompiler::new().compile(&solo_r1, &media, 1).unwrap();
    for id in [M1, M2, G] {
        assert!(
            track_reaches_output(&solo_r1, solo_r1.track(tid(id)).unwrap()),
            "{id} は G のセンド経由で R1 に届く"
        );
        let index = graph
            .tracks
            .iter()
            .position(|track| track.id == tid(id))
            .unwrap();
        assert!(
            graph.track_reaches_master_target(index, None, graph.tracks.len()),
            "コンパイル済みでも {id} は G のセンド経由で R1 に届く"
        );
    }
}

#[test]
fn master_mute_still_silences_everything() {
    let (base, media) = returns_rig();
    let master = Track::new(tid(MASTER), TrackKind::Master, "master");
    let mut tracks = base.tracks().to_vec();
    tracks.push(master);
    let project = Project::new(
        base.meta().clone(),
        tracks,
        MixerState::with_sends(Some(tid(MASTER)), base.mixer().sends().to_vec()),
        base.pool().to_vec(),
    )
    .unwrap();
    let muted = with(&soloed(&project, &[R1]), |project| {
        set(project, MASTER, None, Some(true));
    });
    assert_eq!(compiled_level(&muted, &media), 0.0);
    assert_eq!(compiled_level(&soloed(&project, &[R1]), &media), 21.0);
}

#[test]
fn export_reachability_follows_the_return_solo() {
    let (base, _) = returns_rig();
    let solo_r1 = soloed(&base, &[R1]);
    let reaches = |project: &Project, id: u128| {
        track_reaches_output(project, project.track(tid(id)).unwrap())
    };
    // A/B/C はセンド経由でR1に届く。R2はSoloでないので止まる。
    for id in [A, B, C, R1] {
        assert!(reaches(&solo_r1, id), "{id} はR1経由で出力に届く");
    }
    assert!(!reaches(&solo_r1, R2), "SoloでないR2は届かない");
    // R1へセンドしない送り元は、直接出力が止まるので届かない。
    let (lonely, _) = rig(
        vec![source(A), source(B), bus(R1)],
        vec![send(A, R1, false)],
        vec![],
    );
    let lonely = soloed(&lonely, &[R1]);
    assert!(reaches(&lonely, A));
    assert!(
        !reaches(&lonely, B),
        "センドがないBは直接出力が止まり届かない"
    );
    // Muteした送り元のPostセンドは届かない。
    let muted = with(&solo_r1, |project| set(project, A, None, Some(true)));
    assert!(reaches(&muted, B));
    assert!(
        !track_reaches_output(&muted, muted.track(tid(A)).unwrap()),
        "AはPostセンドしかなくMuteされているので届かない"
    );
}

#[test]
fn bus_stems_ignore_the_user_solo_state() {
    // 書き出しのステムは `stem_render_project` がSoloを消してから描く。
    // バスのステムはそのバスの全入力を取り、ユーザーのSoloに左右されない。
    let (base, media) = returns_rig();
    let user_solo = soloed(&base, &[R2]);
    let (isolated, target) = crate::service::stem_render_project_for_tests(
        &user_solo,
        user_solo.track(tid(R1)).unwrap(),
    );
    assert_eq!(target, Some(tid(R1)));
    assert!(isolated.tracks().iter().all(|track| !track.solo()));
    let graph = GraphCompiler::new().compile(&isolated, &media, 1).unwrap();
    let index = graph.output_index_for_track(tid(R1)).unwrap();
    let mut output = [0.0_f32; FRAMES * 2];
    graph
        .render_offline_block_checked_with_target(0, &mut output, Some(index))
        .unwrap();
    assert_eq!(block_level(&output), 21.0);
}
