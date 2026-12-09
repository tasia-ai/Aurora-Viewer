<?php
/**
 * The Tasia account page: sign in, create an account, and see the user's data.
 *
 * This is step one of the browser viewer (Tasia login -> users data -> viewer
 * grid login). The page talks to the JSON endpoints in this folder; the grid
 * password is never asked here and never reaches Tasia.
 */
declare(strict_types=1);

require_once __DIR__ . '/../../private/account/auth.php';

header('Content-Type: text/html; charset=utf-8');
header('Cache-Control: no-store');
header('X-Content-Type-Options: nosniff');
header('Referrer-Policy: no-referrer');
header(
    "Content-Security-Policy: default-src 'none'; style-src 'unsafe-inline'; "
    . "script-src 'unsafe-inline'; connect-src 'self'; img-src 'self' data:; "
    . "base-uri 'none'; form-action 'self'; frame-ancestors 'none'"
);

function e(mixed $value): string
{
    return htmlspecialchars((string) $value, ENT_QUOTES | ENT_SUBSTITUTE, 'UTF-8');
}

$session = null;
$data = ['profile' => [], 'settings' => [], 'grids' => []];
$storageError = '';
try {
    $db = tasia_account_db();
    $session = tasia_account_current($db);
    if ($session !== null) {
        $data = tasia_account_data($db, (string) $session['user']['id']);
    }
} catch (Throwable $e) {
    // The page must not show the reason: only the endpoints map it to a code.
    error_log('viewerauth: page ' . get_class($e));
    $storageError = 'The account service is not available right now.';
}
$viewer = tasia_account_return_url();
$allowLogin = tasia_account_login_enabled();
$allowRegistration = $allowLogin && tasia_account_registration_enabled();
$csrf = $session === null ? '' : (string) $session['csrf'];
$username = $session === null ? '' : (string) $session['user']['username'];
$display = $session === null ? '' : (string) $session['user']['display_name'];
$grids = [];
if (is_array($data['grids'])) {
    foreach ($data['grids'] as $grid) {
        if (is_array($grid) && is_string($grid['name'] ?? null)) {
            $grids[] = $grid['name'];
        }
    }
}
$signedIn = $session !== null;
?>
<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <meta name="color-scheme" content="dark">
  <title><?= $signedIn ? 'Your Tasia account' : 'Sign in to Tasia' ?></title>
  <style>
    :root {
      --navy: #070B1F;
      --panel: #252830;
      --field: #181B23;
      --raised: #363B47;
      --ink: #E8EDFB;
      --muted: #9AA6C6;
      --muted-dim: #6F7BA0;
      --violet: #8B5CF6;
      --violet-hover: #7C3AED;
      --violet-light: #A78BFA;
      --indigo: #4F46E5;
      --danger: #F87171;
      --success: #4ADE80;
      --radius: 10px;
      --field-radius: 8px;
    }
    * { box-sizing: border-box; }
    html, body { height: 100%; }
    body {
      margin: 0;
      min-height: 100%;
      display: grid;
      place-items: center;
      padding: 24px;
      background:
        radial-gradient(1100px 520px at 18% -12%, rgba(79, 70, 229, .32), transparent 62%),
        radial-gradient(900px 460px at 108% 112%, rgba(139, 92, 246, .22), transparent 60%),
        var(--navy);
      color: var(--ink);
      font: 15px/1.5 system-ui, -apple-system, "Segoe UI", Roboto, sans-serif;
    }
    .wrap { width: min(400px, 100%); }
    .card {
      background: color-mix(in srgb, var(--panel) 92%, transparent);
      border: 1px solid rgba(139, 92, 246, .18);
      border-radius: var(--radius);
      padding: 28px 26px 24px;
      box-shadow: 0 24px 70px rgba(0, 0, 0, .45);
    }
    .brand { display: flex; align-items: center; gap: 10px; }
    .mark {
      width: 34px; height: 34px; border-radius: 8px;
      display: grid; place-items: center;
      background: linear-gradient(135deg, var(--indigo), var(--violet));
      color: #fff; font-weight: 800; font-size: 18px;
    }
    .word {
      font-size: 19px; font-weight: 800; letter-spacing: .22em;
      background: linear-gradient(90deg, var(--violet-light), #c7d2fe);
      -webkit-background-clip: text; background-clip: text; color: transparent;
    }
    .lead { margin: 14px 0 20px; color: var(--muted); font-size: 13.5px; }
    h1 { font-size: 17px; font-weight: 650; margin: 0 0 4px; }
    h2 { font-size: 12px; font-weight: 600; letter-spacing: .08em; text-transform: uppercase; color: var(--muted-dim); margin: 22px 0 8px; }
    .tabs { display: flex; gap: 4px; margin-bottom: 16px; background: var(--field); padding: 4px; border-radius: var(--field-radius); }
    .tab {
      flex: 1; appearance: none; border: 0; cursor: pointer;
      background: transparent; color: var(--muted);
      padding: 8px 10px; border-radius: 6px; font: inherit; font-weight: 600; font-size: 13.5px;
    }
    .tab[aria-selected="true"] { background: var(--raised); color: var(--ink); }
    form.panel { display: grid; gap: 6px; }
    form.panel[hidden] { display: none; }
    label { font-size: 12.5px; color: var(--muted); margin-top: 8px; }
    input {
      width: 100%; padding: 10px 12px;
      background: var(--field); color: var(--ink);
      border: 1px solid rgba(154, 166, 198, .18);
      border-radius: var(--field-radius);
      font: inherit;
    }
    input:focus-visible { outline: 2px solid var(--violet); outline-offset: 1px; border-color: transparent; }
    .secret { position: relative; }
    .secret input { padding-right: 64px; }
    .reveal {
      position: absolute; inset: 0 6px 0 auto; margin: auto 0; height: 26px;
      background: transparent; border: 0; color: var(--muted);
      font: inherit; font-size: 12px; cursor: pointer; padding: 0 6px; border-radius: 6px;
    }
    .reveal:hover { color: var(--ink); }
    button.primary, a.primary {
      margin-top: 16px; display: inline-flex; align-items: center; justify-content: center;
      background: var(--violet); color: #fff; border: 0; border-radius: var(--field-radius);
      padding: 11px 16px; font: inherit; font-weight: 650; cursor: pointer; text-decoration: none;
    }
    button.primary:hover, a.primary:hover { background: var(--violet-hover); }
    button.primary:disabled { opacity: .6; cursor: default; }
    button.ghost {
      margin-top: 16px; background: var(--raised); color: var(--ink);
      border: 0; border-radius: var(--field-radius);
      padding: 11px 16px; font: inherit; font-weight: 600; cursor: pointer;
    }
    button.ghost:hover { background: #414755; }
    .error { color: var(--danger); font-size: 13px; margin: 10px 0 0; }
    .ok { color: var(--success); font-size: 13px; margin: 10px 0 0; }
    .note { color: var(--muted-dim); font-size: 12px; margin: 18px 0 0; }
    .who { margin: 0; color: var(--ink); font-weight: 600; }
    .who span { color: var(--muted); font-weight: 400; }
    .grids { list-style: none; margin: 0; padding: 0; display: grid; gap: 6px; }
    .grids li {
      background: var(--field); border-radius: var(--field-radius);
      padding: 8px 12px; font-size: 13.5px; color: var(--ink);
    }
    .actions { display: flex; flex-wrap: wrap; gap: 8px; }
    .actions .primary, .actions .ghost { margin-top: 20px; }
    .foot { text-align: center; color: var(--muted-dim); font-size: 12px; margin: 16px 0 0; }
    a { color: var(--violet-light); }
  </style>
</head>
<body>
  <main class="wrap">
    <section class="card">
      <div class="brand" aria-hidden="true"><span class="mark">T</span><span class="word">TASIA</span></div>
      <p class="lead">Your Tasia account. Separate from your grid account.</p>

      <?php if ($storageError !== ''): ?>
        <h1>Accounts are unavailable</h1>
        <p class="error" role="alert"><?= e($storageError) ?></p>
        <p class="note">The service needs PHP with pdo_sqlite and a writable private data directory.</p>

      <?php elseif ($signedIn): ?>
        <h1>Signed in</h1>
        <p class="who"><?= e($display) ?> <span>@<?= e($username) ?></span></p>

        <h2>Your data</h2>
        <form id="display-form" class="panel">
          <label for="display_name">Display name</label>
          <input id="display_name" name="display_name" maxlength="48" value="<?= e($display) ?>" autocomplete="nickname">
          <button class="primary" type="submit">Save name</button>
          <p class="ok" id="display_ok" role="status" hidden>Saved.</p>
          <p class="error" id="display_error" role="alert" hidden></p>
        </form>

        <h2>Saved grids</h2>
        <?php if ($grids === []): ?>
          <p class="note" style="margin-top:0">None yet. The viewer adds the grids you sign in to.</p>
        <?php else: ?>
          <ul class="grids">
            <?php foreach ($grids as $grid): ?><li><?= e($grid) ?></li><?php endforeach; ?>
          </ul>
        <?php endif; ?>

        <div class="actions">
          <?php if ($viewer !== ''): ?>
            <a class="primary" href="<?= e($viewer) ?>">Open viewer</a>
          <?php endif; ?>
          <button id="logout" class="ghost" type="button">Sign out</button>
        </div>
        <p class="error" id="panel_error" role="alert" hidden></p>
        <p class="note">Next: sign in to a grid inside the viewer. Tasia never sees that password.</p>

      <?php else: ?>
        <div class="tabs" role="tablist">
          <button class="tab" id="tab-login" role="tab" aria-selected="true" aria-controls="login-form" data-tab="login">Sign in</button>
          <?php if ($allowRegistration): ?>
            <button class="tab" id="tab-register" role="tab" aria-selected="false" aria-controls="register-form" data-tab="register">Create account</button>
          <?php endif; ?>
        </div>

        <?php if ($allowLogin): ?>
        <form id="login-form" class="panel" method="post" action="login.php" novalidate>
          <label for="login_user">Account name</label>
          <input id="login_user" name="username" autocomplete="username" autocapitalize="none" spellcheck="false" maxlength="32" required autofocus>
          <label for="login_password">Password</label>
          <div class="secret">
            <input id="login_password" name="password" type="password" autocomplete="current-password" maxlength="256" required>
            <button class="reveal" type="button" data-for="login_password" aria-label="Show password">Show</button>
          </div>
          <button class="primary" type="submit">Sign in</button>
          <p class="error" id="login_error" role="alert" hidden></p>
        </form>
        <?php else: ?>
        <div id="login-form" class="panel" role="status">Account sign-in is currently disabled by the service operator.</div>
        <?php endif; ?>

        <?php if ($allowRegistration): ?>
          <form id="register-form" class="panel" method="post" action="register.php" novalidate hidden>
            <label for="register_user">Account name</label>
            <input id="register_user" name="username" autocomplete="username" autocapitalize="none" spellcheck="false" maxlength="32" pattern="[A-Za-z0-9][A-Za-z0-9._-]{2,31}" required>
            <label for="register_display">Display name <span style="color:var(--muted-dim)">(optional)</span></label>
            <input id="register_display" name="display_name" autocomplete="nickname" maxlength="48">
            <label for="register_password">Password</label>
            <div class="secret">
              <input id="register_password" name="password" type="password" autocomplete="new-password" minlength="8" maxlength="256" required>
              <button class="reveal" type="button" data-for="register_password" aria-label="Show password">Show</button>
            </div>
            <button class="primary" type="submit">Create account</button>
            <p class="error" id="register_error" role="alert" hidden></p>
          </form>
          <p class="note">Use 8 to 72 bytes (UTF-8); a short passphrase is fine.</p>
        <?php endif; ?>
      <?php endif; ?>
    </section>
    <p class="foot">Tasia account &middot; your data &middot; grid login</p>
  </main>

  <script>
    (() => {
      const csrf = <?= json_encode($csrf, JSON_HEX_TAG | JSON_UNESCAPED_SLASHES | JSON_UNESCAPED_UNICODE) ?>;
      const viewerUrl = <?= json_encode($viewer, JSON_HEX_TAG | JSON_UNESCAPED_SLASHES | JSON_UNESCAPED_UNICODE) ?>;

      const messages = {
        invalid_credentials: 'Wrong account name or password.',
        rate_limited: 'Too many attempts. Wait a few minutes and try again.',
        username_taken: 'That account name is already taken.',
        username_invalid: 'Use 3 to 32 characters: letters, digits, dot, dash or underscore, starting with a letter or digit.',
        password_invalid: 'The password must be 8 to 72 UTF-8 bytes.',
        display_name_invalid: 'Enter a display name.',
        registration_disabled: 'Creating accounts is closed right now.',
        login_disabled: 'Account sign-in is currently disabled by the service operator.',
        session_invalid: 'Your session ended. Sign in again.',
        csrf_invalid: 'Your session changed. Reload the page.',
        origin_required: 'Use this page from the Tasia site.',
        origin_not_allowed: 'Use this page from the Tasia site.',
        payload_too_large: 'That is too large to save.',
        request_failed: 'Something went wrong. Try again.',
      };
      const explain = (error) => messages[error] || messages.request_failed;

      const call = async (path, body) => {
        const response = await fetch(path, {
          method: 'POST',
          credentials: 'same-origin',
          headers: { 'Content-Type': 'application/json', 'X-Tasia-CSRF': csrf },
          body: JSON.stringify(body),
        });
        let payload = {};
        try { payload = await response.json(); } catch (ignored) { /* not JSON */ }
        if (!response.ok) {
          throw new Error(response.status === 429 ? 'rate_limited' :
            (typeof payload.error === 'string' ? payload.error : 'request_failed'));
        }
        return payload;
      };

      const showError = (element, code) => {
        if (!element) return;
        element.textContent = explain(code);
        element.hidden = false;
      };
      const clearError = (element) => { if (element) element.hidden = true; };
      const finish = () => {
        if (viewerUrl !== '') { window.location.assign(viewerUrl); } else { window.location.reload(); }
      };

      const reveal = document.querySelectorAll('.reveal');
      reveal.forEach((button) => {
        button.addEventListener('click', () => {
          const input = document.getElementById(button.dataset.for || '');
          if (!input) return;
          const showing = input.type === 'text';
          input.type = showing ? 'password' : 'text';
          button.textContent = showing ? 'Show' : 'Hide';
          button.setAttribute('aria-label', showing ? 'Show password' : 'Hide password');
        });
      });

      const tabs = document.querySelectorAll('.tab');
      const panels = { login: document.getElementById('login-form'), register: document.getElementById('register-form') };
      tabs.forEach((tab) => {
        tab.addEventListener('click', () => {
          tabs.forEach((other) => other.setAttribute('aria-selected', String(other === tab)));
          Object.entries(panels).forEach(([name, form]) => { if (form) form.hidden = name !== tab.dataset.tab; });
          const first = panels[tab.dataset.tab]?.querySelector('input');
          if (first) first.focus();
        });
      });

      const saved = (() => { try { return localStorage.getItem('tasia.account.username') || ''; } catch (e) { return ''; } })();
      const loginUser = document.getElementById('login_user');
      if (loginUser && saved !== '' && loginUser.value === '') loginUser.value = saved;
      const remember = (input) => { try { if (input) localStorage.setItem('tasia.account.username', input.value.trim().toLowerCase()); } catch (e) { /* private mode */ } };

      const loginForm = document.getElementById('login-form');
      if (loginForm && loginForm.tagName === 'FORM') {
        loginForm.addEventListener('submit', async (event) => {
          event.preventDefault();
          const button = loginForm.querySelector('button[type="submit"]');
          const error = document.getElementById('login_error');
          clearError(error);
          button.disabled = true;
          try {
            remember(document.getElementById('login_user'));
            await call('login.php', {
              username: document.getElementById('login_user').value,
              password: document.getElementById('login_password').value,
            });
            finish();
          } catch (failure) {
            showError(error, failure.message);
          } finally {
            button.disabled = false;
          }
        });
      }

      const registerForm = document.getElementById('register-form');
      if (registerForm) {
        registerForm.addEventListener('submit', async (event) => {
          event.preventDefault();
          const button = registerForm.querySelector('button[type="submit"]');
          const error = document.getElementById('register_error');
          clearError(error);
          if (!registerForm.checkValidity()) {
            showError(error, 'username_invalid');
            return;
          }
          button.disabled = true;
          try {
            remember(document.getElementById('register_user'));
            await call('register.php', {
              username: document.getElementById('register_user').value,
              display_name: document.getElementById('register_display').value,
              password: document.getElementById('register_password').value,
            });
            finish();
          } catch (failure) {
            showError(error, failure.message);
          } finally {
            button.disabled = false;
          }
        });
      }

      const displayForm = document.getElementById('display-form');
      if (displayForm) {
        displayForm.addEventListener('submit', async (event) => {
          event.preventDefault();
          const button = displayForm.querySelector('button[type="submit"]');
          const error = document.getElementById('display_error');
          const ok = document.getElementById('display_ok');
          clearError(error);
          if (ok) ok.hidden = true;
          button.disabled = true;
          try {
            await call('profile.php', { display_name: document.getElementById('display_name').value });
            if (ok) ok.hidden = false;
          } catch (failure) {
            showError(error, failure.message);
          } finally {
            button.disabled = false;
          }
        });
      }

      const logout = document.getElementById('logout');
      if (logout) {
        logout.addEventListener('click', async () => {
          const error = document.getElementById('panel_error');
          clearError(error);
          logout.disabled = true;
          try {
            await call('logout.php', {});
            window.location.reload();
          } catch (failure) {
            showError(error, failure.message);
            logout.disabled = false;
          }
        });
      }
    })();
  </script>
</body>
</html>
