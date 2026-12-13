#!/bin/sh
# Starts or stops a throwaway GreenMail server for the live-server tests.
#
#   crates/stoke-sync/tests/live/greenmail.sh start   # IMAP 127.0.0.1:3143, SMTP 127.0.0.1:3025
#   crates/stoke-sync/tests/live/greenmail.sh stop
#
# Everything lives in target/mailserver; nothing is installed. The jar comes from Maven
# Central and is checked against its published SHA-1. Users t01..t16@example.org, password
# "geheim". Mail is kept in memory and gone after stop.
set -eu

ROOT=$(cd "$(dirname "$0")/../../../.." && pwd)
DIR="$ROOT/target/mailserver"
JAVA=${JAVA:-/opt/homebrew/opt/openjdk@21/bin/java}
VERSION=2.1.17
SHA1=cce2da2ca31cdc8b503589583ca403121f1ad93a
JAR="$DIR/greenmail-standalone-$VERSION.jar"
PID="$DIR/greenmail.pid"

users() {
  i=1
  out=""
  while [ $i -le 16 ]; do
    n=$(printf "%02d" $i)
    out="$out${out:+,}t$n:geheim@example.org"
    i=$((i + 1))
  done
  echo "$out"
}

case "${1:-}" in
start)
  mkdir -p "$DIR"
  if [ ! -f "$JAR" ]; then
    curl -sSfL -o "$JAR" \
      "https://repo1.maven.org/maven2/com/icegreen/greenmail-standalone/$VERSION/greenmail-standalone-$VERSION.jar"
  fi
  echo "$SHA1  $JAR" | shasum -c - >/dev/null
  if [ -f "$PID" ] && kill -0 "$(cat "$PID")" 2>/dev/null; then
    echo "GreenMail already running (pid $(cat "$PID"))"
    exit 0
  fi
  "$JAVA" \
    -Dgreenmail.setup.test.smtp -Dgreenmail.setup.test.imap \
    -Dgreenmail.hostname=127.0.0.1 \
    -Dgreenmail.api.hostname=127.0.0.1 \
    -Dgreenmail.users="$(users)" -Dgreenmail.users.login=email \
    -jar "$JAR" >"$DIR/greenmail.log" 2>&1 &
  echo $! >"$PID"
  for _ in $(seq 1 50); do
    if nc -z 127.0.0.1 3143 2>/dev/null && nc -z 127.0.0.1 3025 2>/dev/null; then
      echo "GreenMail $VERSION running: IMAP 127.0.0.1:3143, SMTP 127.0.0.1:3025"
      exit 0
    fi
    sleep 0.2
  done
  echo "GreenMail did not start, see $DIR/greenmail.log" >&2
  exit 1
  ;;
stop)
  if [ -f "$PID" ]; then
    kill "$(cat "$PID")" 2>/dev/null || true
    rm -f "$PID"
  fi
  ;;
*)
  echo "usage: $0 start|stop" >&2
  exit 2
  ;;
esac
