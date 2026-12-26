#!/usr/bin/env bash
# recordbox-linux-audio-check.sh
#
# Read-only check of a Linux system for low-latency recordbox playback.
# It changes nothing: it reports what it finds, suggests recordbox settings
# (output, buffer size, Exclusive mode) and prints commands you may choose to run.
#
#   ./recordbox-linux-audio-check.sh                 # checks and suggestions
#   ./recordbox-linux-audio-check.sh --latency-test  # also measures scheduling
#                                                    # latency for 60 s (cyclictest)
#   ./recordbox-linux-audio-check.sh --latency-test=300 --no-color
#
# Run it as your normal user, with recordbox closed or playing, not as root:
# the realtime limits that matter are your user's. It reads recordbox's log from
# $PREPDECK_DATA/logs, or ~/.local/share/Recordbox/logs. Guide: LINUX-LOW-LATENCY.md

set -u
LC_ALL=C
export LC_ALL

LATENCY_SECS=0
COLOR=1
for arg in "$@"; do
  case "$arg" in
    --latency-test) LATENCY_SECS=60 ;;
    --latency-test=*) LATENCY_SECS="${arg#*=}" ;;
    --no-color) COLOR=0 ;;
    -h|--help) sed -n '2,/^$/p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) echo "Unknown option: $arg (try --help)" >&2; exit 2 ;;
  esac
done
case "$LATENCY_SECS" in ''|*[!0-9]*) echo "--latency-test needs whole seconds" >&2; exit 2 ;; esac
if [ "$(uname -s)" != Linux ]; then echo "This check is for Linux." >&2; exit 2; fi
[ -t 1 ] || COLOR=0

if [ "$COLOR" = 1 ]; then
  G=$'\e[32m'; Y=$'\e[33m'; R=$'\e[31m'; B=$'\e[1m'; D=$'\e[2m'; N=$'\e[0m'
else
  G=; Y=; R=; B=; D=; N=
fi

ok()   { printf '  %s[ ok ]%s %s\n' "$G" "$N" "$*"; }
warn() { printf '  %s[warn]%s %s\n' "$Y" "$N" "$*"; }
bad()  { printf '  %s[fix ]%s %s\n' "$R" "$N" "$*"; }
info() { printf '  %s[info]%s %s\n' "$D" "$N" "$*"; }
head1() { printf '\n%s%s%s\n' "$B" "$*" "$N"; }
have() { command -v "$1" >/dev/null 2>&1; }
readf() { [ -r "$1" ] && cat "$1" 2>/dev/null; }

RECS=()      # recommendations, printed at the end
PKGS=()      # Debian/Ubuntu packages worth installing
rec() { RECS+=("$*"); }
pkg() { local p; for p in "$@"; do case " ${PKGS[*]-} " in *" $p "*) ;; *) PKGS+=("$p") ;; esac; done; }

SCORE=0      # rough readiness for small buffers; see the end
ADD() { SCORE=$((SCORE + $1)); }

# --------------------------------------------------------------------------
head1 "System"
DISTRO_ID=; DISTRO_LIKE=; DISTRO_NAME="unknown"
if [ -r /etc/os-release ]; then
  # shellcheck disable=SC1091
  . /etc/os-release
  DISTRO_ID="${ID:-}"; DISTRO_LIKE="${ID_LIKE:-}"; DISTRO_NAME="${PRETTY_NAME:-$DISTRO_ID}"
fi
APT=0
case " $DISTRO_ID $DISTRO_LIKE " in *" debian "*|*" ubuntu "*) APT=1 ;; esac
UBUNTU=0; case " $DISTRO_ID $DISTRO_LIKE " in *" ubuntu "*) UBUNTU=1 ;; esac
info "$DISTRO_NAME · kernel $(uname -r) · $(uname -m)"
[ "$(id -u)" = 0 ] && warn "Running as root: the realtime limits shown below are root's, not those of the user who runs recordbox."

CMDLINE="$(readf /proc/cmdline)"
KVER="$(uname -v)"
PREEMPT="unknown"
if [ "$(readf /sys/kernel/realtime)" = "1" ] || printf '%s' "$KVER" | grep -q 'PREEMPT_RT'; then
  PREEMPT="rt"
elif [ -r /sys/kernel/debug/sched/preempt ]; then
  PREEMPT="$(sed -n 's/.*(\([a-z]*\)).*/\1/p' /sys/kernel/debug/sched/preempt)"
elif printf '%s' "$CMDLINE" | grep -qE '(^| )preempt=full'; then
  PREEMPT="full"
elif printf '%s' "$CMDLINE" | grep -qE '(^| )preempt=(voluntary|none)'; then
  PREEMPT="$(printf '%s' "$CMDLINE" | sed -n 's/.*preempt=\([a-z]*\).*/\1/p')"
elif printf '%s' "$KVER" | grep -q 'PREEMPT_DYNAMIC'; then
  PREEMPT="dynamic (likely voluntary)"
elif printf '%s' "$KVER" | grep -q 'PREEMPT '; then
  PREEMPT="full"
fi
case "$PREEMPT" in
  rt) ok "Preemption: PREEMPT_RT kernel"; ADD 3 ;;
  full) ok "Preemption: full"; ADD 2 ;;
  *)
    warn "Preemption: $PREEMPT. Full preemption shortens worst-case wake-ups of the audio thread."
    if printf '%s' "$KVER" | grep -q 'PREEMPT_DYNAMIC'; then
      rec "Optional: boot with ${B}preempt=full${N}: add it to GRUB_CMDLINE_LINUX_DEFAULT in /etc/default/grub, then 'sudo update-grub' and reboot. Costs a little throughput; remove it to undo."
    elif [ "$UBUNTU" = 1 ]; then
      rec "Optional: install the low-latency kernel ('sudo apt-get install linux-lowlatency') and choose it at boot. Check first that out-of-tree drivers you rely on (NVIDIA, VirtualBox) build for it."
    fi
    ;;
esac
if printf '%s' "$CMDLINE" | grep -qE '(^| )threadirqs'; then
  ok "Interrupts run in threads (threadirqs): their priority can be set per device"; ADD 1; THREADIRQS=1
elif [ "$PREEMPT" = rt ]; then
  ok "Interrupts run in threads (implied by PREEMPT_RT)"; ADD 1; THREADIRQS=1
else
  info "Interrupts are not threaded (no threadirqs on the kernel command line)"; THREADIRQS=0
fi

CPU_MODEL="$(sed -n 's/^model name[[:space:]]*: //p' /proc/cpuinfo | head -1)"
[ -n "$CPU_MODEL" ] || CPU_MODEL="$(sed -n 's/^Model[[:space:]]*: //p' /proc/cpuinfo | head -1)"
LOGICAL="$(nproc 2>/dev/null || echo 1)"
CORES="$LOGICAL"
if have lscpu; then
  c="$(lscpu -p=CORE,SOCKET 2>/dev/null | grep -v '^#' | sort -u | wc -l)"
  [ "${c:-0}" -gt 0 ] && CORES="$c"
fi
info "CPU: ${CPU_MODEL:-unknown} · $CORES cores · $LOGICAL logical CPUs"
if [ "$CORES" -ge 4 ]; then ADD 1; elif [ "$CORES" -le 2 ]; then
  warn "Only $CORES cores: the interface, analysis and audio compete. Prefer larger buffers."; ADD -1
fi
if [ -d /sys/devices/cpu_core ] && [ -d /sys/devices/cpu_atom ]; then
  info "Hybrid CPU (performance and efficiency cores): the kernel places threads; no pinning is needed to start."
elif ls /sys/devices/system/cpu/cpu*/cpu_capacity >/dev/null 2>&1; then
  if [ "$(cat /sys/devices/system/cpu/cpu*/cpu_capacity 2>/dev/null | sort -u | wc -l)" -gt 1 ]; then
    info "big.LITTLE CPU: cores of different capacity."
  fi
fi

# Frequency scaling
GOVS="$(cat /sys/devices/system/cpu/cpufreq/policy*/scaling_governor 2>/dev/null | sort | uniq -c | awk '{printf "%s%s×%s", (NR>1?", ":""), $1, $2}')"
DRIVER="$(readf /sys/devices/system/cpu/cpufreq/policy0/scaling_driver)"
EPP="$(cat /sys/devices/system/cpu/cpufreq/policy*/energy_performance_preference 2>/dev/null | sort -u | tr '\n' ' ' | sed 's/ $//')"
if [ -n "$GOVS" ]; then
  info "Frequency driver ${DRIVER:-?} · governor $GOVS${EPP:+ · energy preference $EPP}"
  case "$EPP" in
    *power*) warn "Energy preference '$EPP' favours battery over response time." ;;
  esac
  case "$DRIVER:$GOVS" in
    acpi-cpufreq:*powersave*|cpufreq-dt:*powersave*)
      bad "Governor 'powersave' pins this CPU to its lowest clock."
      rec "Use the 'performance' power profile or governor during sets (see the power profile advice)." ;;
  esac
else
  info "No CPU frequency scaling information (virtual machine or fixed clock)"
fi

PROFILE=
if have powerprofilesctl; then
  PROFILE="$(powerprofilesctl get 2>/dev/null)"
  case "$PROFILE" in
    performance) ok "Power profile: performance"; ADD 1 ;;
    balanced) info "Power profile: balanced" ;;
    power-saver) bad "Power profile: power-saver"; ADD -1 ;;
  esac
  if [ "$PROFILE" != performance ]; then
    rec "Hold the performance power profile only while you play: turn on ${B}Use the performance power profile in Performance mode${N} in recordbox's preferences. recordbox then asks power-profiles-daemon for it in Performance mode and lets go when you leave Performance mode or quit. From a terminal, 'powerprofilesctl launch -p performance -r \"DJ set\" ./recordbox' holds it for the whole session instead. Costs battery and heat."
  fi
elif have tuned-adm; then
  PROFILE="$(tuned-adm active 2>/dev/null | sed -n 's/^Current active profile: //p')"
  info "tuned profile: ${PROFILE:-none}"
  case "$PROFILE" in *latency*|*realtime*) ADD 1 ;; esac
  rec "With tuned, 'sudo tuned-adm profile latency-performance' keeps the CPU out of deep idle states during sets; 'sudo tuned-adm profile balanced' undoes it. recordbox's power profile option needs power-profiles-daemon instead."
else
  info "No power-profiles-daemon or tuned found: recordbox's performance power profile option has nothing to ask"
  [ "$APT" = 1 ] && pkg power-profiles-daemon
fi

ONBATT=0
for s in /sys/class/power_supply/*; do
  [ -r "$s/type" ] || continue
  if [ "$(cat "$s/type")" = "Mains" ] && [ "$(readf "$s/online")" = "0" ]; then ONBATT=1; fi
done
if [ "$ONBATT" = 1 ]; then
  warn "Running on battery: many laptops lower clocks and wake-up responsiveness. Plug in for sets."; ADD -1
fi

IDLE_DRIVER="$(readf /sys/devices/system/cpu/cpuidle/current_driver)"
DEEPEST=0
for f in /sys/devices/system/cpu/cpu0/cpuidle/state*/latency; do
  [ -r "$f" ] || continue
  d="$(dirname "$f")"
  [ "$(readf "$d/disable")" = "1" ] && continue
  l="$(cat "$f")"; [ "$l" -gt "$DEEPEST" ] && DEEPEST="$l"
done
if [ -n "$IDLE_DRIVER" ] && [ "$IDLE_DRIVER" != none ]; then
  if [ "$DEEPEST" -gt 150 ]; then
    info "CPU idle driver $IDLE_DRIVER · deepest enabled state takes ${DEEPEST} µs to wake. Only matters at 64–128 frames."
  else
    info "CPU idle driver $IDLE_DRIVER · deepest enabled state wakes in ${DEEPEST} µs"
  fi
fi

# --------------------------------------------------------------------------
head1 "Memory"
MEM_GB="$(awk '/^MemTotal:/{printf "%.1f", $2/1048576}' /proc/meminfo)"
info "Memory: ${MEM_GB} GB · swappiness $(readf /proc/sys/vm/swappiness)"
THP="$(readf /sys/kernel/mm/transparent_hugepage/enabled)"
case "$THP" in
  *"[always]"*)
    warn "Transparent huge pages: always. Memory compaction can stall threads that allocate."
    rec "Optional: 'echo madvise | sudo tee /sys/kernel/mm/transparent_hugepage/enabled' (until reboot). recordbox's audio thread does not allocate, so this mainly helps the interface." ;;
  *) [ -n "$THP" ] && info "Transparent huge pages: $(printf '%s' "$THP" | sed -n 's/.*\[\([a-z]*\)\].*/\1/p')" ;;
esac

# --------------------------------------------------------------------------
head1 "Realtime permissions (for direct hardware outputs)"
RTPRIO="$(ulimit -r 2>/dev/null || echo 0)"
MEMLOCK="$(ulimit -l 2>/dev/null || echo 0)"
GROUPS_NOW=" $(id -nG 2>/dev/null) "
RTKIT=0
if have systemctl && systemctl is-active --quiet rtkit-daemon 2>/dev/null; then RTKIT=1
elif pgrep -x rtkit-daemon >/dev/null 2>&1; then RTKIT=1; fi
if [ "$RTPRIO" = "unlimited" ] || [ "${RTPRIO:-0}" -ge 70 ] 2>/dev/null; then
  ok "rtprio limit $RTPRIO: recordbox can give its audio thread SCHED_FIFO 70 directly"; ADD 1; RTOK=direct
elif [ "${RTPRIO:-0}" -gt 0 ] 2>/dev/null; then
  ok "rtprio limit $RTPRIO: recordbox uses SCHED_FIFO $RTPRIO"; ADD 1; RTOK=direct
elif [ "$RTKIT" = 1 ]; then
  ok "rtkit-daemon is running: recordbox gets SCHED_FIFO (usually 20) through RealtimeKit"; ADD 1; RTOK=rtkit
else
  bad "No rtprio allowance and no rtkit-daemon: the audio thread stays at normal priority"; RTOK=none
  [ "$APT" = 1 ] && pkg rtkit
  rec "Install rtkit ('sudo apt-get install rtkit'), or give the audio group a realtime allowance (below)."
fi
case "$GROUPS_NOW" in
  *" audio "*) info "You are in the audio group" ;;
  *)
    info "You are not in the audio group"
    if [ "$RTOK" != direct ]; then
      rec "Optional, for a direct allowance: create /etc/security/limits.d/95-audio.conf with '@audio - rtprio 90', add yourself with 'sudo usermod -aG audio \$USER', then log out and in. Every program you run can then take realtime priority. Don't add 'memlock unlimited' just for recordbox: it doesn't lock its memory."
    fi ;;
esac
info "memlock limit: $MEMLOCK KiB (recordbox prefaults its buffers instead of locking memory)"
info "Realtime applies to direct hardware outputs (hw:…) only. Through PipeWire or PulseAudio, the sound server's own realtime threads do this job."

# --------------------------------------------------------------------------
head1 "Audio stack"
PW=0; PULSE=0; JACK=0
pgrep -x pipewire >/dev/null 2>&1 && PW=1
pgrep -x pulseaudio >/dev/null 2>&1 && PULSE=1
pgrep -x jackd >/dev/null 2>&1 || pgrep -x jackdbus >/dev/null 2>&1 && JACK=1
SERVER=0; [ "$PW" = 1 ] || [ "$PULSE" = 1 ] && SERVER=1
PW_RATE=; PW_QUANT=; PW_MINQ=; PW_FORCEQ=; PW_RATES=
if [ "$PW" = 1 ]; then
  PW_VER="$(pipewire --version 2>/dev/null | sed -n 's/.*libpipewire \([0-9.]*\).*/\1/p' | head -1)"
  ok "PipeWire ${PW_VER:-?} is running$(pgrep -x wireplumber >/dev/null 2>&1 && printf ' with WirePlumber')"
  if have pw-metadata; then
    META="$(pw-metadata -n settings 0 2>/dev/null)"
    getm() { printf '%s\n' "$META" | sed -n "s/.*key:'$1' value:'\([^']*\)'.*/\1/p" | head -1; }
    PW_RATE="$(getm clock.rate)"; PW_QUANT="$(getm clock.quantum)"; PW_MINQ="$(getm clock.min-quantum)"
    PW_FORCEQ="$(getm clock.force-quantum)"; PW_RATES="$(getm clock.allowed-rates)"
    [ "$PW_FORCEQ" = 0 ] && PW_FORCEQ=
    info "Graph clock ${PW_RATE:-?} Hz · default quantum ${PW_QUANT:-?} · minimum ${PW_MINQ:-?}${PW_FORCEQ:+ · forced $PW_FORCEQ}${PW_RATES:+ · allowed rates $PW_RATES}"
    if [ -n "$PW_QUANT" ] && [ -n "$PW_RATE" ] && [ "$PW_RATE" -gt 0 ]; then
      info "A client that doesn't ask for less gets ${PW_QUANT} frames ≈ $(awk -v q="$PW_QUANT" -v r="$PW_RATE" 'BEGIN{printf "%.1f", 1000*q/r}') ms per cycle"
    fi
    [ -n "$PW_FORCEQ" ] && warn "The quantum is forced to $PW_FORCEQ frames (clock.force-quantum): recordbox's buffer size can't change how small PipeWire runs. 'pw-metadata -n settings 0 clock.force-quantum 0' lifts it."
  else
    info "pw-metadata not found: can't read the graph's quantum"
    [ "$APT" = 1 ] && pkg pipewire-bin
  fi
elif [ "$PULSE" = 1 ]; then
  info "PulseAudio is running (not PipeWire): 'default' adds PulseAudio's buffering. For low latency, use a direct hw: output."
else
  info "No sound server running: recordbox talks to ALSA directly"
fi
[ "$JACK" = 1 ] && warn "A JACK server is running and may hold the sound card; recordbox outputs through ALSA, not JACK."

CARDS=()
USB_CARDS=()
if [ -r /proc/asound/cards ]; then
  while read -r num id name; do
    [ -n "$num" ] || continue
    CARDS+=("$num:$id:$name")
    [ -e "/proc/asound/card$num/usbid" ] && USB_CARDS+=("$id")
  done < <(sed -n 's/^ *\([0-9]\+\) \[\([^] ]*\) *\]: \(.*\)/\1 \2 \3/p' /proc/asound/cards)
fi
if [ "${#CARDS[@]}" -eq 0 ]; then
  info "No ALSA sound cards found"
else
  for c in "${CARDS[@]}"; do
    IFS=: read -r num id name <<<"$c"
    usb=; [ -e "/proc/asound/card$num/usbid" ] && usb=" (USB)"
    info "Card $num: $name$usb → direct output in recordbox: ${B}hw:CARD=$id,DEV=0${N}"
  done
fi
if [ "${#USB_CARDS[@]}" -gt 0 ]; then
  LL="$(readf /sys/module/snd_usb_audio/parameters/lowlatency)"
  case "$LL" in
    Y|1) ok "snd-usb-audio low-latency mode is on" ;;
    N|0) warn "snd-usb-audio low-latency mode is off"
         rec "USB audio: 'options snd-usb-audio lowlatency=1' in /etc/modprobe.d/snd-usb-audio.conf (kernel 5.15+), then replug or reboot." ;;
  esac
  info "Plug the USB interface straight into the computer (no hub), away from busy USB disks or webcams."
fi

# Interrupts
IRQ_LINES="$(grep -iE 'snd|hda|azx|xhci|ehci|usb' /proc/interrupts 2>/dev/null | awk '{n=0; for(i=2;i<=NF;i++) if($i ~ /^[0-9]+$/) n+=$i; $1=$1; printf "%s %s\n", n, $0}' | sort -rn | head -4 | cut -d' ' -f2- | awk '{print $1, $NF}')"
if [ -n "$IRQ_LINES" ]; then
  info "Busiest sound/USB interrupts: $(printf '%s' "$IRQ_LINES" | tr '\n' ';' | sed 's/;$//; s/;/; /g')"
fi
if [ "$THREADIRQS" = 1 ]; then
  if have systemctl && systemctl is-active --quiet rtirq 2>/dev/null; then
    ok "rtirq raises sound and USB interrupt threads above applications"
  else
    info "rtirq is not active: interrupt threads run at their default priority 50"
    [ "$APT" = 1 ] && pkg rtirq-init
    rec "Optional: with threadirqs, 'sudo apt-get install rtirq-init' raises the sound and USB interrupt threads above recordbox's audio thread at 70. Check that RTIRQ_NAME_LIST in /etc/default/rtirq names your card's interrupt as /proc/interrupts shows it."
  fi
fi
if have systemctl && systemctl is-active --quiet irqbalance 2>/dev/null; then
  info "irqbalance is active: it may move the USB or sound interrupt between CPUs. That's usually fine."
fi

# Graphics: affects the interface, not the audio thread, but shares the CPU
head1 "Graphics"
GPU_DRIVERS="$(for d in /sys/class/drm/card[0-9]*/device/driver; do [ -e "$d" ] && basename "$(readlink -f "$d")"; done 2>/dev/null | sort -u | tr '\n' ' ' | sed 's/ $//')"
if [ -n "$GPU_DRIVERS" ]; then
  info "GPU driver(s): $GPU_DRIVERS"
  case " $GPU_DRIVERS " in
    *" nvidia "*) [ "$PREEMPT" = rt ] && warn "NVIDIA's proprietary driver on a PREEMPT_RT kernel needs IGNORE_PREEMPT_RT_PRESENCE=1 at build time and is not officially supported." ;;
  esac
else
  info "No GPU information (virtual machine or no DRM device)"
fi
if have glxinfo; then
  RENDERER="$(glxinfo -B 2>/dev/null | sed -n 's/.*OpenGL renderer string: //p')"
  case "$RENDERER" in
    *llvmpipe*|*softpipe*) warn "Software rendering ($RENDERER): the interface uses CPU time the audio may need. Install the GPU driver." ;;
    "") ;;
    *) info "Renderer: $RENDERER" ;;
  esac
fi

# --------------------------------------------------------------------------
head1 "recordbox"
DATA="${PREPDECK_DATA:-${XDG_DATA_HOME:-$HOME/.local/share}/Recordbox}"
LOG="$DATA/logs/recordbox.log"
# recordbox keeps recordbox.log and four older files, recordbox.1.log being the newest of those.
LOGS=()
for i in 4 3 2 1; do [ -r "$DATA/logs/recordbox.$i.log" ] && LOGS+=("$DATA/logs/recordbox.$i.log"); done
[ -r "$LOG" ] && LOGS+=("$LOG")
logs() { cat "${LOGS[@]}" 2>/dev/null; }
R_DEVICE=; R_RATE=; R_BUF=; R_PERIOD=; R_CUR=; R_RT=; R_XRUNS=; R_OVER=; R_DEMOTED=0
if [ "${#LOGS[@]}" -gt 0 ]; then
  # Everything after the last output opening belongs to that output.
  AT="$(logs | grep -an 'audio output opened:' | tail -1 | cut -d: -f1)"
  if [ -n "$AT" ]; then
    since() { logs | tail -n +"$AT"; }
    OPENED="$(since | head -1)"
    R_DEVICE="$(printf '%s' "$OPENED" | sed -n 's/.*audio output opened: \([^·]*\) ·.*/\1/p' | sed 's/ *$//')"
    R_RATE="$(printf '%s' "$OPENED" | sed -n 's/.* \([0-9]\+\) Hz ·.*/\1/p')"
    R_BUF="$(printf '%s' "$OPENED" | sed -n 's/.*· buffer \([0-9]\+ frames\|default\).*/\1/p')"
    R_PERIOD="$(printf '%s' "$OPENED" | sed -n 's/.*· period \([0-9]\+\) frames.*/\1/p')"
    case "$R_BUF" in *" frames") R_CUR="${R_BUF% frames}" ;; esac   # the size the user chose
    info "Last output: ${R_DEVICE:-?} · ${R_RATE:-?} Hz · buffer ${R_BUF:-?}${R_PERIOD:+ · period $R_PERIOD frames}"
    TIMING="$(since | grep -a 'Audio output timing' | tail -1)"
    if [ -n "$TIMING" ]; then
      R_XRUNS="$(printf '%s' "$TIMING" | sed -n 's/.*driver XRUNs \([0-9]\+\).*/\1/p')"
      R_OVER="$(printf '%s' "$TIMING" | sed -n 's/.*over-budget callbacks \([0-9]\+\).*/\1/p')"
      if [ "${R_XRUNS:-0}" -gt 0 ] || [ "${R_OVER:-0}" -gt 0 ]; then
        warn "Last session: ${R_XRUNS:-0} driver XRUNs (audible gaps) and ${R_OVER:-0} callbacks over budget"
      else
        ok "Last session: no driver XRUNs and no callbacks over budget"
      fi
    fi
    if since | grep -aq 'SIGXCPU'; then
      R_DEMOTED=1
      warn "The audio thread exceeded its realtime CPU limit and dropped to normal priority: the buffer is too small for this machine's load"
    fi
  else
    info "The log has no output yet: play a track once, then run this again"
  fi
  R_RT="$(logs | grep -a 'Audio thread realtime priority' | tail -1 | sed 's/^.*Audio thread/Audio thread/')"
  [ -n "$R_RT" ] && info "$R_RT"
else
  info "No recordbox log at $LOG yet (or recordbox stores its data elsewhere via PREPDECK_DATA)"
fi

# --------------------------------------------------------------------------
LAT_MAX=
if [ "$LATENCY_SECS" -gt 0 ]; then
  head1 "Scheduling latency (${LATENCY_SECS} s)"
  if ! have cyclictest; then
    warn "cyclictest is not installed"
    [ "$APT" = 1 ] && pkg rt-tests
  else
    info "Measuring with cyclictest at realtime priority 80. For a realistic figure, run it with recordbox playing, effects on and a browser open; 'stress-ng --cpu 0 --io 2 --timeout ${LATENCY_SECS}s' in a second terminal adds a worst case."
    OUT="$(cyclictest --mlockall --smp --priority=80 --interval=500 --distance=0 --duration="${LATENCY_SECS}" --quiet 2>&1)" || OUT="$(cyclictest --smp --priority=80 --interval=500 --distance=0 --duration="${LATENCY_SECS}" --quiet 2>&1)" || OUT=
    if printf '%s' "$OUT" | grep -q 'Max:'; then
      LAT_MAX="$(printf '%s\n' "$OUT" | sed -n 's/.*Max: *\([0-9]\+\).*/\1/p' | sort -n | tail -1)"
      LAT_AVG="$(printf '%s\n' "$OUT" | sed -n 's/.*Avg: *\([0-9]\+\).*/\1/p' | sort -n | tail -1)"
      if [ "$LAT_MAX" -le 100 ]; then ok "Worst wake-up ${LAT_MAX} µs (average ${LAT_AVG} µs): fine for 64-frame buffers"; ADD 2
      elif [ "$LAT_MAX" -le 300 ]; then ok "Worst wake-up ${LAT_MAX} µs (average ${LAT_AVG} µs): fine for 128 frames"; ADD 1
      elif [ "$LAT_MAX" -le 1000 ]; then warn "Worst wake-up ${LAT_MAX} µs (average ${LAT_AVG} µs): use 256 frames or more"
      else bad "Worst wake-up ${LAT_MAX} µs (average ${LAT_AVG} µs): something stalls the CPU (power management, a driver, SMIs). Use 512 frames and look at the fixes above."; ADD -2
      fi
    else
      warn "cyclictest could not run at realtime priority (no rtprio allowance?): $(printf '%s' "$OUT" | tail -1)"
    fi
  fi
fi

# --------------------------------------------------------------------------
head1 "Suggested recordbox settings (Preferences → Audio)"
RATE_SUG=48000
[ -n "$PW_RATE" ] && RATE_SUG="$PW_RATE"
# How the last output reached the card: through the sound server, or straight to ALSA.
case "$R_DEVICE" in
  hw:*|plughw:*) VIA_SERVER=0 ;;
  ""|default|pipewire|pulse) VIA_SERVER="$SERVER" ;;
  *) VIA_SERVER=0 ;;   # other ALSA plugins (sysdefault, front, dmix …)
esac
STEPS="64 128 256 512 1024 2048 4096"   # the sizes Preferences → Audio offers
step_up() { local s; for s in $STEPS; do [ "$s" -gt "$1" ] && { echo "$s"; return; }; done; echo 4096; }
pick() {  # buffer frames for a readiness score
  if [ "$1" -ge 6 ]; then echo 64; elif [ "$1" -ge 3 ]; then echo 128; elif [ "$1" -ge 1 ]; then echo 256; else echo 512; fi
}
DIRECT_BUF="$(pick "$SCORE")"
if [ -n "$LAT_MAX" ]; then  # never below what the measured wake-up latency supports
  if [ "$LAT_MAX" -le 100 ]; then FLOOR=64; elif [ "$LAT_MAX" -le 300 ]; then FLOOR=128; elif [ "$LAT_MAX" -le 1000 ]; then FLOOR=256; else FLOOR=512; fi
  [ "$DIRECT_BUF" -lt "$FLOOR" ] && DIRECT_BUF="$FLOOR"
fi
SERVER_BUF=$(( DIRECT_BUF < 128 ? 128 : DIRECT_BUF ))
[ "${#USB_CARDS[@]}" -gt 0 ] && [ "$DIRECT_BUF" -lt 128 ] && [ -z "$LAT_MAX" ] && DIRECT_BUF=128
[ "$RTOK" = none ] && [ "$DIRECT_BUF" -lt 256 ] && DIRECT_BUF=256
if [ "$R_DEMOTED" = 1 ] || [ "${R_XRUNS:-0}" -gt 0 ]; then
  # One size above the one that failed; never smaller than the suggestion above.
  if [ -n "$R_CUR" ]; then
    UP="$(step_up "$R_CUR")"
    if [ "$VIA_SERVER" = 1 ]; then
      [ "$SERVER_BUF" -lt "$UP" ] && SERVER_BUF="$UP"
    else
      [ "$DIRECT_BUF" -lt "$UP" ] && DIRECT_BUF="$UP"
    fi
  else
    DIRECT_BUF="$(step_up "$DIRECT_BUF")"; SERVER_BUF="$(step_up "$SERVER_BUF")"
  fi
fi
ms() { awk -v b="$1" -v r="$2" 'BEGIN{printf "%.1f", 1000*b/r}'; }
info "Readiness score $SCORE (kernel preemption, CPU, power, realtime access, latency test)"
printf '  %sSample rate:%s %s Hz%s\n' "$B" "$N" "$RATE_SUG" "$([ -n "$PW_RATE" ] && printf ' (the PipeWire clock, so it does not resample)')"
if [ "$SERVER" = 1 ]; then
  printf '  %sShared output (default / pipewire):%s buffer %s frames ≈ %s ms per period. Other applications, system sounds and Bluetooth keep working.\n' "$B" "$N" "$SERVER_BUF" "$(ms "$SERVER_BUF" "$RATE_SUG")"
  info "Don't leave the buffer on 'device default' here: PipeWire then runs at its default quantum${PW_QUANT:+ ($PW_QUANT frames)}, and an explicit size asks it for that latency instead. New installs start at 256 frames; settings saved by earlier versions keep 'device default'."
  [ -n "$PW_MINQ" ] && [ "$PW_MINQ" -gt "$SERVER_BUF" ] 2>/dev/null && info "PipeWire's minimum quantum is $PW_MINQ frames, so it won't run smaller than that."
fi
if [ "${#CARDS[@]}" -gt 0 ] || [ "${R_DEVICE#hw:}" != "$R_DEVICE" ]; then
  printf '  %sDirect output (hw:CARD=…,DEV=0) with Exclusive mode (direct to the sound card):%s buffer %s frames ≈ %s ms per period, about %s ms queued. Lowest latency, and recordbox can run its audio thread at realtime priority.\n' \
    "$B" "$N" "$DIRECT_BUF" "$(ms "$DIRECT_BUF" "$RATE_SUG")" "$(ms $((DIRECT_BUF * 2)) "$RATE_SUG")"
  info "Exclusive mode reserves the card, so PipeWire or PulseAudio lets go of it. While it's on, other applications and system sounds can't play through that card and Bluetooth outputs aren't available; they return when you turn it off or quit recordbox."
  [ "$SERVER" = 1 ] && info "Without Exclusive mode the sound server keeps the card busy: turn the card's profile Off yourself (pavucontrol → Configuration, or 'pactl list short cards' for its name and 'pactl set-card-profile <name> off') before choosing hw:, and back on afterwards."
fi
info "Then, while practising (not at a gig), press Check buffer size… in Preferences → Audio: it steps the buffer down while you play, about a minute per size, and recommends the smallest size without XRUNs plus one step of margin. Each step reopens the output, a short gap; nothing changes until you confirm."
info "Or play your busiest set-up (four decks, effects, waveforms) for 30 minutes and run this script again. XRUNs → one size up. None over a whole set → you can try one size down."
if [ "$R_BUF" = default ]; then
  if [ "$VIA_SERVER" = 1 ]; then
    if [ "${R_XRUNS:-0}" -gt 0 ] && [ "$SERVER_BUF" -gt 256 ]; then
      ACTION="choose $SERVER_BUF frames under Buffer size"   # it already had XRUNs
    elif [ "$SERVER_BUF" != 256 ]; then
      ACTION="click ${B}Use 256 frames${N} (for this machine the check suggests $SERVER_BUF frames, under Buffer size)"
    else
      ACTION="click ${B}Use 256 frames${N}"
    fi
    rec "recordbox's buffer is on 'device default' through the sound server, which then runs at its default quantum${PW_QUANT:+ of $PW_QUANT frames}. In Preferences → Audio, $ACTION, then confirm it with ${B}Check buffer size…${N}"
  elif [ -n "$R_DEVICE" ]; then
    case "$R_DEVICE" in hw:*|plughw:*) WHERE="the direct output $R_DEVICE" ;; *) WHERE="the ALSA output '$R_DEVICE'" ;; esac
    rec "recordbox's buffer is on 'device default' on $WHERE: choose $DIRECT_BUF frames under Buffer size in Preferences → Audio, then confirm it with ${B}Check buffer size…${N}"
  fi
fi

# --------------------------------------------------------------------------
head1 "Recommendations"
if [ "${#RECS[@]}" -eq 0 ]; then ok "Nothing to change."; fi
i=1; for r in ${RECS[@]+"${RECS[@]}"}; do printf '  %d. %s\n' "$i" "$r"; i=$((i + 1)); done
if [ "$APT" = 1 ]; then
  pkg rt-tests alsa-utils
  [ "$PW" = 1 ] && pkg pipewire-bin
  printf '\n  %sUseful packages:%s sudo apt-get install %s\n' "$B" "$N" "${PKGS[*]}"
  info "rt-tests: cyclictest for --latency-test · alsa-utils: aplay -l · pipewire-bin: pw-top shows each client's quantum and errors (ERR column) live."
  info "Optional: stress-ng (load while testing), mesa-utils (glxinfo), lm-sensors (thermal throttling), linux-tools-generic on Ubuntu or linux-cpupower on Debian (cpupower)."
fi
SELF_DIR="$(cd "$(dirname "$0")" 2>/dev/null && pwd)"
if [ -n "$SELF_DIR" ] && [ -r "$SELF_DIR/../LINUX-LOW-LATENCY.md" ]; then
  GUIDE="$(cd "$SELF_DIR/.." && pwd)/LINUX-LOW-LATENCY.md"
else
  GUIDE="https://github.com/fantuz/recordbox/blob/main/docs/LINUX-LOW-LATENCY.md"
fi
info "What each setting costs, and optional system-wide steps: $GUIDE"
printf '\n%sThis script changed nothing on your system.%s\n' "$D" "$N"
exit 0
