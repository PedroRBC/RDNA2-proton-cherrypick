#!/bin/bash
if [ "${_VICTORY_INIT_SAVED:-0}" != 1 ]; then
  export _VICTORY_INIT_SAVED=1
  export _VICTORY_INIT_CONSOLE="${CONSOLE-__UNSET__}"
  export _VICTORY_INIT_KEEP_FREE="${KEEP_FREE-__UNSET__}"
  export _VICTORY_INIT_MUTE="${MUTE-__UNSET__}"
else
  for v in CONSOLE KEEP_FREE MUTE; do
    init_var="_VICTORY_INIT_$v"
    if [ "${!init_var}" = "__UNSET__" ]; then unset "$v"; else export "$v=${!init_var}"; fi
  done
fi
source "$(dirname "$(readlink -f "$0")")/env.sh"
mode=$1; shift
case "$mode" in
  shaders|warm|play) ;;
  *) echo "usage: run.sh shaders|warm|play [VAR=value...]"; exit 1;;
esac
if [ ! -d "${GAME:-}" ] && [ ! -f "$root/run.conf" ] && [ -t 0 ]; then
  # First run: ask where the game dump is and keep the answer in run.conf.
  echo "No run.conf yet. Where is your game folder (the one with game_scarlett_master.exe)?"
  while read -r -e -p "Game folder: " answer; do
    answer=${answer/#\~/$HOME}
    answer=${answer%/}
    if [ -f "$answer/game_scarlett_master.exe" ]; then
      GAME=$(cd -- "$answer" && pwd)
      # Based on config/menu.default.txt: its settings come commented out, so
      # nothing changes until a line is uncommented.
      {
        printf 'GAME=%q\n\n' "$GAME"
        sed -E 's/^([A-Za-z0-9_]+=)/#\1/' "$root/config/menu.default.txt" 2>/dev/null
      } > "$root/run.conf"
      echo "Saved to $root/run.conf"
      break
    fi
    echo "No game_scarlett_master.exe in '$answer'. Try again (Ctrl+C to quit)."
  done || exit 1
fi
if [ ! -d "${GAME:-}" ]; then echo "no game: write GAME=/path/to/your/dump in $root/run.conf"; exit 1; fi
if [ -z "${EXE:-}" ]; then
  if [ -f "$root/target/x86_64-pc-windows-msvc/release/victory.exe" ]; then
    exe="$root/target/x86_64-pc-windows-msvc/release/victory.exe"
  else
    exe="$root/target/x86_64-pc-windows-msvc/diag/victory.exe"
  fi
else
  exe="$EXE"
fi
if [ ! -f "$exe" ] || [ ! -f "$VK_DRIVER_FILES" ]; then echo "not built yet: run $root/setup.sh"; exit 1; fi
for dev in /sys/bus/pci/devices/*; do
  if [ "$(cat "$dev/vendor")" = 0x1002 ] && [[ $(cat "$dev/class") = 0x03* ]]; then
    echo on | sudo -n tee "$dev/power/control" >/dev/null 2>&1
  fi
done
for k in $(env | grep -o '^VICTORY_[A-Z0-9_]*'); do unset "$k"; done
export VICTORY_BVH_BUILDER=1 VICTORY_BVH_IN_PLACE=1
# Measured 01/12 (Series X, RX 6700 XT): 18.4 -> 21.0-22.0 FPS. The old behaviour: VICTORY_LATE_MOST=256 VICTORY_TITLE_VRAM_MB=1024.
export VICTORY_LATE_MOST=512 VICTORY_TITLE_VRAM_MB=4096
mkdir -p "$state/cache" "$state/data" "$state/run" "$state/mesa-cache" "$state/vkd3d-cache"
export WINEDLLOVERRIDES='mmdevapi=b;d3d12,d3d12core,dxgi=n;d3dcompiler_47=n,b;winemenubuilder.exe=d'
export VICTORY_GAME_DIR=$(win "$GAME") VICTORY_CACHE_DIR=$(win "$state/cache") VICTORY_DATA_DIR=$(win "$state/data")
# The F1 settings menu saves here; parsed after run.conf (CLI arguments win).
export VICTORY_MENU_FILE=$(win "$state/victory-settings.txt") VICTORY_MENU_DEFS=$(win "$root/config/menu.default.txt")
export VICTORY_DXC=$(win "$root/deps/dxc") VICTORY_DXIL=$(win "$root/deps/dxc/dxil.dll")
if [ -f "$root/deps/fsr4/amd_fidelityfx_upscaler_dx12.dll" ]; then
  export VICTORY_FIDELITYFX_DIR=$(win "$root/deps/fsr4") FSR4_UPGRADE=1
fi
unset VICTORY_FIDELITYFX_FRAMEGEN VICTORY_FFX_FG VICTORY_FFX_FG_DIR MLFG_UPGRADE FSR_FG_WATERMARK || true
case ",${RADV_PERFTEST:-}," in *,nosam,*) ;; *) export RADV_PERFTEST="${RADV_PERFTEST:+$RADV_PERFTEST,}nosam";; esac
# The keyboard and mouse below take the one pad the title knows, focused on the game window.
export VICTORY_ONE_PAD=0 VICTORY_PAD_FOCUS=1
# EARLY_EXTRA=1: also start the pipelines on VIctory-BigCheese's early list at their creation.
if [ "${EARLY_EXTRA:-0}" = 1 ]; then
  export VICTORY_EARLY_EXTRA=$(win "$root/config/early-pipelines.bigcheese.txt")
fi
# Re-apply user overrides from run.conf (so VICTORY_* settings in run.conf stick),
# parse saved F1 menu settings as plain data (never shell-sourced), then apply
# explicit CLI VAR=value arguments on top so CLI always wins.
if [ -f "$root/run.conf" ]; then
  set -a
  source "$root/run.conf"
  set +a
fi
menu_conf="$state/victory-settings.txt"
[ ! -f "$menu_conf" ] && [ -f "$state/menu.conf" ] && menu_conf="$state/menu.conf"
if [ -f "$menu_conf" ]; then
  while IFS= read -r line || [ -n "$line" ]; do
    line=${line%$'\r'}
    case "$line" in ''|\#*) continue;; *=*) ;; *) continue;; esac
    key=${line%%=*}
    val=${line#*=}
    key=${key#"${key%%[![:space:]]*}"}; key=${key%"${key##*[![:space:]]}"}
    val=${val#"${val%%[![:space:]]*}"}; val=${val%"${val##*[![:space:]]}"}
    case "$key" in
      VICTORY_GAME_DIR|VICTORY_CACHE_DIR|VICTORY_DATA_DIR|VICTORY_MENU_FILE|VICTORY_MENU_DEFS|VICTORY_DXC|VICTORY_DXIL|VICTORY_FIDELITYFX_DIR) continue;;
    esac
    if [[ $key =~ ^(VICTORY_[A-Z0-9_]+|CONSOLE|KEEP_FREE|MUTE)$ ]]; then
      if [ -z "$val" ]; then
        unset "$key"
      elif [[ $val =~ ^[A-Za-z0-9._:-]+$ ]]; then
        export "$key=$val"
      fi
    fi
  done < "$menu_conf"
fi
for kv in "$@"; do case "$kv" in *=*) export "$kv";; esac; done
# FFX_FG=1 uses the SDK from setup.sh fsr4. FFX_DIR selects another install.
if [ "${FFX_FG:-0}" = 1 ]; then
  export VICTORY_FIDELITYFX_FRAMEGEN=${VICTORY_FIDELITYFX_FRAMEGEN:-1}
fi
if [ "${VICTORY_FIDELITYFX_FRAMEGEN:-0}" = 1 ]; then
  if [ -n "${FFX_DIR:-}" ]; then
    if [ ! -f "$FFX_DIR/amd_fidelityfx_framegeneration_dx12.dll" ]; then
      echo "no amd_fidelityfx_framegeneration_dx12.dll in $FFX_DIR"; exit 1
    fi
    export VICTORY_FIDELITYFX_DIR=$(win "$FFX_DIR")
  elif [ -z "${VICTORY_FIDELITYFX_DIR:-}" ] && [ -f "$root/deps/ffx/amd_fidelityfx_framegeneration_dx12.dll" ]; then
    export VICTORY_FIDELITYFX_DIR=$(win "$root/deps/ffx")
  fi
fi
# The Wine network namespace cannot receive SDL's udev hotplug messages.
if [ "${VICTORY_PAD_HOTPLUG:-0}" = 1 ]; then
  export SDL_JOYSTICK_DISABLE_UDEV=${SDL_JOYSTICK_DISABLE_UDEV:-1}
fi
if [ "${VICTORY_QUIET_DRIVERS:-0}" = 1 ] && [ "${VERBOSE:-0}" != 1 ]; then
  export WINEDEBUG=-all VKD3D_DEBUG=none VKD3D_SHADER_DEBUG=none DXVK_LOG_LEVEL=none
fi
# The 2.x layer also accepts the fork's existing FG=1 configuration.
if [ "$mode" = play ] && { [ -n "${LSFGVK_PROFILE:-}" ] || [ "${FG:-0}" = 1 ]; }; then
  unset DISABLE_LSFGVK
  export VICTORY_LSFG=1
else
  export DISABLE_LSFGVK=1
fi
if [ "$mode" = play ] && [ -n "${LSFG_PROCESS:-}" ]; then
  unset DISABLE_LSFG
  export VICTORY_LSFG=1
else
  export DISABLE_LSFG=1
fi
# FSR4=navi2|int8|lite|sdk: the title's FidelityFX upscale on the PC FSR 4.1.2 in deps/fsr4
# (./setup.sh fsr4, or OptiScaler 0.9.5's amd_fidelityfx_upscaler_dx12.dll, the same file) with
# that INT8 network (VICTORY_FSR4_MODEL). The scene at 1280x720 for 1920x1080 unless NATIVE=1
# (FSR 4 as anti-aliasing at 1080p) or VICTORY_FFX_SCALE says otherwise (0.5 to 1.0).
if [ -n "${FSR4:-}" ]; then
  if [ ! -f "$root/deps/fsr4/amd_fidelityfx_upscaler_dx12.dll" ]; then
    echo "FSR4=$FSR4: no amd_fidelityfx_upscaler_dx12.dll in deps/fsr4"; exit 1
  fi
  export VICTORY_FIDELITYFX_DIR=$(win "$root/deps/fsr4") VICTORY_FIDELITYFX_HOST=1
  export VICTORY_UPSCALER=${VICTORY_UPSCALER:-7} VICTORY_FSR4_MODEL=$FSR4 VICTORY_OUTPUT=${VICTORY_OUTPUT:-1920x1080}
  [ "${NATIVE:-0}" = 1 ] || export VICTORY_FFX_SCALE=${VICTORY_FFX_SCALE:-0.6666667}
fi
if [ "${MUTE:-0}" = 1 ]; then source "$root/tools/mute.sh"; mute; fi
# Keyboard and mouse (Vertex's native controls): the title's own PC controls in GTA V's PC layout,
# with modifier combinations (Ctrl+E), the mouse moving the map's cursor as far as it went, WASD
# panning the map. Keys in local/native-keys.txt (made from config/native-keys.default.txt; read
# again within a second when it changes; F4 in the game edits it). A click in the window takes the
# mouse, Left Alt or a Windows key gives it back; VICTORY_MOUSE_SENSITIVITY=<x> sets its speed.
# KBM=0: the stand-in pad instead (keys in local/data/keys.txt). INPUT=legendary: legendary's
# native controls as they were (keys in local/native-keys.legendary.txt). INPUT=coasting:
# Coasting's earlier input (mouse taken on focus, F2 toggles).
if [ "${KBM:-1}" = 1 ]; then
  keys=native-keys default=native-keys.default
  [ "${INPUT:-}" = legendary ] && keys=native-keys.legendary default=native-keys.legendary
  # A file still the old default (legendary's, before Vertex's WASD map pan) is made again from
  # the new one; a file the player changed is kept.
  if [ "$keys" = native-keys ] && [ -f "$state/native-keys.txt" ] &&
    [ "$(sha256sum < "$state/native-keys.txt" | cut -d' ' -f1)" = 8a5ff9371392d16cf33abc5c0764f4342e9f89205cb463e5684f9bdf91324117 ]; then
    rm "$state/native-keys.txt"
  fi
  if [ ! -f "$state/$keys.txt" ] && [ -f "$root/config/$default.txt" ]; then
    cp "$root/config/$default.txt" "$state/$keys.txt"
  fi
  export VICTORY_KEYBOARD_EVENTS=${VICTORY_KEYBOARD_EVENTS:-1} VICTORY_NATIVE_INPUT=${VICTORY_NATIVE_INPUT:-1}
  [ -f "$state/$keys.txt" ] && export VICTORY_NATIVE_KEYS=${VICTORY_NATIVE_KEYS:-$(win "$state/$keys.txt")}
fi
case "${INPUT:-}" in coasting|legendary) export VICTORY_INPUT=$INPUT;; esac
if [ "${VICTORY_NATIVE_COMPUTE:-}" = 1 ] && [ -z "${VICTORY_NATIVE_COMPUTE_ONLY:-}" ]; then
  export VICTORY_NATIVE_COMPUTE_ONLY=$(win "$root/config/native-compute.txt")
fi
# NATIVE=1: the 3D scene at 1920x1080 itself (Series X, the title's own upscaler at scale 1.0).
# RX 6700 XT + Ryzen 5 5600 with records on: ~20 fps, every texture shown, GPU ~95 % busy.
if [ "${NATIVE:-0}" = 1 ]; then
  export VICTORY_OUTPUT=${VICTORY_OUTPUT:-1920x1080} VICTORY_RENDER_SCALE=${VICTORY_RENDER_SCALE:-1.0}
fi
# LEAVE_OUT=1 skips the decal heap's defrag (02384a60fda6f2d0) and heat haze (731a39171b568298);
# LEAVE_OUT=all also the water's tiled light (5dc3b25986622949, 6f225b641c5b0708; open water loses
# its turquoise). GPU work only; measured on legendary on this PC: 14.86 -> 16.41 (1), 16.55 (all).
case "${LEAVE_OUT:-0}" in
  1) L=02384a60fda6f2d0,731a39171b568298 ;;
  all) L=02384a60fda6f2d0,731a39171b568298,5dc3b25986622949,6f225b641c5b0708 ;;
  *) L= ;;
esac
[ -n "$L" ] && export VICTORY_SKIP_PIPELINES="${VICTORY_SKIP_PIPELINES:+$VICTORY_SKIP_PIPELINES,}$L"
avail=$(awk '/MemAvailable/{print int($2/1024)}' /proc/meminfo)
kept=$(sudo -n cat /sys/kernel/debug/ttm/page_pool 2>/dev/null | awk '/^total/{for(i=1;i<NF;i++) if($(i+1)=="of"){print int($i/256); exit}}')
avail=$((avail+${kept:-0}))
cap=$((avail-${KEEP_FREE:-8192}))
if (( cap < 2048 )); then
  if [ "$mode" != play ]; then echo "not enough free memory: $avail MiB available"; exit 1; fi
  cap=2048
fi
if [ "$mode" = play ] && [[ ${WANT_RAM:-12288} =~ ^[0-9]{1,8}$ ]] && (( cap < 10#${WANT_RAM:-12288} )); then
  printf 'Game RAM cap is %s MiB. Adjust KEEP_FREE in run.conf to change it.\n' "$cap" >&2
fi
if [ ! -f /proc/self/fd/1 ]; then
  log=$state/run/$mode-$(date +%Y%m%d-%H%M%S).log
  ln -sfn "$log" "$state/run/last.log"
  exec > >(tee "$log") 2>&1
fi
echo "Runtime: ${PROTON_DIR:-$WINE_BIN} | Binary: $exe"
cd "$root"
case "$mode" in
  shaders) args=(shaders "$(win "$GAME/shaders.rpf")");;
  warm) args=(warm --used);;
  play) args=(run "$(win "$GAME/game_scarlett_master.exe")" --execute --console "${CONSOLE:-series-x}");;
esac
rm -f "$state/restart"
systemd-run --user --scope --collect -q --unit "um-$mode-$$" -p "MemoryMax=${cap}M" -p MemorySwapMax=2G -- \
  unshare -rnm --propagation private "$root/tools/play-wine.sh" "$exe" "${args[@]}"
code=$?
if [ -f "$state/restart" ]; then
  # The in-game menu asked for a restart with the settings it saved.
  rm -f "$state/restart"
  echo "Restarting with the menu's settings..."
  # Let the old session give its memory back first: the RAM cap of the next
  # one is taken from what is available now. Wait for its unit to end, then
  # until available memory has stopped growing (at most 60 s).
  for _ in $(seq 30); do
    systemctl --user is-active -q "um-$mode-$$.scope" || break
    sleep 1
  done
  sync
  prev=0
  for _ in $(seq 60); do
    now=$(awk '/MemAvailable/{print int($2/1024)}' /proc/meminfo)
    (( prev > 0 && now - prev < 100 )) && break
    prev=$now
    sleep 1
  done
  sleep 3
  exec "$0" "$mode" "$@"
fi
exit $code
