# Linux runner image for the heavy CI lanes (see docs/ci_cost_policy.md).
# Each container serves one job (--ephemeral) and is discarded afterwards.
FROM ghcr.io/actions/actions-runner:latest

USER root
RUN apt-get update \
 && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
      build-essential pkg-config ca-certificates curl git unzip xz-utils jq \
      libwebkit2gtk-4.1-dev libasound2-dev libxdo-dev libssl-dev \
      libayatana-appindicator3-dev librsvg2-dev \
 && rm -rf /var/lib/apt/lists/*

USER runner
ENV PATH=/home/runner/.cargo/bin:$PATH
# gemm-f16 (via candle) emits half-precision instructions; the aarch64 Linux
# baseline lacks FEAT_FP16, but every Apple silicon host provides it.
ENV CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_RUSTFLAGS="-C target-feature=+fp16"
# Docker Desktop's VM has ~8 GiB; 16 parallel test-binary links get OOM-killed
# (ld signal 9). Four jobs matches the hosted runner's vCPU count.
ENV CARGO_BUILD_JOBS=4
RUN curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal \
      --default-toolchain stable --component clippy,rustfmt
