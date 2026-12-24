FROM rust:1-slim-bookworm AS build
WORKDIR /app
COPY Cargo.toml Cargo.lock ./
COPY src ./src
COPY static ./static
RUN cargo build --release --locked

FROM debian:bookworm-slim
COPY --from=build /app/target/release/planned-chordlib /usr/local/bin/chordbook
ENV SONGS_DIR=/songs LISTEN_ADDR=0.0.0.0:8080
VOLUME ["/songs"]
EXPOSE 8080
ENTRYPOINT ["/usr/local/bin/chordbook"]
