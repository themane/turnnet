# TurnNet peer image for the Docker harness (Decisions TEST-010, plan P-6).
# Holds the host-built `turnnet-peer` and the official `iroh-relay` (M17)
# binaries, plus the network tools the harness uses (iptables for the NAT
# routers, openssl for the relay's test certificate).
# Ubuntu 24.04 matches the dev machine's glibc, so the binaries built on the
# host run unchanged. Built by `tn_build_peer` in lib.sh.
FROM ubuntu:24.04
RUN apt-get update && apt-get install -y --no-install-recommends iproute2 iputils-ping iptables openssl \
    && rm -rf /var/lib/apt/lists/*
COPY turnnet-peer iroh-relay /usr/local/bin/
CMD ["sleep", "infinity"]
