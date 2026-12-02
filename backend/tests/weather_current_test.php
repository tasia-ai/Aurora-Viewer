<?php
/** Local HTTP contract test; creates only disposable weather data. */
declare(strict_types=1);

$dir = sys_get_temp_dir() . '/tasia-weather-current-' . bin2hex(random_bytes(8));
if (!mkdir($dir, 0700, true)) {
    throw new RuntimeException('Cannot create test directory');
}
putenv('TASIA_WEATHER_DATA_DIR=' . $dir);
require dirname(__DIR__) . '/private/weather/store.php';

$server = null;
$pipes = [];
try {
    $docs = tasia_weather_load_all();
    $docs['profiles']['profiles']['clear']['water'] = ['state' => 0.4, 'style' => 'Ocean'];
    tasia_weather_save_document('profiles', $docs['profiles']);
    $listener = stream_socket_server('tcp://127.0.0.1:0', $errno, $error);
    if ($listener === false) {
        throw new RuntimeException('Cannot reserve local port');
    }
    $address = stream_socket_get_name($listener, false);
    fclose($listener);
    $server = proc_open(
        [PHP_BINARY, '-S', $address, '-t', dirname(__DIR__) . '/public'],
        [['pipe', 'r'], ['file', $dir . '/stdout', 'a'], ['file', $dir . '/stderr', 'a']],
        $pipes
    );
    if (!is_resource($server)) {
        throw new RuntimeException('Cannot start local PHP server');
    }
    fclose($pipes[0]);
    $checks = 0;
    $request = static function (string $query, ?string $etag = null) use ($address): array {
        $context = stream_context_create(['http' => [
            'ignore_errors' => true,
            'timeout' => 3,
            'header' => $etag === null ? '' : "If-None-Match: {$etag}\r\n",
        ]]);
        for ($i = 0; $i < 50; $i++) {
            $stream = @fopen("http://{$address}/viewer/weather/current.php?grid=test{$query}", 'r', false, $context);
            if ($stream !== false) {
                $metadata = stream_get_meta_data($stream);
                $body = stream_get_contents($stream);
                fclose($stream);
                return [$body, $metadata['wrapper_data']];
            }
            usleep(20000);
        }
        throw new RuntimeException('Local PHP server did not respond');
    };
    $check = static function (bool $condition, string $message) use (&$checks): void {
        $checks++;
        if (!$condition) {
            throw new RuntimeException($message);
        }
    };
    $tag = static function (array $headers): string {
        foreach ($headers as $header) {
            if (stripos($header, 'ETag: ') === 0) {
                return substr($header, 6);
            }
        }
        throw new RuntimeException('Missing ETag');
    };
    [$old, $oldHeaders] = $request('');
    $oldData = json_decode($old, true, 512, JSON_THROW_ON_ERROR);
    $check(!array_key_exists('water', $oldData), 'Old client received water');
    foreach (['&water=0', '&water=true', '&water[]=1'] as $query) {
        [$body, $headers] = $request($query);
        $check(!array_key_exists('water', json_decode($body, true, 512, JSON_THROW_ON_ERROR)), 'Non-opt-in received water');
        $check($tag($headers) === $tag($oldHeaders), 'Non-opt-in changed ETag');
    }
    [$extended, $extendedHeaders] = $request('&water=1');
    $extendedData = json_decode($extended, true, 512, JSON_THROW_ON_ERROR);
    $check(($extendedData['water'] ?? null) === ['state' => 0.4, 'style' => 'Ocean'], 'Opt-in water missing');
    $check($tag($extendedHeaders) !== $tag($oldHeaders), 'Representations share ETag');
    [, $notModified] = $request('&water=1', $tag($extendedHeaders));
    $check(str_contains($notModified[0], ' 304 '), 'Matching extended ETag did not return 304');
    [, $changed] = $request('&water=1', $tag($oldHeaders));
    $check(str_contains($changed[0], ' 200 '), 'Old ETag suppressed extended response');
    unset($docs['profiles']['profiles']['clear']['water']);
    tasia_weather_save_document('profiles', $docs['profiles']);
    [$withoutWater, $withoutHeaders] = $request('&water=1');
    $check(!array_key_exists('water', json_decode($withoutWater, true, 512, JSON_THROW_ON_ERROR)), 'Missing profile water was emitted');
    $check($tag($withoutHeaders) === $tag($oldHeaders), 'No-water representations differ');
    echo "Weather current: {$checks} checks passed\n";
} finally {
    if (is_resource($server)) {
        proc_terminate($server);
        proc_close($server);
    }
    foreach (glob($dir . '/*') ?: [] as $file) {
        @unlink($file);
    }
    @unlink($dir . '/.lock');
    @rmdir($dir);
}
