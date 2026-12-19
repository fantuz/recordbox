#!/bin/sh
# Keeps rekordbox-db-helper's targeted statistics in your rekordbox library, on a schedule.
#
#   ./schedule-macos.sh install [--keep-backups N] [--weekday 0-6] [--hour 0-23] [--library PATH]
#   ./schedule-macos.sh status
#   ./schedule-macos.sh run [PATH] [--dry-run]
#   ./schedule-macos.sh uninstall
#
# install copies the helper to ~/Library/Application Support/rekordbox-db-helper and loads a
# launchd agent for you. It runs immediately, at login and weekly (Sunday 09:00 by default).
# A relative --library path is saved as an absolute path.
#
#   rekordbox-db-helper optimize --profile targeted --if-needed --keep-backups N
#
# While rekordbox, rekordboxAgent or recordbox is running it skips without reading the
# library, and while the rows are in place it changes nothing; the next run checks again.
# run starts the installed agent. With PATH or --dry-run it calls the helper directly.
# Agent output goes to ~/Library/Logs/rekordbox-db-helper.log.
# uninstall never removes library backups.
set -eu

LABEL=org.recordbox.rekordbox-db-helper
INSTALL_DIR="$HOME/Library/Application Support/rekordbox-db-helper"
PLIST="$HOME/Library/LaunchAgents/$LABEL.plist"
LOG="$HOME/Library/Logs/rekordbox-db-helper.log"
HERE=$(cd "$(dirname "$0")" && pwd)
DOMAIN="gui/$(id -u)"

die() { echo "error: $*" >&2; exit 1; }

helper_in() {
  [ -x "$1/rekordbox-db-helper" ] || die "rekordbox-db-helper is not in $1. Run this script from the extracted folder."
  echo "$1/rekordbox-db-helper"
}

xml_escape() { printf '%s' "$1" | sed -e 's/&/\&amp;/g' -e 's/</\&lt;/g' -e 's/>/\&gt;/g'; }

cmd=${1:-status}
[ $# -gt 0 ] && shift

case "$cmd" in
  install)
    keep=3; weekday=0; hour=9; library=
    while [ $# -gt 0 ]; do
      case "$1" in
        --keep-backups) keep=${2:-}; shift 2 ;;
        --weekday) weekday=${2:-}; shift 2 ;;
        --hour) hour=${2:-}; shift 2 ;;
        --library)
          case "${2:-}" in
            --*|*[[:cntrl:]]*) die "--library needs a path" ;;
            *[![:space:]]*) library=$2 ;;
            *) die "--library needs a path" ;;
          esac
          case "$library" in /*) ;; *) library="$(pwd -P)/$library" ;; esac
          shift 2 ;;
        *) die "unknown option $1" ;;
      esac
    done
    case "$keep" in ''|*[!0-9]*) die "--keep-backups needs a whole number" ;; esac
    [ "$keep" -ge 1 ] && [ "$keep" -le 50 ] || die "--keep-backups is 1 to 50"
    case "$weekday" in [0-6]) ;; *) die "--weekday is 0 (Sunday) to 6" ;; esac
    case "$hour" in ''|*[!0-9]*) die "--hour is 0 to 23" ;; esac
    [ "$hour" -le 23 ] || die "--hour is 0 to 23"

    helper_in "$HERE" >/dev/null
    mkdir -p "$INSTALL_DIR" "$HOME/Library/LaunchAgents" "$HOME/Library/Logs"
    if [ "$HERE" != "$INSTALL_DIR" ]; then
      for f in "$HERE"/*; do [ -f "$f" ] && cp -f "$f" "$INSTALL_DIR/"; done
    fi
    exe="$INSTALL_DIR/rekordbox-db-helper"
    chmod 755 "$exe" "$INSTALL_DIR/schedule-macos.sh"
    # A downloaded archive marks its files as quarantined; the installed copy is now yours.
    xattr -d com.apple.quarantine "$exe" 2>/dev/null || true
    "$exe" help >/dev/null || die "the helper does not start"

    lib_arg=
    if [ -n "$library" ]; then lib_arg="    <string>$(xml_escape "$library")</string>
"; fi
    tmp="$PLIST.tmp.$$"
    cat > "$tmp" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>$LABEL</string>
  <key>ProgramArguments</key>
  <array>
    <string>$(xml_escape "$exe")</string>
    <string>optimize</string>
${lib_arg}    <string>--profile</string>
    <string>targeted</string>
    <string>--if-needed</string>
    <string>--keep-backups</string>
    <string>$keep</string>
  </array>
  <key>RunAtLoad</key><true/>
  <key>StartCalendarInterval</key>
  <dict>
    <key>Weekday</key><integer>$weekday</integer>
    <key>Hour</key><integer>$hour</integer>
    <key>Minute</key><integer>0</integer>
  </dict>
  <key>LowPriorityIO</key><true/>
  <key>ProcessType</key><string>Background</string>
  <key>StandardOutPath</key><string>$(xml_escape "$LOG")</string>
  <key>StandardErrorPath</key><string>$(xml_escape "$LOG")</string>
</dict>
</plist>
EOF
    plutil -lint "$tmp" >/dev/null || { rm -f "$tmp"; die "could not write a valid launchd file"; }
    launchctl bootout "$DOMAIN/$LABEL" 2>/dev/null || true
    mv -f "$tmp" "$PLIST"
    launchctl bootstrap "$DOMAIN" "$PLIST"
    echo "Installed $LABEL from $INSTALL_DIR"
    echo "It runs now, at login and weekly (weekday $weekday, $hour:00), keeping $keep backups."
    echo "Log: $LOG"
    ;;
  run)
    # A failed agent must never redirect a run to the default library.
    if [ "$#" -eq 0 ]; then
      launchctl kickstart -p "$DOMAIN/$LABEL" >/dev/null || die "could not start the installed agent. Supply a library path for a direct run."
      echo "Started. See $LOG"
      exit 0
    fi
    case "$1" in --dry-run) ;; ''|--*) die "give a library path or --dry-run" ;; esac
    exe=$(helper_in "$HERE")
    exec "$exe" optimize --profile targeted --if-needed "$@"
    ;;
  status)
    if launchctl print "$DOMAIN/$LABEL" >/dev/null 2>&1; then
      echo "Agent:   $LABEL loaded"
      launchctl print "$DOMAIN/$LABEL" | grep -E '^[[:space:]]*(state|last exit code|runs) =' | sed 's/^[[:space:]]*/         /'
    else
      echo "Agent:   not installed"
    fi
    if [ -x "$INSTALL_DIR/rekordbox-db-helper" ]; then exe="$INSTALL_DIR/rekordbox-db-helper"; else exe=$(helper_in "$HERE"); fi
    echo
    "$exe" status "$@" || true
    if [ -f "$LOG" ]; then
      echo
      echo "Last lines of $LOG:"
      tail -n 12 "$LOG" | sed 's/^/  /'
    fi
    ;;
  uninstall)
    launchctl bootout "$DOMAIN/$LABEL" 2>/dev/null && echo "Unloaded $LABEL." || echo "$LABEL was not loaded."
    rm -f "$PLIST"
    if [ -d "$INSTALL_DIR" ]; then rm -rf "$INSTALL_DIR"; echo "Removed $INSTALL_DIR. Library backups beside master.db were left in place."; fi
    ;;
  -h|--help|help)
    sed -n '2,19p' "$0" | sed 's/^# \{0,1\}//'
    ;;
  *) die "unknown command $cmd (install, status, run, uninstall)" ;;
esac
