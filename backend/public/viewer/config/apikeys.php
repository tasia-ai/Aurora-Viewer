<?php
/**
 * Tasia Viewer client-safe configuration endpoint.
 * Requires PHP 8.0+ and backend/private/config.php. Publish only backend/public.
 */
declare(strict_types=1);

ini_set('display_errors', '0');
header('Content-Type: application/json; charset=utf-8');
header('Cache-Control: no-store, no-cache, must-revalidate, private');
header('Pragma: no-cache');
header('X-Content-Type-Options: nosniff');
header('Referrer-Policy: no-referrer');

function respond(int $status, array $data): void
{
    http_response_code($status);
    try {
        echo json_encode($data, JSON_THROW_ON_ERROR | JSON_UNESCAPED_SLASHES | JSON_UNESCAPED_UNICODE);
    } catch (JsonException $e) {
        http_response_code(500);
        echo '{"error":"response_encoding_failed"}';
    }
    exit;
}

/**
 * The private configuration, wherever the host allows it. The documented place
 * is one level above the web root, but `open_basedir` may forbid it; a relative
 * path would be resolved to an absolute one before that check and does not
 * help, so the file must be inside an allowed directory. The first readable
 * candidate wins; set TASIA_PRIVATE_CONFIG to name it directly.
 */
function tasia_private_config(): ?array
{
    $candidates = [];
    $env = getenv('TASIA_PRIVATE_CONFIG');
    if (is_string($env) && $env !== '') {
        $candidates[] = $env;
    }
    $docRoot = rtrim((string) ($_SERVER['DOCUMENT_ROOT'] ?? ''), '/\\');
    if ($docRoot !== '') {
        // The documented layout: the private tree sits outside the served one.
        $candidates[] = dirname($docRoot) . '/private/config.php';
        // A host that forbids that keeps it just inside the web root.
        $candidates[] = $docRoot . '/private/config.php';
        $candidates[] = $docRoot . '/viewer/config/private/config.php';
    }
    // Relative to this script, whatever the web-root mapping.
    $candidates[] = dirname(__DIR__, 3) . '/private/config.php';
    $candidates[] = dirname(__DIR__, 2) . '/private/config.php';
    $candidates[] = __DIR__ . '/private/config.php';
    $candidates[] = dirname(__DIR__) . '/private/config.php';
    $tried = [];
    foreach ($candidates as $candidate) {
        if (!is_string($candidate) || $candidate === '' || isset($tried[$candidate])) {
            continue;
        }
        $tried[$candidate] = true;
        if (@is_file($candidate) && @is_readable($candidate)) {
            $config = @include $candidate;
            if (is_array($config)) {
                return $config;
            }
        }
    }
    return null;
}

if (($_SERVER['REQUEST_METHOD'] ?? '') !== 'GET') {
    header('Allow: GET');
    respond(405, ['error' => 'method_not_allowed']);
}

$config = tasia_private_config();
if ($config === null) {
    error_log('Tasia Viewer API: private configuration is unavailable');
    respond(503, ['error' => 'service_unavailable']);
}

try {
    // Everything here is delivered to clients. Keep provider master credentials elsewhere.
    $client = $config['client_config'] ?? null;
    if (!is_array($client) || !is_array($client['services'] ?? null)
        || !is_array($client['features'] ?? null)) {
        throw new RuntimeException('Invalid client configuration');
    }
    $refresh = $client['refresh_after_seconds'] ?? 3600;
    $refresh = is_int($refresh) ? min(86400, max(300, $refresh)) : 3600;

    // Copy only documented client-safe fields. Arbitrary backend config keys
    // (including future private credentials) must never be serialized here.
    $features = [];
    foreach ($client['features'] as $name => $enabled) {
        if (is_string($name) && preg_match('/^[A-Za-z0-9_-]{1,64}$/D', $name) && is_bool($enabled)) {
            $features[$name] = $enabled;
        }
    }
    $services = [];
    $allowedServices = [
        'giphy' => ['enabled', 'api_key'],
        'giphy_sdk' => ['enabled', 'api_key'],
        'klipy' => ['enabled', 'api_key'],
        'tasia_feedback' => ['enabled', 'base_url', 'client_token'],
        'tasia_feedback_form' => ['enabled', 'base_url', 'baseurl', 'url', 'client_token'],
        'tasia_config' => ['enabled', 'base_url', 'client_token'],
        'tasia_grids' => ['enabled', 'base_url', 'client_token'],
        'tasia_grids_news' => ['enabled', 'base_url', 'client_token'],
        'viewer_update' => ['enabled', 'url', 'base_url'],
        'login_background' => ['enabled', 'url', 'base_url'],
        // The Primfeed viewer identifier is public client configuration, not a secret.
        'primfeed' => ['enabled', 'api_key'],
        // Public application identifier; its secret stays in private config.
        'flickr' => ['enabled', 'api_key'],
    ];
    foreach ($allowedServices as $name => $fields) {
        $service = $client['services'][$name] ?? null;
        if (!is_array($service) || !is_bool($service['enabled'] ?? null)) {
            continue;
        }
        $safe = ['enabled' => $service['enabled']];
        foreach (array_slice($fields, 1) as $field) {
            $value = $service[$field] ?? null;
            if (is_string($value) && strlen($value) <= 2048) {
                $safe[$field] = $value;
            }
        }
        $services[$name] = $safe;
    }
    // No viewer token is needed: this document and the Flickr application key
    // are public. The key comes from the private top-level Flickr entry so the
    // operator sets it once; the inert marker keeps the client's config shape.
    $flickrEntry = $config['flickr'] ?? null;
    $flickrKey = is_array($flickrEntry) ? ($flickrEntry['api_key'] ?? null) : null;
    if (isset($services['flickr'])) {
        if (is_string($flickrKey) && $flickrKey !== '' && strlen($flickrKey) <= 256) {
            $services['flickr']['api_key'] = $flickrKey;
        }
        $services['flickr']['client_token'] = 'public';
    }

    respond(200, [
        'schema_version' => 1,
        'config_version' => substr(is_string($client['config_version'] ?? null) ? $client['config_version'] : '1', 0, 80),
        'generated_at' => gmdate('Y-m-d\TH:i:s\Z'),
        'refresh_after_seconds' => $refresh,
        'features' => $features,
        'services' => $services,
    ]);
} catch (Throwable $e) {
    error_log('Tasia Viewer API: configuration error (' . get_class($e) . ')');
    respond(503, ['error' => 'service_unavailable']);
}
