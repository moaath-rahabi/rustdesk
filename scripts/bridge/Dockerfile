FROM docker.io/library/ubuntu:22.04@sha256:b000e69a50ff940390233025e7a337fb8469b509e2334fa4d018ac30f3e18cdb

ENV CI=true FLUTTER_SUPPRESS_ANALYTICS=true DEBIAN_FRONTEND=noninteractive
ENV PATH="/root/.cargo/bin:/opt/flutter/bin:${PATH}"
ENV CARGO_NET_GIT_FETCH_WITH_CLI=true CARGO_BUILD_JOBS=4

RUN apt-get update && apt-get install -y --no-install-recommends \
    ca-certificates clang cmake curl gcc git g++ libclang-dev libgtk-3-dev llvm-dev \
    nasm ninja-build pkg-config unzip wget xz-utils zip

RUN curl --fail --silent --show-error --location https://sh.rustup.rs --output /tmp/rustup.sh && \
    sh /tmp/rustup.sh -y --no-modify-path --profile minimal --default-toolchain 1.75.0 --component rustfmt

RUN cargo install cargo-expand --version 1.0.95 --locked && \
    cargo install flutter_rust_bridge_codegen --version 1.80.1 --features uuid --locked

RUN git clone --depth 1 --branch 3.22.3 https://github.com/flutter/flutter.git /opt/flutter && \
    test "$(git -C /opt/flutter rev-parse HEAD)" = b0850beeb25f6d5b10426284f506557f66181b36 && \
    flutter --version

COPY generate.sh /opt/bridge/generate.sh
ENTRYPOINT ["/bin/bash", "/opt/bridge/generate.sh"]
