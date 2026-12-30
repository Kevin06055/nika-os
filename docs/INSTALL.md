# Installing Nika OS on real hardware

Nobody has installed this image on bare metal yet. The steps below come from the source of `bootc`, `bootupd` and Bazzite, read on 2026-12-30; they have not been run on a real disk. **Try Option A first, on a disk you can lose.**

| | Option A: whole spare disk | Option B: free space on a shared NVMe |
| --- | --- | --- |
| Command | `bootc install to-disk` | `bootc install to-filesystem` |
| Touches | One disk, completely | Your new partitions **and the shared ESP** |
| Other systems at risk | None, if you name the right disk | Boot files of another Fedora; the ESP fallback loader |
| Recommended | Yes | Only with a backup, after Option A has worked |

Never run `bootc install to-existing-root` on a dual-boot machine. It takes over the running Linux system.

## Before you start

1. Back up what you cannot lose, including the Windows disk.
2. Save the BitLocker recovery key. Changing Secure Boot or the boot files can make Windows ask for it.
3. Build the live ISO from an image that includes this guide's changes. Older images have no first-boot account setup, and you would end at a login screen without an account.
4. Turn Secure Boot off in the firmware for the first test. Bazzite's kernel is signed with Universal Blue's key, which your firmware does not know. After installing, `ujust enroll-secure-boot-key` adds it and you can turn Secure Boot on again.
5. Boot the ISO in UEFI mode and connect to the network. The image is downloaded during installation (about 5.4 GB).

The live session keeps its files in memory. Give the installer room, and check that you booted in UEFI mode:

```bash
test -d /sys/firmware/efi && echo UEFI
sudo mount -t tmpfs -o size=60% tmpfs /var/tmp
```

## Option A: a spare disk or USB SSD

**This erases the whole target disk.** If you can, disconnect the other disks first.

Find the disk by model and serial number, and use the name that contains them. `/dev/sda` and `/dev/nvme0n1` can change between boots.

```bash
lsblk -o NAME,SIZE,MODEL,SERIAL,TRAN,FSTYPE,LABEL,MOUNTPOINTS
ls -l /dev/disk/by-id/ | grep -v part
TARGET=/dev/disk/by-id/REPLACE-WITH-YOUR-DISK
lsblk "$TARGET"    # check once more: this disk will be erased
```

```bash
IMAGE=ghcr.io/kevin06055/nika-os:latest
sudo bootc install to-disk \
    --source-imgref "docker://$IMAGE" \
    --target-imgref "$IMAGE" \
    --generic-image \
    --wipe \
    "$(readlink -f "$TARGET")"
```

- `--source-imgref` is required. Without it `bootc` only runs inside a container, and stops on a live ISO.
- `--target-imgref` is where later updates come from.
- `--generic-image` leaves the firmware boot entries alone, so the machine keeps booting as before. Pick the new disk in the firmware boot menu. The boot loader on it may add its own entry the first time you use it.
- The filesystem is Btrfs, from Bazzite's `/usr/lib/bootc/install/20-bazzite.toml`.

## Option B: beside Windows and another Linux

`to-filesystem` works with this image, but it is not isolated from the other systems:

- **You cannot choose the ESP.** `bootupd` writes to the ESP on the disk that holds the new root. On a shared NVMe that is the one Windows uses.
- **`EFI/fedora` is overwritten.** Nika OS uses Fedora's vendor directory. If the other Linux is Fedora, Bazzite or another relative, its boot loader is replaced. Ubuntu, Debian and Arch use other directories.
- **`EFI/BOOT` is overwritten.** That is the fallback loader. `EFI/Microsoft` is not touched.
- **Firmware entries with the same name are deleted.** Without `--generic-image`, `bootupd` removes every entry named after the release, most likely `Fedora`, before adding its own.
- **There is no menu entry for Windows.** The GRUB configuration is static and does not search for other systems. Choose between them in the firmware boot menu.

If the other Linux is a Fedora relative, use Option A.

Back up the ESP and note the boot entries first:

```bash
ESP=/dev/REPLACE-WITH-THE-ESP
sudo mkdir -p /run/esp && sudo mount -o ro "$ESP" /run/esp
ls /run/esp/EFI                      # stop here if "fedora" is listed
sudo tar -C /run/esp -cf /path/on/another/disk/esp-backup.tar .
sudo umount /run/esp
efibootmgr -v
```

Shrink Windows from its own Disk Management. In the free space create two partitions: 2 GiB for `/boot` and at least 40 GiB for the root. A separate ext4 `/boot` matches Bazzite's own installer. The next step formats both, so check the names.

```bash
BOOT=/dev/REPLACE-WITH-NEW-BOOT-PARTITION
ROOT=/dev/REPLACE-WITH-NEW-ROOT-PARTITION
lsblk -o NAME,SIZE,FSTYPE,LABEL "$BOOT" "$ROOT"
sudo mkfs.ext4 -L nika-boot "$BOOT"
sudo mkfs.btrfs -L nika-root "$ROOT"
sudo mkdir -p /run/target
sudo mount "$ROOT" /run/target
sudo mkdir /run/target/boot
sudo mount "$BOOT" /run/target/boot
```

Do not mount the ESP; `bootupd` finds it. The root must hold nothing but that mount.

```bash
IMAGE=ghcr.io/kevin06055/nika-os:latest
sudo bootc install to-filesystem \
    --source-imgref "docker://$IMAGE" \
    --target-imgref "$IMAGE" \
    /run/target
efibootmgr -v
```

This adds a firmware entry and usually puts it first. To boot Windows by default again, use `sudo efibootmgr -o` with your old order. To undo the installation, restore the ESP backup, delete the new entry with `sudo efibootmgr -b NNNN -B`, and delete the two partitions.

## First boot

1. A setup wizard asks for language, keyboard, time zone, network and **your account**. That account is an administrator (`wheel`). The image contains no account and no password.
2. If the wizard does not appear, there is no account to log in with. Reinstall with `--root-ssh-authorized-keys /path/to/your_key.pub`, connect as `root` over SSH, and look at `journalctl -b -u plasma-setup`. You can pass that option from the start as a safety net.
3. SSH is on, but accepts keys only. To turn it off: `sudo systemctl disable --now sshd`.
4. Updates install themselves; see [OTA updates](#ota-updates-and-friend-feedback-checklist) for checking and undoing them.
5. Bazzite's hardware setup may change kernel arguments and restart once.

## Check the hardware

```bash
systemctl --failed
nvidia-smi
/usr/libexec/nika/aot_tuner discover | jq '.preferred_gpu, .graphics.status, .fingerprint.software'
```

On a laptop with an RTX 4080, `preferred_gpu` should be the NVIDIA GPU (`vendor_id` 4318) as `discrete`. `nvidia-cdi-refresh.service` prepares containers for NVIDIA GPUs; it can fail on a machine or VM without one, and nothing in Nika needs it.

## Turn on tuning

Nothing is tuned until you agree to it. Plug in the charger and run this as your own user:

```bash
/usr/libexec/nika/tune-setup
```

It measures the machine, prints the settings of all three modes, asks once, and then applies `balanced`. Run it again after a system update: a new kernel or driver invalidates the plans, but not the measurements. The launcher side is described in [`aot_tuner/README.md`](../aot_tuner/README.md#starting-a-game).

## OTA updates and friend feedback checklist

### How updates arrive

Every push to `main` and every scheduled build publishes a new `latest`, so **whatever is pushed reaches every installed machine within about a day**. Try a build yourself before you push it for someone else.

`uupd.timer` is the only automatic updater. It runs daily at 04:00, or at the next start if the machine was off, and also updates Flatpaks. It downloads the new system beside the running one and never restarts; the update is used after the next reboot. Leave `bootc-fetch-apply-updates.timer` and `rpm-ostreed-automatic.timer` off. They would compete with it, and the first one reboots the machine by itself.

```bash
systemctl status uupd.timer          # active (waiting), with the next run
systemctl list-timers uupd.timer
journalctl -u uupd.service -n 50     # what the last run did
sudo bootc status                    # booted, staged and rollback versions
sudo bootc upgrade --check           # is there something new?
sudo bootc upgrade                   # download it now; reboot to use it
```

If an update is bad:

```bash
sudo bootc rollback
systemctl reboot
# after the restart:
sudo systemctl disable --now uupd.timer
```

Disable the timer after the restart, not before: a rollback also brings back the old `/etc`, which undoes the change. Without it the next run installs the same update again. Turn the timer back on (`sudo systemctl enable --now uupd.timer`) once a fixed image is out. Only one previous version is kept. An update with a new kernel or driver also invalidates the tuning plans; run `tune-setup` again.

### Signatures

Updates are accepted only when signed with the key in this repository (`cosign.pub`, installed as `/etc/pki/containers/nika-os.pub`). Check that the installation enforces it:

```bash
sudo bootc status --json | jq '.spec.image'     # "signature": "containerPolicy"
jq '.transports.docker["ghcr.io/kevin06055/nika-os"]' /etc/containers/policy.json
```

If `signature` is `null`, updates are not verified. Turn it on with:

```bash
sudo bootc switch --enforce-container-sigpolicy ghcr.io/kevin06055/nika-os:latest
```

- `/etc/containers/policy.json` is the file in use. `/usr/etc/containers/policy.json` is the image's original, which `bootc` creates. They should match (`diff /usr/etc/containers/policy.json /etc/containers/policy.json`); a copy edited by hand stops receiving changes from updates.
- Cosign 3 stores signatures in a new format by default, which the update tools cannot read yet. `build.yml` therefore signs with `--new-bundle-format=false --use-signing-config=false`. Removing those options would make every machine refuse updates.
- Do not replace the signing key without a transition. Installed machines trust only the old one and could not receive the image that contains the new one.

### Before you send it to someone

- The image has NVIDIA's open driver, which needs a GTX 16, RTX 20 or newer. AMD and Intel GPUs use the normal Mesa drivers. GTX 10 and older NVIDIA cards are not supported.
- The system still calls itself Bazzite in several places. Problems with this image should come to you, not to the Bazzite project.
- They need a backup, a spare disk (Option A) and the ISO's checksum.

### What to check on the first boot

| Check | How | Good result |
| --- | --- | --- |
| Account | The setup wizard appears once; then log out and in | Your user is in `wheel`: `id` |
| Services | `systemctl --failed` | Nothing, except `nvidia-cdi-refresh` without an NVIDIA GPU |
| GPU | `vulkaninfo --summary`, and `nvidia-smi` on NVIDIA | The real GPU, not only `llvmpipe` |
| Tuner | `/usr/libexec/nika/aot_tuner discover \| jq '.preferred_gpu, .graphics.status'` | The same GPU and `"probed"` |
| Audio | `wpctl status`, then play something on speakers, headphones and HDMI | Sound on each |
| Wi-Fi and Bluetooth | `nmcli device`, then reconnect after a reboot | Connects by itself |
| Sleep | Suspend for a minute from the desktop, on battery and on the charger | Picture, sound and Wi-Fi return |
| Updates | The two commands under Signatures, and `systemctl status uupd.timer` | `containerPolicy`, timer active |
| Rollback | After the first update: `sudo bootc rollback`, reboot, then the same again | Both versions start |

For a report, note the laptop model, what was done and what happened, and add:

```bash
sudo bootc status
systemctl --failed
journalctl -b -p warning --no-pager > nika-log.txt
```

Read the log before sharing it. It can contain user, host and Wi-Fi names.

## A graphical installer

There is none on the live ISO yet. Two candidates were compared on 2026-12-30:

| | Readymade | Anaconda (`anaconda-live`) |
| --- | --- | --- |
| Packaged for Fedora 45 | No; neither Fedora 45 nor the third-party Terra 45 repository lists it | Yes |
| Installs bootc images | Yes, by calling `bootc install to-filesystem` | Yes, with the `bootc` kickstart command |
| Shipped for a Bazzite image | Not found | Yes, by Bazzite itself |
| Creates the user | Not by itself | Yes |
| Shared disks | Whole-disk and custom modes, with the same ESP limits as Option B | Its own partitioner; Bazzite removes `EFI/fedora` from the ESP first |

Prefer Anaconda. Bazzite's `installer/` directory is a working example on the same base. The work is one package list in `iso/Containerfile`, a kickstart with the `bootc` line for this image, an ISO menu entry, and a check that the setup wizard is skipped when Anaconda has created the user (`needs-first-user` already does this). Each attempt needs one live ISO build, about 10 minutes in CI, and one installation in a UEFI virtual machine. Readymade would first have to be packaged for Fedora 45. It would then need the same work, its own configuration, and testing on a Bazzite image, for which no example was found.
