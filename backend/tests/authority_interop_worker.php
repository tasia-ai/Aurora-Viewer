<?php
// Offline test worker. Its stdout is a private pipe, never a log.
declare(strict_types=1);
require dirname(__DIR__) . '/private/account/bridge_ticket.php';

try {
    $db = tasia_account_db();
    $user = tasia_account_create_user($db, 'synthetic', bin2hex(random_bytes(24)), 'Synthetic');
    $session = tasia_account_issue_session($db, $user['id']);
    // Exercise an upgrade with existing account data, not just a fresh database.
    $db->exec('DROP TABLE bridge_tickets; DROP TABLE bridge_ticket_rates; PRAGMA user_version = 2');
    tasia_account_migrate($db);
    if ((int) $db->query('PRAGMA user_version')->fetchColumn() !== TASIA_ACCOUNT_SCHEMA) {
        throw new RuntimeException('migration failed');
    }
    $live = tasia_account_session($db, $session['token']);
    if ($live === null) {
        throw new RuntimeException('session lost');
    }
    $ticket = tasia_bridge_issue_ticket($db, $live)['ticket'];
    echo $ticket . "\n";
    flush();
    if (trim((string) fgets(STDIN)) !== 'replay') {
        throw new RuntimeException('protocol');
    }
    echo tasia_bridge_redeem_ticket($db, $ticket) === null ? "ok\n" : "fail\n";
    flush();
    if (trim((string) fgets(STDIN)) !== 'revoke') {
        throw new RuntimeException('protocol');
    }
    tasia_account_destroy_session($db, $session['token']);
    echo "ok\n";
    flush();
} catch (Throwable $e) {
    // Do not leak data or exception contents into test logs.
    fwrite(STDERR, "interop worker failed\n");
    exit(1);
}
