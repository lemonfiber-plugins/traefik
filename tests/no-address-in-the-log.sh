#!/usr/bin/env bash
# No address somebody asks for stands in what Traefik writes, nor in any file its container keeps:
# on the image plugin.toml pins, with the configuration it starts from, while the service behind a
# name is gone, answers and hangs up half-way, asked by its name and on a port by no name. With
# every request logged, the same check finds one.
set -euo pipefail
cd "$(dirname "$0")/.."

image="$(sed -n 's/^image *= *"\(.*\)"/\1/p' plugin.toml | head -1)"
image="$image@$(sed -n 's/^digest *= *"\(.*\)"/\1/p' plugin.toml | head -1)"
name=requests.home.local
network=traefik-log-check
work="$(mktemp -d)"
chmod 755 "$work"
trap 'docker rm -f traefik-check seerr >/dev/null 2>&1; docker network rm "$network" >/dev/null 2>&1' EXIT
docker network create "$network" >/dev/null

service() {
  local program="$1"
  docker rm -f seerr >/dev/null 2>&1 || true
  [[ -n "$program" ]] || return 0
  docker run -d --name seerr --network "$network" docker.io/library/python:3.13-alpine \
    python3 -u -c "$program" >/dev/null
  for _ in $(seq 1 30); do
    docker exec seerr python3 -c 'import socket; socket.create_connection(("127.0.0.1", 5055), 1)' 2>/dev/null && return 0
    sleep 1
  done
  echo "::error::the service behind the name did not start"
  exit 1
}

answers='
import http.server
class Answer(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(302)
        self.send_header("Location", self.path)
        self.send_header("Content-Length", "0")
        self.end_headers()
    do_POST = do_GET
http.server.HTTPServer(("", 5055), Answer).serve_forever()'
hangs_up='
import socket
listening = socket.create_server(("", 5055))
while True:
    asked, _ = listening.accept()
    asked.recv(10)
    asked.close()'

asked() {
  local secret="$1" expected="$2" status
  local at="https://$name:18443/invitation/$secret"
  for more in "" "?key=$secret"; do
    status="$(curl -sk -m 20 -o /dev/null -w '%{http_code}' -e "$at" \
      --resolve "$name:18443:127.0.0.1" "$at$more")"
    [[ "$status" = "$expected" ]] || { echo "::error::$secret answered $status, not $expected"; exit 1; }
  done
  curl -sk -m 20 -o /dev/null -d "secret=$secret" --resolve "$name:18443:127.0.0.1" "$at"
  curl -sk -m 20 -o /dev/null --resolve "nobody.home.local:18443:127.0.0.1" \
    "https://nobody.home.local:18443/invitation/$secret"
  curl -s -m 20 -o /dev/null -H "Host: $name" "http://127.0.0.1:18080/invitation/$secret"
  status="$(curl -s -m 20 -o /dev/null -w '%{http_code}' "http://127.0.0.1:18090/invitation/$secret")"
  [[ "$status" = "$expected" ]] || { echo "::error::$secret answered $status on its port, not $expected"; exit 1; }
  sleep 1
}

stands() {
  local secret="$1"
  [[ "$({ docker logs traefik-check 2>&1; docker export traefik-check; } | grep -acF "$secret")" -gt 0 ]]
}

kept_out() {
  local secret="$1" expected="$2"
  asked "$secret" "$expected"
  if stands "$secret"; then
    echo "::error::an address stands in what Traefik writes"
    exit 1
  fi
}

starts() {
  docker rm -f traefik-check >/dev/null 2>&1 || true
  docker run -d --name traefik-check --network "$network" \
    -p 127.0.0.1:18443:8443 -p 127.0.0.1:18080:8080 -p 127.0.0.1:18090:8090 \
    -v "$work/traefik:/etc/traefik:ro" "$image" >/dev/null
  for _ in $(seq 1 30); do
    [[ "$(curl -s -m 2 -o /dev/null -w '%{http_code}' http://127.0.0.1:18090/)" = 502 ]] && return 0
    sleep 1
  done
  docker logs traefik-check
  echo "::error::Traefik did not start"
  exit 1
}

mkdir "$work/traefik"
printf '%s\n' '' '[entryPoints.lan-8090]' 'address = ":8090"' \
  | cat config/traefik/traefik.toml - > "$work/traefik/traefik.toml"
{ cat config/traefik/dynamic.toml; cat <<TOML; } > "$work/traefik/dynamic.toml"

[http.routers.route-0]
rule = "Host(\`$name\`)"
entryPoints = ["websecure"]
service = "route-0"
[http.routers.route-0.tls]
[http.routers.lan-8090]
rule = "PathPrefix(\`/\`)"
entryPoints = ["lan-8090"]
service = "route-0"
[[http.services.route-0.loadBalancer.servers]]
url = "http://seerr:5055"
TOML
chmod -R a+rX "$work/traefik"

service ""
starts
kept_out "gone-4f9a1c" 502
service "$answers"
kept_out "answered-4f9a1c" 302
service "$hangs_up"
kept_out "hung-up-4f9a1c" 502
echo "no address in $(docker logs traefik-check 2>&1 | wc -l) lines"

printf '%s\n' '' '[accessLog]' >> "$work/traefik/traefik.toml"
service ""
starts
asked "logged-4f9a1c" 502
stands "logged-4f9a1c" || { echo "::error::this check finds no address where Traefik writes one"; exit 1; }
echo "with every request logged: found"
