# Allow build scripts to be referenced without being copied into the final image
FROM scratch AS ctx
COPY build_files /
COPY system_files /system_files
COPY cosign.pub /cosign.pub

# Build the AOT tuner in a Fedora 45 builder stage so its glibc matches Bazzite's.
FROM quay.io/fedora/fedora:45 AS aot-builder

RUN dnf -y install --setopt=install_weak_deps=False \
        cargo \
        rust \
        gcc \
        pkgconf-pkg-config \
    && dnf clean all

# zbus 6 (org.scx.Loader reference integration) requires Rust >= 1.89.0.
RUN set -eux; \
    rustc --version; \
    version="$(rustc --version | awk '{print $2}')"; \
    echo "aot-builder rustc: ${version} (required >= 1.89.0)"; \
    awk -v v="$version" 'BEGIN { \
        split(v, p, "."); \
        major = p[1] + 0; \
        minor = p[2] + 0; \
        if (major < 1 || (major == 1 && minor < 89)) { \
            printf "ERROR: rustc %s is older than required 1.89.0 (zbus 6 MSRV)\n", v > "/dev/stderr"; \
            exit 1; \
        } \
    }'

WORKDIR /src/aot_tuner
COPY aot_tuner/Cargo.toml aot_tuner/Cargo.lock ./
COPY aot_tuner/src/ ./src/

RUN cargo build --release --locked \
    && ./target/release/aot_tuner --help >/dev/null

# Base Image
FROM ghcr.io/ublue-os/bazzite-nvidia-open:stable
## Other possible base images include:
# FROM ghcr.io/ublue-os/bazzite:testing
# FROM ghcr.io/ublue-os/aurora:stable
# FROM ghcr.io/ublue-os/bluefin-nvidia-open:stable
# 
# ... and so on, here are more base images
# Universal Blue Images: https://github.com/orgs/ublue-os/packages
# Fedora base image: quay.io/fedora/fedora-bootc:44
# CentOS base images: quay.io/centos-bootc/centos-bootc:stream10

# Install only the compiled tuner binary; cargo/rust/gcc stay in the builder stage.
COPY --from=aot-builder /src/aot_tuner/target/release/aot_tuner /usr/libexec/nika/aot_tuner
# Compatibility alias for callers that still use the previous binary name.
RUN chmod 0755 /usr/libexec/nika/aot_tuner \
    && ln -s aot_tuner /usr/libexec/nika/aot_tune

# Enable SSH by default so test VMs are reachable over the forwarded SSH port.
# It accepts keys only; see system_files/etc/ssh/sshd_config.d/40-nika.conf.
RUN systemctl enable sshd.service

### [IM]MUTABLE /opt
## Some bootable images, like Fedora, have /opt symlinked to /var/opt, in order to
## make it mutable/writable for users. However, some packages write files to this directory,
## thus its contents might be wiped out when bootc deploys an image, making it troublesome for
## some packages. Eg, google-chrome, docker-desktop.
##
## Uncomment the following line if one desires to make /opt immutable and be able to be used
## by the package manager.

# RUN rm /opt && mkdir /opt

### MODIFICATIONS
## make modifications desired in your image and install packages by modifying the build.sh script
## the following RUN directive does all the things required to run "build.sh" as recommended.

RUN --mount=type=bind,from=ctx,source=/,target=/ctx \
    --mount=type=cache,dst=/var/cache \
    --mount=type=cache,dst=/var/log \
    --mount=type=tmpfs,dst=/tmp \
    /ctx/build.sh

### LINTING
## Verify final image and contents are correct.
RUN bootc container lint
