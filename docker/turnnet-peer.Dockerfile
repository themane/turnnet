# TurnNet peer image for the Docker harness (Decisions TEST-010, plan P-6).
# Holds the host-built `turnnet-peer` binary plus the network tools the
# harness uses. Ubuntu 24.04 matches the dev machine's glibc, so the binary
# built on the host runs unchanged. Built by `tn_build_peer` in lib.sh.
FROM ubuntu:24.04
RUN apt-get update && apt-get install -y --no-install-recommends iproute2 iputils-ping \
    && rm -rf /var/lib/apt/lists/*
COPY turnnet-peer /usr/local/bin/turnnet-peer
CMD ["sleep", "infinity"]
