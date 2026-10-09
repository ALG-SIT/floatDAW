# UIの構造と共通の操作モデル

タイムラインを主な編集画面にし、選択した対象の詳しい操作をインスペクタと下部ドックに表示する。初心者向けの表示と専門的な表示は、同じプロジェクトと編集操作を使う。

## 編集と履歴

`CommandBus`がプロジェクトの変更、revision、Undo/Redoを管理する。各編集は検証、dry-run、差分生成、権限確認を通して一括で反映する。UI、キーボード、MIDI、AI、MCP、macroは操作元を記録し、同じCommandを使う。

Action Registryは、操作を見つけるための定義を保持する。前提条件の表示は案内に使い、実行時の可否はCommandの検証とdry-runで決める。`Batch { label, commands }`とCommandのserializationを維持する。

`float-core`はAction ID、操作元、risk、scope、discoverability、precondition、操作の定義を持つ。公開した`CommandKind`ごとに一つの定義を置き、複数のCommandを使うUI操作にも安定したAction IDを付ける。

`ApplyContext`は操作元と任意のAction IDを保持する。既存のconstructorはhuman actorを`ui`、AI actorを`ai`にし、呼び出し元がより正確に分かる場合は明示する。履歴には操作元、Action ID、Undoのラベル、変更前後のrevision、actor、Command、構造化差分、timestamp、Undo snapshotを記録する。公開する操作結果にも同じcommitの内容を加え、既存のcommit viewを維持する。

## 編集候補の状態

Draftはbase revisionに結びつく。別の変更をcommitすると古い候補を`outdated`にし、再検証した新しい候補を作るまで採用を拒否する。候補だけのレンダーは、リアルタイム再生へグラフを公開しない。revision listenerと`drafts_changed`で表示を更新する。

Draftの状態は`pending`、`adopted`、`rejected`、`expired`に加え、`outdated`、`failed`、`cancelled`を持つ。実行の進捗は別の状態として扱う。

```text
queued → preparing → processing → preview_available → applying → applied
終了状態: failed / cancelled / outdated
```

候補は編集可能な手順、対象範囲、失敗理由、進捗を表示する。手順はCommandのindexに対応する。手順の除外、strengthの変更、retryは新しい候補を作って検証する。元のBatchをその場で書き換えず、cancelではcommitしない。制作APIと認証されたAgentの権限は[ADR-0109](../adr/0109-shared-production-skills-api.md)に従う。

## タイムラインと選択対象

構成マーカーを曲の区間として表示し、overviewには実際のクリップ範囲を示す。区間への移動は表示位置だけを変え、区間の追加は`add_marker`をCommandBusへ送る。空のプロジェクトに架空の区間を表示しない。テンポと拍子の共通変換から区間名と境界を計算し、同じ位置のマーカーも扱う。

ライブラリと支援パネルは必要なときに開き、タイムラインの幅を変えない。インスペクタは選択中のトラックとクリップを表示する。下部ドックにはクリップ、MIDI、ミキサー、Device Chainを置く。素材のプレビューには実際の波形peakと音符を使い、処理の操作は既存のCommandへ変換する。

下部ドックの初期高さは280 pxとし、タブを切り替えても変更した高さを保つ。見出しボタンまたはCmd/Ctrl+Jで折りたたむ。小さい画面でもタイムラインの領域を残す。Velocity、CC、Pitch Bendのレーンは初期状態で折りたたみ、個別のボタンから開く。

## ライブラリとインスペクタ

ライブラリは素材と追加操作、インスペクタは選択対象の編集を扱う。ライブラリのAdd、Project、Loopsには共通の検索を用意する。Projectには実際のトラックと最近プレビューしたファイルを表示する。実体のないFavorites、Recentのショートカットと重複するimport操作を置かない。

楽器catalogはportalの重ね表示を使い、ライブラリの寸法を変えない。ウィンドウのresizeで位置を調整し、Escape、外側へのfocus・pointer、anchorのscrollで閉じる。loop folderと用語の設定はアプリ設定に保存する。`LoopEntry`は索引した音声を表し、追加時は通常のmedia importと`MediaAsset`を使う。

トラックのgain/pan、クリップのgainはCommandBusへ送り、拒否された場合は確定した値へ戻す。Brightness、presence、width、spaceは内蔵effect parameterへBatchで変換し、詳しい操作と同じ値を編集する。音の特徴の操作は初期状態で折りたたみ、下部ドックへ詳しい操作を集約する。同じトラックのeffect変更とUndoでも表示を更新する。

## 配色とパラメータ操作

`theme.css`でsurface、text、line、accent、状態の色を管理し、canvasも同じCSS propertyを使う。ピアノの鍵盤と利用者が選んだトラックの色は、それぞれの意味を維持する。

gain/pan、effect、synth、clip gain、metronomeには、回転する表示と編集できる数値を使う。縦のdragとShiftによる細かい操作に対応し、wheelのscrollで値を変えない。操作を離したときに一つのCommandを送る。cancelは開始値へ戻し、確定したdraftがUndo後の値を隠さない。ミキサーのfaderは縦の形式を使い、ドックの高さに応じてfaderとmeterを伸ばす。

## トランスポートとダイアログ

Loopの切り替えと先頭へ戻る操作を常時表示する。Loop範囲がない場合はルーラーから設定する案内を表示する。seekはruntimeの応答に従い、録音中とplugin state取得中は無効にする。tempoはblurまたはEnterで検証して反映し、拒否時に戻す。

設定、template保存、export、コマンドパレットはfocusを内部に保ち、閉じると呼び出し元へ戻す。ダイアログ内でアプリ全体のshortcutを発火させない。パレットは矢印とEnterに対応する。

## キーボードと画面の動き

Transport、Add、track header、timeline、inspector、device chain、mixer、AIの候補と履歴をfocus可能な領域にする。Knobはsliderの意味を公開し、Arrow、Page、Home、Endに対応する。状態の変化はlive regionで通知する。

選択とtransportは即時に表示する。直接操作に慣性や跳ね返りを付けない。動きは0/120/160/220 msのtokenを使い、Reduced Motionでは移動を120 ms以下の透明度変化か即時切り替えにする。[フォーカスと画面の動き](focus-and-motion-contract.md)に従う。

## 受け入れ条件

1. `COMMAND_KINDS`の各項目に一つの操作定義がある。
2. UI、keyboard、AI、MCPの履歴が正しい操作元を持つ。
3. 操作結果に変更前後のsnapshot、変更対象、Undo名、警告を含める。
4. commit後の古い候補は`outdated`になり、そのままの採用を拒否する。
5. 手順の除外、retry、cancelで部分反映を残さない。
6. 空のプロジェクトから録音、import、loopで最初の音を作れる。
7. 簡略表示と詳細表示から同じeffect stateを往復して編集できる。
8. Core、tools、desktopのRustテスト、TypeScriptテスト、型検査、production buildが成功する。

## 検証資料

- [Song Mapの画面と操作](../reports/2026-09-13-song-map-interface.md)
- [画面比較](../reports/2026-09-13-song-map-visual-qa.md)
- [テーマとKnob](../reports/2026-09-13-theme-and-knob-audit.md)
- [ライブラリ・ドック・トランスポート](../reports/2026-10-03-workspace-ux.md)
