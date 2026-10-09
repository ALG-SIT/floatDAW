# Linux CI における capture fixture の終了順序

PR #20 の CI run 37093136422 では、engine の lib テストが 80 passed、23 failed になった。最初の失敗は `authoritative_capture_persists_blob_and_reload_does_not_apply_stale_overrides` の sandbox 作成で、`mlock` が `Cannot allocate memory (os error 12)` を返した。

このテストは、2 つの sandbox を持つ保存元の runtime と editor 参照を保持したまま、同じ 2 つの sandbox を持つ再読み込みの graph を構築していた。各共有メモリは約 2.2 MiB で、4 個を同時にロックすると、Linux ランナーの 8 MiB の制限を超える。

panic すると、保存元の runtime の明示的な shutdown が飛ばされる。すると basedrop で保留された graph が、後続のテストの失敗を引き起こす。この仕組みは、既存の終了順序の報告と同じ回収条件を持つ。

## 修正

再読み込みの前に editor 参照を解放し、保存元の service を shutdown するように修正した。元の 2 つの sandbox への Weak 参照が、どちらも失効したことを assert してから、再読み込みと state blob の一致の検証を続ける。製品コード、メモリーのロック、上限、assert の緩和は行っていない。

CI では、Clippy の直後に engine の lib テストを実行する。これにより、同種の失敗を workspace 全体のテストのビルド前に検出する。ランナーの `ulimit -l` はログに表示するが、変更はしない。フルの workspace テストは維持する。

## 検証の範囲

Windows ローカルでの対象テスト、engine 全体、fmt と Clippy の結果と、修正後の Linux CI の結果は、PR #20 の検証欄を参照。この PC には WSL が導入されていないため、ローカルで Linux の実行はできない。
