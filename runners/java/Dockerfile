FROM gcc:14-bookworm AS meter
COPY meter.c /meter.c
RUN gcc -O2 -static -o /meter /meter.c

FROM eclipse-temurin:21-jdk-alpine

# Install bash and jq for JSON generation
RUN apk add --no-cache bash jq

COPY --from=meter /meter /usr/local/bin/cjr-meter
COPY java/runner.sh /runner.sh
RUN chmod 0555 /runner.sh

USER 65534:65534

ENTRYPOINT ["/runner.sh"]
