<?php
/**
 * POST /viewerauth/login.php  {username, password}
 *
 * Signs the browser in. A wrong name and a wrong password answer the same
 * error, after the same password-hash work.
 */
declare(strict_types=1);

require __DIR__ . '/../../private/account/auth.php';

tasia_account_prepare_http();
try {
    tasia_account_require_post();
    tasia_account_check_origin();
    if (!tasia_account_login_enabled()) {
        throw new RuntimeException('login_disabled');
    }
    $db = tasia_account_db();
    $body = tasia_account_json_body();
    $user = tasia_account_authenticate(
        $db,
        $body['username'] ?? null,
        $body['password'] ?? null,
        tasia_account_client_id()
    );
    $session = tasia_account_issue_session($db, $user['id'], $user['password_hash']);
    $session['user'] = tasia_account_public_user($user);
    tasia_account_set_cookie($session['token'], $session['expires_at']);
    tasia_account_respond(200, tasia_account_session_payload($db, $session));
} catch (Throwable $e) {
    tasia_account_error($e);
}
