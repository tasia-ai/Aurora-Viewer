<?php
/**
 * Shared weather store for Tasia's own backend.
 *
 * Built under an explicit exception to AGENTS.md section 2, authorised by the
 * repository owner on 2026-11-30. Nothing here writes to a grid asset, object
 * field, name, description, chat or IM, and no value is hidden in a low bit or
 * a name suffix: viewers that opt in later read these JSON documents directly.
 *
 * No credentials are read, stored or emitted. Protect admin.php at the HTTPS
 * gateway. The optional `weather.admin_ips` entry is a credential-free second
 * check for hosts that can see the client address.
 */
declare(strict_types=1);

const TASIA_WEATHER_SCHEMA = 2;
const TASIA_WEATHER_MAX_JSON = 1048576;
const TASIA_WEATHER_MAX_MEMBERS = 5000;
const TASIA_WEATHER_MAX_LISTS = 500;
const TASIA_WEATHER_MAX_PROFILES = 200;

/** Optional private configuration; no key or token is needed by the weather routes. */
function tasia_weather_config(): array
{
    $candidates = [];
    // The first name matches apikeys.php and the Flickr proxies: hosts that
    // need the environment override for those routes use the same file here.
    foreach (['TASIA_WEATHER_PRIVATE_CONFIG', 'TASIA_PRIVATE_CONFIG'] as $name) {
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
                return $config;
            }
        }
    }
    return [];
}

function tasia_weather_is_absolute(string $path): bool
{
    return ($path !== '' && $path[0] === '/')
        || preg_match('~^[A-Za-z]:[\\\\/]~', $path) === 1
        || str_starts_with($path, '\\\\');
}

/** The private directory holding profiles.json, assignments.json and lists.json. */
function tasia_weather_data_dir(): string
{
    $env = getenv('TASIA_WEATHER_DATA_DIR');
    $path = is_string($env) && $env !== '' ? $env : '';
    if ($path === '') {
        $config = tasia_weather_config();
        $weather = $config['weather'] ?? null;
        if (is_array($weather)) {
            $configured = $weather['data_dir'] ?? null;
            if (is_string($configured) && $configured !== '') {
                $path = $configured;
            }
        }
    }
    if ($path === '') {
        $path = dirname(__DIR__) . '/weather-data';
    }
    if (!tasia_weather_is_absolute($path)) {
        throw new RuntimeException('weather_data_path_must_be_absolute');
    }
    $path = rtrim($path, '/\\');
    // Writable member and metadata documents must never sit under the web root.
    $docRoot = rtrim((string) ($_SERVER['DOCUMENT_ROOT'] ?? ''), '/\\');
    if ($docRoot !== '') {
        $root = str_replace('\\', '/', $docRoot);
        $candidate = str_replace('\\', '/', $path);
        if (strcasecmp($candidate, $root) === 0
            || stripos($candidate, rtrim($root, '/') . '/') === 0) {
            throw new RuntimeException('weather_data_path_must_be_private');
        }
    }
    if (!@is_dir($path) && !@mkdir($path, 0700, true) && !@is_dir($path)) {
        throw new RuntimeException('weather_data_dir_unavailable');
    }
    return $path;
}

function tasia_weather_file_path(string $kind): string
{
    $files = [
        'profiles' => 'profiles.json',
        'assignments' => 'assignments.json',
        'lists' => 'lists.json',
    ];
    if (!isset($files[$kind])) {
        throw new RuntimeException('unknown_weather_document');
    }
    return tasia_weather_data_dir() . '/' . $files[$kind];
}

/**
 * A document as a client should read it: JSON objects and arrays share one
 * PHP type, so an empty map would go out as `[]` and a client would take an
 * assignment scope, the profile map or the list map for a list. Cast those
 * maps back to objects when they are empty; the resolver keeps reading
 * arrays, so this runs only where a document is encoded.
 */
function tasia_weather_document_for_json(array $document): array
{
    if (isset($document['profiles']) && is_array($document['profiles']) && $document['profiles'] === []) {
        $document['profiles'] = new stdClass();
    }
    if (isset($document['lists']) && is_array($document['lists']) && $document['lists'] === []) {
        $document['lists'] = new stdClass();
    }
    if (isset($document['assignments']) && is_array($document['assignments'])) {
        $assignments = $document['assignments'];
        if ($assignments === []) {
            $document['assignments'] = new stdClass();
        } else {
            foreach (['agent', 'people', 'group', 'parcel', 'region', 'grid'] as $scope) {
                if (isset($assignments[$scope]) && is_array($assignments[$scope]) && $assignments[$scope] === []) {
                    $assignments[$scope] = new stdClass();
                }
            }
            $document['assignments'] = $assignments;
        }
    }
    return $document;
}

/** The three documents as the admin and resolver clients read them. */
function tasia_weather_documents_for_json(array $documents): array
{
    foreach ($documents as $kind => $document) {
        if (is_array($document)) {
            $documents[$kind] = tasia_weather_document_for_json($document);
        }
    }
    return $documents;
}

function tasia_weather_read_json(string $path, array $default): array
{
    if (!@is_file($path)) {
        return $default;
    }
    $raw = @file_get_contents($path, false, null, 0, TASIA_WEATHER_MAX_JSON + 1);
    if ($raw === false || strlen($raw) > TASIA_WEATHER_MAX_JSON) {
        throw new RuntimeException('invalid_weather_document');
    }
    try {
        $value = json_decode($raw, true, 32, JSON_THROW_ON_ERROR);
    } catch (JsonException $e) {
        throw new RuntimeException('invalid_weather_document');
    }
    if (!is_array($value)) {
        throw new RuntimeException('invalid_weather_document');
    }
    return $value;
}

function tasia_weather_write_json(string $path, array $value): void
{
    // An empty map would go out as `[]`, which a client reads as a list.
    $value = tasia_weather_document_for_json($value);

    try {
        $json = json_encode(
            $value,
            JSON_THROW_ON_ERROR | JSON_PRETTY_PRINT | JSON_UNESCAPED_SLASHES | JSON_UNESCAPED_UNICODE
        );
    } catch (JsonException $e) {
        throw new RuntimeException('weather_document_not_encodable');
    }
    $tmp = $path . '.' . bin2hex(random_bytes(8)) . '.tmp';
    $handle = @fopen($tmp, 'xb');
    if ($handle === false) {
        throw new RuntimeException('weather_document_not_writable');
    }
    try {
        $length = strlen($json);
        $offset = 0;
        while ($offset < $length) {
            $written = @fwrite($handle, substr($json, $offset));
            if ($written === false || $written === 0) {
                throw new RuntimeException('weather_document_not_writable');
            }
            $offset += $written;
        }
        if (!@fflush($handle)) {
            throw new RuntimeException('weather_document_not_writable');
        }
        @chmod($tmp, 0600);
        // Windows refuses to rename a file that is still open. save_document()
        // already holds the store-wide lock, so the temp file needs no flock.
        if (!@fclose($handle)) {
            throw new RuntimeException('weather_document_not_writable');
        }
        $handle = null;
        if (!@rename($tmp, $path)) {
            throw new RuntimeException('weather_document_not_writable');
        }
    } finally {
        if (is_resource($handle)) {
            fclose($handle);
        }
        if (@is_file($tmp)) {
            @unlink($tmp);
        }
    }
}

/** The viewer's WeatherSettings JSON shape, without its session-only fields. */
function tasia_weather_default_settings(): array
{
    return [
        'enabled' => false,
        'precipitation_on' => false,
        'precipitation' => 'Rain',
        'amount' => 1.0,
        'wind_on' => false,
        'wind_min' => 0.1,
        'wind_max' => 0.35,
        'wind_follow_region' => true,
        'wind_from' => 270.0,
        'puddles' => true,
        'puddle_distance' => 38.0,
        'thunder' => false,
        'thunder_frequency' => 0.5,
        'snow_size' => 0.5,
        'snow_settles' => true,
        'snow_distance' => 60.0,
        'snow_footprints' => true,
        'snow_footprints_reach' => 32.0,
        'snow_on_avatars' => true,
        'ice' => true,
        'snow_deep' => false,
        'snow_deep_reach' => 15.0,
        'aurora' => false,
        'aurora_intensity' => 0.6,
        'aurora_heading' => 0.0,
        'aurora_height' => 0.25,
        'aurora_colours' => 'Green',
        'fog_on' => false,
        'fog_density' => 0.4,
        'fog_height' => 6.0,
        'fog_drift' => 0.35,
        'fog_follow_sky' => true,
        'fog_colour' => [0.82, 0.85, 0.9],
        'fog_from_sky' => true,
        'fog_tier' => 'VolumetricLights',
        'fog_anisotropy' => 0.55,
        'quality' => 'High',
    ];
}

/** Complete viewer settings; sky lighting itself remains controlled by the viewer. */
function tasia_weather_presets(): array
{
    $base = tasia_weather_default_settings();
    $definitions = [
        'clear' => ['Clear / sunny', []],
        'overcast' => ['Overcast', ['enabled' => true, 'fog_on' => true, 'fog_density' => 0.18]],
        'light-rain' => ['Light rain', ['enabled' => true, 'precipitation_on' => true, 'amount' => 0.25, 'wind_on' => true]],
        'storm' => ['Storm', ['enabled' => true, 'precipitation_on' => true, 'amount' => 0.9, 'wind_on' => true, 'wind_min' => 0.5, 'wind_max' => 0.85, 'thunder' => true, 'fog_on' => true, 'fog_density' => 0.3]],
        'snowfall' => ['Snowfall', ['enabled' => true, 'precipitation_on' => true, 'precipitation' => 'Snow', 'amount' => 0.6, 'wind_on' => true]],
    ];
    $profiles = [];
    foreach ($definitions as $id => [$label, $overrides]) {
        $profiles[$id] = ['label' => $label, 'settings' => array_replace($base, $overrides)];
    }
    return $profiles;
}

function tasia_weather_default_documents(): array
{
    return [
        'profiles' => [
            'schema_version' => TASIA_WEATHER_SCHEMA,
            'profiles' => tasia_weather_presets(),
        ],
        'assignments' => [
            'schema_version' => TASIA_WEATHER_SCHEMA,
            'assignments' => [
                'default' => 'clear',
                'agent' => [],
                'people' => [],
                'group' => [],
                'parcel' => [],
                'region' => [],
                'grid' => [],
            ],
        ],
        'lists' => [
            'schema_version' => TASIA_WEATHER_SCHEMA,
            'lists' => [],
        ],
    ];
}

function tasia_weather_uuid($value): ?string
{
    if (!is_string($value)) {
        return null;
    }
    $uuid = strtolower(trim($value));
    if (preg_match('/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/D', $uuid) !== 1) {
        return null;
    }
    return $uuid;
}

function tasia_weather_id($value): ?string
{
    // JSON object keys that look numeric come back as PHP ints.
    if (is_int($value)) {
        $value = (string) $value;
    }
    if (!is_string($value)) {
        return null;
    }
    $id = strtolower(trim($value));
    if (preg_match('/^[a-z0-9][a-z0-9_-]{0,63}$/D', $id) !== 1) {
        return null;
    }
    return $id;
}

/** A grid slug is a stable public id, e.g. `agni`, `aditi` or a login host. */
function tasia_weather_grid($value): ?string
{
    // JSON object keys that look numeric come back as PHP ints.
    if (is_int($value)) {
        $value = (string) $value;
    }
    if (!is_string($value)) {
        return null;
    }
    $grid = strtolower(trim($value));
    if (preg_match('/^[a-z0-9][a-z0-9._-]{0,126}$/D', $grid) !== 1) {
        return null;
    }
    return $grid;
}

/** A parcel key is a non-nil parcel UUID or the legacy `<region uuid>:<local id>`. */
function tasia_weather_parcel_key($value, ?string $region = null): ?string
{
    if (!is_string($value)) {
        return null;
    }
    $raw = trim($value);
    $parcelUuid = tasia_weather_uuid($raw);
    if ($parcelUuid !== null) {
        return $parcelUuid === '00000000-0000-0000-0000-000000000000' ? null : $parcelUuid;
    }
    if ($region !== null && preg_match('/^[0-9]{1,10}$/D', $raw) === 1) {
        $raw = $region . ':' . $raw;
    }
    if (preg_match('/^([0-9a-fA-F-]{36}):([0-9]{1,10})$/D', $raw, $match) !== 1) {
        return null;
    }
    $uuid = tasia_weather_uuid($match[1]);
    $local = (int) $match[2];
    if ($uuid === null || $local < 0 || $local > 4294967295) {
        return null;
    }
    return $uuid . ':' . $local;
}

/**
 * Build the stored key for one grid. Every non-default assignment is grid
 * scoped, so the same region, group or avatar id on another grid is a
 * different entry. `$kind` is `uuid`, `id` or `parcel`.
 */
function tasia_weather_scoped_key($grid, string $suffix, string $kind, ?string $region = null): ?string
{
    $cleanGrid = tasia_weather_grid($grid);
    if ($cleanGrid === null) {
        return null;
    }
    if ($kind === 'uuid') {
        $clean = tasia_weather_uuid($suffix);
    } elseif ($kind === 'id') {
        $clean = tasia_weather_id($suffix);
    } elseif ($kind === 'parcel') {
        $clean = tasia_weather_parcel_key($suffix, $region);
    } else {
        return null;
    }
    return $clean === null ? null : $cleanGrid . ':' . $clean;
}

/** Split a stored `<grid>:<suffix>` key; the suffix validator stays strict. */
function tasia_weather_split_scoped_key($key, string $kind): ?array
{
    if (!is_string($key)) {
        return null;
    }
    $separator = strpos($key, ':');
    if ($separator === false) {
        return null;
    }
    $grid = tasia_weather_grid(substr($key, 0, $separator));
    $suffix = substr($key, $separator + 1);
    if ($grid === null) {
        return null;
    }
    if ($kind === 'uuid') {
        $clean = tasia_weather_uuid($suffix);
    } elseif ($kind === 'id') {
        $clean = tasia_weather_id($suffix);
    } elseif ($kind === 'parcel') {
        $clean = tasia_weather_parcel_key($suffix);
    } else {
        return null;
    }
    return $clean === null ? null : [$grid, $clean];
}

function tasia_weather_settings($input): array
{
    if (!is_array($input)) {
        throw new RuntimeException('invalid_weather_settings');
    }
    $booleans = [
        'enabled', 'precipitation_on', 'wind_on', 'wind_follow_region', 'puddles',
        'thunder', 'snow_settles', 'snow_footprints', 'snow_on_avatars', 'ice',
        'snow_deep', 'aurora', 'fog_on', 'fog_follow_sky', 'fog_from_sky',
    ];
    // Bounds mirror the viewer's sliders (weather/mod.rs, weather/fog.rs).
    $numbers = [
        'amount' => [0.0, 1.0],
        'wind_min' => [0.0, 1.0],
        'wind_max' => [0.0, 1.0],
        'wind_from' => [0.0, 360.0],
        'puddle_distance' => [10.0, 256.0],
        'thunder_frequency' => [0.0, 1.0],
        'snow_size' => [0.0, 1.0],
        'snow_distance' => [20.0, 256.0],
        'snow_footprints_reach' => [32.0, 64.0],
        'snow_deep_reach' => [10.0, 40.0],
        'aurora_intensity' => [0.0, 1.0],
        'aurora_heading' => [0.0, 360.0],
        'aurora_height' => [0.0, 1.0],
        'fog_density' => [0.0, 1.0],
        'fog_height' => [1.0, 60.0],
        'fog_drift' => [0.0, 1.0],
        'fog_anisotropy' => [0.0, 0.9],
    ];
    $enums = [
        'precipitation' => ['Rain', 'Snow'],
        'aurora_colours' => ['Green', 'Violet', 'Red'],
        'fog_tier' => ['Height', 'Volumetric', 'VolumetricLights'],
        'quality' => ['Low', 'Medium', 'High'],
    ];
    $known = array_merge($booleans, array_keys($numbers), array_keys($enums), ['fog_colour']);
    foreach (array_keys($input) as $key) {
        if (!is_string($key) || !in_array($key, $known, true)) {
            throw new RuntimeException('unknown_weather_setting');
        }
    }

    $settings = [];
    foreach ($booleans as $key) {
        if (!is_bool($input[$key] ?? null)) {
            throw new RuntimeException('invalid_weather_setting');
        }
        $settings[$key] = $input[$key];
    }
    foreach ($numbers as $key => $bounds) {
        $value = $input[$key] ?? null;
        if ((!is_int($value) && !is_float($value))) {
            throw new RuntimeException('invalid_weather_setting');
        }
        $number = (float) $value;
        if (!is_finite($number) || $number < $bounds[0] || $number > $bounds[1]) {
            throw new RuntimeException('invalid_weather_setting');
        }
        $settings[$key] = $number;
    }
    foreach ($enums as $key => $allowed) {
        $value = $input[$key] ?? null;
        if (!is_string($value) || !in_array($value, $allowed, true)) {
            throw new RuntimeException('invalid_weather_setting');
        }
        $settings[$key] = $value;
    }
    $colour = $input['fog_colour'] ?? null;
    if (!is_array($colour) || array_keys($colour) !== [0, 1, 2]) {
        throw new RuntimeException('invalid_weather_setting');
    }
    $settings['fog_colour'] = [];
    foreach ($colour as $component) {
        if ((!is_int($component) && !is_float($component))) {
            throw new RuntimeException('invalid_weather_setting');
        }
        $number = (float) $component;
        if (!is_finite($number) || $number < 0.0 || $number > 1.0) {
            throw new RuntimeException('invalid_weather_setting');
        }
        $settings['fog_colour'][] = $number;
    }
    return $settings;
}

/** Optional sea overrides; absent keys retain the viewer's local settings. */
function tasia_weather_water($water): array
{
    if (!is_array($water) || $water === []) {
        throw new RuntimeException('invalid_water_setting');
    }
    $ranges = [
        'state' => [0.0, 1.0], 'from' => [0.0, 360.0],
        'swell' => [0.0, 2.0], 'chop' => [0.0, 2.0],
        'fetch' => [0.5, 50.0], 'choppiness' => [0.2, 1.6],
        'foam' => [0.0, 2.0], 'spray' => [0.0, 2.0],
        'max_height' => [0.1, 10.0],
    ];
    $result = [];
    foreach ($water as $key => $value) {
        if ($key === 'style') {
            if (!is_string($value) || !in_array($value, ['Natural', 'Ocean', 'Stylized'], true)) {
                throw new RuntimeException('invalid_water_setting');
            }
            $result[$key] = $value;
            continue;
        }
        if (!isset($ranges[$key]) || (!is_int($value) && !is_float($value))
            || !is_finite((float) $value) || $value < $ranges[$key][0] || $value > $ranges[$key][1]) {
            throw new RuntimeException('invalid_water_setting');
        }
        $result[$key] = (float) $value;
    }
    return $result;
}

function tasia_weather_profiles($document): array
{
    if (!is_array($document) || ($document['schema_version'] ?? null) !== TASIA_WEATHER_SCHEMA) {
        throw new RuntimeException('invalid_weather_profiles');
    }
    foreach (array_keys($document) as $key) {
        if (!in_array($key, ['schema_version', 'profiles'], true)) {
            throw new RuntimeException('invalid_weather_profiles');
        }
    }
    $entries = $document['profiles'] ?? null;
    if (!is_array($entries) || count($entries) === 0 || count($entries) > TASIA_WEATHER_MAX_PROFILES) {
        throw new RuntimeException('invalid_weather_profiles');
    }
    $profiles = [];
    foreach ($entries as $id => $entry) {
        $cleanId = tasia_weather_id($id);
        if ($cleanId === null || $cleanId !== (string) $id || !is_array($entry)) {
            throw new RuntimeException('invalid_weather_profiles');
        }
        $label = $entry['label'] ?? null;
        if (!is_string($label) || trim($label) === '' || strlen(trim($label)) > 80) {
            throw new RuntimeException('invalid_weather_profiles');
        }
        foreach (array_keys($entry) as $key) {
            if (!in_array($key, ['label', 'settings', 'water'], true)) {
                throw new RuntimeException('invalid_weather_profiles');
            }
        }
        $profiles[$cleanId] = [
            'label' => trim($label),
            'settings' => tasia_weather_settings($entry['settings'] ?? null),
        ];
        if (array_key_exists('water', $entry)) {
            $profiles[$cleanId]['water'] = tasia_weather_water($entry['water']);
        }
    }
    return ['schema_version' => TASIA_WEATHER_SCHEMA, 'profiles' => $profiles];
}

function tasia_weather_lists($document): array
{
    if (!is_array($document) || ($document['schema_version'] ?? null) !== TASIA_WEATHER_SCHEMA) {
        throw new RuntimeException('invalid_weather_lists');
    }
    foreach (array_keys($document) as $key) {
        if (!in_array($key, ['schema_version', 'lists'], true)) {
            throw new RuntimeException('invalid_weather_lists');
        }
    }
    $entries = $document['lists'] ?? null;
    if (!is_array($entries) || count($entries) > TASIA_WEATHER_MAX_LISTS) {
        throw new RuntimeException('invalid_weather_lists');
    }
    $lists = [];
    foreach ($entries as $id => $entry) {
        $cleanId = tasia_weather_id($id);
        if ($cleanId === null || $cleanId !== (string) $id || !is_array($entry)) {
            throw new RuntimeException('invalid_weather_lists');
        }
        $label = $entry['label'] ?? null;
        if (!is_string($label) || trim($label) === '' || strlen(trim($label)) > 80) {
            throw new RuntimeException('invalid_weather_lists');
        }
        foreach (array_keys($entry) as $key) {
            if (!in_array($key, ['label', 'members'], true)) {
                throw new RuntimeException('invalid_weather_lists');
            }
        }
        $members = $entry['members'] ?? null;
        if (!is_array($members) || count($members) > TASIA_WEATHER_MAX_MEMBERS) {
            throw new RuntimeException('invalid_weather_lists');
        }
        $cleanMembers = [];
        foreach ($members as $member) {
            $uuid = tasia_weather_uuid($member);
            if ($uuid === null || isset($cleanMembers[$uuid])) {
                throw new RuntimeException('invalid_weather_lists');
            }
            $cleanMembers[$uuid] = $uuid;
        }
        $lists[$cleanId] = [
            'label' => trim($label),
            'members' => array_values($cleanMembers),
        ];
    }
    return ['schema_version' => TASIA_WEATHER_SCHEMA, 'lists' => $lists];
}

function tasia_weather_assignments($document, array $profiles, array $lists): array
{
    if (!is_array($document) || ($document['schema_version'] ?? null) !== TASIA_WEATHER_SCHEMA) {
        throw new RuntimeException('invalid_weather_assignments');
    }
    foreach (array_keys($document) as $key) {
        if (!in_array($key, ['schema_version', 'assignments'], true)) {
            throw new RuntimeException('invalid_weather_assignments');
        }
    }
    $entries = $document['assignments'] ?? null;
    if (!is_array($entries)) {
        throw new RuntimeException('invalid_weather_assignments');
    }
    $scopes = ['default', 'agent', 'people', 'group', 'parcel', 'region', 'grid'];
    foreach (array_keys($entries) as $scope) {
        if (!is_string($scope) || !in_array($scope, $scopes, true)) {
            throw new RuntimeException('invalid_weather_assignments');
        }
    }
    $default = tasia_weather_id($entries['default'] ?? null);
    if ($default === null || !isset($profiles[$default])) {
        throw new RuntimeException('invalid_weather_assignments');
    }
    $assignments = ['default' => $default];
    foreach ($scopes as $scope) {
        if ($scope === 'default') {
            continue;
        }
        $map = $entries[$scope] ?? [];
        if (!is_array($map)) {
            throw new RuntimeException('invalid_weather_assignments');
        }
        $assignments[$scope] = [];
        foreach ($map as $key => $profileId) {
            $profile = tasia_weather_id($profileId);
            if ($profile === null || !isset($profiles[$profile])) {
                throw new RuntimeException('invalid_weather_assignments');
            }
            if ($scope === 'grid') {
                $cleanKey = tasia_weather_grid($key);
            } else {
                $kind = $scope === 'people' ? 'id' : ($scope === 'parcel' ? 'parcel' : 'uuid');
                $parts = tasia_weather_split_scoped_key($key, $kind);
                if ($parts === null) {
                    throw new RuntimeException('invalid_weather_assignments');
                }
                [$grid, $suffix] = $parts;
                if ($scope === 'people' && !isset($lists[$suffix])) {
                    throw new RuntimeException('invalid_weather_assignments');
                }
                $cleanKey = $grid . ':' . $suffix;
            }
            if ($cleanKey === null || $cleanKey !== (string) $key) {
                throw new RuntimeException('invalid_weather_assignments');
            }
            $assignments[$scope][$cleanKey] = $profile;
        }
    }
    return ['schema_version' => TASIA_WEATHER_SCHEMA, 'assignments' => $assignments];
}

function tasia_weather_validate_documents(array $documents): array
{
    foreach (['profiles', 'assignments', 'lists'] as $kind) {
        if (!isset($documents[$kind]) || !is_array($documents[$kind])) {
            throw new RuntimeException('missing_weather_document');
        }
    }
    $profiles = tasia_weather_profiles($documents['profiles']);
    $lists = tasia_weather_lists($documents['lists']);
    $assignments = tasia_weather_assignments($documents['assignments'], $profiles['profiles'], $lists['lists']);
    return [
        'profiles' => $profiles,
        'assignments' => $assignments,
        'lists' => $lists,
    ];
}

function tasia_weather_load_all(): array
{
    $default = tasia_weather_default_documents();
    $documents = [];
    foreach (['profiles', 'assignments', 'lists'] as $kind) {
        $path = tasia_weather_file_path($kind);
        if (!@is_file($path)) {
            // The JSON files are the source of truth: materialise the built-in
            // starting documents once, so every later read uses the files.
            tasia_weather_write_json($path, $default[$kind]);
        }
        $documents[$kind] = tasia_weather_read_json($path, $default[$kind]);
    }
    return tasia_weather_validate_documents($documents);
}

function tasia_weather_save_document(string $kind, array $document): void
{
    if (!in_array($kind, ['profiles', 'assignments', 'lists'], true)) {
        throw new RuntimeException('unknown_weather_document');
    }
    $lockPath = tasia_weather_data_dir() . '/.lock';
    $lock = @fopen($lockPath, 'c');
    if ($lock === false) {
        throw new RuntimeException('weather_store_not_lockable');
    }
    try {
        if (!@flock($lock, LOCK_EX)) {
            throw new RuntimeException('weather_store_not_lockable');
        }
        $documents = tasia_weather_load_all();
        $documents[$kind] = $document;
        $valid = tasia_weather_validate_documents($documents);
        tasia_weather_write_json(tasia_weather_file_path($kind), $valid[$kind]);
    } finally {
        @flock($lock, LOCK_UN);
        fclose($lock);
    }
}

/** Add only missing preset IDs while holding the same lock as ordinary saves. */
function tasia_weather_install_presets(): array
{
    $lock = @fopen(tasia_weather_data_dir() . '/.lock', 'c');
    if ($lock === false) {
        throw new RuntimeException('weather_store_not_lockable');
    }
    try {
        if (!@flock($lock, LOCK_EX)) {
            throw new RuntimeException('weather_store_not_lockable');
        }
        $documents = tasia_weather_load_all();
        $added = [];
        foreach (tasia_weather_presets() as $id => $profile) {
            if (!array_key_exists($id, $documents['profiles']['profiles'])) {
                $documents['profiles']['profiles'][$id] = $profile;
                $added[] = $id;
            }
        }
        if ($added !== []) {
            $valid = tasia_weather_validate_documents($documents);
            tasia_weather_write_json(tasia_weather_file_path('profiles'), $valid['profiles']);
        }
        return $added;
    } finally {
        @flock($lock, LOCK_UN);
        fclose($lock);
    }
}

/** Remove a people list and its assignment in one locked operation. */
function tasia_weather_delete_list(string $id): void
{
    $clean = tasia_weather_id($id);
    if ($clean === null) {
        throw new RuntimeException('invalid_weather_list');
    }
    $lockPath = tasia_weather_data_dir() . '/.lock';
    $lock = @fopen($lockPath, 'c');
    if ($lock === false) {
        throw new RuntimeException('weather_store_not_lockable');
    }
    try {
        if (!@flock($lock, LOCK_EX)) {
            throw new RuntimeException('weather_store_not_lockable');
        }
        $documents = tasia_weather_load_all();
        if (!isset($documents['lists']['lists'][$clean])) {
            throw new RuntimeException('unknown_weather_list');
        }
        unset($documents['lists']['lists'][$clean]);
        // A list can be assigned on several grids; all of those go together.
        foreach (array_keys($documents['assignments']['assignments']['people']) as $key) {
            $parts = tasia_weather_split_scoped_key($key, 'id');
            if ($parts !== null && $parts[1] === $clean) {
                unset($documents['assignments']['assignments']['people'][$key]);
            }
        }
        $valid = tasia_weather_validate_documents($documents);
        // The assignment goes first so no saved document points at a removed list.
        tasia_weather_write_json(tasia_weather_file_path('assignments'), $valid['assignments']);
        tasia_weather_write_json(tasia_weather_file_path('lists'), $valid['lists']);
    } finally {
        @flock($lock, LOCK_UN);
        fclose($lock);
    }
}

/** Most specific scope wins: agent, people list, group, parcel, region, grid, default. */
function tasia_weather_resolve(array $documents, array $query): array
{
    // The grid is mandatory: the same region id can exist on two grids.
    $grid = tasia_weather_grid($query['grid'] ?? null);
    if ($grid === null) {
        throw new RuntimeException('invalid_weather_query');
    }
    $region = tasia_weather_uuid($query['region'] ?? null);
    $parcelSuffix = tasia_weather_parcel_key($query['parcel'] ?? null, $region);
    $parcelUuid = isset($query['parcel_uuid']) ? tasia_weather_uuid($query['parcel_uuid']) : null;
    if (isset($query['parcel_uuid']) && ($parcelUuid === null || $parcelUuid === '00000000-0000-0000-0000-000000000000')) {
        throw new RuntimeException('invalid_weather_query');
    }
    $group = tasia_weather_uuid($query['group'] ?? null);
    $agent = tasia_weather_uuid($query['agent'] ?? null);

    $assignments = $documents['assignments']['assignments'];
    $profiles = $documents['profiles']['profiles'];
    $agentKey = $agent === null ? null : tasia_weather_scoped_key($grid, $agent, 'uuid');
    $groupKey = $group === null ? null : tasia_weather_scoped_key($grid, $group, 'uuid');
    $regionKey = $region === null ? null : tasia_weather_scoped_key($grid, $region, 'uuid');
    $parcelKey = $parcelSuffix === null ? null : tasia_weather_scoped_key($grid, $parcelSuffix, 'parcel');
    $parcelUuidKey = $parcelUuid === null ? null : tasia_weather_scoped_key($grid, $parcelUuid, 'parcel');

    $candidates = [];
    if ($agentKey !== null && isset($assignments['agent'][$agentKey])) {
        $candidates[] = ['agent', $agentKey, $assignments['agent'][$agentKey]];
    }
    if ($agent !== null) {
        $listIds = [];
        foreach (array_keys($assignments['people']) as $key) {
            $parts = tasia_weather_split_scoped_key($key, 'id');
            if ($parts !== null && $parts[0] === $grid
                && in_array($agent, $documents['lists']['lists'][$parts[1]]['members'], true)) {
                $listIds[$parts[1]] = $parts[1];
            }
        }
        sort($listIds, SORT_STRING);
        foreach ($listIds as $listId) {
            $key = $grid . ':' . $listId;
            $candidates[] = ['people', $key, $assignments['people'][$key]];
            break;
        }
    }
    if ($groupKey !== null && isset($assignments['group'][$groupKey])) {
        $candidates[] = ['group', $groupKey, $assignments['group'][$groupKey]];
    }
    if ($parcelUuidKey !== null && isset($assignments['parcel'][$parcelUuidKey])) {
        $candidates[] = ['parcel', $parcelUuidKey, $assignments['parcel'][$parcelUuidKey]];
    }
    if ($parcelKey !== null && isset($assignments['parcel'][$parcelKey])) {
        $candidates[] = ['parcel', $parcelKey, $assignments['parcel'][$parcelKey]];
    }
    if ($regionKey !== null && isset($assignments['region'][$regionKey])) {
        $candidates[] = ['region', $regionKey, $assignments['region'][$regionKey]];
    }
    if (isset($assignments['grid'][$grid])) {
        $candidates[] = ['grid', $grid, $assignments['grid'][$grid]];
    }
    $candidates[] = ['default', '', $assignments['default']];

    foreach ($candidates as $candidate) {
        if (isset($profiles[$candidate[2]])) {
            return [
                'schema_version' => TASIA_WEATHER_SCHEMA,
                'weather' => $profiles[$candidate[2]],
                'source' => ['scope' => $candidate[0], 'id' => $candidate[1], 'grid' => $grid],
            ];
        }
    }
    throw new RuntimeException('weather_profile_unavailable');
}

/** The admin route has no login code: the HTTPS gateway owns authentication. */
function tasia_weather_admin_allowed(array $config): bool
{
    $weather = $config['weather'] ?? null;
    if (!is_array($weather)) {
        return true;
    }
    $allowed = $weather['admin_ips'] ?? [];
    if (!is_array($allowed) || count($allowed) === 0) {
        return true;
    }
    $remote = (string) ($_SERVER['REMOTE_ADDR'] ?? '');
    foreach ($allowed as $ip) {
        if (is_string($ip) && $ip !== '' && hash_equals($ip, $remote)) {
            return true;
        }
    }
    return false;
}

function tasia_weather_respond(int $status, array $data): void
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
