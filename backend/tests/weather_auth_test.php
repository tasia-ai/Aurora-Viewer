<?php
/**
 * Pure PHP tests for the optional weather admin login. Run with:
 *   powershell backend/tests/run.ps1
 *
 * Test passphrases and nonces are generated at runtime: nothing is kept in the
 * repository, sent over the network, or left in the temporary test directory.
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

function remove_auth_tree(string $path): void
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
                remove_auth_tree($child);
            } else {
                @unlink($child);
            }
        }
    }
    @rmdir($path);
}

$dir = sys_get_temp_dir() . '/tasia-weather-auth-test-' . bin2hex(random_bytes(8));
if (!@mkdir($dir, 0700, true)) {
    fwrite(STDERR, "FAIL: cannot create temporary weather auth directory\n");
    exit(1);
}
putenv('TASIA_WEATHER_DATA_DIR=' . $dir);
require dirname(__DIR__) . '/private/weather/store.php';
require dirname(__DIR__) . '/private/weather/auth.php';

// Generated at runtime so no passphrase value is kept in the repository.
$first = bin2hex(random_bytes(12));
$second = bin2hex(random_bytes(12));
$nonce = bin2hex(random_bytes(8));

try {
    // Without the file, the gateway-only system is untouched.
    same(false, tasia_weather_admin_users_enabled(), 'no user file means no app login');
    same([], tasia_weather_admin_users_document()['users'], 'an absent user file reads as empty');

    tasia_weather_admin_setup([
        'username' => 'Admin', 'label' => 'Primary operator', 'password' => $first,
    ]);
    same(true, tasia_weather_admin_users_enabled(), 'the first admin turns app login on');
    $document = tasia_weather_admin_users_document();
    same(['admin'], array_keys($document['users']), 'the user name is lower-cased');
    same('admin', $document['users']['admin']['role'], 'the first admin is an administrator');
    ok(password_verify($first, $document['users']['admin']['password_hash']), 'the stored hash verifies');
    $stored = (string) file_get_contents($dir . '/admin-users.json');
    ok(strpos($stored, $first) === false, 'the passphrase is not stored in plaintext');
    ok(strpos($stored, 'password_hash') !== false, 'only the hash is stored');
    fails(
        fn() => tasia_weather_admin_setup(['username' => 'other', 'label' => 'Other', 'password' => $second]),
        'admin_users_exist',
        'setup cannot overwrite an existing user file'
    );

    // The browser never receives a hash.
    $json = tasia_weather_admin_users_for_json($document);
    same(['username' => 'admin', 'label' => 'Primary operator', 'role' => 'admin',
        'updated_at' => $document['users']['admin']['updated_at']], $json[0], 'the panel sees only safe fields');
    ok(!str_contains(json_encode($json), 'password_hash'), 'no hash is sent to the panel');

    // Several users with different roles share the one private JSON file.
    tasia_weather_admin_add_user([
        'username' => 'editor-one', 'label' => 'Weather editor', 'password' => $second, 'role' => 'editor',
    ]);
    same(['admin', 'editor-one'], array_keys(tasia_weather_admin_users_document()['users']), 'a second user is added');
    fails(
        fn() => tasia_weather_admin_add_user([
            'username' => 'editor-one', 'label' => 'Duplicate', 'password' => $second, 'role' => 'editor',
        ]),
        'user_exists',
        'duplicate user names are refused'
    );
    fails(
        fn() => tasia_weather_admin_add_user([
            'username' => 'bad user', 'label' => 'Bad', 'password' => $second, 'role' => 'editor',
        ]),
        'invalid_user',
        'user names are strict slugs'
    );
    fails(
        fn() => tasia_weather_admin_add_user([
            'username' => 'reader', 'label' => 'Reader', 'password' => substr($second, 0, 4), 'role' => 'editor',
        ]),
        'password_weak',
        'short passphrases are refused'
    );
    fails(
        fn() => tasia_weather_admin_add_user([
            'username' => 'reader', 'label' => 'Reader', 'password' => $second, 'role' => 'owner',
        ]),
        'invalid_user',
        'unknown roles are refused'
    );

    // While there is only one administrator, its role and account are protected.
    fails(
        fn() => tasia_weather_admin_update_user([
            'username' => 'admin', 'label' => 'Primary operator', 'role' => 'editor',
        ]),
        'last_admin',
        'the last administrator cannot be demoted'
    );
    fails(
        fn() => tasia_weather_admin_delete_user('admin'),
        'last_admin',
        'the last administrator cannot be removed'
    );

    tasia_weather_admin_update_user([
        'username' => 'editor-one', 'label' => 'Event weather', 'role' => 'admin', 'password' => $first,
    ]);
    $updated = tasia_weather_admin_users_document()['users']['editor-one'];
    same('admin', $updated['role'], 'a user can be promoted');
    same('Event weather', $updated['label'], 'the label can be changed');
    ok(password_verify($first, $updated['password_hash']), 'a password can be changed by an admin');
    tasia_weather_admin_update_user([
        'username' => 'admin', 'label' => 'Primary operator', 'role' => 'editor',
    ]);
    same('editor', tasia_weather_admin_users_document()['users']['admin']['role'],
        'an administrator can be demoted once another exists');

    tasia_weather_admin_change_password('editor-one', $first, $second);
    ok(password_verify($second, tasia_weather_admin_users_document()['users']['editor-one']['password_hash']),
        'a user can change their own passphrase');
    fails(
        fn() => tasia_weather_admin_change_password('editor-one', $first . '-wrong', $second),
        'invalid_credentials',
        'a wrong current passphrase refuses the change'
    );
    tasia_weather_admin_delete_user('admin');
    same(['editor-one'], array_keys(tasia_weather_admin_users_document()['users']), 'a user can be removed');
    fails(fn() => tasia_weather_admin_delete_user('editor-one'), 'last_admin', 'the remaining administrator stays');
    fails(fn() => tasia_weather_admin_delete_user('missing'), 'unknown_user', 'an unknown user cannot be removed');

    // State and CSRF checks use the same JSON source of truth.
    $_SESSION['tasia_weather_admin'] = [
        'username' => 'editor-one', 'role' => 'editor', 'csrf' => $nonce, 'last_seen' => time(),
    ];
    $state = tasia_weather_admin_auth_state();
    same(true, $state['required'], 'the panel reports that login is on');
    same(true, $state['authenticated'], 'the session is authenticated');
    same('admin', $state['role'], 'the role is read from JSON, not trusted from the session');
    same(1, count($state['users']), 'an administrator sees the user list');
    same(true, tasia_weather_admin_csrf_valid(['csrf' => $nonce]), 'a matching nonce is accepted');
    same(false, tasia_weather_admin_csrf_valid(['csrf' => $nonce . '-wrong']), 'a wrong nonce is refused');
    $_SESSION['tasia_weather_admin']['username'] = 'missing';
    $state = tasia_weather_admin_auth_state();
    same(false, $state['authenticated'], 'a removed user loses access');
    unset($_SESSION['tasia_weather_admin']);
} finally {
    putenv('TASIA_WEATHER_DATA_DIR');
    remove_auth_tree($dir);
}

if ($failures > 0) {
    fwrite(STDERR, "{$failures} of {$checks} checks failed\n");
    exit(1);
}
echo "weather admin auth: {$checks} checks passed\n";
