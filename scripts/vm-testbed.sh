#!/usr/bin/env bash
# Isolated desktop (Wayland) validation testbed for Honey on VirtualBox: KDE Plasma or GNOME.
#
# Nothing is installed on the host: the system-wide libfreetype.so.6 replacement, fc-cache and
# the desktop session all run inside a disposable Fedora VM reached over SSH on 127.0.0.1.
#
#   scripts/vm-testbed.sh create     download Fedora Cloud (Vagrant VirtualBox box), import VM
#   scripts/vm-testbed.sh provision  install the desktop, Noto VF fonts, Rust, Qt6/GTK4 headers
#   scripts/vm-testbed.sh test       sync tree, build, unit tests, ABI suite, parity harness
#   scripts/vm-testbed.sh symbols    FT_* imports of every installed library vs Honey's exports
#   scripts/vm-testbed.sh specimen   render the Qt and Pango/Cairo specimens with FreeType and Honey
#   scripts/vm-testbed.sh install    honey install-system inside the VM and reboot the session
#   scripts/vm-testbed.sh shot NAME  capture the VM framebuffer (what the compositor shows)
#   scripts/vm-testbed.sh ssh [CMD]  shell into the VM
#
# Environment: HONEY_VM_DESKTOP (kde or gnome, default kde), HONEY_VM_DIR (default ~/honey-vm),
#              HONEY_VM_NAME (default honey-$DESKTOP), FEDORA_RELEASE (default 44),
#              HONEY_VM_PORT (default 2522 for kde, 2523 for gnome), HONEY_VM_MEMORY (MB,
#              default 6144) and HONEY_VM_CPUS (default 4), both read by create.
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
VM_DIR="${HONEY_VM_DIR:-$HOME/honey-vm}"
DESKTOP="${HONEY_VM_DESKTOP:-kde}"
case "$DESKTOP" in
    kde) DEFAULT_PORT=2522 ;;
    gnome) DEFAULT_PORT=2523 ;;
    *) printf 'error: HONEY_VM_DESKTOP must be kde or gnome\n' >&2; exit 1 ;;
esac
VM_NAME="${HONEY_VM_NAME:-honey-$DESKTOP}"
RELEASE="${FEDORA_RELEASE:-44}"
PORT="${HONEY_VM_PORT:-$DEFAULT_PORT}"
MEMORY="${HONEY_VM_MEMORY:-6144}"
CPUS="${HONEY_VM_CPUS:-4}"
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
    (cd "$VM_DIR/dl" && curl -fsSLO "$MIRROR/$sums" \
        && { grep "($box)" "$sums" | sha256sum -c - >/dev/null 2>&1 || curl -fSLO -C - "$MIRROR/$box"; } \
        && grep "($box)" "$sums" | sha256sum -c -)
    curl -fsSL -o "$VM_DIR/keys/vagrant" "$KEYS/vagrant"
    curl -fsSL -o "$VM_DIR/keys/vagrant.key.ed25519" "$KEYS/vagrant.key.ed25519"
    chmod 600 "$VM_DIR/keys/"*
    rm -rf "$VM_DIR/box" && mkdir -p "$VM_DIR/box"
    tar xf "$VM_DIR/dl/$box" -C "$VM_DIR/box"

    VBoxManage import "$VM_DIR/box/box.ovf" --vsys 0 --vmname "$VM_NAME" \
        --basefolder "$VM_DIR/vms" --memory "$MEMORY" --cpus "$CPUS"
    VBoxManage modifyvm "$VM_NAME" --graphicscontroller vmsvga --vram 128 --nic1 nat \
        --natpf1 "ssh,tcp,127.0.0.1,$PORT,,22" --audio-enabled off --clipboard-mode disabled \
        --drag-and-drop disabled --usb-ohci off --usb-ehci off --usb-xhci off
    # The cloud image ships a 5 GB disk: convert to VDI and grow it for the desktop + Rust.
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
    local common="google-noto-sans-vf-fonts google-noto-serif-vf-fonts google-noto-sans-mono-vf-fonts \
  dejavu-sans-fonts liberation-sans-fonts rsms-inter-vf-fonts urw-base35-nimbus-sans-fonts google-noto-color-emoji-fonts \
  mesa-dri-drivers firefox \
  gcc gcc-c++ make freetype-devel fontconfig-devel qt6-qtbase-devel pango-devel cairo-devel \
  binutils rust cargo python3-pillow"
    if [[ "$DESKTOP" == kde ]]; then
        vssh "sudo bash -s" <<EOF
set -euo pipefail
dnf -y install --setopt=install_weak_deps=False \
  plasma-workspace plasma-workspace-wayland kwin sddm sddm-breeze sddm-wayland-plasma plasma-desktop \
  konsole dolphin kate spectacle breeze-gtk $common
mkdir -p /etc/sddm.conf.d
printf '[Autologin]\nUser=vagrant\nSession=plasma.desktop\nRelogin=true\n' \
  > /etc/sddm.conf.d/honey-autologin.conf
systemctl set-default graphical.target
systemctl enable sddm
EOF
    else
        vssh "sudo bash -s" <<EOF
set -euo pipefail
dnf -y install --setopt=install_weak_deps=False \
  gnome-shell gdm gnome-session gnome-session-wayland-session gnome-settings-daemon \
  gnome-control-center gnome-text-editor nautilus ptyxis gnome-font-viewer gnome-tweaks \
  xdg-desktop-portal-gnome adwaita-icon-theme adwaita-sans-fonts adwaita-mono-fonts gnome-backgrounds \
  gtk4-devel $common
printf '[daemon]\nAutomaticLoginEnable=True\nAutomaticLogin=vagrant\n' > /etc/gdm/custom.conf
systemctl set-default graphical.target
systemctl enable gdm
EOF
    fi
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
# Keep the log: a crash or failure must show where it happened, not end the script silently.
if ! /tmp/test_parity target/release/libhoney_shim.so > /tmp/parity.log 2>&1; then
  grep -E '^==|FAIL' /tmp/parity.log | tail -20
  tail -4 /tmp/parity.log
  echo "differential parity FAILED (full log: /tmp/parity.log in the VM)" >&2
  exit 1
fi
tail -4 /tmp/parity.log
EOF
}

# Every FT_* symbol imported by a library or binary on the VM must be exported by Honey,
# otherwise the dynamic loader refuses to start that program once Honey is system-wide.
cmd_symbols() {
    wait_ssh
    vssh 'bash -s' <<'EOF'
set -euo pipefail
shim=~/honey/target/release/libhoney_shim.so
[[ -f "$shim" ]] || { echo "build first: scripts/vm-testbed.sh test" >&2; exit 1; }
nm -D --defined-only "$shim" | awk '{print $3}' | grep '^FT_' | sort -u > /tmp/honey.exports
# Unreadable directories and non-ELF files are expected: collect first, then scan.
find /usr/lib64 /usr/bin /usr/libexec -type f \( -name '*.so*' -o -perm -u+x \) \
  > /tmp/ft.candidates 2>/dev/null || true
: > /tmp/ft.imports.raw
while read -r f; do
  nm -D --undefined-only "$f" 2>/dev/null \
    | awk -v f="$f" '$2 ~ /^FT_/ {sub(/@.*/, "", $2); print $2, f}' >> /tmp/ft.imports.raw || true
done < /tmp/ft.candidates
grep -v '/libfreetype.so' /tmp/ft.imports.raw | sort -u > /tmp/ft.imports || true
awk '{print $1}' /tmp/ft.imports | sort -u > /tmp/ft.needed
missing=$(comm -23 /tmp/ft.needed /tmp/honey.exports)
printf 'imported FT_ symbols: %s, exported by Honey: %s\n' \
  "$(wc -l < /tmp/ft.needed)" "$(wc -l < /tmp/honey.exports)"
if [[ -n "$missing" ]]; then
  echo "MISSING:"
  for m in $missing; do printf '  %-36s %s\n' "$m" "$(awk -v m="$m" '$1==m{print $2}' /tmp/ft.imports | xargs -n1 basename | sort -u | head -4 | tr '\n' ' ')"; done
  exit 1
fi
echo "all imported FT_ symbols are exported"
EOF
}

cmd_specimen() {
    wait_ssh
    cmd_sync
    vssh 'bash -s' <<'EOF'
set -euo pipefail
cd ~/honey
g++ -O2 -fPIC examples/qt_specimen.cpp -o ~/qt_specimen $(pkg-config --cflags --libs Qt6Widgets)
gcc -O2 -Wall examples/pango_specimen.c -o ~/pango_specimen $(pkg-config --cflags --libs pangocairo)
ln -sf libhoney_shim.so target/release/libfreetype.so.6
mkdir -p ~/shots
export QT_QPA_PLATFORM=offscreen
LD_PRELOAD=/lib64/libfreetype.so.6 ~/qt_specimen --grab ~/shots/specimen_qt_freetype.png
LD_PRELOAD=$HOME/honey/target/release/libfreetype.so.6 ~/qt_specimen --grab ~/shots/specimen_qt_honey.png
LD_PRELOAD=/lib64/libfreetype.so.6 ~/pango_specimen ~/shots/specimen_pango_freetype.png
LD_PRELOAD=$HOME/honey/target/release/libfreetype.so.6 ~/pango_specimen ~/shots/specimen_pango_honey.png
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
    symbols) cmd_symbols ;;
    shot) shift; cmd_shot "$@" ;;
    ssh) shift; vssh "$@" ;;
    *) sed -n '2,21p' "$0" | sed 's/^# \{0,1\}//'; exit 1 ;;
esac
