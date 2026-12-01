FROM ghcr.io/astral-sh/uv:0.12.19 AS uv

FROM rust:1.97.1-slim-bookworm AS build
ARG TARGETARCH
RUN test "$TARGETARCH" = arm64 || (echo "Build MiniMod for linux/arm64" >&2; exit 1)
RUN apt-get update \
    && apt-get install -y --no-install-recommends \
        ca-certificates curl file g++ git llvm python3 unzip zip \
    && rm -rf /var/lib/apt/lists/*
COPY --from=uv /uv /usr/local/bin/uv
ENV CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=cc \
    MINIMOD_MOONSHINE_NATIVE_BUILD=1 \
    UV_PYTHON_DOWNLOADS=never
WORKDIR /src
COPY rust/ rust/
COPY mod/ mod/
ARG FIRMWARE=1.4
ARG VARIANT=standard
WORKDIR /src/mod
RUN MINIMOD_FIRMWARE="$FIRMWARE" ./build.sh "$VARIANT" \
    && case "$VARIANT" in \
        standard) zip=minimod.zip ;; \
        dictation) zip=minimod-dictation.zip ;; \
        *) exit 1 ;; \
    esac \
    && unzip -tq "build/$zip" \
    && mkdir /release \
    && cp "build/$zip" "/release/minimod-$FIRMWARE-$VARIANT.zip"

FROM scratch
COPY --from=build /release/ /
