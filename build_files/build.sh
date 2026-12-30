#!/usr/bin/env bash
set -ouex pipefail

# 1. Copy image-managed overlay files from system_files/ onto /
cp -avf "/ctx/system_files"/. /

# 2. Ensure the Nika runtime directory exists for future Linux PS2/PSP builds
install -d -m 0755 /usr/libexec/nika/runtimes

# 3. Install scx-tools / scx-scheds only if the base image doesn't already ship them
missing_pkgs=()
for pkg in scx-tools scx-scheds; do
    if ! rpm -q "${pkg}" >/dev/null 2>&1; then
        missing_pkgs+=("${pkg}")
    fi
done

if (( ${#missing_pkgs[@]} > 0 )); then
    dnf5 -y copr enable bieszczaders/kernel-cachyos-addons
    dnf5 -y install "${missing_pkgs[@]}"
    dnf5 -y copr disable bieszczaders/kernel-cachyos-addons || true
fi

# 4. aot_tuner reads GPUs with vulkaninfo. Bazzite ships it; keep it if that changes.
command -v vulkaninfo >/dev/null || dnf5 -y install vulkan-tools

# 5. Enable system services. nika-aotd.service is installed but intentionally not
# enabled at boot: its `aot_tuner serve` command is a launcher-driven stdio session.
systemctl enable podman.socket
systemctl enable scx_loader.service
# Creates the aot-tune-workload cpuset group at boot; it applies no tuning.
systemctl enable nika-workload-cgroup.service

# 6. Fail the build, not the boot, if the tuner or its old name does not run.
/usr/libexec/nika/aot_tuner --help >/dev/null
/usr/libexec/nika/aot_tune --help >/dev/null
