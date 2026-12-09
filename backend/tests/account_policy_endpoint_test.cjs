// Real PHP endpoint execution in CLI processes with empty requests and isolated
// temporary databases. No HTTP listener, user, password or session token.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { spawnSync } = require('node:child_process');

const php = process.argv[2] || 'php';
const root = path.resolve(__dirname, '../public/viewerauth');
const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'tasia-account-policy-'));

function run(endpoint, config, dir, method = 'GET') {
    const configPath = path.join(dir, 'config.php');
    fs.writeFileSync(configPath, `<?php return ['account' => ${config}];`);
    const code = `$_SERVER['REQUEST_METHOD'] = '${method}';`
        + `register_shutdown_function(function() { echo "\\nSTATUS:" . http_response_code(); });`
        + `include $argv[1];`;
    const result = spawnSync(php, ['-r', code, path.join(root, endpoint)], {
        encoding: 'utf8',
        env: { ...process.env, TASIA_ACCOUNT_PRIVATE_CONFIG: configPath, TASIA_ACCOUNT_DATA_DIR: dir },
    });
    assert.equal(result.status, 0, result.stderr);
    const [body, status] = result.stdout.split('\nSTATUS:');
    return { body, status: Number(status) };
}

try {
    const defaults = path.join(tmp, 'defaults');
    fs.mkdirSync(defaults);
    const defaultSession = run('session.php', '[]', defaults);
    assert.equal(defaultSession.status, 401);
    assert.deepEqual(JSON.parse(defaultSession.body), { error: 'session_invalid', login_available: false });
    for (const login of [false, true]) {
        for (const registration of [false, true]) {
            const dir = path.join(tmp, `${login}-${registration}`);
            fs.mkdirSync(dir);
            const config = `['allow_login' => ${login}, 'allow_registration' => ${registration}, 'allow_missing_origin' => true]`;
            const session = run('session.php', config, dir);
            assert.equal(session.status, 401);
            assert.deepEqual(JSON.parse(session.body), { error: 'session_invalid', login_available: login });
            const register = run('register.php', config, dir, 'POST');
            const expected = !registration ? [403, 'registration_disabled']
                : !login ? [503, 'login_disabled'] : [400, 'username_invalid'];
            assert.equal(register.status, expected[0]);
            assert.equal(JSON.parse(register.body).error, expected[1]);
            const page = run('index.php', config, dir);
            assert.equal(page.body.includes('id="login_password"'), login);
            assert.equal(page.body.includes('id="register_password"'), login && registration);
        }
    }
    // Execute the actual session route with an already-authenticated fixture.
    // Auth/storage are replaced so this check needs no session token.
    for (const login of [false, true]) {
        const code = `
            function tasia_account_prepare_http() {}
            function tasia_account_db() { return null; }
            function tasia_account_current($db) { return ['fixture' => true]; }
            function tasia_account_login_enabled() { return ${login}; }
            function tasia_account_session_payload($db, $session) { return ['existing_session' => $session['fixture']]; }
            function tasia_account_respond($status, $payload) { echo json_encode([$status, $payload]); exit; }
            function tasia_account_error($e) { throw $e; }
            $source = file_get_contents($argv[1]);
            $source = str_replace("require __DIR__ . '/../../private/account/auth.php';", '', $source);
            eval('?>' . $source);
        `;
        const result = spawnSync(php, ['-r', code, path.join(root, 'session.php')], { encoding: 'utf8' });
        assert.equal(result.status, 0, result.stderr);
        assert.deepEqual(JSON.parse(result.stdout), [200, { existing_session: true }]);
    }
    console.log('account policy: endpoint combinations passed');
} finally {
    fs.rmSync(tmp, { recursive: true, force: true });
}
