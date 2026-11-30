<?php
/** Flickr OAuth 1 handoff; the Flickr application secret stays server-side. */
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

function enc(string $value): string
{
    return str_replace('%7E', '~', rawurlencode($value));
}

function signature(string $method, string $url, array $params, string $appSecret, string $tokenSecret = ''): string
{
    $pairs = [];
    foreach ($params as $name => $value) {
        $pairs[] = [enc((string)$name), enc((string)$value)];
    }
    usort($pairs, static fn(array $a, array $b): int => $a <=> $b);
    $normalized = implode('&', array_map(static fn(array $pair): string => $pair[0] . '=' . $pair[1], $pairs));
    $base = strtoupper($method) . '&' . enc($url) . '&' . enc($normalized);
    return base64_encode(hash_hmac('sha1', $base, enc($appSecret) . '&' . enc($tokenSecret), true));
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
        $candidates[] = dirname($docRoot) . '/private/config.php';
        $candidates[] = $docRoot . '/private/config.php';
        $candidates[] = $docRoot . '/viewer/config/private/config.php';
    }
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
if (!extension_loaded('curl')) {
    reply(503, ['error' => 'service_unavailable']);
}
$config = tasia_private_config();
if ($config === null) {
    error_log('Flickr OAuth proxy: private configuration unavailable');
    reply(503, ['error' => 'service_unavailable']);
}
// No shared viewer token: the Flickr application key is public, and the
// application secret stays here. Rate-limit this route at the HTTPS gateway.
$appKey = $config['flickr']['api_key'] ?? '';
$appSecret = $config['flickr']['api_secret'] ?? '';
if (!is_string($appKey) || $appKey === '' || !is_string($appSecret) || $appSecret === '') {
    reply(503, ['error' => 'service_unavailable']);
}
$providedKey = $_SERVER['HTTP_X_FLICKR_API_KEY'] ?? '';
if (!is_string($providedKey) || !hash_equals($appKey, $providedKey)) {
    reply(503, ['error' => 'service_unavailable']);
}
$action = $_POST['action'] ?? '';
try {
    if ($action === 'request') {
        $url = 'https://www.flickr.com/services/oauth/request_token';
        $params = [
            'oauth_callback' => 'oob',
            'oauth_consumer_key' => $appKey,
            'oauth_nonce' => bin2hex(random_bytes(20)),
            'oauth_signature_method' => 'HMAC-SHA1',
            'oauth_timestamp' => (string)time(),
            'oauth_version' => '1.0',
        ];
        // Match exoFlickrAuth::explanationCallback (indra/newview/exoflickrauth.cpp):
        // Flickr's request-token exchange is a signed GET; only the app secret
        // moves to this backend, never back into the distributed viewer.
        $params['oauth_signature'] = signature('GET', $url, $params, $appSecret);
        $body = callFlickr($url, $params);
        parse_str($body, $result);
        $token = $result['oauth_token'] ?? '';
        $tokenSecret = $result['oauth_token_secret'] ?? '';
        if (!is_string($token) || !is_string($tokenSecret) || $token === '' || $tokenSecret === '') {
            reply(502, ['error' => 'provider_rejected_request']);
        }
        reply(200, [
            'oauth_token' => $token,
            'oauth_token_secret' => $tokenSecret,
            'authorize_url' => 'https://www.flickr.com/services/oauth/authorize?perms=write&oauth_token=' . rawurlencode($token),
        ]);
    }
    if ($action === 'access') {
        $token = $_POST['oauth_token'] ?? '';
        $tokenSecret = $_POST['oauth_token_secret'] ?? '';
        $verifier = $_POST['oauth_verifier'] ?? '';
        if (!is_string($token) || !is_string($tokenSecret) || !is_string($verifier)
            || $token === '' || $tokenSecret === '' || $verifier === ''
            || strlen($token) > 4096 || strlen($tokenSecret) > 4096 || strlen($verifier) > 256
            || preg_match('/[\x00-\x1f\x7f]/', $token . $tokenSecret . $verifier)) {
            reply(400, ['error' => 'invalid_verifier']);
        }
        $url = 'https://www.flickr.com/services/oauth/access_token';
        $params = [
            'oauth_consumer_key' => $appKey,
            'oauth_nonce' => bin2hex(random_bytes(20)),
            'oauth_signature_method' => 'HMAC-SHA1',
            'oauth_timestamp' => (string)time(),
            'oauth_token' => $token,
            'oauth_verifier' => $verifier,
            'oauth_version' => '1.0',
        ];
        // Match exoFlickrAuth::gotVerifier in the Legacy Viewer source:
        // the verifier exchange is also a signed GET.
        $params['oauth_signature'] = signature('GET', $url, $params, $appSecret, $tokenSecret);
        $body = callFlickr($url, $params);
        parse_str($body, $result);
        $accessToken = $result['oauth_token'] ?? '';
        $accessSecret = $result['oauth_token_secret'] ?? '';
        if (!is_string($accessToken) || !is_string($accessSecret) || $accessToken === '' || $accessSecret === '') {
            reply(502, ['error' => 'provider_rejected_authorization']);
        }
        reply(200, ['oauth_token' => $accessToken, 'oauth_token_secret' => $accessSecret]);
    }
    reply(400, ['error' => 'invalid_action']);
} catch (Throwable $error) {
    error_log('Flickr OAuth proxy: request failed (' . get_class($error) . ')');
    reply(503, ['error' => 'service_unavailable']);
}

function callFlickr(string $url, array $fields): string
{
    // The Legacy Viewer signs these OAuth exchanges as GETs. Keep OAuth
    // parameters on the server-to-Flickr request; never return signatures or
    // secrets to the viewer.
    $query = http_build_query($fields, '', '&', PHP_QUERY_RFC3986);
    $curl = curl_init($url . '?' . $query);
    curl_setopt_array($curl, [
        CURLOPT_HTTPGET => true,
        CURLOPT_RETURNTRANSFER => true,
        CURLOPT_CONNECTTIMEOUT => 10,
        CURLOPT_TIMEOUT => 20,
        CURLOPT_PROTOCOLS => CURLPROTO_HTTPS,
        CURLOPT_FOLLOWLOCATION => false,
        CURLOPT_SSL_VERIFYPEER => true,
    ]);
    $body = curl_exec($curl);
    $status = (int)curl_getinfo($curl, CURLINFO_RESPONSE_CODE);
    curl_close($curl);
    if (!is_string($body) || $status < 200 || $status >= 300 || strlen($body) > 16384) {
        throw new RuntimeException('provider unavailable');
    }
    return $body;
}
