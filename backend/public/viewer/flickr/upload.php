<?php
/** Flickr upload proxy. Flickr consumer credentials stay in backend/private/config.php. */
declare(strict_types=1);

ini_set('display_errors', '0');
header('Content-Type: application/json; charset=utf-8');
header('Cache-Control: no-store');
header('X-Content-Type-Options: nosniff');

function reply(int $status, array $data): void
{
    http_response_code($status);
    try {
        echo json_encode($data, JSON_THROW_ON_ERROR | JSON_UNESCAPED_SLASHES);
    } catch (Throwable) {
        http_response_code(500);
        echo '{"error":"service_unavailable"}';
    }
    exit;
}

function oauth(string $value): string
{
    return str_replace('%7E', '~', rawurlencode($value));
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

if (($_SERVER['REQUEST_METHOD'] ?? '') !== 'POST') {
    header('Allow: POST');
    reply(405, ['error' => 'method_not_allowed']);
}
if (!extension_loaded('curl') || !extension_loaded('simplexml')) {
    reply(503, ['error' => 'service_unavailable']);
}
$config = tasia_private_config();
if ($config === null) {
    error_log('Flickr proxy: private configuration unavailable');
    reply(503, ['error' => 'service_unavailable']);
}
// No shared viewer token: uploads are authorized by the user's Flickr OAuth
// pair, and this route checks the public application key below. Rate-limit it
// at the HTTPS gateway because it consumes the application's API quota.
$file = $_FILES['photo'] ?? null;
if (!is_array($file) || ($file['error'] ?? UPLOAD_ERR_NO_FILE) !== UPLOAD_ERR_OK
    || !is_string($file['tmp_name'] ?? null) || ($file['size'] ?? PHP_INT_MAX) < 1
    || $file['size'] > 20 * 1024 * 1024 || !is_uploaded_file($file['tmp_name'])) {
    reply(400, ['error' => 'invalid_photo']);
}
$token = $_POST['oauth_token'] ?? '';
$tokenSecret = $_POST['oauth_token_secret'] ?? '';
if (!is_string($token) || !is_string($tokenSecret) || strlen($token) > 4096 || strlen($tokenSecret) > 4096
    || $token === '' || $tokenSecret === '' || preg_match('/[\x00-\x1f\x7f]/', $token . $tokenSecret)) {
    reply(400, ['error' => 'invalid_authorization']);
}
try {
    $key = $config['flickr']['api_key'] ?? '';
    $secret = $config['flickr']['api_secret'] ?? '';
    $providedKey = $_SERVER['HTTP_X_FLICKR_API_KEY'] ?? '';
    if (!is_string($key) || !is_string($secret) || $key === '' || $secret === ''
        || !is_string($providedKey) || !hash_equals($key, $providedKey)) {
        reply(503, ['error' => 'service_unavailable']);
    }
    $fields = [
        'description' => substr((string)($_POST['description'] ?? ''), 0, 5000),
        'is_public' => ($_POST['is_public'] ?? '1') === '0' ? '0' : '1',
        'is_friend' => '0',
        'is_family' => '0',
        'safety_level' => in_array($_POST['safety_level'] ?? '1', ['1', '2', '3'], true) ? (string)$_POST['safety_level'] : '1',
        'title' => substr((string)($_POST['title'] ?? ''), 0, 255),
        'oauth_consumer_key' => $key,
        'oauth_nonce' => bin2hex(random_bytes(20)),
        'oauth_signature_method' => 'HMAC-SHA1',
        'oauth_timestamp' => (string)time(),
        'oauth_token' => $token,
        'oauth_version' => '1.0',
    ];
    if (isset($_POST['tags']) && is_string($_POST['tags'])) {
        $fields['tags'] = substr($_POST['tags'], 0, 2048);
    }
    $normalized = [];
    foreach ($fields as $name => $value) {
        $normalized[] = [oauth((string)$name), oauth((string)$value)];
    }
    usort($normalized, static fn(array $a, array $b): int => $a <=> $b);
    $parameterString = implode('&', array_map(static fn(array $pair): string => $pair[0] . '=' . $pair[1], $normalized));
    $base = 'POST&' . oauth('https://up.flickr.com/services/upload/') . '&' . oauth($parameterString);
    $fields['oauth_signature'] = base64_encode(hash_hmac('sha1', $base, oauth($secret) . '&' . oauth($tokenSecret), true));
    $fields['photo'] = new CURLFile($file['tmp_name'], 'image/jpeg', 'snapshot.jpg');
    $curl = curl_init('https://up.flickr.com/services/upload/');
    curl_setopt_array($curl, [
        CURLOPT_POST => true,
        CURLOPT_POSTFIELDS => $fields,
        CURLOPT_RETURNTRANSFER => true,
        CURLOPT_CONNECTTIMEOUT => 10,
        CURLOPT_TIMEOUT => 60,
        CURLOPT_PROTOCOLS => CURLPROTO_HTTPS,
        CURLOPT_FOLLOWLOCATION => false,
        CURLOPT_SSL_VERIFYPEER => true,
    ]);
    $body = curl_exec($curl);
    $status = (int)curl_getinfo($curl, CURLINFO_RESPONSE_CODE);
    curl_close($curl);
    if (!is_string($body) || $status < 200 || $status >= 300 || strlen($body) > 65536) {
        reply(502, ['error' => 'provider_unavailable']);
    }
    $xml = simplexml_load_string($body, SimpleXMLElement::class, LIBXML_NONET | LIBXML_NOBLANKS);
    $id = $xml !== false && (string)($xml['stat'] ?? '') === 'ok' ? (string)($xml->photoid ?? '') : '';
    if ($id === '' || strlen($id) > 32 || !ctype_digit($id)) {
        reply(502, ['error' => 'provider_rejected_upload']);
    }
    reply(200, ['url' => 'https://www.flickr.com/photo.gne?id=' . $id]);
} catch (Throwable $error) {
    error_log('Flickr proxy: request failed (' . get_class($error) . ')');
    reply(503, ['error' => 'service_unavailable']);
}
