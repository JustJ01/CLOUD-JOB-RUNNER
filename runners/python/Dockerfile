FROM python:3.12-slim-bookworm

# Install jq for JSON generation
RUN apt-get update && apt-get install -y jq && rm -rf /var/lib/apt/lists/*

COPY runner.sh /runner.sh
RUN chmod 0555 /runner.sh

USER 65534:65534

ENTRYPOINT ["/runner.sh"]
