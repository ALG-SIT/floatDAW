# 統合監査の開発検証報告

## 対象

IME候補操作、テンポ入力、書き出し前検証と16言語の表示、保存バックアップの適格性と上書き防止、MIDIクロックおよび録音workerを修正した。

## 検証結果

- macOS、製品コードの候補 `d2babcb`: workspaceのfmt、warningをエラーとするClippy、テストが成功（2,625件成功、71件ignore）。Miriのshared cell gateは1件成功。
- frontendの別途統合検証: Vitest 1,337件、Nodeテスト24件、production build、mocked Chromium UI 160件成功。ネイティブ環境を代替しない。
- Windows、候補 `a84a0b4`: persist 78件、engine録音24件と8件、desktop 15件と11件、3対象のstrict Clippyとdesktopテストのno-runが成功。`d2babcb`との差分はテスト1ファイルのみであり、Windowsで後者の実行を主張しない。

## 制約・未解決

- 音声テストで `SplitOutOfBounds` を一度観測し、再実行は成功した。原因未確定であり解消扱いにしない。
- OSのIME、native WebView、オーディオ／MIDI実機、インストール済みアプリの確認は未実施。mockedブラウザは実バックエンドや実ファイル書き出しを検証しない。
- CIと最新headのCopilotレビューは別途PR上で確認する。ローカル検証は後から追加した報告書コミットのSHAで実行したものではない。
