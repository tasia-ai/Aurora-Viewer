const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

const page = fs.readFileSync(path.join(__dirname, '../public/viewerauth/index.php'), 'utf8');
const script = page.match(/<script>([\s\S]*?)<\/script>/)[1].replace(/<\?= .*? \?>/g, '""');

async function check(status, payload, expected) {
    let submit;
    const button = {};
    const error = { hidden: true };
    const form = {
        tagName: 'FORM',
        addEventListener: (_, listener) => { submit = listener; },
        querySelector: () => button,
    };
    const elements = {
        'login-form': form, login_error: error,
        login_user: { value: 'example' }, login_password: { value: 'synthetic' },
    };
    const document = {
        querySelectorAll: () => [],
        getElementById: (id) => elements[id] || null,
    };
    vm.runInNewContext(script, {
        document, localStorage: { getItem: () => '', setItem: () => {} },
        fetch: async () => ({ ok: false, status, json: async () => {
            if (payload === null) throw new Error('not JSON');
            return payload;
        } }),
    });
    await submit({ preventDefault() {} });
    assert.equal(error.hidden, false);
    assert.equal(error.textContent, expected);
    assert.equal(button.disabled, false);
}

(async () => {
    await check(503, { error: 'login_disabled' },
        'Account sign-in is currently disabled by the service operator.');
    await check(429, null, 'Too many attempts. Wait a few minutes and try again.');
    await check(403, null, 'Something went wrong. Try again.');
    console.log('account page: denial handling passed');
})().catch((error) => { console.error(error); process.exitCode = 1; });
