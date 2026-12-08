<?php
/**
 * Private storage of the Tasia account service (/viewerauth/).
 *
 * Accounts are the first step of the browser viewer: Tasia login, then the
 * user's data (profile, settings, saved grids), then the viewer's grid login.
 *
 * The database holds password hashes only, session token hashes only, and the
 * user's own data. No submitted password and no session token is ever written
 * to a log or returned to a client. The file lives outside the web root and is
 * created with 0600 permissions.
 *
 * SQLite is required (pdo_sqlite). The service answers 503 with a reason the
 * deployment can act on when the extension is missing, instead of falling back
 * to a JSON file that cannot keep two concurrent writers safe.
 */
declare(strict_types=1);

const TASIA_ACCOUNT_SCHEMA = 3;
const TASIA_ACCOUNT_DB_FILE = 'accounts.sqlite3';

/** Private configuration file, shared with the other backend routes. */
function tasia_account_config(): array
{
    static $loaded = null;
    if (is_array($loaded)) {
        return $loaded;
    }
    $candidates = [];
    foreach (['TASIA_ACCOUNT_PRIVATE_CONFIG', 'TASIA_PRIVATE_CONFIG'] as $name) {
        $env = getenv($name);
        if (is_string($env) && $env !== '') {
            $candidates[] = $env;
        }
    }
    $docRoot = rtrim((string) ($_SERVER['DOCUMENT_ROOT'] ?? ''), '/\\');
    if ($docRoot !== '') {
        $candidates[] = dirname($docRoot) . '/private/config.php';
        $candidates[] = $docRoot . '/private/config.php';
        $candidates[] = $docRoot . '/viewer/config/private/config.php';
    }
    $candidates[] = dirname(__DIR__) . '/config.php';
    $candidates[] = dirname(__DIR__, 2) . '/private/config.php';

    $tried = [];
    foreach ($candidates as $candidate) {
        if (!is_string($candidate) || $candidate === '' || isset($tried[$candidate])) {
            continue;
        }
        $tried[$candidate] = true;
        if (@is_file($candidate) && @is_readable($candidate)) {
            $config = @include $candidate;
            if (is_array($config)) {
                $loaded = $config;
                return $config;
            }
        }
    }
    $loaded = [];
    return [];
}

function tasia_account_settings(): array
{
    $config = tasia_account_config();
    $account = $config['account'] ?? null;
    return is_array($account) ? $account : [];
}

/** One setting from the private `account` section, or the default. */
function tasia_account_setting(string $name, mixed $default): mixed
{
    $settings = tasia_account_settings();
    return array_key_exists($name, $settings) ? $settings[$name] : $default;
}

function tasia_account_is_absolute(string $path): bool
{
    return ($path !== '' && $path[0] === '/')
        || preg_match('~^[A-Za-z]:[\\\\/]~', $path) === 1
        || str_starts_with($path, '\\\\');
}

/** The private directory holding accounts.sqlite3. */
function tasia_account_data_dir(): string
{
    $env = getenv('TASIA_ACCOUNT_DATA_DIR');
    $path = is_string($env) && $env !== '' ? $env : '';
    if ($path === '') {
        $configured = tasia_account_setting('data_dir', '');
        if (is_string($configured)) {
            $path = $configured;
        }
    }
    if ($path === '') {
        $path = dirname(__DIR__) . '/account-data';
    }
    if (!tasia_account_is_absolute($path)) {
        throw new RuntimeException('account_data_path_must_be_absolute');
    }
    $path = rtrim($path, '/\\');
    // The database must never sit under the web root.
    $docRoot = rtrim((string) ($_SERVER['DOCUMENT_ROOT'] ?? ''), '/\\');
    if ($docRoot !== '') {
        $root = str_replace('\\', '/', $docRoot);
        $candidate = str_replace('\\', '/', $path);
        if (strcasecmp($candidate, $root) === 0
            || stripos($candidate, rtrim($root, '/') . '/') === 0) {
            throw new RuntimeException('account_data_path_must_be_private');
        }
    }
    if (!@is_dir($path) && !@mkdir($path, 0700, true) && !@is_dir($path)) {
        throw new RuntimeException('account_data_dir_unavailable');
    }
    return $path;
}

/** The open database, migrated on first use. */
function tasia_account_db(): PDO
{
    static $db = null;
    if ($db instanceof PDO) {
        return $db;
    }
    if (!extension_loaded('pdo_sqlite')) {
        throw new RuntimeException('account_storage_unavailable');
    }
    $path = tasia_account_data_dir() . '/' . TASIA_ACCOUNT_DB_FILE;
    $created = !is_file($path);
    try {
        $db = new PDO(
            'sqlite:' . $path,
            null,
            null,
            [
                PDO::ATTR_ERRMODE => PDO::ERRMODE_EXCEPTION,
                PDO::ATTR_DEFAULT_FETCH_MODE => PDO::FETCH_ASSOC,
                PDO::ATTR_EMULATE_PREPARES => false,
            ]
        );
        $db->exec('PRAGMA journal_mode=WAL');
        $db->exec('PRAGMA synchronous=NORMAL');
        $db->exec('PRAGMA busy_timeout=5000');
        $db->exec('PRAGMA foreign_keys=ON');
        tasia_account_migrate($db);
    } catch (PDOException $e) {
        $db = null;
        throw new RuntimeException('account_storage_unavailable');
    }
    if ($created) {
        @chmod($path, 0600);
    }
    return $db;
}

/** Create the schema once; a failed step leaves no half-migrated database. */
function tasia_account_migrate(PDO $db): void
{
    $version = (int) $db->query('PRAGMA user_version')->fetchColumn();
    if ($version >= TASIA_ACCOUNT_SCHEMA) {
        return;
    }
    $db->exec('BEGIN IMMEDIATE');
    try {
        $db->exec(
            'CREATE TABLE IF NOT EXISTS users (
                id TEXT PRIMARY KEY,
                username TEXT NOT NULL UNIQUE,
                display_name TEXT NOT NULL,
                password_hash TEXT NOT NULL,
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL,
                profile TEXT NOT NULL DEFAULT \'{}\',
                settings TEXT NOT NULL DEFAULT \'{}\',
                grids TEXT NOT NULL DEFAULT \'[]\'
            )'
        );
        $db->exec(
            'CREATE TABLE IF NOT EXISTS sessions (
                token_hash TEXT PRIMARY KEY,
                user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
                csrf TEXT NOT NULL,
                created_at INTEGER NOT NULL,
                seen_at INTEGER NOT NULL,
                expires_at INTEGER NOT NULL
            )'
        );
        $db->exec('CREATE INDEX IF NOT EXISTS sessions_user ON sessions(user_id)');
        $db->exec(
            'CREATE TABLE IF NOT EXISTS login_failures (
                key TEXT PRIMARY KEY,
                count INTEGER NOT NULL,
                first_at INTEGER NOT NULL,
                last_at INTEGER NOT NULL
            )'
        );
        $db->exec(
            'CREATE TABLE IF NOT EXISTS bridge_tickets (
                ticket_hash TEXT PRIMARY KEY,
                session_hash TEXT NOT NULL REFERENCES sessions(token_hash) ON DELETE CASCADE,
                created_at INTEGER NOT NULL,
                expires_at INTEGER NOT NULL
            )'
        );
        $db->exec('CREATE INDEX IF NOT EXISTS bridge_tickets_session ON bridge_tickets(session_hash)');
        $db->exec('CREATE INDEX IF NOT EXISTS bridge_tickets_expiry ON bridge_tickets(expires_at)');
        $db->exec(
            'CREATE TABLE IF NOT EXISTS bridge_ticket_rates (
                user_id TEXT PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
                next_issue_at INTEGER NOT NULL
            )'
        );
        $db->exec('PRAGMA user_version = ' . TASIA_ACCOUNT_SCHEMA);
        $db->exec('COMMIT');
    } catch (Throwable $e) {
        $db->exec('ROLLBACK');
        throw $e;
    }
}
