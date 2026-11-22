# Android build environment: JDK 17, SDK, NDK, and the Rust Android targets. Same
# digest-pinned Rust base as the other images (AD-10), which supplies Debian bookworm
# and rustup. Gradle, AGP, Kotlin and Compose are pinned by the Gradle project, not here.
FROM rust:1.97.1-bookworm@sha256:0e2bcaef56d041a486784e54104a81aebe0da44bd03019bd70bc0401e42e4a97

# JDK 17 is required by AGP 9.5.
RUN apt-get update \
    && apt-get install -y --no-install-recommends openjdk-17-jdk-headless unzip \
    && rm -rf /var/lib/apt/lists/*

ENV ANDROID_HOME=/opt/android-sdk
ENV ANDROID_NDK_HOME=/opt/android-sdk/ndk/30.0.16248370
ENV PATH=$ANDROID_HOME/cmdline-tools/latest/bin:$PATH

# Command-line tools 15859902 (developer.android.com/studio, 2026-11-22). The checksum
# is the one published on that page.
RUN curl -fsSL -o /tmp/cmdline-tools.zip \
        https://dl.google.com/android/repository/commandlinetools-linux-15859902_latest.zip \
    && echo "4e4c464f145a7512b57d088ac6c278c03c9eea610886b35a5e0804e74eedf583  /tmp/cmdline-tools.zip" | sha256sum -c - \
    && mkdir -p "$ANDROID_HOME/cmdline-tools" \
    && unzip -q /tmp/cmdline-tools.zip -d "$ANDROID_HOME/cmdline-tools" \
    && mv "$ANDROID_HOME/cmdline-tools/cmdline-tools" "$ANDROID_HOME/cmdline-tools/latest" \
    && rm /tmp/cmdline-tools.zip

# Package IDs per architecture OD-7. The 37.1 platform and Build-Tools 37.0.0 IDs were not
# confirmed on an official page; this step fails the build if sdkmanager does not know them.
RUN yes | sdkmanager --licenses > /dev/null \
    && sdkmanager --install "platforms;android-37.1" "build-tools;37.0.0" \
        "ndk;30.0.16248370" "platform-tools"

# cargo-ndk 4.1.2 (architecture Stack table).
RUN rustup target add aarch64-linux-android armv7-linux-androideabi \
        x86_64-linux-android i686-linux-android \
    && cargo install cargo-ndk --version 4.1.2 --locked

WORKDIR /project
