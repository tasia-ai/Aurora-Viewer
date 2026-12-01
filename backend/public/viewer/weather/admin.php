<?php
/**
 * JSON admin route for Tasia's shared weather documents.
 *
 * Deployments without an admin-users.json file keep the original contract:
 * the HTTPS gateway owns authentication and the JSON API is open to it. Once
 * the operator creates that private file, the optional login in auth.php adds
 * a second, multi-user check. Both paths, sessions and password hashes stay
 * server-side; nothing here is sent to a grid.
 */
declare(strict_types=1);

ini_set('display_errors', '0');
header('Content-Type: application/json; charset=utf-8');
header('Cache-Control: no-store, no-cache, must-revalidate, private');
header('Pragma: no-cache');
header('X-Content-Type-Options: nosniff');
header('Referrer-Policy: no-referrer');
header('X-Frame-Options: DENY');

function tasia_weather_admin_error(int $status, string $error): void
{
    if (!function_exists('tasia_weather_respond')) {
        http_response_code($status);
        echo '{"error":"' . $error . '"}';
        exit;
    }
    tasia_weather_respond($status, ['error' => $error]);
}

function tasia_weather_admin_error_status(Throwable $e): int
{
    if (!($e instanceof RuntimeException)) {
        return 503;
    }
    $message = $e->getMessage();
    if (in_array($message, [
        'invalid_weather_settings', 'unknown_weather_setting', 'invalid_weather_setting',
        'invalid_weather_profiles', 'invalid_weather_assignments', 'invalid_weather_lists',
        'invalid_weather_list', 'unknown_weather_list',
        'missing_weather_document', 'unknown_weather_document',
        'invalid_user', 'invalid_password', 'password_weak', 'user_exists',
        'unknown_user', 'last_admin', 'admin_users_exist', 'too_many_admin_users',
    ], true)) {
        return 400;
    }
    if (in_array($message, ['invalid_credentials', 'login_required', 'too_many_attempts'], true)) {
        return $message === 'too_many_attempts' ? 429 : 401;
    }
    if (in_array($message, ['forbidden', 'csrf_failed'], true)) {
        return 403;
    }
    return 503;
}

function tasia_weather_admin_public_state(array $state, bool $forStatus): array
{
    $public = [
        'required' => (bool) $state['required'],
        'authenticated' => (bool) $state['authenticated'],
        'username' => $state['username'] ?? null,
        'label' => $state['label'] ?? null,
        'role' => $state['role'] ?? null,
        'can_setup' => (bool) $state['can_setup'],
    ];
    if ($forStatus && $state['authenticated']) {
        $public['csrf'] = $state['csrf'];
    }
    if ($forStatus && (!$state['required'] || ($state['authenticated'] && $state['role'] === 'admin'))) {
        $public['users'] = $state['users'];
    }
    return $public;
}

function tasia_weather_admin_string(array $request, string $key): string
{
    $value = $request[$key] ?? null;
    return is_string($value) ? $value : '';
}

$libraryCandidates = [];
// Hosts that keep private code beside viewer/config can point at it directly.
$storeEnv = getenv('TASIA_WEATHER_STORE');
if (is_string($storeEnv) && $storeEnv !== '') {
    $libraryCandidates[] = $storeEnv;
}
// apikeys.php already knows TASIA_PRIVATE_CONFIG on the same host; its folder
// is also where our weather store lives when both are deployed together.
foreach (['TASIA_PRIVATE_CONFIG', 'TASIA_WEATHER_PRIVATE_CONFIG'] as $configEnv) {
    $configPath = getenv($configEnv);
    if (is_string($configPath) && $configPath !== '') {
        $libraryCandidates[] = dirname($configPath) . '/weather/store.php';
    }
}
$docRoot = rtrim((string) ($_SERVER['DOCUMENT_ROOT'] ?? ''), '/\\');
if ($docRoot !== '') {
    $libraryCandidates[] = dirname($docRoot) . '/private/weather/store.php';
    $libraryCandidates[] = $docRoot . '/private/weather/store.php';
    $libraryCandidates[] = dirname($docRoot) . '/viewer/config/private/weather/store.php';
    $libraryCandidates[] = $docRoot . '/viewer/config/private/weather/store.php';
}
$libraryCandidates[] = dirname(__DIR__, 3) . '/private/weather/store.php';
$libraryCandidates[] = dirname(__DIR__, 2) . '/private/weather/store.php';

$library = null;
foreach ($libraryCandidates as $candidate) {
    if (@is_file($candidate) && @is_readable($candidate)) {
        $library = $candidate;
        break;
    }
}
if ($library === null) {
    error_log('Tasia weather admin: store library unavailable');
    tasia_weather_admin_error(503, 'service_unavailable');
}
require_once $library;

$authLibrary = dirname($library) . '/auth.php';
if (!@is_file($authLibrary) || !@is_readable($authLibrary)) {
    error_log('Tasia weather admin: auth library unavailable');
    tasia_weather_admin_error(503, 'service_unavailable');
}
require_once $authLibrary;

$method = $_SERVER['REQUEST_METHOD'] ?? '';
if ($method !== 'GET' && $method !== 'POST') {
    header('Allow: GET, POST');
    tasia_weather_admin_error(405, 'method_not_allowed');
}

try {
    tasia_weather_admin_session_start();
    if (!tasia_weather_admin_allowed(tasia_weather_config())) {
        tasia_weather_admin_error(403, 'forbidden');
    }
    $state = tasia_weather_admin_auth_state();

    if ($method === 'GET') {
        $action = $_GET['action'] ?? 'load';
        if (!is_string($action)) {
            tasia_weather_admin_error(400, 'invalid_action');
        }
        if ($action === 'status') {
            tasia_weather_respond(200, ['auth' => tasia_weather_admin_public_state($state, true)]);
        }
        if ($action !== 'load') {
            tasia_weather_admin_error(400, 'invalid_action');
        }
        if ($state['required'] && !$state['authenticated']) {
            tasia_weather_admin_error(401, 'login_required');
        }
        tasia_weather_respond(200, [
            'schema_version' => TASIA_WEATHER_SCHEMA,
            'generated_at' => gmdate('Y-m-d\TH:i:s\Z'),
            // The maps stay JSON objects even when empty (a client would read
            // an empty scope as a list otherwise).
            'documents' => tasia_weather_documents_for_json(tasia_weather_load_all()),
            'auth' => tasia_weather_admin_public_state($state, false),
        ]);
    }

    $length = $_SERVER['CONTENT_LENGTH'] ?? '0';
    if (!is_string($length) || !ctype_digit($length) || (int) $length > TASIA_WEATHER_MAX_JSON) {
        tasia_weather_admin_error(413, 'request_too_large');
    }
    $raw = file_get_contents('php://input', false, null, 0, TASIA_WEATHER_MAX_JSON + 1);
    if ($raw === false || strlen($raw) > TASIA_WEATHER_MAX_JSON) {
        tasia_weather_admin_error(413, 'request_too_large');
    }
    try {
        $request = json_decode($raw, true, 32, JSON_THROW_ON_ERROR);
    } catch (JsonException $e) {
        tasia_weather_admin_error(400, 'invalid_json');
    }
    if (!is_array($request)) {
        tasia_weather_admin_error(400, 'invalid_action');
    }
    $action = $request['action'] ?? null;
    if (!is_string($action)) {
        tasia_weather_admin_error(400, 'invalid_action');
    }

    if ($action === 'login') {
        $state = tasia_weather_admin_login(
            tasia_weather_admin_string($request, 'username'),
            tasia_weather_admin_string($request, 'password')
        );
        tasia_weather_respond(200, ['auth' => tasia_weather_admin_public_state($state, true)]);
    }
    if ($action === 'setup') {
        if ($state['required']) {
            tasia_weather_admin_error(403, 'forbidden');
        }
        tasia_weather_admin_setup($request);
        $state = tasia_weather_admin_login(
            tasia_weather_admin_string($request, 'username'),
            tasia_weather_admin_string($request, 'password')
        );
        tasia_weather_respond(200, ['auth' => tasia_weather_admin_public_state($state, true)]);
    }
    if ($action === 'logout') {
        if ($state['required']) {
            if (!$state['authenticated']) {
                tasia_weather_admin_error(401, 'login_required');
            }
            if (!tasia_weather_admin_csrf_valid($request)) {
                tasia_weather_admin_error(403, 'csrf_failed');
            }
        }
        tasia_weather_admin_logout();
        $state = tasia_weather_admin_auth_state();
        tasia_weather_respond(200, ['auth' => tasia_weather_admin_public_state($state, true)]);
    }

    if ($state['required']) {
        if (!$state['authenticated']) {
            tasia_weather_admin_error(401, 'login_required');
        }
        if (!tasia_weather_admin_csrf_valid($request)) {
            tasia_weather_admin_error(403, 'csrf_failed');
        }
    }

    if (in_array($action, ['user_add', 'user_update', 'user_delete', 'user_password'], true)) {
        // Gateway-only deployments have no accounts to manage; use `setup` to
        // create the first administrator before any other user action works.
        if (!$state['required'] || $state['role'] !== 'admin') {
            tasia_weather_admin_error(403, 'forbidden');
        }
        if ($action === 'user_add') {
            tasia_weather_admin_add_user($request);
        } elseif ($action === 'user_update') {
            tasia_weather_admin_update_user($request);
        } elseif ($action === 'user_delete') {
            tasia_weather_admin_delete_user(tasia_weather_admin_string($request, 'username'));
        } else {
            tasia_weather_admin_change_password(
                (string) $state['username'],
                tasia_weather_admin_string($request, 'current_password'),
                $request['new_password'] ?? null
            );
        }
        $state = tasia_weather_admin_auth_state();
        tasia_weather_respond(200, [
            'saved' => true,
            'action' => $action,
            'auth' => tasia_weather_admin_public_state($state, true),
        ]);
    }

    if ($action === 'install_presets') {
        tasia_weather_respond(200, ['added' => tasia_weather_install_presets()]);
    }
    if ($action === 'delete_list') {
        $id = $request['id'] ?? null;
        if (!is_string($id)) {
            tasia_weather_admin_error(400, 'invalid_document');
        }
        tasia_weather_delete_list($id);
        tasia_weather_respond(200, ['deleted' => true, 'id' => strtolower(trim($id))]);
    }
    if ($action !== 'save') {
        tasia_weather_admin_error(400, 'invalid_action');
    }
    $kind = $request['kind'] ?? null;
    $document = $request['document'] ?? null;
    if (!is_string($kind) || !in_array($kind, ['profiles', 'assignments', 'lists'], true) || !is_array($document)) {
        tasia_weather_admin_error(400, 'invalid_document');
    }
    tasia_weather_save_document($kind, $document);
    tasia_weather_respond(200, ['saved' => true, 'kind' => $kind]);
} catch (Throwable $e) {
    $status = tasia_weather_admin_error_status($e);
    // Store errors are fixed codes; no submitted identifier, path or password
    // is logged.
    $detail = $e instanceof RuntimeException ? $e->getMessage() : get_class($e);
    error_log('Tasia weather admin: ' . $detail);
    $code = 'service_unavailable';
    if ($status === 400) {
        $authCodes = [
            'invalid_user', 'invalid_password', 'password_weak', 'user_exists',
            'unknown_user', 'last_admin', 'admin_users_exist', 'too_many_admin_users',
        ];
        $code = in_array($detail, $authCodes, true) ? $detail : 'invalid_document';
    } elseif ($status === 401) {
        $code = 'invalid_credentials';
    } elseif ($status === 403) {
        $code = 'forbidden';
    } elseif ($status === 429) {
        $code = 'too_many_attempts';
    }
    tasia_weather_admin_error($status, $code);
}
