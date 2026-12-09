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
    if (!tasia_account_registration_enabled()) {
        throw new RuntimeException('registration_disabled');
    }
    // Registration creates a session, so it must not bypass closed sign-in.
    if (!tasia_account_login_enabled()) {
        throw new RuntimeException('login_disabled');
    }
    $db = tasia_account_db();
    $body = tasia_account_json_body();
    $limit = hash('sha256', 'register|' . tasia_account_client_id());
    tasia_account_reserve_attempt($db, [$limit], tasia_account_global_attempt_key());
    $session = tasia_account_register(
        $db,
        $body['username'] ?? null,
        $body['password'] ?? null,
        $body['display_name'] ?? null
    );
    tasia_account_set_cookie($session['token'], $session['expires_at']);
    tasia_account_respond(201, tasia_account_session_payload($db, $session));
} catch (Throwable $e) {
    tasia_account_error($e);
}
