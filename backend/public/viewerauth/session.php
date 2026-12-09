<?php
/**
 * GET /viewerauth/session.php
 *
 * Who is signed in, the CSRF token for state-changing calls, and the user's
 * data (profile, settings, saved grids). A 401 without a live session exposes
 * only the public sign-in policy, not whether an account exists.
 */
declare(strict_types=1);

require __DIR__ . '/../../private/account/auth.php';

tasia_account_prepare_http();
try {
    $db = tasia_account_db();
    $session = tasia_account_current($db);
    if ($session === null) {
        tasia_account_respond(401, [
            'error' => 'session_invalid',
            'login_available' => tasia_account_login_enabled(),
        ]);
    }
    tasia_account_respond(200, tasia_account_session_payload($db, $session));
} catch (Throwable $e) {
    tasia_account_error($e);
}
