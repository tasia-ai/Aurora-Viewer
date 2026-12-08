<?php
/**
 * POST /viewerauth/register.php  {username, password, display_name?}
 *
 * Creates a Tasia account and signs the browser in. Never logged, never sent
 * anywhere else: the password stays in this request's memory.
 */
declare(strict_types=1);

require __DIR__ . '/../../private/account/auth.php';

tasia_account_prepare_http();
try {
    tasia_account_require_post();
    tasia_account_check_origin();
    if (tasia_account_setting('allow_registration', true) !== true) {
        throw new RuntimeException('registration_disabled');
    }
    $db = tasia_account_db();
    $body = tasia_account_json_body();
    $limit = hash('sha256', 'register|' . tasia_account_client_id());
    if (tasia_account_rate_blocked($db, $limit)) {
        throw new RuntimeException('rate_limited');
    }
    tasia_account_record_failure($db, $limit);
    $user = tasia_account_create_user(
        $db,
        $body['username'] ?? null,
        $body['password'] ?? null,
        $body['display_name'] ?? null
    );
    tasia_account_clear_failures($db, $limit);
    $session = tasia_account_issue_session($db, $user['id']);
    $session['user'] = $user;
    tasia_account_set_cookie($session['token'], $session['expires_at']);
    tasia_account_respond(201, tasia_account_session_payload($db, $session));
} catch (Throwable $e) {
    tasia_account_error($e);
}
