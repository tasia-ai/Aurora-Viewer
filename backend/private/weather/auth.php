<?php
/**
 * Optional multi-user login for the weather admin panel.
 *
 * Owner-authorized exception to the gateway-only weather admin contract:
 * deployments without `admin-users.json` keep the existing gateway-only
 * behaviour. Creating that file turns on this login in addition to the
 * gateway, so the current system is not broken by the new code.
 *
 * Passwords are hashed with password_hash() and only the hash is stored. No
 * submitted password, user label or cookie value is written to a log.
 */
declare(strict_types=1);

const TASIA_WEATHER_ADMIN_SCHEMA = 1;
const TASIA_WEATHER_ADMIN_MAX_USERS = 50;
const TASIA_WEATHER_ADMIN_SESSION = 'tasia_weather_admin';
const TASIA_WEATHER_ADMIN_IDLE_SECONDS = 1800;
const TASIA_WEATHER_ADMIN_MIN_PASSWORD = 8;
const TASIA_WEATHER_ADMIN_MAX_PASSWORD = 256;

/** The private file that turns app-level admin login on. */
function tasia_weather_admin_users_path(): string
{
    return tasia_weather_data_dir() . '/admin-users.json';
}

function tasia_weather_admin_user_name($value): ?string
{
    // JSON object keys that look numeric come back as PHP ints.
    if (is_int($value)) {
        $value = (string) $value;
    }
    if (!is_string($value)) {
        return null;
    }
    $name = strtolower(trim($value));
    if (preg_match('/^[a-z0-9][a-z0-9_-]{0,63}$/D', $name) !== 1) {
        return null;
    }
    return $name;
}

function tasia_weather_admin_user_role($value): ?string
{
    if (!is_string($value)) {
        return null;
    }
    $role = strtolower(trim($value));
    return in_array($role, ['admin', 'editor'], true) ? $role : null;
}

function tasia_weather_admin_label($value): ?string
{
    if (!is_string($value)) {
        return null;
    }
    $label = trim($value);
    return $label === '' || strlen($label) > 80 ? null : $label;
}

/** A short, easy-to-remember passphrase: length only, no composition puzzle. */
function tasia_weather_admin_password($value): string
{
    if (!is_string($value)) {
        throw new RuntimeException('invalid_password');
    }
    $length = strlen($value);
    if ($length < TASIA_WEATHER_ADMIN_MIN_PASSWORD || $length > TASIA_WEATHER_ADMIN_MAX_PASSWORD
        || str_contains($value, "\0")) {
        throw new RuntimeException('password_weak');
    }
    return $value;
}

function tasia_weather_admin_hash(string $password): string
{
    $hash = password_hash($password, PASSWORD_DEFAULT);
    if (!is_string($hash)) {
        throw new RuntimeException('password_not_hashed');
    }
    return $hash;
}

function tasia_weather_admin_timestamp(): string
{
    return gmdate('Y-m-d\TH:i:s\Z');
}

/** Validate the whole user document before it is written or used. */
function tasia_weather_validate_admin_users($document): array
{
    if (!is_array($document)
        || ($document['schema_version'] ?? null) !== TASIA_WEATHER_ADMIN_SCHEMA) {
        throw new RuntimeException('invalid_admin_users');
    }
    foreach (array_keys($document) as $key) {
        if (!in_array($key, ['schema_version', 'users'], true)) {
            throw new RuntimeException('invalid_admin_users');
        }
    }
    $entries = $document['users'] ?? null;
    if (!is_array($entries) || count($entries) > TASIA_WEATHER_ADMIN_MAX_USERS) {
        throw new RuntimeException('invalid_admin_users');
    }
    $users = [];
    foreach ($entries as $key => $entry) {
        $name = tasia_weather_admin_user_name($key);
        if ($name === null || $name !== (string) $key || !is_array($entry)) {
            throw new RuntimeException('invalid_admin_users');
        }
        foreach (array_keys($entry) as $field) {
            if (!in_array($field, ['label', 'role', 'password_hash', 'updated_at'], true)) {
                throw new RuntimeException('invalid_admin_users');
            }
        }
        $label = tasia_weather_admin_label($entry['label'] ?? null);
        $role = tasia_weather_admin_user_role($entry['role'] ?? null);
        $hash = $entry['password_hash'] ?? null;
        $hashInfo = is_string($hash) ? password_get_info($hash) : [];
        $updated = $entry['updated_at'] ?? tasia_weather_admin_timestamp();
        if ($label === null || $role === null || !is_string($hash)
            || !is_array($hashInfo) || ($hashInfo['algo'] ?? 0) === 0
            || !is_string($updated) || strlen($updated) > 40) {
            throw new RuntimeException('invalid_admin_users');
        }
        $users[$name] = [
            'label' => $label,
            'role' => $role,
            'password_hash' => $hash,
            'updated_at' => $updated,
        ];
    }
    return ['schema_version' => TASIA_WEATHER_ADMIN_SCHEMA, 'users' => $users];
}

/** An absent file means gateway-only protection, not an empty password list. */
function tasia_weather_admin_users_document(): array
{
    $path = tasia_weather_admin_users_path();
    if (!@is_file($path)) {
        return ['schema_version' => TASIA_WEATHER_ADMIN_SCHEMA, 'users' => []];
    }
    $raw = @file_get_contents($path, false, null, 0, TASIA_WEATHER_MAX_JSON + 1);
    if ($raw === false || strlen($raw) > TASIA_WEATHER_MAX_JSON) {
        throw new RuntimeException('invalid_admin_users');
    }
    try {
        $value = json_decode($raw, true, 32, JSON_THROW_ON_ERROR);
    } catch (JsonException $e) {
        throw new RuntimeException('invalid_admin_users');
    }
    return tasia_weather_validate_admin_users($value);
}

function tasia_weather_admin_users_enabled(): bool
{
    return count(tasia_weather_admin_users_document()['users']) > 0;
}

/** Never send a hash to the browser: the panel only needs names and roles. */
function tasia_weather_admin_users_for_json(array $document): array
{
    $users = [];
    foreach ($document['users'] as $name => $user) {
        $users[$name] = [
            'username' => $name,
            'label' => $user['label'],
            'role' => $user['role'],
            'updated_at' => $user['updated_at'],
        ];
    }
    return array_values($users);
}

/**
 * Serialise changes to the user file with the weather store lock. `$change`
 * receives the validated current document and returns the next one.
 */
function tasia_weather_admin_users_change(callable $change): array
{
    $lockPath = tasia_weather_data_dir() . '/.lock';
    $lock = @fopen($lockPath, 'c');
    if ($lock === false) {
        throw new RuntimeException('weather_store_not_lockable');
    }
    try {
        if (!@flock($lock, LOCK_EX)) {
            throw new RuntimeException('weather_store_not_lockable');
        }
        $next = $change(tasia_weather_admin_users_document());
        if (!is_array($next)) {
            throw new RuntimeException('invalid_admin_users');
        }
        $valid = tasia_weather_validate_admin_users($next);
        tasia_weather_write_json(tasia_weather_admin_users_path(), $valid);
        return $valid;
    } finally {
        @flock($lock, LOCK_UN);
        fclose($lock);
    }
}

/** First admin: only allowed while the gateway-only deployment has no users. */
function tasia_weather_admin_setup(array $input): array
{
    $name = tasia_weather_admin_user_name($input['username'] ?? null);
    $label = tasia_weather_admin_label($input['label'] ?? null);
    if ($name === null || $label === null) {
        throw new RuntimeException('invalid_user');
    }
    $hash = tasia_weather_admin_hash(tasia_weather_admin_password($input['password'] ?? null));
    $now = tasia_weather_admin_timestamp();
    return tasia_weather_admin_users_change(function (array $document) use ($name, $label, $hash, $now): array {
        if (count($document['users']) > 0) {
            throw new RuntimeException('admin_users_exist');
        }
        if (count($document['users']) >= TASIA_WEATHER_ADMIN_MAX_USERS) {
            throw new RuntimeException('too_many_admin_users');
        }
        $document['users'][$name] = [
            'label' => $label,
            'role' => 'admin',
            'password_hash' => $hash,
            'updated_at' => $now,
        ];
        return $document;
    });
}

function tasia_weather_admin_add_user(array $input): array
{
    $name = tasia_weather_admin_user_name($input['username'] ?? null);
    $label = tasia_weather_admin_label($input['label'] ?? null);
    $role = tasia_weather_admin_user_role($input['role'] ?? null);
    if ($name === null || $label === null || $role === null) {
        throw new RuntimeException('invalid_user');
    }
    $hash = tasia_weather_admin_hash(tasia_weather_admin_password($input['password'] ?? null));
    $now = tasia_weather_admin_timestamp();
    return tasia_weather_admin_users_change(function (array $document) use ($name, $label, $role, $hash, $now): array {
        if (isset($document['users'][$name])) {
            throw new RuntimeException('user_exists');
        }
        if (count($document['users']) >= TASIA_WEATHER_ADMIN_MAX_USERS) {
            throw new RuntimeException('too_many_admin_users');
        }
        $document['users'][$name] = [
            'label' => $label,
            'role' => $role,
            'password_hash' => $hash,
            'updated_at' => $now,
        ];
        return $document;
    });
}

function tasia_weather_admin_update_user(array $input): array
{
    $name = tasia_weather_admin_user_name($input['username'] ?? null);
    $label = tasia_weather_admin_label($input['label'] ?? null);
    $role = tasia_weather_admin_user_role($input['role'] ?? null);
    if ($name === null || $label === null || $role === null) {
        throw new RuntimeException('invalid_user');
    }
    $password = $input['password'] ?? null;
    $hash = null;
    if ($password !== null) {
        $hash = tasia_weather_admin_hash(tasia_weather_admin_password($password));
    }
    $now = tasia_weather_admin_timestamp();
    return tasia_weather_admin_users_change(function (array $document) use ($name, $label, $role, $hash, $now): array {
        if (!isset($document['users'][$name])) {
            throw new RuntimeException('unknown_user');
        }
        if ($document['users'][$name]['role'] === 'admin' && $role !== 'admin') {
            $admins = 0;
            foreach ($document['users'] as $user) {
                if ($user['role'] === 'admin') {
                    $admins++;
                }
            }
            if ($admins <= 1) {
                throw new RuntimeException('last_admin');
            }
        }
        $document['users'][$name]['label'] = $label;
        $document['users'][$name]['role'] = $role;
        if ($hash !== null) {
            $document['users'][$name]['password_hash'] = $hash;
        }
        $document['users'][$name]['updated_at'] = $now;
        return $document;
    });
}

function tasia_weather_admin_delete_user(string $name): array
{
    $clean = tasia_weather_admin_user_name($name);
    if ($clean === null) {
        throw new RuntimeException('invalid_user');
    }
    return tasia_weather_admin_users_change(function (array $document) use ($clean): array {
        if (!isset($document['users'][$clean])) {
            throw new RuntimeException('unknown_user');
        }
        if ($document['users'][$clean]['role'] === 'admin') {
            $admins = 0;
            foreach ($document['users'] as $user) {
                if ($user['role'] === 'admin') {
                    $admins++;
                }
            }
            if ($admins <= 1) {
                throw new RuntimeException('last_admin');
            }
        }
        unset($document['users'][$clean]);
        return $document;
    });
}

function tasia_weather_admin_change_password(string $name, $current, $new): array
{
    $clean = tasia_weather_admin_user_name($name);
    if ($clean === null || !is_string($current)) {
        throw new RuntimeException('invalid_user');
    }
    $hash = tasia_weather_admin_hash(tasia_weather_admin_password($new));
    $now = tasia_weather_admin_timestamp();
    return tasia_weather_admin_users_change(function (array $document) use ($clean, $current, $hash, $now): array {
        if (!isset($document['users'][$clean])
            || !password_verify($current, $document['users'][$clean]['password_hash'])) {
            throw new RuntimeException('invalid_credentials');
        }
        $document['users'][$clean]['password_hash'] = $hash;
        $document['users'][$clean]['updated_at'] = $now;
        return $document;
    });
}

/** The cookie is scoped to the weather admin folder and never exposed to JS. */
function tasia_weather_admin_session_start(): void
{
    if (session_status() === PHP_SESSION_ACTIVE) {
        return;
    }
    $script = str_replace('\\', '/', (string) ($_SERVER['SCRIPT_NAME'] ?? '/'));
    $path = dirname($script);
    if ($path === '' || $path === '.') {
        $path = '/';
    }
    if (substr($path, -1) !== '/') {
        $path .= '/';
    }
    $httpsValue = strtolower((string) ($_SERVER['HTTPS'] ?? ''));
    $https = $httpsValue !== '' && $httpsValue !== 'off' && $httpsValue !== '0';
    if (strtolower((string) ($_SERVER['HTTP_X_FORWARDED_PROTO'] ?? '')) === 'https') {
        $https = true;
    }
    session_name(TASIA_WEATHER_ADMIN_SESSION);
    session_set_cookie_params([
        'lifetime' => 0,
        'path' => $path,
        'domain' => '',
        'secure' => $https,
        'httponly' => true,
        'samesite' => 'Strict',
    ]);
    session_start();

    $now = time();
    $auth = $_SESSION[TASIA_WEATHER_ADMIN_SESSION] ?? null;
    if (!is_array($auth)
        || !isset($auth['username'], $auth['role'], $auth['csrf'], $auth['last_seen'])
        || !is_string($auth['username']) || !is_string($auth['role'])
        || !is_string($auth['csrf']) || !is_int($auth['last_seen'])
        || $now - $auth['last_seen'] > TASIA_WEATHER_ADMIN_IDLE_SECONDS) {
        unset($_SESSION[TASIA_WEATHER_ADMIN_SESSION]);
        return;
    }
    $_SESSION[TASIA_WEATHER_ADMIN_SESSION]['last_seen'] = $now;
}

function tasia_weather_admin_session_auth(): ?array
{
    $auth = $_SESSION[TASIA_WEATHER_ADMIN_SESSION] ?? null;
    return is_array($auth) ? $auth : null;
}

/** A small per-session brake; the HTTPS gateway still owns rate limiting. */
function tasia_weather_admin_login_locked(): bool
{
    $failed = $_SESSION[TASIA_WEATHER_ADMIN_SESSION . '_failed'] ?? null;
    if (!is_array($failed) || ($failed['count'] ?? 0) < 5) {
        return false;
    }
    $until = (int) ($failed['until'] ?? 0);
    if (time() >= $until) {
        unset($_SESSION[TASIA_WEATHER_ADMIN_SESSION . '_failed']);
        return false;
    }
    return true;
}

function tasia_weather_admin_login_failed(): void
{
    $key = TASIA_WEATHER_ADMIN_SESSION . '_failed';
    $failed = $_SESSION[$key] ?? ['count' => 0, 'until' => 0];
    if (!is_array($failed)) {
        $failed = ['count' => 0, 'until' => 0];
    }
    $count = ((int) ($failed['count'] ?? 0)) + 1;
    $_SESSION[$key] = [
        'count' => $count,
        'until' => $count >= 5 ? time() + 30 : 0,
    ];
}

function tasia_weather_admin_login(string $username, string $password): array
{
    if (tasia_weather_admin_login_locked()) {
        throw new RuntimeException('too_many_attempts');
    }
    $name = tasia_weather_admin_user_name($username);
    $document = tasia_weather_admin_users_document();
    $user = $name === null ? null : ($document['users'][$name] ?? null);
    if ($user === null || !password_verify($password, $user['password_hash'])) {
        tasia_weather_admin_login_failed();
        throw new RuntimeException('invalid_credentials');
    }
    unset($_SESSION[TASIA_WEATHER_ADMIN_SESSION . '_failed']);
    session_regenerate_id(true);
    $_SESSION[TASIA_WEATHER_ADMIN_SESSION] = [
        'username' => $name,
        'role' => $user['role'],
        'csrf' => bin2hex(random_bytes(16)),
        'last_seen' => time(),
    ];
    return tasia_weather_admin_auth_state();
}

function tasia_weather_admin_logout(): void
{
    unset($_SESSION[TASIA_WEATHER_ADMIN_SESSION]);
    unset($_SESSION[TASIA_WEATHER_ADMIN_SESSION . '_failed']);
    session_regenerate_id(true);
    tasia_weather_admin_auth_state();
}

/** Roles and account labels are read from JSON on every request. */
function tasia_weather_admin_auth_state(): array
{
    $document = tasia_weather_admin_users_document();
    $enabled = count($document['users']) > 0;
    $auth = tasia_weather_admin_session_auth();
    if ($auth !== null) {
        $user = $document['users'][$auth['username']] ?? null;
        if ($user === null) {
            unset($_SESSION[TASIA_WEATHER_ADMIN_SESSION]);
            $auth = null;
        } else {
            $auth['role'] = $user['role'];
        }
    }
    $users = [];
    $label = null;
    if ($auth !== null) {
        $label = $document['users'][$auth['username']]['label'] ?? null;
        if ($auth['role'] === 'admin') {
            $users = tasia_weather_admin_users_for_json($document);
        }
    }
    return [
        'required' => $enabled,
        'authenticated' => $auth !== null,
        'username' => $auth['username'] ?? null,
        'label' => $label,
        'role' => $auth['role'] ?? null,
        'csrf' => $auth['csrf'] ?? null,
        'can_setup' => !$enabled,
        'users' => $users,
    ];
}

/** SameSite=Strict plus a JSON-only API; this nonce guards every write. */
function tasia_weather_admin_csrf_valid(array $request): bool
{
    $auth = tasia_weather_admin_session_auth();
    if ($auth === null || !isset($auth['csrf']) || !is_string($auth['csrf'])) {
        return false;
    }
    $sent = $_SERVER['HTTP_X_TASIA_WEATHER_CSRF'] ?? ($request['csrf'] ?? '');
    return is_string($sent) && hash_equals($auth['csrf'], $sent);
}
