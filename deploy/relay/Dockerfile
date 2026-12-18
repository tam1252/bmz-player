# bms-battle の公開中継サーバー (relay --public) だけを、Linux 向けにビルドして動かす。
# リポジトリのルートで:  docker build -f deploy/relay/Dockerfile -t bms-battle-relay .
FROM rust:1-bookworm AS build
WORKDIR /src
# ワークスペースの Cargo.lock を使うため、crates 全体を置く（bms-battle だけをビルドする）。
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
RUN cargo build --release --locked -p bms-battle

FROM debian:bookworm-slim
RUN useradd --system --create-home --home-dir /home/relay relay \
 && mkdir -p /data && chown relay /data
COPY --from=build /src/target/release/bms-battle /usr/local/bin/bms-battle
USER relay
VOLUME ["/data"]
EXPOSE 8080
# 合言葉（32文字以上）を BMZ_BATTLE_ADMIN_TOKEN で渡したときだけ /admin が有効になる。
ENTRYPOINT ["bms-battle", "relay", "--public", "--bind", "0.0.0.0:8080", "--data-dir", "/data"]
