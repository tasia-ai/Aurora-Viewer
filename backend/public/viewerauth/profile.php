<?php
/**
 * POST /viewerauth/profile.php  {display_name?, profile?, settings?, grids?}
 *
 * Writes the user's data. Requires the session cookie and the X-Tasia-CSRF
 * header. The viewer syncs its settings here; the server never interprets
 * them and never accepts an unknown field.
 */
declare(strict_types=1);

require __DIR__ . '/../../private/account/auth.php';

tasia_account_prepare_http();
try {
    tasia_account_require_post();
    tasia_account_check_origin();
    $db = tasia_account_db();
    $session = tasia_account_require_session($db);
    tasia_account_require_csrf($session);
    $body = tasia_account_json_body();
    tasia_account_update_data($db, $session['user'], $body);
    tasia_account_respond(200, tasia_account_session_payload($db, $session));
} catch (Throwable $e) {
    tasia_account_error($e);
}
