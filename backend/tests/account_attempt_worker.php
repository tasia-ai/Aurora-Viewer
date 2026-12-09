<?php
declare(strict_types=1);
require __DIR__ . '/../private/account/auth.php';
$db = tasia_account_db();
echo "ready\n";
fgets(STDIN);
try {
    tasia_account_reserve_attempt($db, [hash('sha256', 'concurrent-test')]);
    echo "won\n";
} catch (RuntimeException $e) {
    echo $e->getMessage() === 'rate_limited' ? "blocked\n" : "error\n";
}
