<?php
/**
 * JSON admin route for Tasia's shared weather documents.
 *
 * There is no login, session, password or token in this file: the HTTPS
 * gateway must protect it. An optional `weather.admin_ips` private-config
 * entry is a credential-free second check where the gateway can pass through
 * the client address.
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

$method = $_SERVER['REQUEST_METHOD'] ?? '';
if ($method !== 'GET' && $method !== 'POST') {
    header('Allow: GET, POST');
    tasia_weather_admin_error(405, 'method_not_allowed');
}

if (!tasia_weather_admin_allowed(tasia_weather_config())) {
    tasia_weather_admin_error(403, 'forbidden');
}

try {
    if ($method === 'GET') {
        $action = $_GET['action'] ?? 'load';
        if (!is_string($action) || $action !== 'load') {
            tasia_weather_admin_error(400, 'invalid_action');
        }
        tasia_weather_respond(200, [
            'schema_version' => TASIA_WEATHER_SCHEMA,
            'generated_at' => gmdate('Y-m-d\TH:i:s\Z'),
            // the maps stay JSON objects even when empty (a client would read
            // an empty scope as a list otherwise)
            'documents' => tasia_weather_documents_for_json(tasia_weather_load_all()),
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
    $clientErrors = [
        'invalid_weather_settings', 'unknown_weather_setting', 'invalid_weather_setting',
        'invalid_weather_profiles', 'invalid_weather_assignments', 'invalid_weather_lists',
        'invalid_weather_list', 'unknown_weather_list',
        'missing_weather_document', 'unknown_weather_document',
    ];
    $status = in_array($e->getMessage(), $clientErrors, true) ? 400 : 503;
    // Store errors are fixed codes; no submitted identifier or path is logged.
    $detail = $e instanceof RuntimeException ? $e->getMessage() : get_class($e);
    error_log('Tasia weather admin: ' . $detail);
    tasia_weather_admin_error($status, $status === 400 ? 'invalid_document' : 'service_unavailable');
}
