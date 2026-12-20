# Placeholder peer image for the Docker multi-process harness (Decisions TEST-010).
# It holds only network tools. From the first Phase 2 step, a TurnNet peer
# binary replaces it (set TN_IMAGE); the harness scripts stay the same.
FROM alpine:3.21
RUN apk add --no-cache iproute2 iputils-ping
CMD ["sleep", "infinity"]
