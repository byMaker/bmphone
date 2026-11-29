FROM rust:1-bookworm

RUN apt-get update \
    && apt-get install -y --no-install-recommends \
        pkg-config \
        libopus-dev \
        libasound2-dev \
        libdbus-1-dev \
        libwayland-dev \
        libxkbcommon-dev \
        libx11-dev \
        libxcursor-dev \
        libxi-dev \
        libxrandr-dev \
        libgl1-mesa-dev \
        libegl1-mesa-dev \
        libfontconfig1-dev \
        pulseaudio-utils \
        alsa-utils \
        file \
        libarchive-tools \
        rpm \
        zstd \
    && rm -rf /var/lib/apt/lists/* \
    && rustup component add rustfmt clippy \
    && mkdir -p /cargo /workspace \
    && chown -R 1000:1000 /cargo /workspace /usr/local/cargo

ENV CARGO_HOME=/cargo

WORKDIR /workspace
