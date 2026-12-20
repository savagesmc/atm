# syntax=docker/dockerfile:1

FROM ubuntu:24.04

RUN apt-get update && \
    DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
      ca-certificates \
      git \
      openssh-server \
      procps \
      python3 \
      tmux && \
    rm -rf /var/lib/apt/lists/* && \
    mkdir -p /run/sshd

# Create non-root testuser with an unlocked account (key-only SSH auth).
RUN useradd -m -u 1050 -s /bin/bash testuser && \
    usermod -p '*' testuser

RUN printf '%s\n' \
    'Port 22' \
    'PermitRootLogin no' \
    'PasswordAuthentication no' \
    'KbdInteractiveAuthentication no' \
    'PubkeyAuthentication yes' \
    'UsePAM no' \
    'AllowUsers testuser' \
    'AcceptEnv LANG LC_*' \
    > /etc/ssh/sshd_config.d/99-atm-e2e.conf

COPY e2e/sim/agent_sim.py /opt/atm-sim/agent_sim.py
COPY e2e/sim/install_shims.sh /opt/atm-sim/install_shims.sh
COPY e2e/docker/remote_supervisor.py /usr/local/bin/remote_supervisor.py

RUN chmod +x /opt/atm-sim/agent_sim.py /opt/atm-sim/install_shims.sh /usr/local/bin/remote_supervisor.py && \
    /opt/atm-sim/install_shims.sh /usr/local/bin /opt/atm-sim/agent_sim.py

EXPOSE 22 2222

HEALTHCHECK --interval=2s --timeout=2s --start-period=2s --retries=20 \
  CMD python3 -c "import os, socket; assert os.path.isfile('/home/testuser/.ssh/authorized_keys'); s = socket.create_connection(('127.0.0.1', 22), 1); s.close()"

CMD ["python3", "/usr/local/bin/remote_supervisor.py"]
