<?php
/**
 * Private database operations for future bridge admission. No socket or
 * public redemption endpoint exists here. The future broker must own database
 * access and never disclose the session hash returned by redemption.
 */
declare(strict_types=1);

require_once __DIR__ . '/auth.php';

const TASIA_BRIDGE_TICKET_SECONDS = 30;
const TASIA_BRIDGE_TICKETS_PER_SESSION = 4;

/** Issue only after the HTTP layer checks Origin and CSRF. */
function tasia_bridge_issue_ticket(PDO $db, array $session): array
{
    $db->exec('BEGIN IMMEDIATE');
    try {
        $live = tasia_account_session($db, $session['token'] ?? null);
        if ($live === null || ($live['user']['id'] ?? null) !== ($session['user']['id'] ?? null)
            || !is_string($session['csrf'] ?? null) || !hash_equals($live['csrf'], $session['csrf'])) {
            throw new RuntimeException('session_invalid');
        }
        $now = time();
        $sessionHash = tasia_account_token_hash($live['token']);
        $db->prepare('DELETE FROM bridge_tickets WHERE expires_at <= ?')->execute([$now]);
        $count = $db->prepare('SELECT COUNT(*) FROM bridge_tickets WHERE session_hash = ?');
        $count->execute([$sessionHash]);
        if ((int) $count->fetchColumn() >= TASIA_BRIDGE_TICKETS_PER_SESSION) {
            throw new RuntimeException('bridge_ticket_limit');
        }
        $ticket = tasia_account_base64url(32);
        $expires = min($now + TASIA_BRIDGE_TICKET_SECONDS, (int) $live['expires_at']);
        $db->prepare(
            'INSERT INTO bridge_tickets (ticket_hash, session_hash, created_at, expires_at) VALUES (?, ?, ?, ?)'
        )->execute([tasia_account_token_hash($ticket), $sessionHash, $now, $expires]);
        $db->exec('COMMIT');
        return ['ticket' => $ticket, 'expires_at' => $expires];
    } catch (Throwable $e) {
        $db->exec('ROLLBACK');
        if ($e instanceof RuntimeException && in_array($e->getMessage(), ['session_invalid', 'bridge_ticket_limit'], true)) {
            throw $e;
        }
        throw new RuntimeException('account_storage_unavailable');
    }
}

/**
 * Internal only. The caller must be a trusted broker in the account security
 * boundary. The session hash is for broker-side revalidation, never a reply to
 * the bridge or browser. Null means missing, expired, used or revoked.
 */
function tasia_bridge_redeem_ticket(PDO $db, mixed $ticket): ?array
{
    if (!is_string($ticket) || preg_match('/^[A-Za-z0-9_-]{43}$/D', $ticket) !== 1) {
        return null;
    }
    $db->exec('BEGIN IMMEDIATE');
    try {
        $now = time();
        $hash = tasia_account_token_hash($ticket);
        $query = $db->prepare(
            'SELECT t.session_hash, s.user_id FROM bridge_tickets t
             JOIN sessions s ON s.token_hash = t.session_hash
             JOIN users u ON u.id = s.user_id
             WHERE t.ticket_hash = ? AND t.created_at <= ? AND t.expires_at > ?
               AND s.expires_at > ? AND s.seen_at > ?'
        );
        $query->execute([$hash, $now, $now, $now, $now - TASIA_ACCOUNT_IDLE_SECONDS]);
        $row = $query->fetch();
        $db->prepare('DELETE FROM bridge_tickets WHERE ticket_hash = ?')->execute([$hash]);
        $db->exec('COMMIT');
        return is_array($row) ? ['session_hash' => (string) $row['session_hash'], 'user_id' => (string) $row['user_id']] : null;
    } catch (Throwable $e) {
        $db->exec('ROLLBACK');
        throw new RuntimeException('account_storage_unavailable');
    }
}
