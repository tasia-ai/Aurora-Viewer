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
require dirname(__DIR__) . '/private/account/bridge_ticket.php';

try {
    same(false, tasia_account_registration_enabled([]), 'registration defaults to disabled');
    same(false, tasia_account_registration_enabled(['allow_registration' => false]), 'registration can be disabled explicitly');
    same(false, tasia_account_registration_enabled(['allow_registration' => 'true']), 'only a boolean true enables registration');
    same(true, tasia_account_registration_enabled(['allow_registration' => true]), 'registration can be explicitly enabled');
    same(false, tasia_account_login_enabled([]), 'login defaults to disabled');
    same(false, tasia_account_login_enabled(['allow_login' => 'true']), 'login requires boolean opt-in');
    same(true, tasia_account_login_enabled(['allow_login' => true]), 'login can be explicitly enabled');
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
    same(str_repeat('x', 72), tasia_account_validate_password(str_repeat('x', 72)), '72 bytes are accepted');
    fails(fn () => tasia_account_validate_password(str_repeat('x', 73)), 'password_invalid', '73 bytes are refused');
    fails(fn () => tasia_account_validate_password(str_repeat('é', 37)), 'password_invalid', 'the password limit counts UTF-8 bytes');
    fails(fn () => tasia_account_validate_password("abc\0def"), 'password_invalid', 'a NUL byte is refused');
    fails(fn () => tasia_account_validate_password(null), 'password_invalid', 'a non-string password is refused');

    /* Display names ---------------------------------------------------------- */
    same('Alice', tasia_account_normalize_display('  Alice  ', 'fallback'), 'a display name is trimmed');
    same("AliceBob", tasia_account_normalize_display("Alice\n\tBob", 'fallback'), 'control characters are removed');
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
    same('https://viewer.example', tasia_account_url_origin('https://viewer.example/play?x=1'), 'a return origin is extracted');
    same('http://localhost:8080', tasia_account_url_origin('http://localhost:8080/'), 'an origin keeps its port');
    same('', tasia_account_url_origin('javascript:alert(1)'), 'a non-HTTP origin is rejected');
    same('', tasia_account_url_origin('/relative/path'), 'a relative return is rejected');
    same('', tasia_account_url_origin('https://api.example\\@evil.example/'), 'backslash authority ambiguity is rejected');
    same('', tasia_account_url_origin('https://user@api.example/'), 'userinfo is rejected even on an allowed host');
    same('', tasia_account_url_origin("https://api.example/\tpath"), 'browser-stripped controls are rejected');

    $_SERVER['HTTP_HOST'] = 'api.example';
    $_SERVER['HTTPS'] = 'on';
    $_GET['return'] = 'https://api.example/viewer/';
    same('https://api.example/viewer/', tasia_account_return_url(), 'a same-origin return is accepted');
    $_GET['return'] = 'https://evil.example/';
    same('', tasia_account_return_url(), 'a foreign return is dropped (no viewer URL configured)');
    $_GET['return'] = 'javascript:alert(1)';
    same('', tasia_account_return_url(), 'a script return is dropped');
    $_GET['return'] = 'https://api.example\\@evil.example/';
    same('', tasia_account_return_url(), 'a backslash return is dropped');
    $_GET['return'] = 'https://user@api.example/';
    same('', tasia_account_return_url(), 'a return with userinfo is dropped');
    unset($_GET['return']);

    /* Accounts --------------------------------------------------------------- */
    $db = tasia_account_db();
    $dummy = tasia_account_dummy_hash();
    $dummyInfo = password_get_info($dummy);
    same('bcrypt', $dummyInfo['algoName'], 'the dummy hash uses bcrypt');
    same(10, $dummyInfo['options']['cost'] ?? null, 'the dummy hash uses the default bcrypt cost');
    $dummyProbe = crypt('dummy probe', $dummy);
    ok(strlen($dummy) === 60 && strlen($dummyProbe) === 60
        && str_starts_with($dummyProbe, '$2y$10$')
        && $dummyProbe !== crypt('another probe', $dummy), 'the dummy hash invokes bcrypt');
    ok(password_verify('dummy probe', $dummyProbe), 'the bcrypt probe verifies successfully');
    $db->exec("CREATE TRIGGER test_session_failure BEFORE INSERT ON sessions BEGIN SELECT RAISE(ABORT, 'test failure'); END");
    fails(fn () => tasia_account_register($db, 'rollback', 'long password'), 'account_storage_unavailable', 'session failure aborts registration');
    same(null, tasia_account_find_user($db, 'rollback'), 'a failed initial session leaves no account');
    $db->exec('DROP TRIGGER test_session_failure');
    $registered = tasia_account_register($db, 'registered', 'long password');
    ok(tasia_account_session($db, $registered['token']) !== null, 'registration commits a live initial session');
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
    for ($i = 0; $i < TASIA_ACCOUNT_MAX_FAILURES; $i++) {
        fails(fn () => tasia_account_authenticate($db, '!', 'wrong password', '192.0.2.' . $i),
            'invalid_credentials', 'invalid names share their own bucket');
    }
    fails(fn () => tasia_account_authenticate($db, 'invalid', 'wrong password', '192.0.2.100'),
        'invalid_credentials', 'valid name invalid does not collide with malformed-name bucket');

    for ($i = 0; $i < 10; $i++) {
        fails(
            fn () => tasia_account_authenticate($db, 'ratelimit', 'wrong password', '10.0.0.2'),
            'invalid_credentials',
            'the first failures are plain credential errors'
        );
    }
    fails(fn () => tasia_account_authenticate($db, 'ratelimit', 'wrong password', '10.0.0.2'), 'rate_limited', 'the eleventh attempt is rate-limited');
    fails(fn () => tasia_account_authenticate($db, 'RATELIMIT', 'wrong password', '10.0.0.9'), 'rate_limited', 'the normalized name stays limited across addresses');
    fails(fn () => tasia_account_authenticate($db, 'anothername', 'wrong password', '10.0.0.2'), 'rate_limited', 'address limit applies across names');
    $nameKey = hash('sha256', 'login-name|ratelimit');
    $db->prepare('UPDATE login_failures SET first_at = ?, last_at = ? WHERE key = ?')
        ->execute([time() - TASIA_ACCOUNT_FAILURE_SECONDS, time(), $nameKey]);
    fails(fn () => tasia_account_authenticate($db, 'ratelimit', 'wrong password', '10.0.0.9'), 'invalid_credentials', 'name lock expires even when last activity is recent');
    $globalKey = hash('sha256', 'login-global');
    $db->prepare('UPDATE login_failures SET count = ? WHERE key = ?')->execute([TASIA_ACCOUNT_GLOBAL_ATTEMPTS, $globalKey]);
    fails(fn () => tasia_account_authenticate($db, 'freshname', 'wrong password', '10.1.1.1'), 'rate_limited', 'global quota limits distributed unique names and addresses');
    fails(fn () => tasia_account_reserve_attempt($db, [hash('sha256', 'register|new-client')], tasia_account_global_attempt_key()),
        'rate_limited', 'registration shares exhausted global password-work budget');
    $db->prepare('UPDATE login_failures SET first_at = ? WHERE key = ?')->execute([time() - TASIA_ACCOUNT_FAILURE_SECONDS, $globalKey]);
    fails(fn () => tasia_account_authenticate($db, 'freshname', 'wrong password', '10.1.1.1'), 'invalid_credentials', 'global quota recovers on expiry');
    tasia_account_reserve_attempt($db, [hash('sha256', 'register|new-client')], tasia_account_global_attempt_key());
    ok(true, 'registration budget recovers after global expiry');
    $registrationKey = hash('sha256', 'register|test');
    for ($i = 0; $i < TASIA_ACCOUNT_MAX_FAILURES; $i++) {
        tasia_account_reserve_attempt($db, [$registrationKey]);
    }
    fails(fn () => tasia_account_reserve_attempt($db, [$registrationKey]), 'rate_limited', 'successful registrations consume the quota');

    /* Sessions --------------------------------------------------------------- */
    $session = tasia_account_issue_session($db, $user['id']);
    ok(strlen($session['token']) >= 40, 'a session token is random and long');
    ok(strlen($session['csrf']) >= 40, 'a CSRF token is random and long');
    $live = tasia_account_session($db, $session['token']);
    ok(is_array($live), 'a fresh session is valid');
    $savedServer = $_SERVER;
    $_SERVER['HTTP_HOST'] = 'localhost';
    $_SERVER['HTTPS'] = 'off';
    unset($_SERVER['HTTP_X_FORWARDED_PROTO']);
    $_SERVER['HTTP_ORIGIN'] = 'http://localhost';
    $_SERVER['HTTP_X_TASIA_CSRF'] = $live['csrf'];
    tasia_account_check_origin();
    tasia_account_require_csrf($live);
    $_SERVER['HTTP_ORIGIN'] = 'https://untrusted.invalid';
    fails(fn () => tasia_account_check_origin(), 'origin_not_allowed', 'untrusted issuance origin is rejected');
    $_SERVER['HTTP_X_TASIA_CSRF'] = 'synthetic-invalid';
    fails(fn () => tasia_account_require_csrf($live), 'csrf_invalid', 'invalid issuance CSRF is rejected');
    $_SERVER = $savedServer;
    $clearTicketRate = static function () use ($db, $user): void {
        $db->prepare('DELETE FROM bridge_ticket_rates WHERE user_id = ?')->execute([$user['id']]);
    };
    $ticket = tasia_bridge_issue_ticket($db, $live);
    $db->prepare('UPDATE bridge_ticket_rates SET next_issue_at = ? WHERE user_id = ?')->execute([PHP_INT_MAX, $user['id']]);
    fails(fn () => tasia_bridge_issue_ticket($db, $live), 'bridge_ticket_rate', 'account issuance rate is bounded');
    $rateSession = tasia_account_issue_session($db, $user['id']);
    $rateLive = tasia_account_session($db, $rateSession['token']);
    fails(fn () => tasia_bridge_issue_ticket($db, $rateLive), 'bridge_ticket_rate', 'another session cannot bypass account issuance rate');
    tasia_account_destroy_session($db, $rateSession['token']);
    $ticketHash = tasia_account_token_hash($ticket['ticket']);
    $checkTicket = $db->prepare('SELECT ticket_hash, session_hash FROM bridge_tickets WHERE ticket_hash = ?');
    $checkTicket->execute([$ticketHash]);
    $ticketRow = $checkTicket->fetch();
    // Release the WAL read snapshot before the worker processes write.
    $checkTicket->closeCursor();
    ok(is_array($ticketRow) && $ticketRow['ticket_hash'] === $ticketHash
        && $ticketRow['session_hash'] === tasia_account_token_hash($session['token']), 'ticket stores hashes and binds its session');
    ok($ticket['expires_at'] <= time() + TASIA_BRIDGE_TICKET_SECONDS, 'ticket has bounded expiry');
    $redeemed = tasia_bridge_redeem_ticket($db, $ticket['ticket']);
    ok(is_array($redeemed) && $redeemed['user_id'] === $user['id'], 'live ticket redeems');
    ok(tasia_bridge_binding_is_live($db, $redeemed), 'redeemed binding has a live backing session');
    same(false, tasia_bridge_binding_is_live($db, null), 'missing binding is not live');
    same(false, tasia_bridge_binding_is_live($db, ['session_hash' => 'bad', 'user_id' => $user['id']]), 'malformed binding is not live');
    same(false, tasia_bridge_binding_is_live($db, ['session_hash' => $redeemed['session_hash'], 'user_id' => 'other']), 'binding cannot be transferred to another account');
    $absentSchema = new PDO('sqlite::memory:', null, null, [PDO::ATTR_ERRMODE => PDO::ERRMODE_EXCEPTION]);
    fails(fn () => tasia_bridge_binding_is_live($absentSchema, $redeemed), 'account_storage_unavailable', 'binding database failures fail closed');
    $timeoutSession = tasia_account_issue_session($db, $user['id']);
    $timeoutBinding = ['session_hash' => tasia_account_token_hash($timeoutSession['token']), 'user_id' => $user['id']];
    $db->prepare('UPDATE sessions SET seen_at = ? WHERE token_hash = ?')
        ->execute([time() - TASIA_ACCOUNT_IDLE_SECONDS, $timeoutBinding['session_hash']]);
    same(false, tasia_bridge_binding_is_live($db, $timeoutBinding), 'idle session invalidates binding');
    $db->prepare('UPDATE sessions SET seen_at = ?, expires_at = ? WHERE token_hash = ?')
        ->execute([time(), time(), $timeoutBinding['session_hash']]);
    same(false, tasia_bridge_binding_is_live($db, $timeoutBinding), 'expired session invalidates binding');
    tasia_account_destroy_session($db, $timeoutSession['token']);
    same(null, tasia_bridge_redeem_ticket($db, $ticket['ticket']), 'ticket cannot be replayed');
    fails(fn () => tasia_bridge_issue_ticket($db, $live), 'bridge_ticket_rate', 'redeeming does not reset issuance rate');
    $clearTicketRate();
    $rollbackTicket = tasia_bridge_issue_ticket($db, $live);
    $db->exec("CREATE TRIGGER test_ticket_delete_failure BEFORE DELETE ON bridge_tickets BEGIN SELECT RAISE(ABORT, 'test failure'); END");
    fails(fn () => tasia_bridge_redeem_ticket($db, $rollbackTicket['ticket']), 'account_storage_unavailable', 'failed redemption rolls back');
    $db->exec('DROP TRIGGER test_ticket_delete_failure');
    ok(is_array(tasia_bridge_redeem_ticket($db, $rollbackTicket['ticket'])), 'rolled-back ticket can redeem once');
    $clearTicketRate();
    $expired = tasia_bridge_issue_ticket($db, $live);
    $db->prepare('UPDATE bridge_tickets SET expires_at = ? WHERE ticket_hash = ?')
        ->execute([time(), tasia_account_token_hash($expired['ticket'])]);
    same(null, tasia_bridge_redeem_ticket($db, $expired['ticket']), 'expired ticket cannot redeem');
    $revocableSession = tasia_account_issue_session($db, $user['id']);
    $revocableLive = tasia_account_session($db, $revocableSession['token']);
    $clearTicketRate();
    $revocableTicket = tasia_bridge_issue_ticket($db, $revocableLive);
    tasia_account_destroy_session($db, $revocableSession['token']);
    same(null, tasia_bridge_redeem_ticket($db, $revocableTicket['ticket']), 'revoked backing session cannot redeem');
    $clearTicketRate();
    $otherTicket = tasia_bridge_issue_ticket($db, $live);
    ok(is_array(tasia_bridge_redeem_ticket($db, $otherTicket['ticket'])), 'revoking another session does not revoke this ticket');
    fails(fn () => tasia_bridge_issue_ticket($db, $revocableLive), 'session_invalid', 'revoked session cannot issue');
    $limited = [];
    for ($i = 0; $i < TASIA_BRIDGE_TICKETS_PER_SESSION; $i++) {
        $clearTicketRate();
        $limited[] = tasia_bridge_issue_ticket($db, $live);
    }
    fails(fn () => tasia_bridge_issue_ticket($db, $live), 'bridge_ticket_limit', 'outstanding tickets are bounded');
    foreach ($limited as $entry) {
        ok(is_array(tasia_bridge_redeem_ticket($db, $entry['ticket'])), 'bounded ticket redeems');
    }
    $clearTicketRate();
    $contendedTicket = tasia_bridge_issue_ticket($db, $live);
    $second = new PDO('sqlite:' . $dir . '/' . TASIA_ACCOUNT_DB_FILE, null, null, [
        PDO::ATTR_ERRMODE => PDO::ERRMODE_EXCEPTION,
        PDO::ATTR_DEFAULT_FETCH_MODE => PDO::FETCH_ASSOC,
    ]);
    $second->exec('PRAGMA busy_timeout=1');
    $db->exec('BEGIN IMMEDIATE');
    try {
        fails(fn () => tasia_account_reserve_attempt($second, ['contention-test']), 'account_storage_unavailable', 'contended attempt fails closed');
        fails(fn () => tasia_bridge_issue_ticket($second, $live), 'account_storage_unavailable', 'contended issuance fails closed');
        fails(fn () => tasia_bridge_redeem_ticket($second, $contendedTicket['ticket']), 'account_storage_unavailable', 'contended redemption fails closed');
    } finally {
        $db->exec('ROLLBACK');
    }
    ok(is_array(tasia_bridge_redeem_ticket($db, $contendedTicket['ticket'])), 'contention did not consume ticket');
    if (function_exists('proc_open')) {
        $raceKey = hash('sha256', 'concurrent-test');
        for ($i = 0; $i < TASIA_ACCOUNT_MAX_FAILURES - 1; $i++) {
            tasia_account_reserve_attempt($db, [$raceKey]);
        }
        $attemptWorkers = [];
        for ($i = 0; $i < 2; $i++) {
            $pipes = [];
            $process = proc_open([PHP_BINARY, __DIR__ . '/account_attempt_worker.php'],
                [0 => ['pipe', 'r'], 1 => ['pipe', 'w'], 2 => ['pipe', 'w']], $pipes);
            if (!is_resource($process)) {
                throw new RuntimeException('cannot start attempt test worker');
            }
            $attemptWorkers[] = [$process, $pipes];
        }
        foreach ($attemptWorkers as [$process, $pipes]) {
            same("ready\n", fgets($pipes[1]), 'attempt worker ready');
        }
        foreach ($attemptWorkers as [$process, $pipes]) {
            fwrite($pipes[0], "go\n");
            fclose($pipes[0]);
        }
        $attemptResults = [];
        foreach ($attemptWorkers as [$process, $pipes]) {
            $attemptResults[] = trim((string) fgets($pipes[1]));
            fclose($pipes[1]);
            fclose($pipes[2]);
            same(0, proc_close($process), 'attempt worker exits successfully');
        }
        sort($attemptResults);
        same(['blocked', 'won'], $attemptResults, 'concurrent reservations cannot exceed the quota');
        $clearTicketRate();
        $raceTicket = tasia_bridge_issue_ticket($db, $live);
        $workers = [];
        for ($i = 0; $i < 2; $i++) {
            $pipes = [];
            $process = proc_open([PHP_BINARY, __DIR__ . '/bridge_redemption_worker.php'],
                [0 => ['pipe', 'r'], 1 => ['pipe', 'w'], 2 => ['pipe', 'w']], $pipes);
            if (!is_resource($process)) {
                throw new RuntimeException('cannot start redemption test worker');
            }
            fwrite($pipes[0], $raceTicket['ticket'] . "\n");
            fflush($pipes[0]);
            $workers[] = [$process, $pipes];
        }
        foreach ($workers as [$process, $pipes]) {
            same("ready\n", fgets($pipes[1]), 'redemption worker ready');
        }
        foreach ($workers as [$process, $pipes]) {
            fwrite($pipes[0], "go\n");
            fclose($pipes[0]);
        }
        $results = [];
        foreach ($workers as [$process, $pipes]) {
            $results[] = trim((string) fgets($pipes[1]));
            fclose($pipes[1]);
            fclose($pipes[2]);
            same(0, proc_close($process), 'redemption worker exits successfully');
        }
        sort($results);
        same(['lost', 'won'], $results, 'concurrent redemption has exactly one winner');
    } else {
        fwrite(STDERR, "SKIP: proc_open unavailable; concurrent redemption not tested.\n");
    }
    same($user['id'], is_array($live) ? $live['user']['id'] : null, 'the session belongs to the account');
    same($session['csrf'], is_array($live) ? $live['csrf'] : null, 'the session keeps its CSRF token');
    same(null, tasia_account_session($db, 'not-a-real-token-value-here'), 'an unknown token is invalid');
    same(null, tasia_account_session($db, ''), 'an empty token is invalid');

    $stored = $db->prepare('SELECT token_hash FROM sessions WHERE token_hash = ?');
    $stored->execute([tasia_account_token_hash($session['token'])]);
    ok($stored->fetchColumn() !== false, 'only the token hash is stored');
    $stored->execute([$session['token']]);
    ok($stored->fetchColumn() === false, 'the raw token is not stored');
    $stored->closeCursor();

    // In particular, this write follows the two other connections' redemption.
    tasia_account_destroy_session($db, $session['token']);
    same(false, tasia_bridge_binding_is_live($db, $redeemed), 'revocation invalidates an already redeemed binding');
    same(null, tasia_account_session($db, $session['token']), 'a destroyed session is invalid');
    fails(fn () => tasia_account_update_session_data($db, $live, ['profile' => ['revoked' => true]]), 'session_invalid', 'a revoked session cannot update data');
    same([], json_decode(json_encode(tasia_account_data($db, $user['id'])['profile']), true), 'the revoked write changed nothing');
    $writeSession = tasia_account_issue_session($db, $user['id']);
    $writeLive = tasia_account_session($db, $writeSession['token']);
    $written = tasia_account_update_session_data($db, $writeLive, ['profile' => ['active' => true]]);
    same(['active' => true], json_decode(json_encode($written['profile']), true), 'a live session can update data');

    for ($i = 0; $i < 25; $i++) {
        tasia_account_issue_session($db, $user['id']);
    }
    $count = $db->prepare('SELECT COUNT(*) FROM sessions WHERE user_id = ?');
    $count->execute([$user['id']]);
    ok((int) $count->fetchColumn() <= TASIA_ACCOUNT_MAX_SESSIONS, 'old sessions are dropped past the cap');

    /* Users data ------------------------------------------------------------- */
    $data = tasia_account_data($db, $user['id']);
    same(['active' => true], json_decode(json_encode($data['profile']), true), 'the live profile update persists');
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
    tasia_account_destroy_sessions($db, $user['id']);
    $changeSession = tasia_account_issue_session($db, $user['id']);
    $beforeChange = tasia_account_session($db, $changeSession['token']);
    ok(is_array($beforeChange), 'the session is live before the password changes');
    fails(
        fn () => tasia_account_change_password($db, $beforeChange, 'wrong', 'a new passphrase'),
        'wrong_password',
        'the current password is required'
    );
    $oldHash = $authed['password_hash'];
    $revokedToken = tasia_account_issue_session($db, $user['id']);
    $revoked = tasia_account_session($db, $revokedToken['token']);
    tasia_account_destroy_session($db, $revokedToken['token']);
    fails(fn () => tasia_account_change_password($db, $revoked, 'correct horse battery', 'a new passphrase'), 'session_invalid', 'a revoked initiating session cannot change the password');
    $db->exec("CREATE TRIGGER test_change_session_failure BEFORE INSERT ON sessions BEGIN SELECT RAISE(ABORT, 'test failure'); END");
    fails(fn () => tasia_account_change_password($db, $beforeChange, 'correct horse battery', 'a new passphrase'), 'account_storage_unavailable', 'replacement session failure aborts password change');
    $db->exec('DROP TRIGGER test_change_session_failure');
    same($oldHash, tasia_account_find_user($db, 'alice')['password_hash'], 'failed replacement leaves the old password hash intact');
    ok(tasia_account_session($db, $changeSession['token']) !== null, 'failed replacement preserves the initiating session');
    $freshSession = tasia_account_change_password($db, $beforeChange, 'correct horse battery', 'a new passphrase');
    fails(fn () => tasia_account_update_session_data($db, $beforeChange, ['profile' => ['stale' => true]]), 'session_invalid', 'password change revokes a previously read session before a write');
    fails(fn () => tasia_account_issue_session($db, $user['id'], $oldHash), 'invalid_credentials', 'stale authentication cannot issue a session');
    ok(tasia_account_session($db, $freshSession['token']) !== null, 'password change commits a live replacement session');
    fails(fn () => tasia_account_authenticate($db, 'alice', 'correct horse battery', '10.0.0.3'), 'invalid_credentials', 'the old password stops working');
    $again = tasia_account_authenticate($db, 'alice', 'a new passphrase', '10.0.0.3');
    same($user['id'], $again['id'], 'the new password works');

    tasia_account_clear_failures($db, hash('sha256', 'password-change|' . $user['id']));
    for ($i = 0; $i < TASIA_ACCOUNT_MAX_FAILURES; $i++) {
        fails(fn () => tasia_account_change_password($db, $freshSession, 'wrong', 'a new passphrase'), 'wrong_password', 'password verification consumes quota');
    }
    fails(fn () => tasia_account_change_password($db, $freshSession, 'wrong', 'a new passphrase'), 'rate_limited', 'password verification is throttled');

    tasia_account_destroy_sessions($db, $user['id']);
    $left = $db->prepare('SELECT COUNT(*) FROM sessions WHERE user_id = ?');
    $left->execute([$user['id']]);
    same(0, (int) $left->fetchColumn(), 'a password change can end every session');

    $_GET['return'] = 'https://api.example/</script><script>alert(1)</script>';
    ob_start();
    include dirname(__DIR__) . '/public/viewerauth/index.php';
    $page = (string) ob_get_clean();
    ok(!str_contains($page, '</script><script>alert(1)</script>'), 'return URL cannot break out of the inline script');
    ok(str_contains($page, '\\u003C/script\\u003E'), 'the script JSON escapes HTML tag delimiters');
} finally {
    remove_tree($dir);
}

if ($failures > 0) {
    fwrite(STDERR, "{$failures} of {$checks} account checks failed\n");
    exit(1);
}
fwrite(STDOUT, "account: {$checks} checks passed\n");
exit(0);
