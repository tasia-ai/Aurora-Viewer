<?php
/**
 * Pure PHP tests for the Tasia account service (/viewerauth/). Run with:
 *   powershell backend/tests/run.ps1
 *
 * No network access and no grid connection. The account database lives in a
 * private temporary directory that is removed afterwards; passwords and tokens
 * are generated at runtime and never written to the repository.
 */
declare(strict_types=1);

$failures = 0;
$checks = 0;

function ok(bool $condition, string $message): void
{
    global $failures, $checks;
    $checks++;
    if (!$condition) {
        $failures++;
        fwrite(STDERR, "FAIL: {$message}\n");
    }
}

function same($expected, $actual, string $message): void
{
    ok($expected === $actual, $message . ' (expected ' . var_export($expected, true)
        . ', got ' . var_export($actual, true) . ')');
}

function fails(callable $action, string $expected, string $message): void
{
    global $failures, $checks;
    $checks++;
    try {
        $action();
        $failures++;
        fwrite(STDERR, "FAIL: {$message} (no exception)\n");
    } catch (Throwable $e) {
        if ($e->getMessage() !== $expected) {
            $failures++;
            fwrite(STDERR, 'FAIL: ' . $message . ' (got ' . $e->getMessage() . ")\n");
        }
    }
}

function remove_tree(string $path): void
{
    if (!is_dir($path)) {
        return;
    }
    $entries = scandir($path);
    if ($entries !== false) {
        foreach ($entries as $entry) {
            if ($entry === '.' || $entry === '..') {
                continue;
            }
            $child = $path . '/' . $entry;
            if (is_dir($child) && !is_link($child)) {
                remove_tree($child);
            } else {
                @unlink($child);
            }
        }
    }
    @rmdir($path);
}

if (!extension_loaded('pdo_sqlite')) {
    fwrite(STDERR, "SKIP: pdo_sqlite is not available; the account tests were not run.\n");
    exit(0);
}

$dir = sys_get_temp_dir() . '/tasia-account-test-' . bin2hex(random_bytes(8));
if (!@mkdir($dir, 0700, true)) {
    fwrite(STDERR, "FAIL: cannot create temporary account directory\n");
    exit(1);
}
putenv('TASIA_ACCOUNT_DATA_DIR=' . $dir);
require dirname(__DIR__) . '/private/account/auth.php';

try {
    /* Names ------------------------------------------------------------------ */
    same('alice', tasia_account_normalize_username('  Alice '), 'a name is trimmed and lowercased');
    same('a.b_c-1', tasia_account_normalize_username('a.b_c-1'), 'dots, dashes and underscores are allowed');
    same(null, tasia_account_normalize_username('ab'), 'a two-character name is refused');
    same(null, tasia_account_normalize_username(str_repeat('a', 33)), 'a 33-character name is refused');
    same(null, tasia_account_normalize_username('.alice'), 'a leading dot is refused');
    same(null, tasia_account_normalize_username('alice!'), 'punctuation outside the set is refused');
    same(null, tasia_account_normalize_username('admin'), 'a reserved name is refused');
    same(null, tasia_account_normalize_username(123), 'a non-string name is refused');

    /* Passwords -------------------------------------------------------------- */
    same('longenough', tasia_account_validate_password('longenough'), 'a password of eight characters is accepted');
    fails(fn () => tasia_account_validate_password('short'), 'password_invalid', 'a short password is refused');
    fails(fn () => tasia_account_validate_password(str_repeat('x', 257)), 'password_invalid', 'a very long password is refused');
    fails(fn () => tasia_account_validate_password("abc\0def"), 'password_invalid', 'a NUL byte is refused');
    fails(fn () => tasia_account_validate_password(null), 'password_invalid', 'a non-string password is refused');

    /* Display names ---------------------------------------------------------- */
    same('Alice', tasia_account_normalize_display('  Alice  ', 'fallback'), 'a display name is trimmed');
    same("Alice Bob", tasia_account_normalize_display("Alice\n\tBob", 'fallback'), 'control characters are removed');
    same('fallback', tasia_account_normalize_display('   ', 'fallback'), 'a blank display name falls back');
    same('fallback', tasia_account_normalize_display([], 'fallback'), 'a non-string display name falls back');
    $long = str_repeat('é', 80);
    $cut = tasia_account_normalize_display($long, 'x');
    $cutLength = is_string($cut) ? preg_match_all('/./u', $cut) : 0;
    ok(is_int($cutLength) && $cutLength > 0 && $cutLength <= 48, 'a long display name is cut to at most the limit');

    /* Profile and settings --------------------------------------------------- */
    same('{}', tasia_account_opaque_object([], 100, 'profile_invalid'), 'an empty object stays an object');
    same('{"a":1}', tasia_account_opaque_object(['a' => 1], 100, 'profile_invalid'), 'an object is stored as JSON');
    same('{"a":1}', tasia_account_opaque_object('{"a":1}', 100, 'profile_invalid'), 'a raw JSON object is accepted');
    fails(fn () => tasia_account_opaque_object([1, 2], 100, 'profile_invalid'), 'profile_invalid', 'a list is not a profile');
    fails(fn () => tasia_account_opaque_object('[1]', 100, 'profile_invalid'), 'profile_invalid', 'a raw JSON list is refused');
    fails(fn () => tasia_account_opaque_object(['a' => str_repeat('x', 200)], 100, 'profile_invalid'), 'profile_invalid', 'an oversized profile is refused');

    /* Saved grids ------------------------------------------------------------ */
    same(
        '[{"name":"Home","uri":"https://grid.example/"}]',
        tasia_account_grids([['name' => 'Home', 'uri' => 'https://grid.example/']]),
        'a saved grid keeps its name and URI'
    );
    same('[]', tasia_account_grids([]), 'no saved grid is an empty list');
    fails(fn () => tasia_account_grids([['name' => 'Home', 'uri' => 'ftp://grid.example/']]), 'grids_invalid', 'a non-HTTP grid URI is refused');
    fails(fn () => tasia_account_grids([['name' => 'Home', 'uri' => 'https://']]), 'grids_invalid', 'a grid URI without a host is refused');
    fails(fn () => tasia_account_grids([['name' => '', 'uri' => 'https://grid.example/']]), 'grids_invalid', 'a grid without a name is refused');
    fails(
        fn () => tasia_account_grids(array_fill(0, 51, ['name' => 'G', 'uri' => 'https://grid.example/'])),
        'grids_invalid',
        'too many saved grids are refused'
    );

    /* Return URL after sign-in ---------------------------------------------- */
    same('https://viewer.example/', tasia_account_url_origin('https://viewer.example/play?x=1'), 'a return origin is extracted');
    same('http://localhost:8080', tasia_account_url_origin('http://localhost:8080/'), 'an origin keeps its port');
    same('', tasia_account_url_origin('javascript:alert(1)'), 'a non-HTTP origin is rejected');
    same('', tasia_account_url_origin('/relative/path'), 'a relative return is rejected');

    $_SERVER['HTTP_HOST'] = 'api.example';
    $_SERVER['HTTPS'] = 'on';
    $_GET['return'] = 'https://api.example/viewer/';
    same('https://api.example/viewer/', tasia_account_return_url(), 'a same-origin return is accepted');
    $_GET['return'] = 'https://evil.example/';
    same('', tasia_account_return_url(), 'a foreign return is dropped (no viewer URL configured)');
    $_GET['return'] = 'javascript:alert(1)';
    same('', tasia_account_return_url(), 'a script return is dropped');
    unset($_GET['return']);

    /* Accounts --------------------------------------------------------------- */
    $db = tasia_account_db();
    $user = tasia_account_create_user($db, 'Alice', 'correct horse battery', 'Alice A.');
    same('alice', $user['username'], 'the account name is normalized');
    same('Alice A.', $user['display_name'], 'the display name is kept');
    ok(!array_key_exists('password_hash', $user), 'the public user carries no password hash');
    fails(fn () => tasia_account_create_user($db, 'alice', 'another password'), 'username_taken', 'a taken name is refused');
    fails(fn () => tasia_account_create_user($db, 'bob', 'short'), 'password_invalid', 'creation enforces the password rule');

    $row = tasia_account_find_user($db, 'alice');
    ok(is_array($row), 'the account is stored');
    ok(is_array($row) && password_verify('correct horse battery', (string) $row['password_hash']), 'the password is stored as a hash');
    ok(is_array($row) && !str_contains((string) $row['password_hash'], 'correct horse battery'), 'the hash does not contain the password');

    /* Authentication --------------------------------------------------------- */
    $authed = tasia_account_authenticate($db, 'ALICE', 'correct horse battery', '10.0.0.1');
    same($user['id'], $authed['id'], 'a correct password signs in, whatever the name case');
    fails(fn () => tasia_account_authenticate($db, 'alice', 'wrong password', '10.0.0.1'), 'invalid_credentials', 'a wrong password is refused');
    fails(fn () => tasia_account_authenticate($db, 'unknown', 'correct horse battery', '10.0.0.1'), 'invalid_credentials', 'an unknown name answers like a wrong password');

    for ($i = 0; $i < 10; $i++) {
        try {
            tasia_account_authenticate($db, 'ratelimit', 'wrong password', '10.0.0.2');
        } catch (RuntimeException $e) {
            same('invalid_credentials', $e->getMessage(), 'the first failures are plain credential errors');
        }
    }
    fails(fn () => tasia_account_authenticate($db, 'ratelimit', 'wrong password', '10.0.0.2'), 'rate_limited', 'the eleventh attempt is rate-limited');

    /* Sessions --------------------------------------------------------------- */
    $session = tasia_account_issue_session($db, $user['id']);
    ok(strlen($session['token']) >= 40, 'a session token is random and long');
    ok(strlen($session['csrf']) >= 40, 'a CSRF token is random and long');
    $live = tasia_account_session($db, $session['token']);
    ok(is_array($live), 'a fresh session is valid');
    same($user['id'], is_array($live) ? $live['user']['id'] : null, 'the session belongs to the account');
    same($session['csrf'], is_array($live) ? $live['csrf'] : null, 'the session keeps its CSRF token');
    same(null, tasia_account_session($db, 'not-a-real-token-value-here'), 'an unknown token is invalid');
    same(null, tasia_account_session($db, ''), 'an empty token is invalid');

    $stored = $db->prepare('SELECT token_hash FROM sessions WHERE token_hash = ?');
    $stored->execute([tasia_account_token_hash($session['token'])]);
    ok($stored->fetchColumn() !== false, 'only the token hash is stored');
    $stored->execute([$session['token']]);
    ok($stored->fetchColumn() === false, 'the raw token is not stored');

    tasia_account_destroy_session($db, $session['token']);
    same(null, tasia_account_session($db, $session['token']), 'a destroyed session is invalid');

    for ($i = 0; $i < 25; $i++) {
        tasia_account_issue_session($db, $user['id']);
    }
    $count = $db->prepare('SELECT COUNT(*) FROM sessions WHERE user_id = ?');
    $count->execute([$user['id']]);
    ok((int) $count->fetchColumn() <= TASIA_ACCOUNT_MAX_SESSIONS, 'old sessions are dropped past the cap');

    /* Users data ------------------------------------------------------------- */
    $data = tasia_account_data($db, $user['id']);
    same([], json_decode(json_encode($data['profile']), true), 'a new profile is empty');
    same([], json_decode(json_encode($data['settings']), true), 'new settings are empty');
    same([], $data['grids'], 'a new account has no saved grid');

    $grid = [['name' => 'Home', 'uri' => 'https://grid.example/']];
    $saved = tasia_account_update_data($db, $user, [
        'display_name' => 'Alice B.',
        'profile' => ['about' => 'hello'],
        'settings' => ['audio' => ['volume' => 0.5]],
        'grids' => $grid,
    ]);
    same(['about' => 'hello'], json_decode(json_encode($saved['profile']), true), 'the profile is saved');
    same(['audio' => ['volume' => 0.5]], json_decode(json_encode($saved['settings']), true), 'the settings are saved');
    same($grid, $saved['grids'], 'the saved grids are returned');
    $updated = tasia_account_find_user($db, 'alice');
    same('Alice B.', is_array($updated) ? $updated['display_name'] : null, 'the display name is saved');

    fails(fn () => tasia_account_update_data($db, $user, ['admin' => true]), 'invalid_request', 'an unknown field is refused');
    fails(fn () => tasia_account_update_data($db, $user, []), 'invalid_request', 'an empty patch is refused');
    fails(fn () => tasia_account_update_data($db, $user, ['display_name' => '   ']), 'display_name_invalid', 'a blank display name is refused');
    fails(fn () => tasia_account_update_data($db, $user, ['grids' => 'nope']), 'grids_invalid', 'an invalid grid list is refused');

    /* Password change -------------------------------------------------------- */
    fails(
        fn () => tasia_account_change_password($db, $user['id'], 'wrong', 'a new passphrase'),
        'wrong_password',
        'the current password is required'
    );
    tasia_account_change_password($db, $user['id'], 'correct horse battery', 'a new passphrase');
    fails(fn () => tasia_account_authenticate($db, 'alice', 'correct horse battery', '10.0.0.3'), 'invalid_credentials', 'the old password stops working');
    $again = tasia_account_authenticate($db, 'alice', 'a new passphrase', '10.0.0.3');
    same($user['id'], $again['id'], 'the new password works');

    tasia_account_destroy_sessions($db, $user['id']);
    $left = $db->prepare('SELECT COUNT(*) FROM sessions WHERE user_id = ?');
    $left->execute([$user['id']]);
    same(0, (int) $left->fetchColumn(), 'a password change can end every session');
} finally {
    remove_tree($dir);
}

if ($failures > 0) {
    fwrite(STDERR, "{$failures} of {$checks} account checks failed\n");
    exit(1);
}
fwrite(STDOUT, "account: {$checks} checks passed\n");
exit(0);
