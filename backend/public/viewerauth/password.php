<?php
/**
 * POST /viewerauth/password.php  {current, new}
 *
 * Changes the password and ends every other session; this browser receives a
 * fresh cookie so it stays signed in.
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
    tasia_account_change_password(
        $db,
        (string) $session['user']['id'],
        $body['current'] ?? null,
        $body['new'] ?? null
    );
    tasia_account_destroy_sessions($db, (string) $session['user']['id']);
    $fresh = tasia_account_issue_session($db, (string) $session['user']['id']);
    $fresh['user'] = $session['user'];
    tasia_account_set_cookie($fresh['token'], $fresh['expires_at']);
    tasia_account_respond(200, tasia_account_session_payload($db, $fresh));
} catch (Throwable $e) {
    tasia_account_error($e);
}
