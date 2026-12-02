<?php
/**
 * Public read route for Tasia's shared weather backend.
 * Requires PHP 8.0+. No token, credential or user input is logged.
 *
 * The viewer reads this route with its current scope; it only publishes the
 * JSON documents kept in our own private data directory.
 */
declare(strict_types=1);

ini_set('display_errors', '0');
header('Content-Type: application/json; charset=utf-8');
header('Cache-Control: public, max-age=60');
header('X-Content-Type-Options: nosniff');
header('Referrer-Policy: no-referrer');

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
    error_log('Tasia weather API: store library unavailable');
    tasia_weather_public_error(503, 'service_unavailable');
}
require_once $library;

/** Defined before the library include so a missing library still returns JSON. */
function tasia_weather_public_error(int $status, string $error): void
{
    if (!function_exists('tasia_weather_respond')) {
        http_response_code($status);
        echo '{"error":"' . $error . '"}';
        exit;
    }
    tasia_weather_respond($status, ['error' => $error]);
}

if (($_SERVER['REQUEST_METHOD'] ?? '') !== 'GET') {
    header('Allow: GET');
    tasia_weather_public_error(405, 'method_not_allowed');
}

try {
    $query = [];
    foreach (['grid', 'region', 'parcel', 'parcel_uuid', 'group', 'agent'] as $name) {
        $value = $_GET[$name] ?? null;
        if ($value !== null && !is_string($value)) {
            tasia_weather_public_error(400, 'invalid_query');
        }
        if ($name === 'parcel_uuid' && is_string($value) && trim($value) === '') {
            tasia_weather_public_error(400, 'invalid_query');
        }
        if (is_string($value) && trim($value) !== '') {
            $query[$name] = $value;
        }
    }

    if ($query === []) {
        tasia_weather_public_error(400, 'invalid_query');
    }
    $resolved = tasia_weather_resolve(tasia_weather_load_all(), $query);
    $payload = [
        'schema_version' => $resolved['schema_version'],
        'refresh_after_seconds' => 60,
        // Flat WeatherSettings, so a typed client cannot deserialize the
        // envelope into defaults by mistake; the label is a sibling.
        'weather_label' => $resolved['weather']['label'],
        'weather' => $resolved['weather']['settings'],
        'source' => $resolved['source'],
    ];
    // Older schema-2 clients reject unknown fields. Send this extension only
    // to clients that explicitly advertise support.
    if (isset($_GET['water']) && $_GET['water'] === '1' && isset($resolved['weather']['water'])) {
        $payload['water'] = $resolved['weather']['water'];
    }
    $etag = '"' . substr(hash('sha256', json_encode($payload, JSON_THROW_ON_ERROR)), 0, 16) . '"';
    header('ETag: ' . $etag);
    $ifNoneMatch = $_SERVER['HTTP_IF_NONE_MATCH'] ?? '';
    if (is_string($ifNoneMatch) && trim($ifNoneMatch) === $etag) {
        http_response_code(304);
        exit;
    }
    $payload['generated_at'] = gmdate('Y-m-d\TH:i:s\Z');
    tasia_weather_respond(200, $payload);
} catch (Throwable $e) {
    if ($e instanceof RuntimeException && $e->getMessage() === 'invalid_weather_query') {
        tasia_weather_public_error(400, 'invalid_query');
    }
    // Store errors are fixed codes; no submitted identifier or path is logged.
    $detail = $e instanceof RuntimeException ? $e->getMessage() : get_class($e);
    error_log('Tasia weather API: ' . $detail);
    tasia_weather_public_error(503, 'service_unavailable');
}
