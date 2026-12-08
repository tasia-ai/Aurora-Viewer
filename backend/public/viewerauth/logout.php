<?php
/**
 * POST /viewerauth/logout.php
 *
 * Destroys the session on the server and clears the cookie. Safe to call
 * without a live session: an expired cookie is simply cleared.
 */
declare(strict_types=1);

require __DIR__ . '/../../private/account/auth.php';

tasia_account_prepare_http();
try {
    tasia_account_require_post();
    tasia_account_check_origin();
    $db = tasia_account_db();
    $token = tasia_account_cookie_token();
    if ($token !== null) {
        $session = tasia_account_session($db, $token);
        // A live session must prove it owns the request; a stale one is cleared.
        if ($session !== null) {
            tasia_account_require_csrf($session);
        }
        tasia_account_destroy_session($db, $token);
    }
    tasia_account_clear_cookie();
    tasia_account_respond(200, ['ok' => true]);
} catch (Throwable $e) {
    tasia_account_error($e);
}
