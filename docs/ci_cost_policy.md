# GitHub Actionsの実行費用と検証範囲

CIはmainへのpush、Pull Request、手動dispatchで起動する。Actions利用枠を抑えるため、定期実行（schedule）は置かない（2026-11-08決定）。Release workflowは`v*`タグと手動実行だけで起動する。

## Pull Requestの段階

Draft PRの作成、更新、再openでは、差分に応じた安価なpreflightだけを実行する。Frontend変更では`bun run build`と`bun run test`を実行し、Rust変更では`cargo fmt --all -- --check`を実行する。Draftのまま修正を続けても、Clippy、workspace tests、browser UI、backend acceptance、Miri、Python trainingは開始しない。

`ready_for_review`ではpayloadの`pull_request.draft`がfalseであることを確認して、選択した全レーンを実行する。ready状態のPR更新も同じ範囲を実行する。Draft PRはReadyにする前に全CIを通す必要はない。マージ前にはReady後の`CI gate`成功と、最新headに対するCodexレビューで新しい指摘がないことを確認する。GitHub Copilotのレビューは使わない。

## レーン選択

CIはPRのbase/headまたはmain pushのbefore/afterから、rename情報を含むGit差分を取得する。差分に応じて独立したレーンを選ぶ。

| 差分 | 選択レーン |
| --- | --- |
| `apps/desktop/src/`、Playwright UI | Frontend build/unit、mocked browser UI |
| Rust crate | Rust fmt/Clippy/workspace tests、backend acceptance、Miri |
| `training/`、`apps/ml-worker/` | Python training、Rust fmt/Clippy/workspace tests |
| 安全なMarkdownだけ | selectorとaggregate gate |
| CI、build、依存設定、未知のパス | 全レーン |

Frontend Playwrightは`apps/desktop/playwright/`のfixtureでIPCを模擬する。したがってFrontendだけの変更ではRustを再コンパイルしない。実バックエンドを使うlayout確認とheadless acceptanceはbackendレーンに置く。Rust fmtを先に通し、Clippyが成功した後でRust tests、backend、Miriを開始する。Frontend build/unitが成功した後にbrowser UIを開始する。Trainingレーンは先行するworkspace Rust testsの成功を要求し、Rust ONNX契約を維持する。

空差分、無効なcommit ID、差分取得エラー、rename、削除、未知パスは全レーンを選ぶ。安全なMarkdownは他の変更と混在しても除外し、残りの差分でレーンを選ぶ。Markdownだけの差分に限り検証レーンを省略する。Rust crateはcore、DSP、media、persist、pluginなどの依存関係を含めてMiriも実行する。workflowに`paths` filterは付けない。GitHubはfilterでworkflow全体をskipするとrequired checkをpendingのままにする。CI workflowは常にselectorとaggregate gateを作る。

## 重いLinuxレーンはself-hosted runnerで動かす

リポジトリはGitHub Freeの組織（ALG-SIT）にあり、private repositoryのhosted runner利用は月$12分の無料枠に限られる。上限額は$0なので、枠を使い切るとその月の残りはCIが動かない。2026-10は4日で枠を使い切り、2026-12も11日までに半分を使った（2026-12-11決定）。1回の全レーン実行は約77分で、そのうちRust workspace testsが約51分を占める。

Rust Clippy、Rust workspace tests、headless backend acceptance、mocked browser UIの4ジョブは、`runs-on: ${{ vars.CI_HEAVY_RUNNER || 'ubuntu-latest' }}`で実行先を選ぶ。repository variable `CI_HEAVY_RUNNER`にrunnerのlabel（`floataidaw-linux`）を設定するとself-hosted runnerで動き、変数を消すとhosted runnerへ戻る。runnerを止める間は変数を消す。消さないとジョブはrunnerを待ったまま進まない。selector、gate、Frontend、Rust fmt、Miri、Python trainingは短いのでhosted runnerに残す。

self-hosted runnerは`ci/self-hosted-runner/`のDockerイメージ（GitHub公式のactions-runnerにTauri/ALSAのsystem packageとRust stableを加えたもの）で動く。`ci/self-hosted-runner/runner_loop.sh`がジョブ1件ごとに`--ephemeral`のコンテナを作って登録し、終わったら捨てる。前のジョブの生成物やPRのコードは次のジョブへ残らない。登録にはrepository adminの`gh`ログインが要る。plugin sandboxのテストが`prlimit`でmemlockを256 MiBへ上げるので、コンテナは`--ulimit memlock=268435456:268435456`で起動し、rootから別ユーザーのshellの上限を変えるために`CAP_SYS_RESOURCE`を足す。

Docker Desktop上のLinuxはarm64で、hosted runnerはx86_64である。candle経由の`gemm-f16`は半精度命令を使い、aarch64 Linuxの既定のtarget featureでは`instruction requires: fullfp16`でコンパイルできない。イメージは`CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_RUSTFLAGS="-C target-feature=+fp16"`を設定する（Apple siliconはFEAT_FP16を持つ）。Docker DesktopのVMは約8 GiBで、GNU ldは`float-desktop`のtestバイナリのリンク中にOOMで落ちる（`ld terminated with signal 9`）。イメージはmoldでリンクし（`-C link-arg=-fuse-ld=mold`）、`CARGO_BUILD_JOBS=4`（hosted runnerのvCPU数）にする。CPUアーキテクチャに依存する差は、変数を消してhosted runnerで流せば確かめられる。

## macOSとWindowsはローカルで検証する

GitHub ActionsはLinuxだけを使う。macOS runnerは10倍、Windows runnerは2倍の分数で課金され、以前のplatform jobは全レーン実行の課金分数の約4割を占めていた。macOSとWindowsはローカル機で実行できるため、hosted runnerには戻さない。

macOS・Windows固有コード（`cfg(target_os)`、native editor、ACP起動、export manifest、VST3 degradeなど）またはRust crateを変更したPRは、マージ前に次を実行し、結果をPRに記載する。

```sh
scripts/local_platform_checks.sh --windows   # Macでcargo check、Windowsはssh先で固定テスト群
```

Windows側は対象commitをoriginからfetchし、専用のdetached worktreeで検証するため、commitをpushしてから実行する。詳細は`docs/windows_build.md`の「ローカルplatform検証（マージ前）」を参照する。過去のPR証拠に残る`platform`レーンは未知レーンとして拒否し、他の候補の探索は続ける。

## mainのPR検証再利用

main pushのselectorは選択レーンを算出し、PR成功run由来の検証証拠を最大20件調べる。証拠は成功したaggregate gateからだけversion付きJSON artifactとして保存し、tested checkoutのGit tree ID、policy fingerprint、laneと成功jobのmanifest、PR head SHA、repository、run ID、attempt、Draftでないことを記録する。mainは同一treeで、現在のpolicy fingerprintが一致し、mainで必要な全レーンを含む証拠だけを再利用する。

ArtifactはJSONとして読み、実行しない。再利用前にGitHub APIから完了済み成功のpull_request run、workflow path、同一repository、head SHA、run attempt、job conclusions、artifact所有runを確認する。head SHAのcommit treeがmain checkout treeと一致しない証拠は拒否する。API応答、候補数、job数、artifactサイズに上限を設ける。欠落、期限切れ、形式不正、古いCI、証拠不一致、API障害では選択レーンをmain上で実行する。手動dispatchは再利用せず、全レーンを実行する。手動実行は入力なしの全レーンescape hatchとする。

policy fingerprintはCI workflow、selector/gate/evidence script、CI契約テスト、`AGENTS.md`、本書を含む。これらを変更すると過去の証拠は一致しなくなる。main pushの再利用に依存しない全レーン再検証が必要な場合は、手動dispatchを使う。

GitHub Actionsでは、依存先jobが失敗またはskipすると後続jobもskipする。`CI gate`は`always()`で起動し、選択manifestに基づいて各required jobの実結果を照合する。必須jobのfailure、cancelled、skip、selector失敗はgateを失敗させる。未選択jobのskipだけを許容する。詳細は[ジョブの依存関係](https://docs.github.com/en/actions/how-tos/write-workflows/choose-what-workflows-do/use-jobs)と[required status checksのskip動作](https://docs.github.com/en/pull-requests/how-tos/merge-and-close-pull-requests/troubleshooting-required-status-checks)を参照する。

## テストとキャッシュ

CI selector、evidence、gate、workflow配線を変更した場合は次を実行する。

```sh
python3 -m unittest discover -s scripts -p 'test_ci*.py'
actionlint .github/workflows/ci.yml .github/workflows/release.yml
```

Rust cacheはmainだけが保存し、PRはmainのcacheを読む。rust-testは独立runner上でTauri/ALSAのsystem package、Python 3.12とtraining requirements、desktopのBun依存とfrontend buildを自ら用意してからworkspace testsを実行する。Bunとpipはlockfile/requirementsのdownload cacheを使う。Playwright Chromiumはdesktop lockfileごとに再利用し、PRでは保存しない。backendは実際のfloatctl/floatuiを使うlayout sweepのためにPlaywright Chromiumを用意し、mocked browser UIは別jobで継続する。Miriは`nightly-2026-06-11`に固定する。

main pushは古い実行をキャンセルする。最新treeの検証だけを残すためである。Backend acceptance artifactは7日、PR検証証拠は30日保持する。APIで候補20件以内に証拠がない場合もmain検証を実行するため、候補数や保持期限による取りこぼしは追加実行になる。

## Release cache

ReleaseのRust cacheは`v2-release`を使う。mainの手動実行でだけ保存し、タグでは復元だけを行う。初回、toolchain更新、依存変更、cache失効時にはcold buildが必要になる。cache作成だけを目的とする定期Release buildは行わない。
