# Third-party code

`src/gemma/` is derived from [embeddinggemma-2-candle](https://github.com/mofumail/embeddinggemma-2-candle)
at commit `04f7b7c` (2026-10-12), licensed MIT OR Apache-2.0.

Float DAW changes:

- Removed the Hugging Face hub loader; the model is loaded only from a local directory.
- Weights are read instead of memory mapped, and unused towers are dropped before loading.
- Module paths moved under `crate::gemma`.
