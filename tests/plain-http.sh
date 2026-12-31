#!/usr/bin/env bash
# Whoever asks Traefik over plain HTTP is sent on to HTTPS for this once, by an answer no browser
# keeps, and goes round in no circle; and the port that does it still answers a certificate
# authority, here Let's Encrypt's own test server, which gives Traefik a certificate for a name
# after asking there. On the image plugin.toml pins, with the configuration it starts from.
set -euo pipefail
cd "$(dirname "$0")/.."

image="$(sed -n 's/^image *= *"\(.*\)"/\1/p' plugin.toml | head -1)"
image="$image@$(sed -n 's/^digest *= *"\(.*\)"/\1/p' plugin.toml | head -1)"
pebble="ghcr.io/letsencrypt/pebble@sha256:0c81f05db371f436c97fb894bd6d2ab8fc9c8e2ce40f8bef8a8e15941bcd75ef"
name=requests.home.local
public=requests.home.example
secure=":8443"
network=traefik-plain-http
work="$(mktemp -d)"
chmod 755 "$work"
trap 'docker rm -f traefik-plain pebble seerr >/dev/null 2>&1; docker network rm "$network" >/dev/null 2>&1' EXIT
docker network create "$network" >/dev/null
docker run -d --name seerr --network "$network" docker.io/library/python:3.13-alpine \
  python3 -u -c '
import http.server
class Answer(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200)
        self.send_header("Content-Length", "2")
        self.end_headers()
        self.wfile.write(b"in")
http.server.HTTPServer(("", 5055), Answer).serve_forever()' >/dev/null

fails() {
  docker logs traefik-plain 2>&1 | tail -20
  echo "::error::$1"
  exit 1
}

asked() {
  local method="$1" host="$2"
  curl -s -m 20 -o /dev/null -D - -X "$method" --resolve "$host:18080:127.0.0.1" \
    "http://$host:18080/invitation/a?b=c" | tr -d '\r'
}

sent_on() {
  local method="$1" host="$2" expected="$3" answered
  answered="$(asked "$method" "$host")"
  echo "== $method of $host over plain HTTP"
  echo "$answered"
  grep -q "^HTTP/1.1 $expected " <<<"$answered" || fails "$method is not answered $expected"
  grep -qixF "location: https://$host$secure/invitation/a?b=c" <<<"$answered" \
    || fails "$method is not sent to HTTPS at the same address"
  grep -qixF "cache-control: no-store" <<<"$answered" \
    || fails "a browser may keep the answer to $method"
}

arrives() {
  local host="$1" came
  came="$(curl -skL -m 30 --max-redirs 5 -o /dev/null -w '%{http_code} %{num_redirects}' \
    --resolve "$host:18080:127.0.0.1" --connect-to "$host${secure:-:443}:127.0.0.1:18443" \
    "http://$host:18080/invitation/a?b=c")" || true
  [[ "$came" = "200 1" ]] || fails "$host over plain HTTP came to $came, not the service after one redirect"
  echo "$host over plain HTTP: the service after one redirect"
}

starts() {
  docker rm -f traefik-plain >/dev/null 2>&1 || true
  chmod -R a+rX "$work/traefik"
  docker run -d --name traefik-plain --network "$network" --network-alias "$public" \
    -p 127.0.0.1:18443:8443 -p 127.0.0.1:18080:8080 "$@" \
    -v "$work/traefik:/etc/traefik:ro" "$image" >/dev/null
  for _ in $(seq 1 30); do
    [[ "$(asked GET "$name" || true)" == *ocation* ]] && return 0
    sleep 1
  done
  fails "Traefik sends nobody on"
}

routed() {
  local host="$1" tls="$2"
  cp config/traefik/traefik.toml "$work/traefik/traefik.toml"
  { cat config/traefik/dynamic.toml; cat <<TOML; } > "$work/traefik/dynamic.toml"

[http.routers.route-0]
rule = "Host(\`$host\`)"
entryPoints = ["websecure"]
service = "route-0"
[http.routers.route-0.tls]
$tls
[[http.services.route-0.loadBalancer.servers]]
url = "http://seerr:5055"
TOML
}

started() {
  mkdir "$work/traefik"
  routed "$name" ""
  starts
}

certified() {
  routed "$public" 'certResolver = "house"'
  cat >> "$work/traefik/traefik.toml" <<'TOML'

[certificatesResolvers.house.acme]
caServer = "https://pebble:14000/dir"
email = "house@home.example"
storage = "/tmp/acme.json"
[certificatesResolvers.house.acme.httpChallenge]
entryPoint = "web"
TOML
  starts -v "$work/authority.pem:/authority.pem:ro" -e LEGO_CA_CERTIFICATES=/authority.pem
}

started
sent_on GET "$name" 302
sent_on POST "$name" 307
arrives "$name"

cat > "$work/pebble.json" <<'JSON'
{"pebble": {"listenAddress": "0.0.0.0:14000", "managementListenAddress": "0.0.0.0:15000",
  "certificate": "test/certs/localhost/cert.pem", "privateKey": "test/certs/localhost/key.pem",
  "httpPort": 8080, "tlsPort": 5001, "ocspResponderURL": "", "externalAccountBindingRequired": false}}
JSON
chmod 644 "$work/pebble.json"
docker run -d --name pebble --network "$network" -e PEBBLE_VA_NOSLEEP=1 -e PEBBLE_WFE_NONCEREJECT=0 \
  -v "$work/pebble.json:/house.json:ro" "$pebble" -config /house.json >/dev/null
docker cp pebble:/test/certs/pebble.minica.pem "$work/authority.pem"
chmod 644 "$work/authority.pem"

certified
issuer=""
for _ in $(seq 1 60); do
  issuer="$(openssl s_client -connect 127.0.0.1:18443 -servername "$public" </dev/null 2>/dev/null \
    | openssl x509 -noout -issuer 2>/dev/null || true)"
  [[ "$issuer" == *Pebble* ]] && break
  sleep 2
done
docker logs pebble > "$work/authority.log" 2>&1
grep -F "http://$public:8080/.well-known/acme-challenge/" "$work/authority.log" \
  || { tail -20 "$work/authority.log"; fails "the authority did not ask over plain HTTP"; }
[[ "$issuer" == *Pebble* ]] || { tail -20 "$work/authority.log"; fails "no certificate came: $issuer"; }
echo "a certificate for $public came: $issuer"
sent_on GET "$public" 302
arrives "$public"
