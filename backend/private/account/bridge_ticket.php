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
const TASIA_BRIDGE_ISSUE_INTERVAL_MS = 1000;

/** Issue only after the HTTP layer checks Origin and CSRF. */
function tasia_bridge_issue_ticket(PDO $db, array $session): array
{
    $begun = false;
    try {
        $db->exec('BEGIN IMMEDIATE');
        $begun = true;
        $live = tasia_account_session($db, $session['token'] ?? null);
        if ($live === null || ($live['user']['id'] ?? null) !== ($session['user']['id'] ?? null)
            || !is_string($session['csrf'] ?? null) || !hash_equals($live['csrf'], $session['csrf'])) {
            throw new RuntimeException('session_invalid');
        }
        $now = time();
        $sessionHash = tasia_account_token_hash($live['token']);
        $db->prepare('DELETE FROM bridge_tickets WHERE session_hash = ? AND expires_at <= ?')
            ->execute([$sessionHash, $now]);
        $count = $db->prepare('SELECT COUNT(*) FROM bridge_tickets WHERE session_hash = ?');
        $count->execute([$sessionHash]);
        $outstanding = (int) $count->fetchColumn();
        $count->closeCursor();
        if ($outstanding >= TASIA_BRIDGE_TICKETS_PER_SESSION) {
            throw new RuntimeException('bridge_ticket_limit');
        }
        $userId = (string) $live['user']['id'];
        $nowMs = (int) floor(microtime(true) * 1000);
        $rate = $db->prepare('SELECT next_issue_at FROM bridge_ticket_rates WHERE user_id = ?');
        $rate->execute([$userId]);
        $next = $rate->fetchColumn();
        $rate->closeCursor();
        if ($next !== false && (int) $next > $nowMs) {
            throw new RuntimeException('bridge_ticket_rate');
        }
        $db->prepare(
            'INSERT INTO bridge_ticket_rates (user_id, next_issue_at) VALUES (?, ?)
             ON CONFLICT(user_id) DO UPDATE SET next_issue_at = excluded.next_issue_at'
        )->execute([$userId, $nowMs + TASIA_BRIDGE_ISSUE_INTERVAL_MS]);
        $ticket = tasia_account_base64url(32);
        $expires = min($now + TASIA_BRIDGE_TICKET_SECONDS, (int) $live['expires_at']);
        $db->prepare(
            'INSERT INTO bridge_tickets (ticket_hash, session_hash, created_at, expires_at) VALUES (?, ?, ?, ?)'
        )->execute([tasia_account_token_hash($ticket), $sessionHash, $now, $expires]);
        $db->exec('COMMIT');
        $begun = false;
        return ['ticket' => $ticket, 'expires_at' => $expires];
    } catch (Throwable $e) {
        if ($begun) {
            try { $db->exec('ROLLBACK'); } catch (Throwable $ignored) {}
        }
        if ($e instanceof RuntimeException && in_array($e->getMessage(), ['session_invalid', 'bridge_ticket_limit', 'bridge_ticket_rate'], true)) {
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
    $begun = false;
    try {
        $db->exec('BEGIN IMMEDIATE');
        $begun = true;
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
        $query->closeCursor();
        $db->prepare('DELETE FROM bridge_tickets WHERE ticket_hash = ?')->execute([$hash]);
        $db->exec('COMMIT');
        $begun = false;
        return is_array($row) ? ['session_hash' => (string) $row['session_hash'], 'user_id' => (string) $row['user_id']] : null;
    } catch (Throwable $e) {
        if ($begun) {
            try { $db->exec('ROLLBACK'); } catch (Throwable $ignored) {}
        }
        throw new RuntimeException('account_storage_unavailable');
    }
}

/**
 * Internal broker-side check for a redeemed connection binding. This is a
 * point-in-time check, not a lease; never send the binding to the bridge or
 * browser. Database failures throw and must close the connection.
 */
function tasia_bridge_binding_is_live(PDO $db, mixed $binding): bool
{
    if (!is_array($binding) || !is_string($binding['session_hash'] ?? null)
        || preg_match('/^[0-9a-f]{64}$/D', $binding['session_hash']) !== 1
        || !is_string($binding['user_id'] ?? null) || $binding['user_id'] === '') {
        return false;
    }
    try {
        $now = time();
        $query = $db->prepare(
            'SELECT 1 FROM sessions s JOIN users u ON u.id = s.user_id
             WHERE s.token_hash = ? AND s.user_id = ? AND s.expires_at > ? AND s.seen_at > ?'
        );
        $query->execute([$binding['session_hash'], $binding['user_id'], $now, $now - TASIA_ACCOUNT_IDLE_SECONDS]);
        $live = $query->fetchColumn() !== false;
        $query->closeCursor();
        return $live;
    } catch (Throwable $e) {
        throw new RuntimeException('account_storage_unavailable');
    }
}
