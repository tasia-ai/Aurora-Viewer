// Structural checks only: nginx -t and isolated behavior tests are still required.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');

const source = fs.readFileSync(path.join(__dirname, '../deployment/account-admission.nginx.example'), 'utf8');
const lines = source.split(/\r?\n/).map(line => line.replace(/#.*$/, '').trim()).filter(Boolean);
let depth = 0;
for (const line of lines) {
    if (line.endsWith('{')) depth++;
    else if (line === '}') assert.ok(--depth >= 0, 'unmatched closing brace');
    else assert.ok(line.endsWith(';'), `missing semicolon: ${line}`);
}
assert.equal(depth, 0, 'unclosed block');
const text = lines.join('\n');
for (const directive of [
    'listen 127.0.0.1:18080;', 'satisfy all;', 'deny all;', 'access_log off;',
    'error_log /dev/null crit;', 'limit_conn tasia_account_conn_ip 4;',
    'limit_conn tasia_account_conn_all 32;', 'limit_req zone=tasia_account_rate_ip burst=4 nodelay;',
    'limit_req zone=tasia_account_rate_all burst=20 nodelay;',
    'limit_conn_status 429;', 'limit_req_status 429;',
]) assert.ok(lines.includes(directive), `missing ${directive}`);
assert.match(text, /limit_conn_zone \$binary_remote_addr zone=tasia_account_conn_ip:10m;/);
assert.match(text, /limit_req_zone \$binary_remote_addr zone=tasia_account_rate_ip:10m rate=2r\/s;/);
assert.match(text, /location ~ \^\/viewerauth\/\(index\|login\|logout\|session\|profile\|password\)/);
assert.doesNotMatch(text, /\breal_ip_header\b|\bset_real_ip_from\b|register|bridge-ticket/);
assert.equal((text.match(/fastcgi_pass /g) || []).length, 1);
console.log('Account admission structural checks passed; nginx syntax and behavior not tested.');
