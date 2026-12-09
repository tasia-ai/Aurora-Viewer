// Loopback-only integration: all account/session values are invented in memory.
// The PHP server's output and response bodies are never logged.
const assert = require('node:assert/strict');
const { spawn, spawnSync } = require('node:child_process');
const crypto = require('node:crypto');
const fs = require('node:fs');
const net = require('node:net');
const os = require('node:os');
const path = require('node:path');

const php = process.argv[2] || 'php';
const root = path.resolve(__dirname, '../public');
const auth = path.resolve(__dirname, '../private/account/auth.php');
const temp = fs.mkdtempSync(path.join(os.tmpdir(), 'tasia-account-http-'));
const config = path.join(temp, 'config.php');
const env = { ...process.env, TASIA_ACCOUNT_PRIVATE_CONFIG: config, TASIA_ACCOUNT_DATA_DIR: temp };
let server;
let stage = 'starting';

function policy(login) {
    fs.writeFileSync(config, `<?php return ['account' => ['allow_login' => ${login}, `
        + "'allow_registration' => true, 'cookie_secure' => false]];");
}

function counts() {
    const code = `require $argv[1]; $db = tasia_account_db(); `
        + `echo $db->query('SELECT COUNT(*) FROM users')->fetchColumn() . ',' `
        + `. $db->query('SELECT COUNT(*) FROM sessions')->fetchColumn();`;
    const result = spawnSync(php, ['-r', code, auth], { env, encoding: 'utf8' });
    if (result.status !== 0) throw new Error('Fixture database count failed');
    return result.stdout.trim();
}

async function unusedPort() {
    const socket = net.createServer();
    await new Promise((resolve, reject) => {
        socket.once('error', reject);
        socket.listen(0, '127.0.0.1', resolve);
    });
    const port = socket.address().port;
    await new Promise((resolve, reject) => socket.close((error) => error ? reject(error) : resolve()));
    return port;
}

async function main() {
    policy(true);
    const port = await unusedPort();
    const base = `http://127.0.0.1:${port}`;
    // The port becomes available briefly before PHP binds. A private marker
    // ensures a competing local listener cannot receive the fixture requests.
    const marker = crypto.randomBytes(24).toString('hex');
    const router = path.join(temp, 'router.php');
    fs.writeFileSync(router, "<?php if ($_SERVER['REQUEST_URI'] === '/__fixture_ready') "
        + "{ echo getenv('TASIA_FIXTURE_MARKER'); return true; } return false;");
    server = spawn(php, ['-S', `127.0.0.1:${port}`, '-t', root, router], {
        env: { ...env, TASIA_FIXTURE_MARKER: marker }, stdio: 'ignore', windowsHide: true,
    });
    let started = false;
    for (let attempt = 0; attempt < 80; attempt++) {
        if (server.exitCode !== null) throw new Error('Local PHP server exited before readiness');
        try {
            const probe = await fetch(`${base}/__fixture_ready`, { signal: AbortSignal.timeout(500) });
            if (await probe.text() === marker) {
                started = true;
                break;
            }
        } catch {
            await new Promise((resolve) => setTimeout(resolve, 50));
        }
    }
    assert.ok(started, 'Local PHP server did not start');

    async function request(endpoint, options = {}) {
        const response = await fetch(`${base}/viewerauth/${endpoint}`, {
            ...options, redirect: 'manual', signal: AbortSignal.timeout(5000),
        });
        const body = await response.json();
        return { status: response.status, headers: response.headers, body };
    }
    function post(body) {
        return { method: 'POST', headers: { Origin: base, 'Content-Type': 'application/json' },
            body: JSON.stringify(body) };
    }
    function noCookie(response) {
        assert.equal(response.headers.has('set-cookie'), false, 'Unexpected session cookie');
    }

    stage = 'fixture registration';
    const password = crypto.randomBytes(24).toString('hex');
    const signup = await request('register.php', post({
        username: 'fixture_' + crypto.randomBytes(8).toString('hex'), password,
    }));
    assert.equal(signup.status, 201, 'Fixture registration');
    const cookieHeader = signup.headers.get('set-cookie');
    assert.ok(cookieHeader && cookieHeader.startsWith('tasia_account='), 'Fixture session cookie missing');
    const cookie = cookieHeader.split(';', 1)[0];
    assert.equal(counts(), '1,1', 'Fixture account/session count');

    stage = 'disabled login and existing session';
    policy(false);
    const anonymous = await request('session.php');
    assert.equal(anonymous.status, 401);
    assert.equal(anonymous.body.error, 'session_invalid');
    assert.equal(anonymous.body.login_available, false);
    const existing = await request('session.php', { headers: { Cookie: cookie } });
    assert.equal(existing.status, 200, 'Existing session remains usable when login is disabled');
    assert.ok(existing.body.user && existing.body.data && existing.body.csrf, 'Existing session payload');
    noCookie(existing);

    stage = 'disabled registration';
    const denied = await request('register.php', post({
        username: 'fixture_' + crypto.randomBytes(8).toString('hex'),
        password: crypto.randomBytes(24).toString('hex'),
    }));
    assert.equal(denied.status, 503);
    assert.equal(denied.body.error, 'login_disabled');
    noCookie(denied);
    assert.equal(counts(), '1,1', 'Disabled registration must not add users or sessions');

    stage = 'registration throttle';
    policy(true);
    // The successful fixture registration used one of the ten address slots.
    for (let i = 0; i < 9; i++) {
        const invalid = await request('register.php', post({}));
        assert.equal(invalid.status, 400, 'Unthrottled invalid registration');
        assert.equal(invalid.body.error, 'username_invalid');
        noCookie(invalid);
    }
    const limited = await request('register.php', post({}));
    assert.equal(limited.status, 429);
    assert.equal(limited.body.error, 'rate_limited');
    assert.equal(limited.headers.get('retry-after'), '900');
    noCookie(limited);
    assert.equal(counts(), '1,1', 'Rate-limited registration must not add users or sessions');
    console.log('account policy: SQLite-backed local HTTP session and throttle passed');
}

main().catch(() => {
    // Never print response objects, cookies, or PHP server output on failure.
    console.error(`account policy: local HTTP integration failed (${stage})`);
    process.exitCode = 1;
}).finally(async () => {
    if (server && server.exitCode === null) {
        const stopped = new Promise((resolve) => server.once('exit', resolve));
        server.kill();
        await stopped;
    }
    fs.rmSync(temp, { recursive: true, force: true });
});
