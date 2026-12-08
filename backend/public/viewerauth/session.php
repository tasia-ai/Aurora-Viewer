<?php
/**
 * GET /viewerauth/session.php
 *
 * Who is signed in, the CSRF token for state-changing calls, and the user's
 * data (profile, settings, saved grids). 401 when there is no live session.
 */
declare(strict_types=1);

require __DIR__ . '/../../private/account/auth.php';

tasia_account_prepare_http();
try {
    $db = tasia_account_db();
    $session = tasia_account_current($db);
    if ($session === null) {
        throw new RuntimeException('session_invalid');
    }
    tasia_account_respond(200, tasia_account_session_payload($db, $session));
} catch (Throwable $e) {
    tasia_account_error($e);
}
