#!/bin/bash
# Runs inside a fresh distribution container, as root (tests/distros/run.sh starts it):
#   /xl/xmem-launcher  the launcher binary          /up   upstream VIctory-xmem main, read-only
#   /out               results (setup.jsonl, logs)
# Checks that the packages `xmem-launcher prerequisites` asks for are exactly enough on a distribution the launcher
# installs for (Arch family, Fedora family): real packages, no stand-ins. Then builds Mesa with
# `xmem-launcher setup mesa --json`, as a normal user.
set -euo pipefail
. /etc/os-release
XL=/xl/xmem-launcher
say() { printf '\n== %s\n' "$*"; }
field() { sed -n "s/.*\"$1\":\"\([^\"]*\)\".*/\1/p"; }

say "launcher runtime libraries on $PRETTY_NAME (not build dependencies)"
case " $ID ${ID_LIKE:-} " in
  *" arch "*) pacman -Sy --noconfirm --needed fontconfig freetype2 systemd-libs >/dev/null ;;
  *" fedora "*) dnf install -y -q fontconfig freetype systemd-libs >/dev/null ;;
  *) echo "the launcher has no install plan for $ID: nothing to test" >&2; exit 2 ;;
esac

id builder >/dev/null 2>&1 || useradd -m builder
as_builder() { runuser -u builder -- env HOME=/home/builder "$@"; }

say "prerequisites on the bare system"
before=$("$XL" prerequisites --json || true)
echo "$before" | tee /out/prerequisites-before.json
install=$(echo "$before" | field install)
then=$(echo "$before" | field then)

[ -n "$install" ] || { echo "FAIL: no install command on $PRETTY_NAME" >&2; exit 1; }
say "installing what the launcher asks for: $install"
case "$install" in pacman*) pacman -Sy --noconfirm >/dev/null ;; esac   # a fresh image has no package databases
$install
if [ -n "$then" ]; then
  say "then, as the user: $then"
  as_builder $then
fi

say "prerequisites after installing (as the user, who builds)"
after=$(as_builder "$XL" prerequisites --json) || { echo "$after"; echo "FAIL: still missing after installing what was asked for" >&2; exit 1; }
echo "$after" | tee /out/prerequisites-after.json

say "Mesa through xmem-launcher setup mesa (upstream main, as a normal user)"
cat > /home/builder/prepare.sh <<'PREP'
set -euo pipefail
XLH=$HOME/xl; mkdir -p $XLH/data/source $XLH/data/launcher $XLH/data/profiles/default $HOME/game
cp -r /up/. $XLH/data/source/
git -C $XLH/data/source init -q
git -C $XLH/data/source -c user.name=t -c user.email=t@e.invalid -c commit.gpgsign=false add -A
git -C $XLH/data/source -c user.name=t -c user.email=t@e.invalid -c commit.gpgsign=false commit -qm upstream
touch $HOME/game/game_scarlett_master.exe $HOME/game/shaders.rpf
G=$HOME/.local/share/Steam/compatibilitytools.d/GE-Proton11-15; mkdir -p $G/files/bin
printf '#!/bin/sh\nexit 0\n' > $G/files/bin/wine; chmod 755 $G/files/bin/wine; echo "1 GE-Proton11-15" > $G/version
echo '{"version":1,"active_profile":"default","check_on_start":false,"set_up":true}' > $XLH/data/launcher/launcher-settings.json
echo "{\"id\":\"default\",\"name\":\"Profile 1\",\"colour\":\"#ff3d9a\",\"game_dir\":\"$HOME/game\",\"proton\":{\"kind\":\"latestge\"},\"settings\":{\"curated\":{},\"advanced\":[]}}" > $XLH/data/profiles/default/profile.json
PREP
chown builder: /home/builder/prepare.sh
runuser -u builder -- bash /home/builder/prepare.sh
set +e
runuser -u builder -- env HOME=/home/builder XMEM_LAUNCHER_HOME=/home/builder/xl XMEM_LAUNCHER_PROTON_HOME=/home/builder \
  "$XL" setup mesa --json > /out/setup.jsonl
status=$?
set -e
cp /home/builder/xl/data/launcher/logs/setup-*.log /out/ 2>/dev/null || true
cp /home/builder/xl/data/source/deps/mesa.log /out/ 2>/dev/null || true
grep -E '"t":"(fix|error|end)"' /out/setup.jsonl || true
grep -q '"t":"end".*"status":"done"' /out/setup.jsonl || { echo "FAIL: Mesa did not build (exit $status); see /out" >&2; exit 1; }
find /home/builder/xl/data/source/deps/mesa-inst -name 'radeon_icd*.json' | grep -q . || { echo "FAIL: no RADV ICD installed" >&2; exit 1; }
say "PASS: $PRETTY_NAME"
