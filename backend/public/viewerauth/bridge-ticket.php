<?php
/** POST: issue a short-lived admission ticket; no redemption route exists. */
declare(strict_types=1);

require __DIR__ . '/../../private/account/bridge_ticket.php';

tasia_account_prepare_http();
try {
    tasia_account_require_post();
    tasia_account_check_origin();
    if (tasia_account_setting('bridge_ticket_issuance', false) !== true) {
        throw new RuntimeException('not_found');
    }
    $db = tasia_account_db();
    $session = tasia_account_require_session($db);
    tasia_account_require_csrf($session);
    tasia_account_respond(200, tasia_bridge_issue_ticket($db, $session));
} catch (Throwable $e) {
    tasia_account_error($e);
}
