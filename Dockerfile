# Кинопоиск для Plex: поставщик метаданных фильмов и сериалов. Сборка: docker build -t kp-provider:dev .
FROM rust:1.100-bookworm AS build
WORKDIR /src
# зависимости отдельным слоем: пока Cargo.toml и Cargo.lock те же, пересобирается только сам код
# (свой OpenSSL собирается тут же: ему нужны perl и make, они уже есть в образе rust)
COPY Cargo.toml Cargo.lock ./
RUN mkdir src \
    && echo "" > src/lib.rs \
    && echo "fn main() {}" > src/main.rs \
    && cargo build --release --locked \
    ; rm -rf src
# модель поиска лиц вшивается в программу при сборке (include_bytes!)
COPY assets assets
COPY src src
# touch: заглушки были новее настоящих файлов по времени — без него cargo счёл бы сборку свежей
RUN touch src/lib.rs src/main.rs \
    && cargo build --release --locked

FROM debian:bookworm-slim
LABEL project=kp-provider \
    org.opencontainers.image.title="kinopoisk-plex-agent" \
    org.opencontainers.image.description="Поставщик метаданных Plex (фильмы и сериалы) на данных Кинопоиска" \
    org.opencontainers.image.source="https://github.com/MrJosu/kinopoisk-plex-agent" \
    org.opencontainers.image.licenses="MIT"
# tzdata — чтобы часовой пояс из TZ (Unraid передаёт его сам) работал: время в журнале — местное.
# TZ здесь не задаётся: без него — UTC. noninteractive — чтобы установка tzdata не спрашивала пояс.
RUN apt-get update \
    && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends ca-certificates curl tzdata \
    && rm -rf /var/lib/apt/lists/*
COPY --from=build /src/target/release/kp-provider /usr/local/bin/kp-provider
# лицензия вшитой модели поиска лиц (BSD 2-Clause требует её и при распространении программы)
COPY --from=build /src/assets/LICENSE-SeetaFace.txt /usr/share/doc/kinopoisk-plex-agent/LICENSE-SeetaFace.txt
ENV KP_DATA=/config KP_PORT=8485
EXPOSE 8485
# папка данных принадлежит пользователю 99:100 — иначе на пустом томе или без bind mount писать некому
RUN mkdir /config && chown 99:100 /config
VOLUME /config
USER 99:100
# /healthz открыт без ключа и отвечает 200, пока сервис жив
HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 \
    CMD curl -fsS -o /dev/null "http://127.0.0.1:${KP_PORT}/healthz" || exit 1
ENTRYPOINT ["kp-provider"]
