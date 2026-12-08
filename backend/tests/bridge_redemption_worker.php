<?php
/** Test-only subprocess: receives synthetic fixture data on stdin, not argv. */
declare(strict_types=1);
require dirname(__DIR__) . '/private/account/bridge_ticket.php';

try {
    $db = tasia_account_db();
    $ticket = rtrim((string) fgets(STDIN), "\r\n");
    fwrite(STDOUT, "ready\n");
    fflush(STDOUT);
    if (trim((string) fgets(STDIN)) !== 'go') {
        exit(2);
    }
    fwrite(STDOUT, tasia_bridge_redeem_ticket($db, $ticket) === null ? "lost\n" : "won\n");
} catch (Throwable $e) {
    fwrite(STDOUT, "error\n");
    exit(1);
}
