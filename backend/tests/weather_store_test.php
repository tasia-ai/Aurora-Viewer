<?php
/**
 * Pure PHP tests for the shared weather store. Run with:
 *   powershell backend/tests/run.ps1
 *
 * No credentials, grid connection or network access is used. The tests write
 * JSON documents to a private temporary directory and remove it afterwards.
 */
declare(strict_types=1);

$failures = 0;
$checks = 0;

function ok(bool $condition, string $message): void
{
    global $failures, $checks;
    $checks++;
    if (!$condition) {
        $failures++;
        fwrite(STDERR, "FAIL: {$message}\n");
    }
}

function same($expected, $actual, string $message): void
{
    ok($expected === $actual, $message . ' (expected ' . var_export($expected, true)
        . ', got ' . var_export($actual, true) . ')');
}

function fails(callable $action, string $expected, string $message): void
{
    global $failures, $checks;
    $checks++;
    try {
        $action();
        $failures++;
        fwrite(STDERR, "FAIL: {$message} (no exception)\n");
    } catch (Throwable $e) {
        if ($e->getMessage() !== $expected) {
            $failures++;
            fwrite(STDERR, 'FAIL: ' . $message . ' (got ' . $e->getMessage() . ")\n");
        }
    }
}

function remove_tree(string $path): void
{
    if (!is_dir($path)) {
        return;
    }
    $entries = scandir($path);
    if ($entries !== false) {
        foreach ($entries as $entry) {
            if ($entry === '.' || $entry === '..') {
                continue;
            }
            $child = $path . '/' . $entry;
            if (is_dir($child) && !is_link($child)) {
                remove_tree($child);
            } else {
                @unlink($child);
            }
        }
    }
    @rmdir($path);
}

$dir = sys_get_temp_dir() . '/tasia-weather-test-' . bin2hex(random_bytes(8));
if (!@mkdir($dir, 0700, true)) {
    fwrite(STDERR, "FAIL: cannot create temporary weather directory\n");
    exit(1);
}
putenv('TASIA_WEATHER_DATA_DIR=' . $dir);
require dirname(__DIR__) . '/private/weather/store.php';

try {
    $agent = '11111111-1111-4111-8111-111111111111';
    $other = '22222222-2222-4222-8222-222222222222';
    $group = '33333333-3333-4333-8333-333333333333';
    $region = '44444444-4444-4444-8444-444444444444';
    $grid = 'agni';
    $otherGrid = 'aditi';

    // First read creates the three source-of-truth documents.
    $docs = tasia_weather_load_all();
    $waterDocument = $docs['profiles'];
    $waterDocument['profiles']['clear']['water'] = ['state' => 0.4, 'style' => 'Ocean'];
    $validatedWater = tasia_weather_profiles($waterDocument);
    same(['state' => 0.4, 'style' => 'Ocean'], $validatedWater['profiles']['clear']['water'], 'optional water survives validation');
    ok(!isset($docs['profiles']['profiles']['clear']['water']), 'legacy profile format has no required water');
    fails(static function () use ($waterDocument): void {
        $waterDocument['profiles']['clear']['water'] = ['state' => 1.1];
        tasia_weather_profiles($waterDocument);
    }, 'invalid_water_setting', 'unsafe sea state rejected');
    fails(static function () use ($waterDocument): void {
        $waterDocument['profiles']['clear']['water'] = ['unknown' => 1];
        tasia_weather_profiles($waterDocument);
    }, 'invalid_water_setting', 'unknown water setting rejected');
    $waterRanges = [
        'state' => [0, 1], 'from' => [0, 360], 'swell' => [0, 2],
        'chop' => [0, 2], 'fetch' => [0.5, 50], 'choppiness' => [0.2, 1.6],
        'foam' => [0, 2], 'spray' => [0, 2], 'max_height' => [0.1, 10],
    ];
    foreach ($waterRanges as $name => [$min, $max]) {
        same([$name => (float) $min], tasia_weather_water([$name => $min]), "{$name} accepts minimum");
        same([$name => (float) $max], tasia_weather_water([$name => $max]), "{$name} accepts maximum");
        foreach ([$min - 0.01, $max + 0.01, '1', true, null, INF, NAN] as $invalid) {
            fails(static function () use ($name, $invalid): void {
                tasia_weather_water([$name => $invalid]);
            }, 'invalid_water_setting', "{$name} rejects invalid value");
        }
    }
    foreach (['Natural', 'Ocean', 'Stylized'] as $style) {
        same(['style' => $style], tasia_weather_water(['style' => $style]), 'known water style accepted');
    }
    foreach ([[], null, 'Ocean', ['style' => 'ocean']] as $invalid) {
        fails(static function () use ($invalid): void {
            tasia_weather_water($invalid);
        }, 'invalid_water_setting', 'invalid water object rejected');
    }
    foreach (['profiles', 'assignments', 'lists'] as $kind) {
        ok(is_file($dir . '/' . $kind . '.json'), "{$kind}.json is created");
    }
    same(TASIA_WEATHER_SCHEMA, $docs['profiles']['schema_version'], 'profiles schema version');
    ok(isset($docs['profiles']['profiles']['clear']), 'a default clear profile exists');
    same('clear', $docs['assignments']['assignments']['default'], 'default assignment');
    same(['clear', 'overcast', 'light-rain', 'storm', 'snowfall'], array_keys($docs['profiles']['profiles']), 'new stores include all presets');
    foreach (tasia_weather_presets() as $id => $profile) {
        ok($profile['settings'] == tasia_weather_settings($profile['settings']), "{$id} has valid complete settings");
        $profileDocsForResolve = $docs;
        $profileDocsForResolve['assignments']['assignments']['default'] = $id;
        same($profile['label'], tasia_weather_resolve($profileDocsForResolve, ['grid' => $grid])['weather']['label'], "{$id} resolves when assigned");
    }
    same([], tasia_weather_install_presets(), 'install is idempotent on a new store');

    // An empty map is a JSON object, never []: a client that read [] would
    // take an assignment scope, the profile map or the list map for a list.
    $encoded = json_encode(tasia_weather_documents_for_json($docs));
    ok(is_string($encoded) && str_contains($encoded, '"agent":{}'), 'an empty assignment scope stays an object');
    ok(str_contains($encoded, '"lists":{}'), 'an empty list map stays an object');
    ok(str_contains($encoded, '"profiles":{"clear"'), 'the profile map stays an object');
    $stored = file_get_contents($dir . '/assignments.json');
    ok(is_string($stored) && str_contains($stored, '"agent": {}'), 'the stored document keeps the object too');
    $storedLists = file_get_contents($dir . '/lists.json');
    ok(is_string($storedLists) && str_contains($storedLists, '"lists": {}'), 'the stored list map keeps the object too');

    // The settings shape rejects unknown fields and out-of-slider values.
    $settings = tasia_weather_default_settings();
    $bad = $settings;
    $bad['touched'] = false;
    fails(fn() => tasia_weather_settings($bad), 'unknown_weather_setting', 'session-only fields are refused');
    $bad = $settings;
    $bad['fog_height'] = 61.0;
    fails(fn() => tasia_weather_settings($bad), 'invalid_weather_setting', 'fog height follows the viewer bound');
    $bad = $settings;
    $bad['fog_anisotropy'] = 0.91;
    fails(fn() => tasia_weather_settings($bad), 'invalid_weather_setting', 'fog anisotropy follows the viewer bound');
    $bad = $settings;
    $bad['precipitation'] = 'Hail';
    fails(fn() => tasia_weather_settings($bad), 'invalid_weather_setting', 'unknown enums are refused');
    ok(is_array(tasia_weather_settings($settings)), 'the documented default settings validate');

    // Identity validation is strict, so no free-form name or handling is kept.
    same($agent, tasia_weather_uuid(strtoupper($agent)), 'UUIDs are lower-cased');
    same(null, tasia_weather_uuid('not a uuid'), 'free-form text is not a UUID');
    same(null, tasia_weather_id('Bad Id'), 'list ids are lowercase slugs');
    same('123', tasia_weather_id(123), 'numeric JSON keys remain valid ids');
    same($region . ':7', tasia_weather_parcel_key('7', $region), 'local parcel ids join with the region');
    same(null, tasia_weather_parcel_key('7; DROP TABLE'), 'parcel keys are strict');
    same($agent, tasia_weather_parcel_key(' ' . strtoupper($agent) . ' '), 'parcel UUID keys normalize');
    same(null, tasia_weather_parcel_key('00000000-0000-0000-0000-000000000000'), 'nil parcel UUID is refused');
    same($grid, tasia_weather_grid(' AGNI '), 'grid slugs are lower-cased');
    same('123', tasia_weather_grid(123), 'numeric grid keys survive JSON decoding');
    same(null, tasia_weather_grid('agni/region'), 'grid slugs are strict');
    same(
        $grid . ':' . $region . ':7',
        tasia_weather_scoped_key($grid, tasia_weather_parcel_key('7', $region), 'parcel'),
        'parcel keys carry the grid'
    );
    same([$grid, $region], tasia_weather_split_scoped_key($grid . ':' . $region, 'uuid'), 'stored scope keys split safely');

    // The most specific scope wins; people lists are ordered by list id.
    $rain = $settings;
    $rain['enabled'] = true;
    $rain['precipitation_on'] = true;
    $snow = $settings;
    $snow['enabled'] = true;
    $snow['precipitation_on'] = true;
    $snow['precipitation'] = 'Snow';
    $storm = $settings;
    $storm['enabled'] = true;
    $storm['thunder'] = true;
    $profileDocs = [
        'schema_version' => TASIA_WEATHER_SCHEMA,
        'profiles' => [
            'clear' => ['label' => 'Clear', 'settings' => $settings],
            'rain' => ['label' => 'Rain', 'settings' => $rain],
            'snow' => ['label' => 'Snow', 'settings' => $snow],
            'storm' => ['label' => 'Storm', 'settings' => $storm],
        ],
    ];
    $listDocs = [
        'schema_version' => TASIA_WEATHER_SCHEMA,
        'lists' => [
            'crew' => ['label' => 'Crew', 'members' => [$agent]],
            'other' => ['label' => 'Other', 'members' => [$other]],
        ],
    ];
    $assignmentDocs = [
        'schema_version' => TASIA_WEATHER_SCHEMA,
        'assignments' => [
            'default' => 'clear',
            'agent' => [$grid . ':' . $agent => 'storm'],
            'people' => [$grid . ':crew' => 'snow'],
            'group' => [$grid . ':' . $group => 'rain'],
            'parcel' => [$grid . ':' . $region . ':7' => 'rain', $grid . ':' . $agent => 'storm'],
            'region' => [$grid . ':' . $region => 'snow', $otherGrid . ':' . $region => 'rain'],
            'grid' => [$grid => 'storm', $otherGrid => 'snow'],
        ],
    ];
    $docs = tasia_weather_validate_documents([
        'profiles' => $profileDocs,
        'lists' => $listDocs,
        'assignments' => $assignmentDocs,
    ]);

    $query = ['grid' => $grid, 'region' => $region, 'parcel' => '7', 'group' => $group, 'agent' => $agent];
    same('agent', tasia_weather_resolve($docs, $query)['source']['scope'], 'agent beats every other scope');
    same(
        'Snow',
        tasia_weather_resolve($docs, ['grid' => $otherGrid, 'agent' => $agent])['weather']['label'],
        'an agent override on one grid is not reused on another'
    );
    unset($docs['assignments']['assignments']['agent'][$grid . ':' . $agent]);
    $people = tasia_weather_resolve($docs, $query);
    same('people', $people['source']['scope'], 'people list beats group, parcel and region');
    ok(strpos(json_encode($people), $agent) === false, 'the public payload does not expose list members');
    unset($docs['assignments']['assignments']['people'][$grid . ':crew']);
    same('group', tasia_weather_resolve($docs, $query)['source']['scope'], 'group beats parcel and region');
    unset($docs['assignments']['assignments']['group'][$grid . ':' . $group]);
    $uuidQuery = ['grid' => $grid, 'region' => $region, 'parcel' => '7', 'parcel_uuid' => strtoupper($agent)];
    same('Storm', tasia_weather_resolve($docs, $uuidQuery)['weather']['label'], 'parcel UUID wins over legacy parcel');
    $uuidQuery['grid'] = $otherGrid;
    same('Rain', tasia_weather_resolve($docs, $uuidQuery)['weather']['label'], 'parcel UUID assignment is grid isolated');
    $uuidQuery['grid'] = $grid;
    $uuidQuery['parcel_uuid'] = $other;
    same('Rain', tasia_weather_resolve($docs, $uuidQuery)['weather']['label'], 'unassigned parcel UUID falls back to legacy parcel');
    foreach (['bad', '', '00000000-0000-0000-0000-000000000000'] as $invalid) {
        $uuidQuery['parcel_uuid'] = $invalid;
        fails(fn() => tasia_weather_resolve($docs, $uuidQuery), 'invalid_weather_query', 'invalid parcel UUID is refused');
    }
    same('parcel', tasia_weather_resolve($docs, $query)['source']['scope'], 'parcel beats region');
    unset($docs['assignments']['assignments']['parcel'][$grid . ':' . $region . ':7']);
    same('region', tasia_weather_resolve($docs, $query)['source']['scope'], 'region beats grid and default');

    // The same region UUID on another grid resolves to that grid's profile.
    $other = tasia_weather_resolve($docs, ['grid' => $otherGrid, 'region' => $region, 'parcel' => '7']);
    same('region', $other['source']['scope'], 'the other grid still matches its own region');
    same($otherGrid . ':' . $region, $other['source']['id'], 'the source id names the grid');
    same('Rain', $other['weather']['label'], 'the other grid has different weather');
    same($otherGrid, $other['source']['grid'], 'the resolved grid is published');

    unset($docs['assignments']['assignments']['region'][$grid . ':' . $region]);
    same('grid', tasia_weather_resolve($docs, $query)['source']['scope'], 'grid beats default');
    unset($docs['assignments']['assignments']['grid'][$grid]);
    same('default', tasia_weather_resolve($docs, $query)['source']['scope'], 'default is the last resort');
    fails(fn() => tasia_weather_resolve($docs, []), 'invalid_weather_query', 'an empty query is refused');
    fails(
        fn() => tasia_weather_resolve($docs, ['region' => $region]),
        'invalid_weather_query',
        'a region query without a grid is refused'
    );
    fails(
        fn() => tasia_weather_resolve($docs, ['grid' => 'agni/region']),
        'invalid_weather_query',
        'a malformed grid slug is refused'
    );

    // Cross-document references and unknown profiles are rejected before save.
    $badAssignments = $assignmentDocs;
    $badAssignments['assignments']['agent'][$grid . ':' . $agent] = 'missing';
    fails(
        fn() => tasia_weather_validate_documents([
            'profiles' => $profileDocs,
            'lists' => $listDocs,
            'assignments' => $badAssignments,
        ]),
        'invalid_weather_assignments',
        'assignments must name a saved profile'
    );
    $badLists = $listDocs;
    $badLists['lists']['crew']['members'] = [$agent, $agent];
    fails(
        fn() => tasia_weather_validate_documents([
            'profiles' => $profileDocs,
            'lists' => $badLists,
            'assignments' => $assignmentDocs,
        ]),
        'invalid_weather_lists',
        'duplicate members are refused'
    );

    // A save is validated as a whole, written atomically and keeps old data on error.
    tasia_weather_save_document('profiles', $profileDocs);
    $saved = json_decode((string) file_get_contents($dir . '/profiles.json'), true, 32, JSON_THROW_ON_ERROR);
    same(['clear', 'rain', 'snow', 'storm'], array_keys($saved['profiles']), 'profile save is durable JSON');
    $assignmentsBefore = (string) file_get_contents($dir . '/assignments.json');
    $listsBefore = (string) file_get_contents($dir . '/lists.json');
    same(['overcast', 'light-rain', 'snowfall'], tasia_weather_install_presets(), 'only missing presets are installed');
    $withPresets = tasia_weather_load_all()['profiles']['profiles'];
    ok($profileDocs['profiles']['storm'] == $withPresets['storm'], 'an existing same-id profile is not overwritten');
    same($assignmentsBefore, (string) file_get_contents($dir . '/assignments.json'), 'assignments are not rewritten');
    same($listsBefore, (string) file_get_contents($dir . '/lists.json'), 'lists are not rewritten');
    $installedBytes = (string) file_get_contents($dir . '/profiles.json');
    same([], tasia_weather_install_presets(), 'repeat installation adds nothing');
    same($installedBytes, (string) file_get_contents($dir . '/profiles.json'), 'repeat installation does not rewrite profiles');
    $tmpFiles = glob($dir . '/*.tmp');
    same([], $tmpFiles === false ? [] : $tmpFiles, 'atomic writes leave no temporary files');
    $before = (string) file_get_contents($dir . '/profiles.json');
    fails(fn() => tasia_weather_save_document('profiles', ['schema_version' => TASIA_WEATHER_SCHEMA, 'profiles' => []]), 'invalid_weather_profiles', 'an invalid save is refused');
    same($before, (string) file_get_contents($dir . '/profiles.json'), 'a failed save does not overwrite the document');

    // Deleting a list drops every grid's assignment in one locked operation.
    $multiGridAssignments = $assignmentDocs;
    $multiGridAssignments['assignments']['people'][$otherGrid . ':crew'] = 'rain';
    tasia_weather_save_document('lists', $listDocs);
    tasia_weather_save_document('assignments', $multiGridAssignments);
    tasia_weather_delete_list(strtoupper('crew'));
    $afterDelete = tasia_weather_load_all();
    ok(!isset($afterDelete['lists']['lists']['crew']), 'a deleted list is gone');
    ok(!isset($afterDelete['assignments']['assignments']['people'][$grid . ':crew']), 'its assignment on the first grid is gone');
    ok(!isset($afterDelete['assignments']['assignments']['people'][$otherGrid . ':crew']), 'its assignment on the other grid is gone');
    fails(fn() => tasia_weather_delete_list('missing'), 'unknown_weather_list', 'deleting an absent list is refused');

    // Writable weather files must never sit under the web root.
    $_SERVER['DOCUMENT_ROOT'] = dirname($dir);
    fails(fn() => tasia_weather_data_dir(), 'weather_data_path_must_be_private', 'a web-root data dir is refused');
    unset($_SERVER['DOCUMENT_ROOT']);

    // A weather-specific config file wins when a host also sets the general one.
    $weatherConfig = $dir . '/weather-config.php';
    $generalConfig = $dir . '/general-config.php';
    file_put_contents($weatherConfig, "<?php return ['weather' => ['admin_ips' => ['198.51.100.2']]];\n");
    file_put_contents($generalConfig, "<?php return ['weather' => ['admin_ips' => ['198.51.100.3']]];\n");
    putenv('TASIA_WEATHER_PRIVATE_CONFIG=' . $weatherConfig);
    putenv('TASIA_PRIVATE_CONFIG=' . $generalConfig);
    same(['198.51.100.2'], tasia_weather_config()['weather']['admin_ips'], 'weather config overrides the general config');
    putenv('TASIA_WEATHER_PRIVATE_CONFIG');
    putenv('TASIA_PRIVATE_CONFIG');

    // The gateway owns authentication; the optional address check has no credential.
    same(true, tasia_weather_admin_allowed([]), 'gateway-only protection is the default');
    $config = ['weather' => ['admin_ips' => ['203.0.113.10']]];
    $_SERVER['REMOTE_ADDR'] = '203.0.113.11';
    same(false, tasia_weather_admin_allowed($config), 'an unlisted address is refused');
    $_SERVER['REMOTE_ADDR'] = '203.0.113.10';
    same(true, tasia_weather_admin_allowed($config), 'a listed address is allowed');
    unset($_SERVER['REMOTE_ADDR']);
} finally {
    putenv('TASIA_WEATHER_DATA_DIR');
    remove_tree($dir);
}

if ($failures > 0) {
    fwrite(STDERR, "{$failures} of {$checks} checks failed\n");
    exit(1);
}
echo "weather store: {$checks} checks passed\n";
