#!/bin/sh
# Run inside an isolated container with nginx, curl and /input mounted read-only
# from backend/deployment. No listener is published outside the container.
set -eu
mkdir -p /tmp/admission
cp /etc/nginx/fastcgi_params /tmp/admission/fastcgi_params
cat > /tmp/admission/nginx.conf <<'EOF'
pid /tmp/admission/nginx.pid;
error_log /tmp/admission/error.log;
events { worker_connections 128; }
http {
    satisfy any;
    auth_request /_synthetic_auth;
    include /tmp/admission/example.conf;
}
EOF
# Add only a synthetic successful authorization endpoint. Keep all other
# directives from the exact illustration.
sed '/server_name localhost;/a\
    location = /_synthetic_auth { return 204; }' \
    /input/account-admission.nginx.example > /tmp/admission/example.conf
nginx -t -c /tmp/admission/nginx.conf
nginx -c /tmp/admission/nginx.conf
code=$(curl -s -o /dev/null -w '%{http_code}' http://127.0.0.1:18080/viewerauth/login.php)
test "$code" = 403 || { echo "expected 403, got $code"; exit 1; }
echo "inherited satisfy any and successful auth: account denied ($code)"
nginx -s stop -c /tmp/admission/nginx.conf
sleep 1
# Positive control: without the explicit safeguard auth succeeds and nginx
# reaches the deliberately absent FastCGI socket, producing 502, not 403.
sed -i '/^[[:space:]]*satisfy all;/d' /tmp/admission/example.conf
nginx -t -c /tmp/admission/nginx.conf
nginx -c /tmp/admission/nginx.conf
code=$(curl -s -o /dev/null -w '%{http_code}' http://127.0.0.1:18080/viewerauth/login.php)
test "$code" = 502 || { echo "positive control: expected 502, got $code"; exit 1; }
echo "positive control without satisfy all reached the absent upstream ($code)"
nginx -s stop -c /tmp/admission/nginx.conf
