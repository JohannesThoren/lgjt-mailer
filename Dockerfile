# Copyright (c) 2026 Johannes Thorén. All rights reserved.
# Licensed under the LGJT License v1.1. See LICENSE in the project root.
FROM rust:1-slim AS build
RUN apt-get update && apt-get install -y --no-install-recommends gcc libc6-dev cmake make
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src ./src
COPY static ./static
RUN cargo build --release --locked

FROM debian:stable-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/* && useradd -r -u 10001 mailer && mkdir /data && chown mailer /data
COPY --from=build /src/target/release/lgjt-mailer /usr/local/bin/
COPY LICENSE /usr/share/doc/lgjt-mailer/LICENSE
USER mailer
ENV BIND=0.0.0.0:8080 DATABASE_PATH=/data/mailer.db
EXPOSE 8080
CMD ["lgjt-mailer"]
