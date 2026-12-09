<?php
/**
 * Accounts for the browser viewer: Tasia login, then the user's data.
 *
 * Order of the browser flow: /viewerauth/ login -> users data -> viewer grid
 * login -> the world. This file owns the first two steps and the session that
 * ties them to a browser.
 *
 * Security contract:
 * - passwords are stored as password_hash() output, never plaintext, never
 *   logged;
 * - session tokens are random 32-byte values; only their SHA-256 is stored,
 *   and the cookie is HttpOnly (Secure on HTTPS, SameSite Lax by default);
 * - state-changing requests need a same-origin (or configured) Origin and the
 *   per-session CSRF header;
 * - login attempts are rate-limited globally, per name and per client address, and
 *   an unknown name still costs a password hash so it cannot be told apart by
 *   timing.
 */
declare(strict_types=1);

require_once __DIR__ . '/store.php';

const TASIA_ACCOUNT_USERNAME_MIN = 3;
const TASIA_ACCOUNT_USERNAME_MAX = 32;
const TASIA_ACCOUNT_DISPLAY_MAX = 48;
const TASIA_ACCOUNT_PASSWORD_MIN = 8;
// PASSWORD_DEFAULT currently uses bcrypt, which only processes 72 bytes.
const TASIA_ACCOUNT_PASSWORD_MAX = 72;
const TASIA_ACCOUNT_MAX_PROFILE = 8192;
const TASIA_ACCOUNT_MAX_SETTINGS = 32768;
const TASIA_ACCOUNT_MAX_GRIDS = 50;
const TASIA_ACCOUNT_MAX_GRID_NAME = 64;
const TASIA_ACCOUNT_MAX_GRID_URI = 512;
const TASIA_ACCOUNT_MAX_BODY = 16384;
const TASIA_ACCOUNT_SESSION_SECONDS = 2592000;
const TASIA_ACCOUNT_IDLE_SECONDS = 604800;
const TASIA_ACCOUNT_MAX_SESSIONS = 20;
const TASIA_ACCOUNT_MAX_FAILURES = 10;
const TASIA_ACCOUNT_FAILURE_SECONDS = 900;
const TASIA_ACCOUNT_GLOBAL_ATTEMPTS = 200;

/** Login remains closed until the operator explicitly accepts its availability risks. */
function tasia_account_login_enabled(?array $settings = null): bool
{
    $settings = $settings ?? tasia_account_settings();
    return ($settings['allow_login'] ?? false) === true;
}

/** Only an explicit boolean opt-in enables public registration. */
function tasia_account_registration_enabled(?array $settings = null): bool
{
    $settings = $settings ?? tasia_account_settings();
    return ($settings['allow_registration'] ?? false) === true;
}

/** Names the service keeps for itself; a user may not take them. */
const TASIA_ACCOUNT_RESERVED = ['admin', 'administrator', 'root', 'system', 'support', 'moderator', 'tasia'];

/* ------------------------------------------------------------------------- */
/* Values                                                                    */
/* ------------------------------------------------------------------------- */

function tasia_account_normalize_username(mixed $value): ?string
{
    if (!is_string($value)) {
        return null;
    }
    $name = strtolower(trim($value));
    $length = strlen($name);
    if ($length < TASIA_ACCOUNT_USERNAME_MIN || $length > TASIA_ACCOUNT_USERNAME_MAX) {
        return null;
    }
    if (preg_match('/^[a-z0-9][a-z0-9._-]*$/D', $name) !== 1) {
        return null;
    }
    if (in_array($name, TASIA_ACCOUNT_RESERVED, true)) {
        return null;
    }
    return $name;
}

/** Length only, like the weather panel's passphrase rule: no composition puzzle. */
function tasia_account_validate_password(mixed $value): string
{
    if (!is_string($value)) {
        throw new RuntimeException('password_invalid');
    }
    $length = strlen($value);
    if ($length < TASIA_ACCOUNT_PASSWORD_MIN || $length > TASIA_ACCOUNT_PASSWORD_MAX
        || str_contains($value, "\0")) {
        throw new RuntimeException('password_invalid');
    }
    return $value;
}

function tasia_account_normalize_display(mixed $value, string $fallback): string
{
    if (!is_string($value)) {
        return $fallback;
    }
    $display = preg_replace('/[\x00-\x1F\x7F]/u', '', $value);
    if (!is_string($display) || preg_match('//u', $display) !== 1) {
        return $fallback;
    }
    $display = trim(preg_replace('/\s+/u', ' ', $display) ?? '');
    if ($display === '') {
        return $fallback;
    }
    if (function_exists('mb_substr')) {
        $display = mb_substr($display, 0, TASIA_ACCOUNT_DISPLAY_MAX, 'UTF-8');
    } else {
        // A multi-byte cut here may leave a broken character; drop it below.
        $display = substr($display, 0, TASIA_ACCOUNT_DISPLAY_MAX * 4);
        while ($display !== '' && preg_match('//u', $display) !== 1) {
            $display = substr($display, 0, -1);
        }
        if (strlen($display) > TASIA_ACCOUNT_DISPLAY_MAX && function_exists('mb_strlen') === false) {
            $display = substr($display, 0, TASIA_ACCOUNT_DISPLAY_MAX);
            while ($display !== '' && preg_match('//u', $display) !== 1) {
                $display = substr($display, 0, -1);
            }
        }
    }
    return $display === '' ? $fallback : $display;
}

/**
 * A JSON object (profile, settings) stored as text. Both the decoded body of
 * the request and a raw JSON string are accepted; the result always keeps an
 * empty object as `{}` so the client does not receive a list instead.
 */
function tasia_account_opaque_object(mixed $value, int $limit, string $error): string
{
    if (is_string($value)) {
        $raw = trim($value);
        if ($raw === '' || $raw[0] !== '{') {
            throw new RuntimeException($error);
        }
        try {
            $value = json_decode($raw, true, 32, JSON_THROW_ON_ERROR);
        } catch (JsonException $e) {
            throw new RuntimeException($error);
        }
    }
    if (!is_array($value)) {
        throw new RuntimeException($error);
    }
    $index = 0;
    foreach ($value as $key => $unused) {
        if ($key !== $index++) {
            // A JSON object with string keys; a list is not a profile or settings blob.
            $index = -1;
            break;
        }
    }
    if ($index > 0) {
        throw new RuntimeException($error);
    }
    $encoded = json_encode((object) $value, JSON_THROW_ON_ERROR | JSON_UNESCAPED_SLASHES | JSON_UNESCAPED_UNICODE);
    if (strlen($encoded) > $limit) {
        throw new RuntimeException($error);
    }
    return $encoded;
}

/** Saved grids the viewer login offers, as [{name, uri}]. */
function tasia_account_grids(mixed $value): string
{
    if (!is_array($value) || count($value) > TASIA_ACCOUNT_MAX_GRIDS) {
        throw new RuntimeException('grids_invalid');
    }
    $grids = [];
    foreach ($value as $entry) {
        if (!is_array($entry)) {
            throw new RuntimeException('grids_invalid');
        }
        $name = is_string($entry['name'] ?? null) ? trim($entry['name']) : '';
        $uri = is_string($entry['uri'] ?? null) ? trim($entry['uri']) : '';
        $cleanName = preg_replace('/[\x00-\x1F\x7F]/u', '', $name);
        $parts = $uri === '' || strlen($uri) > TASIA_ACCOUNT_MAX_GRID_URI ? false : parse_url($uri);
        $scheme = is_array($parts) ? strtolower((string) ($parts['scheme'] ?? '')) : '';
        $host = is_array($parts) ? (string) ($parts['host'] ?? '') : '';
        if (!is_string($cleanName) || $cleanName === '' || strlen($cleanName) > TASIA_ACCOUNT_MAX_GRID_NAME
            || preg_match('//u', $cleanName) !== 1
            || !in_array($scheme, ['http', 'https'], true) || $host === '') {
            throw new RuntimeException('grids_invalid');
        }
        $grids[] = ['name' => $cleanName, 'uri' => $uri];
    }
    return json_encode($grids, JSON_THROW_ON_ERROR | JSON_UNESCAPED_SLASHES | JSON_UNESCAPED_UNICODE);
}

/** What a session may return about its account. */
function tasia_account_public_user(array $row): array
{
    return [
        'id' => (string) $row['id'],
        'username' => (string) $row['username'],
        'display_name' => (string) $row['display_name'],
        'created_at' => (int) $row['created_at'],
    ];
}

/* ------------------------------------------------------------------------- */
/* Accounts                                                                  */
/* ------------------------------------------------------------------------- */

function tasia_account_find_user(PDO $db, string $username): ?array
{
    $stmt = $db->prepare('SELECT * FROM users WHERE username = ?');
    $stmt->execute([$username]);
    $row = $stmt->fetch();
    return is_array($row) ? $row : null;
}

function tasia_account_create_user(PDO $db, mixed $username, mixed $password, mixed $display = null, ?string &$createdHash = null): array
{
    $prepared = tasia_account_prepare_user($username, $password, $display);
    $createdHash = $prepared['password_hash'];
    return tasia_account_insert_user($db, $prepared);
}

/** Hash outside a write transaction so registration does not block other writes. */
function tasia_account_prepare_user(mixed $username, mixed $password, mixed $display): array
{
    $name = tasia_account_normalize_username($username);
    if ($name === null) {
        throw new RuntimeException('username_invalid');
    }
    $secret = tasia_account_validate_password($password);
    $label = tasia_account_normalize_display($display, $name);
    $hash = password_hash($secret, PASSWORD_DEFAULT);
    if (!is_string($hash) || $hash === '') {
        throw new RuntimeException('account_storage_unavailable');
    }
    return [
        'id' => bin2hex(random_bytes(16)),
        'username' => $name,
        'display_name' => $label,
        'password_hash' => $hash,
        'created_at' => time(),
    ];
}

function tasia_account_insert_user(PDO $db, array $prepared): array
{
    $id = $prepared['id'];
    $name = $prepared['username'];
    $label = $prepared['display_name'];
    $hash = $prepared['password_hash'];
    $now = $prepared['created_at'];
    try {
        $stmt = $db->prepare(
            'INSERT INTO users (id, username, display_name, password_hash, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?)'
        );
        $stmt->execute([$id, $name, $label, $hash, $now, $now]);
    } catch (PDOException $e) {
        // The only expected conflict is the unique username.
        if (tasia_account_find_user($db, $name) !== null) {
            throw new RuntimeException('username_taken');
        }
        throw new RuntimeException('account_storage_unavailable');
    }
    return tasia_account_public_user([
        'id' => $id,
        'username' => $name,
        'display_name' => $label,
        'created_at' => $now,
    ]);
}

/** A valid hash for names that do not exist, so the timing does not differ. */
function tasia_account_dummy_hash(): string
{
    return '$2y$10$92IXUNpkjO0rOQ5byMi.Ye4oKoEa3Ro9llC/.og/at2uheWG/igi.';
}

function tasia_account_rate_key(string $username, string $client): string
{
    return hash('sha256', 'login|' . $username . '|' . $client);
}

function tasia_account_record_failure(PDO $db, string $key): void
{
    $now = time();
    $cutoff = $now - TASIA_ACCOUNT_FAILURE_SECONDS;
    $stmt = $db->prepare(
        'INSERT INTO login_failures (key, count, first_at, last_at) VALUES (?, 1, ?, ?)
         ON CONFLICT(key) DO UPDATE SET
            count = CASE WHEN first_at <= ? THEN 1 ELSE count + 1 END,
            first_at = CASE WHEN first_at <= ? THEN excluded.first_at ELSE first_at END,
            last_at = excluded.last_at'
    );
    $stmt->execute([$key, $now, $now, $cutoff, $cutoff]);
}

function tasia_account_rate_blocked(PDO $db, string $key, int $limit = TASIA_ACCOUNT_MAX_FAILURES): bool
{
    $stmt = $db->prepare('SELECT count, first_at FROM login_failures WHERE key = ?');
    $stmt->execute([$key]);
    $row = $stmt->fetch();
    if (!is_array($row)) {
        return false;
    }
    return (int) $row['count'] >= $limit
        && (int) $row['first_at'] > time() - TASIA_ACCOUNT_FAILURE_SECONDS;
}

function tasia_account_clear_failures(PDO $db, string $key): void
{
    $db->prepare('DELETE FROM login_failures WHERE key = ?')->execute([$key]);
}

/** Reserve an attempt atomically, including successful attempts. */
function tasia_account_reserve_attempt(PDO $db, array $keys, ?string $globalKey = null): void
{
    // A read-only fast rejection reduces writer contention under a sustained
    // attack. Admission is always rechecked under the write lock below.
    try {
        if ($globalKey !== null && tasia_account_rate_blocked($db, $globalKey, TASIA_ACCOUNT_GLOBAL_ATTEMPTS)) {
            throw new RuntimeException('rate_limited');
        }
        foreach ($keys as $key) {
            if (tasia_account_rate_blocked($db, $key)) {
                throw new RuntimeException('rate_limited');
            }
        }
    } catch (PDOException $e) {
        throw new RuntimeException('account_storage_unavailable');
    }
    try {
        $db->exec('BEGIN IMMEDIATE');
    } catch (Throwable $e) {
        throw new RuntimeException('account_storage_unavailable');
    }
    try {
        // Expired buckets cannot affect decisions; prune before allocating new ones.
        $db->prepare('DELETE FROM login_failures WHERE first_at <= ?')
            ->execute([time() - TASIA_ACCOUNT_FAILURE_SECONDS]);
        if ($globalKey !== null && tasia_account_rate_blocked($db, $globalKey, TASIA_ACCOUNT_GLOBAL_ATTEMPTS)) {
            throw new RuntimeException('rate_limited');
        }
        foreach ($keys as $key) {
            if (tasia_account_rate_blocked($db, $key)) {
                throw new RuntimeException('rate_limited');
            }
        }
        foreach ($keys as $key) {
            tasia_account_record_failure($db, $key);
        }
        if ($globalKey !== null) {
            tasia_account_record_failure($db, $globalKey);
        }
        $db->exec('COMMIT');
    } catch (Throwable $e) {
        $db->exec('ROLLBACK');
        if ($e instanceof PDOException) {
            throw new RuntimeException('account_storage_unavailable');
        }
        throw $e;
    }
}

/** The address a failure bucket is keyed by. */
function tasia_account_client_id(): string
{
    $value = $_SERVER['REMOTE_ADDR'] ?? '';
    return is_string($value) ? $value : '';
}

/** The account row, or a failure indistinguishable from a wrong password. */
function tasia_account_authenticate(PDO $db, mixed $username, mixed $password, string $client = ''): array
{
    $name = tasia_account_normalize_username($username);
    $nameKey = $name === null
        ? hash('sha256', 'login-invalid-name')
        : hash('sha256', 'login-name|' . $name);
    $clientKey = hash('sha256', 'login-client|' . $client);
    $globalKey = tasia_account_global_attempt_key();
    tasia_account_reserve_attempt($db, [$nameKey, $clientKey], $globalKey);
    $secret = is_string($password) ? $password : '';
    $user = $name === null ? null : tasia_account_find_user($db, $name);
    $hash = is_array($user) ? (string) $user['password_hash'] : tasia_account_dummy_hash();
    $valid = password_verify($secret, $hash)
        && strlen($secret) >= TASIA_ACCOUNT_PASSWORD_MIN
        && strlen($secret) <= TASIA_ACCOUNT_PASSWORD_MAX
        && !str_contains($secret, "\0")
        && is_array($user);
    if (!$valid) {
        throw new RuntimeException('invalid_credentials');
    }
    return $user;
}

/** Login and registration share the budget for expensive password work. */
function tasia_account_global_attempt_key(): string
{
    return hash('sha256', 'login-global');
}

function tasia_account_change_password(PDO $db, array $session, mixed $current, mixed $next): array
{
    $userId = (string) ($session['user']['id'] ?? '');
    if ($userId === '') {
        throw new RuntimeException('session_invalid');
    }
    tasia_account_reserve_attempt($db, [hash('sha256', 'password-change|' . $userId)]);
    $stmt = $db->prepare('SELECT password_hash FROM users WHERE id = ?');
    $stmt->execute([$userId]);
    $hash = $stmt->fetchColumn();
    $secret = is_string($current) ? $current : '';
    if (!is_string($hash) || strlen($secret) < TASIA_ACCOUNT_PASSWORD_MIN
        || strlen($secret) > TASIA_ACCOUNT_PASSWORD_MAX || str_contains($secret, "\0")
        || !password_verify($secret, $hash)) {
        throw new RuntimeException('wrong_password');
    }
    $fresh = tasia_account_validate_password($next);
    $newHash = password_hash($fresh, PASSWORD_DEFAULT);
    if (!is_string($newHash)) {
        throw new RuntimeException('account_storage_unavailable');
    }
    $db->exec('BEGIN IMMEDIATE');
    try {
        $live = tasia_account_session($db, $session['token'] ?? null);
        if ($live === null || $live['user']['id'] !== $userId
            || !is_string($session['csrf'] ?? null) || !hash_equals($live['csrf'], $session['csrf'])) {
            throw new RuntimeException('session_invalid');
        }
        $update = $db->prepare('UPDATE users SET password_hash = ?, updated_at = ? WHERE id = ? AND password_hash = ?');
        $update->execute([$newHash, time(), $userId, $hash]);
        if ($update->rowCount() !== 1) {
            throw new RuntimeException('wrong_password');
        }
        tasia_account_destroy_sessions($db, $userId);
        $replacement = tasia_account_issue_session_locked($db, $userId, $newHash);
        $replacement['user'] = $live['user'];
        $db->exec('COMMIT');
    } catch (Throwable $e) {
        $db->exec('ROLLBACK');
        if ($e instanceof PDOException) {
            throw new RuntimeException('account_storage_unavailable');
        }
        throw $e;
    }
    return $replacement;
}

/* ------------------------------------------------------------------------- */
/* Sessions                                                                  */
/* ------------------------------------------------------------------------- */

function tasia_account_base64url(int $bytes): string
{
    return rtrim(strtr(base64_encode(random_bytes($bytes)), '+/', '-_'), '=');
}

function tasia_account_token_hash(string $token): string
{
    return hash('sha256', $token);
}

/** A new session for the account; older ones beyond the cap are dropped. */
function tasia_account_issue_session(PDO $db, string $userId, ?string $expectedHash = null): array
{
    $db->exec('BEGIN IMMEDIATE');
    try {
        $session = tasia_account_issue_session_locked($db, $userId, $expectedHash);
        $db->exec('COMMIT');
        return $session;
    } catch (Throwable $e) {
        $db->exec('ROLLBACK');
        if ($e instanceof RuntimeException && $e->getMessage() === 'invalid_credentials') {
            throw $e;
        }
        throw new RuntimeException('account_storage_unavailable');
    }
}

/** Caller holds an immediate write transaction. */
function tasia_account_issue_session_locked(PDO $db, string $userId, ?string $expectedHash = null): array
{
    $token = tasia_account_base64url(32);
    $csrf = tasia_account_base64url(32);
    $now = time();
    $expires = $now + TASIA_ACCOUNT_SESSION_SECONDS;
    if ($expectedHash !== null) {
        $check = $db->prepare('SELECT password_hash FROM users WHERE id = ?');
        $check->execute([$userId]);
        $actual = $check->fetchColumn();
        if (!is_string($actual) || !hash_equals($expectedHash, $actual)) {
            throw new RuntimeException('invalid_credentials');
        }
    }
    $db->prepare('DELETE FROM sessions WHERE expires_at <= ? OR seen_at <= ?')
        ->execute([$now, $now - TASIA_ACCOUNT_IDLE_SECONDS]);
    $count = $db->prepare('SELECT COUNT(*) FROM sessions WHERE user_id = ?');
    $count->execute([$userId]);
    $drop = (int) $count->fetchColumn() - TASIA_ACCOUNT_MAX_SESSIONS + 1;
    if ($drop > 0) {
        $db->prepare(
            'DELETE FROM sessions WHERE token_hash IN (
                SELECT token_hash FROM sessions WHERE user_id = ? ORDER BY seen_at ASC LIMIT ' . $drop . ')'
        )->execute([$userId]);
    }
    $db->prepare(
        'INSERT INTO sessions (token_hash, user_id, csrf, created_at, seen_at, expires_at)
         VALUES (?, ?, ?, ?, ?, ?)'
    )->execute([tasia_account_token_hash($token), $userId, $csrf, $now, $now, $expires]);
    return ['token' => $token, 'csrf' => $csrf, 'expires_at' => $expires];
}

/** Commit the account and its first session together. */
function tasia_account_register(PDO $db, mixed $username, mixed $password, mixed $display = null): array
{
    $prepared = tasia_account_prepare_user($username, $password, $display);
    $db->exec('BEGIN IMMEDIATE');
    try {
        $user = tasia_account_insert_user($db, $prepared);
        $session = tasia_account_issue_session_locked($db, $user['id'], $prepared['password_hash']);
        $session['user'] = $user;
        $db->exec('COMMIT');
        return $session;
    } catch (Throwable $e) {
        $db->exec('ROLLBACK');
        if ($e instanceof PDOException) {
            throw new RuntimeException('account_storage_unavailable');
        }
        throw $e;
    }
}

function tasia_account_session(PDO $db, mixed $token): ?array
{
    if (!is_string($token) || strlen($token) < 20 || strlen($token) > 200) {
        return null;
    }
    $now = time();
    $stmt = $db->prepare(
        'SELECT s.token_hash, s.csrf, s.seen_at, s.expires_at, u.*
         FROM sessions s JOIN users u ON u.id = s.user_id
         WHERE s.token_hash = ? AND s.expires_at > ? AND s.seen_at > ?'
    );
    $stmt->execute([tasia_account_token_hash($token), $now, $now - TASIA_ACCOUNT_IDLE_SECONDS]);
    $row = $stmt->fetch();
    if (!is_array($row)) {
        return null;
    }
    if ($now - (int) $row['seen_at'] > 300) {
        $db->prepare('UPDATE sessions SET seen_at = ? WHERE token_hash = ?')
            ->execute([$now, $row['token_hash']]);
    }
    return [
        'user' => tasia_account_public_user($row),
        'csrf' => (string) $row['csrf'],
        'expires_at' => (int) $row['expires_at'],
        'token' => $token,
    ];
}

function tasia_account_destroy_session(PDO $db, mixed $token): void
{
    if (!is_string($token) || $token === '') {
        return;
    }
    $db->prepare('DELETE FROM sessions WHERE token_hash = ?')
        ->execute([tasia_account_token_hash($token)]);
}

function tasia_account_destroy_sessions(PDO $db, string $userId): void
{
    $db->prepare('DELETE FROM sessions WHERE user_id = ?')->execute([$userId]);
}

/* ------------------------------------------------------------------------- */
/* Users data                                                                */
/* ------------------------------------------------------------------------- */

function tasia_account_data(PDO $db, string $userId): array
{
    $stmt = $db->prepare('SELECT profile, settings, grids FROM users WHERE id = ?');
    $stmt->execute([$userId]);
    $row = $stmt->fetch();
    $decode = static function (mixed $raw, array $fallback): array {
        if (!is_string($raw)) {
            return $fallback;
        }
        try {
            $value = json_decode($raw, true, 32, JSON_THROW_ON_ERROR);
        } catch (JsonException $e) {
            return $fallback;
        }
        return is_array($value) ? $value : $fallback;
    };
    return [
        'profile' => (object) $decode(is_array($row) ? $row['profile'] : null, []),
        'settings' => (object) $decode(is_array($row) ? $row['settings'] : null, []),
        'grids' => $decode(is_array($row) ? $row['grids'] : null, []),
    ];
}

/** Merge a whitelisted patch; nothing outside the allowed keys is stored. */
function tasia_account_update_data(PDO $db, array $user, array $patch): array
{
    $allowed = ['display_name', 'profile', 'settings', 'grids'];
    foreach (array_keys($patch) as $key) {
        if (!in_array($key, $allowed, true)) {
            throw new RuntimeException('invalid_request');
        }
    }
    $sets = [];
    $values = [];
    if (array_key_exists('display_name', $patch)) {
        $display = tasia_account_normalize_display($patch['display_name'], '');
        if ($display === '') {
            throw new RuntimeException('display_name_invalid');
        }
        $sets[] = 'display_name = ?';
        $values[] = $display;
    }
    if (array_key_exists('profile', $patch)) {
        $sets[] = 'profile = ?';
        $values[] = tasia_account_opaque_object($patch['profile'], TASIA_ACCOUNT_MAX_PROFILE, 'profile_invalid');
    }
    if (array_key_exists('settings', $patch)) {
        $sets[] = 'settings = ?';
        $values[] = tasia_account_opaque_object($patch['settings'], TASIA_ACCOUNT_MAX_SETTINGS, 'settings_invalid');
    }
    if (array_key_exists('grids', $patch)) {
        $sets[] = 'grids = ?';
        $values[] = tasia_account_grids($patch['grids']);
    }
    if ($sets === []) {
        throw new RuntimeException('invalid_request');
    }
    $sets[] = 'updated_at = ?';
    $values[] = time();
    $values[] = $user['id'];
    $db->prepare('UPDATE users SET ' . implode(', ', $sets) . ' WHERE id = ?')->execute($values);
    return tasia_account_data($db, (string) $user['id']);
}

/** Recheck revocation and expiry under the same write lock as the update. */
function tasia_account_update_session_data(PDO $db, array $session, array $patch): array
{
    $db->exec('BEGIN IMMEDIATE');
    try {
        $live = tasia_account_session($db, $session['token'] ?? null);
        if ($live === null || ($live['user']['id'] ?? null) !== ($session['user']['id'] ?? null)
            || !is_string($session['csrf'] ?? null) || !hash_equals($live['csrf'], $session['csrf'])) {
            throw new RuntimeException('session_invalid');
        }
        $data = tasia_account_update_data($db, $live['user'], $patch);
        $db->exec('COMMIT');
        return $data;
    } catch (Throwable $e) {
        $db->exec('ROLLBACK');
        throw $e;
    }
}

/* ------------------------------------------------------------------------- */
/* HTTP                                                                      */
/* ------------------------------------------------------------------------- */

function tasia_account_allowed_origins(): array
{
    $value = tasia_account_setting('allowed_origins', []);
    $origins = [];
    if (is_array($value)) {
        foreach ($value as $origin) {
            if (is_string($origin) && preg_match('~^https?://[^/]+$~', $origin) === 1) {
                $origins[] = rtrim($origin, '/');
            }
        }
    }
    return $origins;
}

/** Where the browser viewer lives, from the private config; empty if unset. */
function tasia_account_viewer_url(): string
{
    $url = tasia_account_setting('viewer_url', '');
    if (!is_string($url) || tasia_account_url_origin($url) === '') {
        return '';
    }
    return $url;
}

/** The origin of an absolute http(s) URL, or '' when it is not one. */
function tasia_account_url_origin(string $url): string
{
    // Browsers interpret backslashes and some control characters differently
    // from parse_url. Never allow userinfo to obscure the actual authority.
    if (str_contains($url, '\\') || preg_match('/[\x00-\x20\x7f]/', $url) === 1) {
        return '';
    }
    $parts = parse_url($url);
    if (!is_array($parts) || isset($parts['user']) || isset($parts['pass'])) {
        return '';
    }
    $scheme = strtolower((string) ($parts['scheme'] ?? ''));
    $host = (string) ($parts['host'] ?? '');
    if (!in_array($scheme, ['http', 'https'], true) || $host === '') {
        return '';
    }
    return $scheme . '://' . $host . (isset($parts['port']) ? ':' . $parts['port'] : '');
}

/**
 * Where to send the browser after signing in: the `return` query value when it
 * is an allowed origin (so the viewer page gets the browser back), otherwise
 * the configured viewer URL.
 */
function tasia_account_return_url(): string
{
    $return = $_GET['return'] ?? '';
    if (is_string($return) && $return !== '' && strlen($return) <= 2048) {
        $origin = tasia_account_url_origin($return);
        if ($origin !== ''
            && ($origin === tasia_account_request_origin() || in_array($origin, tasia_account_allowed_origins(), true))) {
            return $return;
        }
    }
    return tasia_account_viewer_url();
}

function tasia_account_request_origin(): string
{
    $https = (!empty($_SERVER['HTTPS']) && strtolower((string) $_SERVER['HTTPS']) !== 'off')
        || stripos((string) ($_SERVER['HTTP_X_FORWARDED_PROTO'] ?? ''), 'https') !== false;
    $host = (string) ($_SERVER['HTTP_HOST'] ?? $_SERVER['SERVER_NAME'] ?? '');
    return ($https ? 'https://' : 'http://') . $host;
}

function tasia_account_prepare_http(): void
{
    header('Content-Type: application/json; charset=utf-8');
    header('Cache-Control: no-store');
    header('X-Content-Type-Options: nosniff');
    header('Referrer-Policy: no-referrer');
    $origin = (string) ($_SERVER['HTTP_ORIGIN'] ?? '');
    if ($origin !== '' && in_array(rtrim($origin, '/'), tasia_account_allowed_origins(), true)) {
        header('Access-Control-Allow-Origin: ' . rtrim($origin, '/'));
        header('Access-Control-Allow-Credentials: true');
        header('Vary: Origin');
        header('Access-Control-Allow-Headers: Content-Type, X-Tasia-CSRF');
        header('Access-Control-Allow-Methods: GET, POST, OPTIONS');
    }
    if (strtoupper((string) ($_SERVER['REQUEST_METHOD'] ?? '')) === 'OPTIONS') {
        http_response_code(204);
        exit;
    }
}

function tasia_account_require_post(): void
{
    if (strtoupper((string) ($_SERVER['REQUEST_METHOD'] ?? '')) !== 'POST') {
        throw new RuntimeException('method_not_allowed');
    }
}

/** Reject a browser request that comes from another site. */
function tasia_account_check_origin(): void
{
    $origin = (string) ($_SERVER['HTTP_ORIGIN'] ?? '');
    if ($origin === '') {
        $referer = (string) ($_SERVER['HTTP_REFERER'] ?? '');
        $parts = $referer === '' ? false : parse_url($referer);
        if (is_array($parts) && isset($parts['scheme'], $parts['host'])) {
            $origin = $parts['scheme'] . '://' . $parts['host']
                . (isset($parts['port']) ? ':' . $parts['port'] : '');
        }
    }
    if ($origin === '') {
        if (tasia_account_setting('allow_missing_origin', false) === true) {
            return;
        }
        throw new RuntimeException('origin_required');
    }
    $origin = rtrim($origin, '/');
    if ($origin === tasia_account_request_origin() || in_array($origin, tasia_account_allowed_origins(), true)) {
        return;
    }
    throw new RuntimeException('origin_not_allowed');
}

function tasia_account_json_body(): array
{
    $raw = @file_get_contents('php://input', false, null, 0, TASIA_ACCOUNT_MAX_BODY + 1);
    if ($raw === false) {
        throw new RuntimeException('invalid_request');
    }
    if (strlen($raw) > TASIA_ACCOUNT_MAX_BODY) {
        throw new RuntimeException('payload_too_large');
    }
    if (trim($raw) === '') {
        return [];
    }
    try {
        $body = json_decode($raw, true, 16, JSON_THROW_ON_ERROR);
    } catch (JsonException $e) {
        throw new RuntimeException('invalid_request');
    }
    if (!is_array($body)) {
        throw new RuntimeException('invalid_request');
    }
    return $body;
}

function tasia_account_respond(int $status, array $payload): void
{
    http_response_code($status);
    echo json_encode($payload, JSON_UNESCAPED_SLASHES | JSON_UNESCAPED_UNICODE);
    exit;
}

/** Map an internal failure to a stable client error without leaking details. */
function tasia_account_error(Throwable $e): void
{
    $map = [
        'invalid_request' => 400,
        'username_invalid' => 400,
        'password_invalid' => 400,
        'display_name_invalid' => 400,
        'profile_invalid' => 400,
        'settings_invalid' => 400,
        'grids_invalid' => 400,
        'payload_too_large' => 413,
        'username_taken' => 409,
        'invalid_credentials' => 401,
        'wrong_password' => 403,
        'session_invalid' => 401,
        'csrf_invalid' => 403,
        'origin_required' => 403,
        'origin_not_allowed' => 403,
        'registration_disabled' => 403,
        'login_disabled' => 503,
        'rate_limited' => 429,
        'bridge_ticket_limit' => 429,
        'bridge_ticket_rate' => 429,
        'method_not_allowed' => 405,
        'not_found' => 404,
        'account_storage_unavailable' => 503,
        'account_data_path_must_be_absolute' => 503,
        'account_data_path_must_be_private' => 503,
        'account_data_dir_unavailable' => 503,
    ];
    $code = $e->getMessage();
    if (!isset($map[$code])) {
        // Never log a submitted value: the class and message are ours only.
        error_log('viewerauth: unexpected ' . get_class($e));
        $code = 'server_error';
    }
    $status = $map[$code] ?? 500;
    if ($status === 429) {
        $retry = match ($code) {
            'bridge_ticket_rate' => 1,
            'bridge_ticket_limit' => 30,
            default => TASIA_ACCOUNT_FAILURE_SECONDS,
        };
        header('Retry-After: ' . $retry);
    }
    tasia_account_respond($status, ['error' => $code]);
}

function tasia_account_cookie_name(): string
{
    $name = tasia_account_setting('cookie_name', 'tasia_account');
    return is_string($name) && preg_match('/^[A-Za-z0-9_]{1,64}$/D', $name) === 1 ? $name : 'tasia_account';
}

function tasia_account_cookie_options(int $expires): array
{
    $secure = tasia_account_setting('cookie_secure', null);
    if (!is_bool($secure)) {
        $secure = (!empty($_SERVER['HTTPS']) && strtolower((string) $_SERVER['HTTPS']) !== 'off')
            || stripos((string) ($_SERVER['HTTP_X_FORWARDED_PROTO'] ?? ''), 'https') !== false;
    }
    $sameSite = tasia_account_setting('cookie_samesite', 'Lax');
    $sameSite = is_string($sameSite) && in_array($sameSite, ['Lax', 'Strict', 'None'], true) ? $sameSite : 'Lax';
    if ($sameSite === 'None') {
        // Browsers reject SameSite=None without Secure.
        $secure = true;
    }
    $domain = tasia_account_setting('cookie_domain', '');
    $path = tasia_account_setting('cookie_path', '/');
    return [
        'expires' => $expires,
        'path' => is_string($path) && str_starts_with($path, '/') ? $path : '/',
        'domain' => is_string($domain) ? $domain : '',
        'secure' => $secure,
        'httponly' => true,
        'samesite' => $sameSite,
    ];
}

function tasia_account_set_cookie(string $token, int $expiresAt): void
{
    if (!headers_sent()) {
        setcookie(tasia_account_cookie_name(), $token, tasia_account_cookie_options($expiresAt));
    }
}

function tasia_account_clear_cookie(): void
{
    if (!headers_sent()) {
        $options = tasia_account_cookie_options(time() - 3600);
        $options['expires'] = time() - 3600;
        setcookie(tasia_account_cookie_name(), '', $options);
    }
}

function tasia_account_cookie_token(): ?string
{
    $name = tasia_account_cookie_name();
    $value = $_COOKIE[$name] ?? null;
    return is_string($value) && $value !== '' ? $value : null;
}

/** The signed-in session, or null; a stale cookie is cleared on the way out. */
function tasia_account_current(PDO $db): ?array
{
    $token = tasia_account_cookie_token();
    if ($token === null) {
        return null;
    }
    $session = tasia_account_session($db, $token);
    if ($session === null) {
        tasia_account_clear_cookie();
    }
    return $session;
}

function tasia_account_require_session(PDO $db): array
{
    $session = tasia_account_current($db);
    if ($session === null) {
        throw new RuntimeException('session_invalid');
    }
    return $session;
}

function tasia_account_require_csrf(array $session): void
{
    $sent = (string) ($_SERVER['HTTP_X_TASIA_CSRF'] ?? '');
    if ($sent === '' || !hash_equals((string) $session['csrf'], $sent)) {
        throw new RuntimeException('csrf_invalid');
    }
}

/** The payload every session endpoint returns: who, plus the user's data. */
function tasia_account_session_payload(PDO $db, array $session): array
{
    return [
        'user' => $session['user'],
        'csrf' => $session['csrf'],
        'expires_at' => $session['expires_at'],
        'data' => tasia_account_data($db, (string) $session['user']['id']),
    ];
}
