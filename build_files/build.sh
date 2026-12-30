#!/usr/bin/env bash
set -ouex pipefail

# 1. Copy image-managed overlay files from system_files/ onto /
cp -avf "/ctx/system_files"/. /

# Git on Windows does not record the executable bit.
chmod 0755 /usr/libexec/nika/{needs-first-user,ps1-launch,tune-setup}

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

# 5. First-boot account setup. Bazzite removes this wizard because Anaconda creates
# its user, but `bootc install` creates none and would end at a login screen that
# nobody can pass. It skips live sessions by itself.
dnf5 -y install plasma-setup
systemctl enable plasma-setup.service

# 6. Enable system services. nika-aotd.socket stays disabled until a user approves
# plans with /usr/libexec/nika/tune-setup.
systemctl enable podman.socket
systemctl enable scx_loader.service
# Creates the aot-tune-workload cpuset group at boot; it applies no tuning.
systemctl enable nika-workload-cgroup.service

# 7. Accept updates of this image only with its signature.
bash /ctx/trust-image.sh /ctx/cosign.pub

# 8. Fail the build, not the boot, if the tuner or its old name does not run, if the
# launch scripts lack a tool, or if the units do not load.
/usr/libexec/nika/aot_tuner --help >/dev/null
/usr/libexec/nika/aot_tune --help >/dev/null
command -v jq awk sudo >/dev/null
# One at a time: for a list, is-enabled succeeds if any of them is enabled.
for unit in plasma-setup.service plasmalogin.service uupd.timer; do
    systemctl is-enabled "${unit}"
done
# uupd is the updater. A second one would race it, and bootc's reboots unasked.
if systemctl is-enabled bootc-fetch-apply-updates.timer rpm-ostreed-automatic.timer; then
    echo "A second automatic updater is enabled" >&2
    exit 1
fi
