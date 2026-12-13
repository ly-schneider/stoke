#!/bin/sh
# Starts or stops a throwaway Apache James server for the live-server tests.
#
#   crates/stoke-sync/tests/live/james.sh start   # IMAP 127.0.0.1:2143, SMTP 127.0.0.1:2025
#   crates/stoke-sync/tests/live/james.sh stop
#
# Everything lives in target/mailserver/james; nothing is installed. The release zip comes
# from the Apache mirror and is checked against its published SHA-512. TLS is off: the tests
# never disable certificate checks, and a local server has no trusted certificate. SMTP
# requires AUTH. Users t01..t16@example.org, password "geheim", created through the admin
# API on 127.0.0.1:8000 with a random password for each start. Mail is kept in an embedded Derby database inside that directory.
set -eu

ROOT=$(cd "$(dirname "$0")/../../../.." && pwd)
BASE="$ROOT/target/mailserver"
DIR="$BASE/james/james-server-jpa-guice"
JAVA=${JAVA:-/opt/homebrew/opt/openjdk@21/bin/java}
VERSION=3.9.1
ZIP="$BASE/james-server-jpa-guice.zip"
SHA512=4e13ecc53916e2e0e8124db9f1cc512bf8dfd1dd71f252637314df5cdb4b43a6c3b9da28e30e579ba2b1e347304485692fbd68f6e7f7571a5f7b6faa3e4ee19a
PID="$BASE/james.pid"
ADMIN=http://127.0.0.1:8000

write_conf() {
  cat >"$DIR/conf/imapserver.xml" <<'EOF'
<?xml version="1.0"?>
<imapservers>
    <imapserver enabled="true">
        <jmxName>imapserver</jmxName>
        <bind>127.0.0.1:2143</bind>
        <connectionBacklog>200</connectionBacklog>
        <connectionLimit>0</connectionLimit>
        <connectionLimitPerIP>0</connectionLimitPerIP>
        <idleTimeInterval>120</idleTimeInterval>
        <idleTimeIntervalUnit>SECONDS</idleTimeIntervalUnit>
        <enableIdle>true</enableIdle>
        <plainAuthDisallowed>false</plainAuthDisallowed>
        <auth>
            <plainAuthEnabled>true</plainAuthEnabled>
        </auth>
    </imapserver>
</imapservers>
EOF
  cat >"$DIR/conf/smtpserver.xml" <<'EOF'
<?xml version="1.0"?>
<smtpservers>
    <smtpserver enabled="true">
        <jmxName>smtpserver-submission</jmxName>
        <bind>127.0.0.1:2025</bind>
        <connectionBacklog>200</connectionBacklog>
        <connectiontimeout>360</connectiontimeout>
        <connectionLimit>0</connectionLimit>
        <connectionLimitPerIP>0</connectionLimitPerIP>
        <auth>
            <announce>always</announce>
            <requireSSL>false</requireSSL>
            <required>true</required>
            <plainAuthEnabled>true</plainAuthEnabled>
        </auth>
        <authorizedAddresses>192.0.2.0/24</authorizedAddresses>
        <verifyIdentity>true</verifyIdentity>
        <maxmessagesize>0</maxmessagesize>
        <addressBracketsEnforcement>true</addressBracketsEnforcement>
        <smtpGreeting>Apache JAMES SMTP Server</smtpGreeting>
        <handlerchain>
            <handler class="org.apache.james.smtpserver.fastfail.ValidRcptHandler"/>
            <handler class="org.apache.james.smtpserver.CoreCmdHandlerLoader"/>
        </handlerchain>
    </smtpserver>
</smtpservers>
EOF
  cat >"$DIR/conf/webadmin.properties" <<EOF
enabled=true
port=8000
host=127.0.0.1
https.enabled=false
password=$ADMIN_PASSWORD
EOF
  # JMX's RMI server would also listen on all interfaces.
  echo "jmx.enabled=false" >"$DIR/conf/jmx.properties"
}

case "${1:-}" in
start)
  mkdir -p "$BASE"
  if [ ! -f "$ZIP" ]; then
    curl -sSfL -o "$ZIP" "https://dlcdn.apache.org/james/server/$VERSION/james-server-jpa-guice.zip"
  fi
  echo "$SHA512  $ZIP" | shasum -a 512 -c - >/dev/null
  if [ ! -d "$DIR" ]; then
    mkdir -p "$BASE/james"
    unzip -q "$ZIP" -d "$BASE/james"
  fi
  if [ -f "$PID" ] && kill -0 "$(cat "$PID")" 2>/dev/null; then
    echo "James already running (pid $(cat "$PID"))"
    exit 0
  fi
  ADMIN_PASSWORD=$(od -An -N16 -tx1 /dev/urandom | tr -d ' \n')
  write_conf
  (
    cd "$DIR"
    "$JAVA" -javaagent:james-server-jpa-app.lib/openjpa-4.1.1.jar \
      -Dworking.directory=. -Djdk.tls.ephemeralDHKeySize=2048 \
      -Dlogback.configurationFile=conf/logback.xml \
      -jar james-server-jpa-app.jar --generate-keystore >"$BASE/james.log" 2>&1 &
    echo $! >"$PID"
  )
  for _ in $(seq 1 300); do
    if nc -z 127.0.0.1 2143 2>/dev/null && nc -z 127.0.0.1 2025 2>/dev/null &&
      curl -sf -H "Password: $ADMIN_PASSWORD" "$ADMIN/domains" >/dev/null 2>&1; then
      curl -sf -X PUT -H "Password: $ADMIN_PASSWORD" "$ADMIN/domains/example.org" >/dev/null || true
      i=1
      while [ $i -le 16 ]; do
        n=$(printf "%02d" $i)
        # 409: the user exists from an earlier start (James keeps its Derby database).
        code=$(curl -s -o /dev/null -w '%{http_code}' -X PUT -H "Password: $ADMIN_PASSWORD" \
          -H 'Content-Type: application/json' -d '{"password":"geheim"}' \
          "$ADMIN/users/t$n@example.org")
        case "$code" in
        204 | 409) ;;
        *)
          echo "creating t$n@example.org failed with HTTP $code" >&2
          exit 1
          ;;
        esac
        i=$((i + 1))
      done
      echo "James $VERSION running: IMAP 127.0.0.1:2143, SMTP 127.0.0.1:2025"
      exit 0
    fi
    sleep 0.5
  done
  echo "James did not start, see $BASE/james.log" >&2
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
