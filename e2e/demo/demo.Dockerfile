# syntax=docker/dockerfile:1

FROM rust:1.88-bookworm AS builder
WORKDIR /build

COPY Cargo.toml Cargo.lock build.rs ./
RUN mkdir -p src && \
    printf 'pub fn _stub() {}\n' > src/lib.rs && \
    printf 'fn main() {}\n' > src/main.rs && \
    cargo build --release --locked && \
    rm -rf src

COPY src ./src
RUN touch src/lib.rs src/main.rs && \
    cargo build --release --locked

FROM debian:bookworm-slim AS runtime

RUN apt-get update && \
    apt-get install -y --no-install-recommends \
      ca-certificates \
      ffmpeg \
      fonts-dejavu-core \
      git \
      openssh-client \
      procps \
      python3 \
      python3-pip \
      python3-venv \
      tmux && \
    rm -rf /var/lib/apt/lists/*

RUN python3 -m venv /opt/demo-venv && \
    /opt/demo-venv/bin/pip install --no-cache-dir "pyte>=0.8.2,<1" "pillow>=10.0,<13"

RUN useradd -m -u 1050 -s /bin/bash testuser

COPY --from=builder /build/target/release/atm /usr/local/bin/atm
COPY e2e /workspace/e2e
RUN chmod +x /usr/local/bin/atm /workspace/e2e/sim/agent_sim.py /workspace/e2e/sim/install_shims.sh && \
    /workspace/e2e/sim/install_shims.sh /usr/local/bin /workspace/e2e/sim/agent_sim.py && \
    chown -R testuser:testuser /workspace

COPY e2e/docker/controller-entrypoint.sh /usr/local/bin/controller-entrypoint.sh
RUN chmod +x /usr/local/bin/controller-entrypoint.sh

USER testuser
WORKDIR /workspace
ENV PATH="/opt/demo-venv/bin:/usr/local/bin:/usr/bin:/bin"
ENV ATM_BIN="/usr/local/bin/atm"
ENV ATM_E2E_DOCKER="1"

ENTRYPOINT ["/usr/local/bin/controller-entrypoint.sh"]
CMD ["python3", "/workspace/e2e/demo/record_demo.py", "--docker-remotes", "--gif", "/output/demo.gif"]
