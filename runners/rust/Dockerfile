FROM gcc:14-bookworm AS meter
COPY meter.c /meter.c
RUN gcc -O2 -static -o /meter /meter.c

FROM rust:1.94-slim-bookworm

# Install jq for JSON generation
RUN apt-get update && apt-get install -y jq && rm -rf /var/lib/apt/lists/*

COPY --from=meter /meter /usr/local/bin/cjr-meter
COPY rust/runner.sh /runner.sh
RUN chmod 0555 /runner.sh

USER 65534:65534

ENTRYPOINT ["/runner.sh"]
