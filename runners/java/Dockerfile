FROM eclipse-temurin:21-jdk-alpine

# Install bash and jq for JSON generation
RUN apk add --no-cache bash jq

COPY runner.sh /runner.sh
RUN chmod 0555 /runner.sh

USER 65534:65534

ENTRYPOINT ["/runner.sh"]
