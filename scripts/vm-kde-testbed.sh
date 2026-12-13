#!/usr/bin/env bash
# Isolated KDE Plasma (Wayland) validation testbed for Honey on VirtualBox.
#
# Nothing is installed on the host: the system-wide libfreetype.so.6 replacement, fc-cache and
# the Plasma session all run inside a disposable Fedora VM reached over SSH on 127.0.0.1.
#
#   scripts/vm-kde-testbed.sh create     download Fedora Cloud (Vagrant VirtualBox box), import VM
#   scripts/vm-kde-testbed.sh provision  install Plasma 6, Noto VF fonts, Rust and Qt6 headers
#   scripts/vm-kde-testbed.sh test       sync tree, build, unit tests, ABI suite, parity harness
#   scripts/vm-kde-testbed.sh specimen   render examples/qt_specimen.cpp with FreeType and Honey
#   scripts/vm-kde-testbed.sh install    honey install-system inside the VM and reboot Plasma
#   scripts/vm-kde-testbed.sh shot NAME  capture the VM framebuffer (what KWin composites)
#   scripts/vm-kde-testbed.sh ssh [CMD]  shell into the VM
#
# Environment: HONEY_VM_DIR (default ~/honey-vm), HONEY_VM_NAME (default honey-kde),
#              FEDORA_RELEASE (default 44), HONEY_VM_PORT (default 2522).
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
VM_DIR="${HONEY_VM_DIR:-$HOME/honey-vm}"
VM_NAME="${HONEY_VM_NAME:-honey-kde}"
RELEASE="${FEDORA_RELEASE:-44}"
PORT="${HONEY_VM_PORT:-2522}"
MIRROR="https://dl.fedoraproject.org/pub/fedora/linux/releases/$RELEASE/Cloud/x86_64/images"
KEYS="https://raw.githubusercontent.com/hashicorp/vagrant/main/keys"

die() { printf 'error: %s\n' "$*" >&2; exit 1; }

vssh() {
    ssh -q -p "$PORT" -i "$VM_DIR/keys/vagrant.key.ed25519" -i "$VM_DIR/keys/vagrant" \
        -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null -o IdentitiesOnly=yes \
        -o ConnectTimeout=5 vagrant@127.0.0.1 "$@"
}

wait_ssh() {
    for _ in $(seq 1 80); do
        vssh true 2>/dev/null && return 0
        sleep 3
    done
    die "VM did not answer on SSH port $PORT"
}

cmd_create() {
    command -v VBoxManage >/dev/null || die "VirtualBox (VBoxManage) is required"
    mkdir -p "$VM_DIR/dl" "$VM_DIR/keys" "$VM_DIR/box" "$VM_DIR/shots"
    local listing box sums
    listing="$(curl -fsSL "$MIRROR/")"
    box="$(grep -oE 'Fedora-Cloud-Base-Vagrant-VirtualBox-[^"]+\.box' <<<"$listing" | head -1)"
    sums="$(grep -oE 'Fedora-Cloud-[^"]+-CHECKSUM' <<<"$listing" | head -1)"
    [[ -n "$box" && -n "$sums" ]] || die "no VirtualBox box found for Fedora $RELEASE"
    (cd "$VM_DIR/dl" && curl -fsSLO "$MIRROR/$sums" && curl -fSLO -C - "$MIRROR/$box" \
        && grep "($box)" "$sums" | sha256sum -c -)
    curl -fsSL -o "$VM_DIR/keys/vagrant" "$KEYS/vagrant"
    curl -fsSL -o "$VM_DIR/keys/vagrant.key.ed25519" "$KEYS/vagrant.key.ed25519"
    chmod 600 "$VM_DIR/keys/"*
    tar xf "$VM_DIR/dl/$box" -C "$VM_DIR/box"

    VBoxManage import "$VM_DIR/box/box.ovf" --vsys 0 --vmname "$VM_NAME" \
        --basefolder "$VM_DIR/vms" --memory 6144 --cpus 4
    VBoxManage modifyvm "$VM_NAME" --graphicscontroller vmsvga --vram 128 --nic1 nat \
        --natpf1 "ssh,tcp,127.0.0.1,$PORT,,22" --audio-enabled off --clipboard-mode disabled \
        --drag-and-drop disabled --usb-ohci off --usb-ehci off --usb-xhci off
    # The cloud image ships a 5 GB disk: convert to VDI and grow it for Plasma + Rust.
    local disk_dir="$VM_DIR/vms/$VM_NAME"
    VBoxManage clonemedium disk "$disk_dir/box.vmdk" "$disk_dir/disk.vdi" --format VDI
    VBoxManage modifymedium disk "$disk_dir/disk.vdi" --resize 40960
    VBoxManage storageattach "$VM_NAME" --storagectl "SATA Controller" --port 0 --device 0 \
        --type hdd --medium "$disk_dir/disk.vdi"
    VBoxManage closemedium disk "$disk_dir/box.vmdk" --delete
    VBoxManage startvm "$VM_NAME" --type headless
    wait_ssh
    vssh 'sudo growpart /dev/sda 3 && sudo btrfs filesystem resize max /'
}

cmd_provision() {
    wait_ssh
    vssh 'sudo bash -s' <<'EOF'
set -euo pipefail
dnf -y install --setopt=install_weak_deps=False \
  plasma-workspace plasma-workspace-wayland kwin sddm sddm-wayland-plasma plasma-desktop \
  konsole dolphin kate spectacle breeze-gtk firefox \
  google-noto-sans-vf-fonts google-noto-serif-vf-fonts google-noto-sans-mono-vf-fonts \
  dejavu-sans-fonts liberation-sans-fonts mesa-dri-drivers \
  gcc gcc-c++ make freetype-devel fontconfig-devel qt6-qtbase-devel rust cargo python3-pillow
mkdir -p /etc/sddm.conf.d
printf '[Autologin]\nUser=vagrant\nSession=plasma.desktop\nRelogin=true\n' \
  > /etc/sddm.conf.d/honey-autologin.conf
systemctl set-default graphical.target
systemctl enable sddm
EOF
    vssh 'sudo systemctl reboot' || true
    sleep 5
    wait_ssh
    VBoxManage controlvm "$VM_NAME" setvideomodehint 1920 1080 32 || true
}

cmd_sync() {
    (cd "$ROOT_DIR" && tar --exclude=./target --exclude=./.git -cf - .) \
        | vssh 'mkdir -p ~/honey && tar xf - -C ~/honey'
}

cmd_test() {
    wait_ssh
    cmd_sync
    vssh 'bash -s' <<'EOF'
set -euo pipefail
cd ~/honey
cargo build --release --workspace
cargo test --workspace
# The shim's SONAME is libfreetype.so.6: without this link the loader would silently pick the
# system FreeType and the ABI suite would validate the wrong library.
ln -sf libhoney_shim.so target/release/libfreetype.so.6
gcc -I/usr/include/freetype2 -Ltarget/release -lhoney_shim examples/test_comprehensive_abi.c -o /tmp/test_abi
LD_LIBRARY_PATH=target/release /tmp/test_abi
gcc -O2 -Wall -I/usr/include/freetype2 examples/test_differential_parity.c -o /tmp/test_parity -ldl -lm
/tmp/test_parity target/release/libhoney_shim.so | tail -4
EOF
}

cmd_specimen() {
    wait_ssh
    cmd_sync
    vssh 'bash -s' <<'EOF'
set -euo pipefail
cd ~/honey
g++ -O2 -fPIC examples/qt_specimen.cpp -o ~/qt_specimen $(pkg-config --cflags --libs Qt6Widgets)
mkdir -p ~/shots
LD_PRELOAD=/lib64/libfreetype.so.6 ~/qt_specimen --grab ~/shots/specimen_freetype.png
LD_LIBRARY_PATH=$HOME/honey/target/release ~/qt_specimen --grab ~/shots/specimen_honey.png
EOF
    vssh 'cd ~ && tar cf - shots' | tar xf - -C "$VM_DIR"
    printf 'specimens written to %s/shots\n' "$VM_DIR"
}

cmd_install() {
    wait_ssh
    cmd_sync
    vssh 'cd ~/honey && cargo build --release -p honey-shim && sudo ./bin/honey install-system && sudo fc-cache -f'
    vssh 'sudo systemctl reboot' || true
    sleep 5
    wait_ssh
}

cmd_shot() {
    mkdir -p "$VM_DIR/shots"
    VBoxManage controlvm "$VM_NAME" screenshotpng "$VM_DIR/shots/${1:-shot}.png"
    printf '%s\n' "$VM_DIR/shots/${1:-shot}.png"
}

case "${1:-}" in
    create) cmd_create ;;
    provision) cmd_provision ;;
    test) cmd_test ;;
    specimen) cmd_specimen ;;
    install) cmd_install ;;
    shot) shift; cmd_shot "$@" ;;
    ssh) shift; vssh "$@" ;;
    *) sed -n '2,18p' "$0" | sed 's/^# \{0,1\}//'; exit 1 ;;
esac
