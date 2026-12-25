FROM gcc:14-bookworm AS meter
COPY meter.c /meter.c
RUN gcc -O2 -static -o /meter /meter.c

FROM debian:trixie-slim

RUN apt-get update && apt-get upgrade -y \
    && apt-get install -y --no-install-recommends g++ jq \
    && rm -rf /var/lib/apt/lists/*

COPY --from=meter /meter /usr/local/bin/cjr-meter
COPY local.sh /local.sh
RUN chmod 0555 /local.sh
USER 65534:65534
ENTRYPOINT ["/local.sh"]
