// Synthetic in-memory WebSocket only: no network, accounts or grid.
import assert from "node:assert/strict";
import { test } from "node:test";
import { ControlClient } from "./control-client.mjs";

class Fixture extends EventTarget {
    static OPEN = 1;
    static last;
    readyState = 0;
    frames = [];
    constructor(url) { super(); this.url = url; Fixture.last = this; }
    open() { this.readyState = 1; this.dispatchEvent(new Event("open")); }
    send(frame) { this.frames.push(JSON.parse(frame)); }
    reply(value) { this.dispatchEvent(new MessageEvent("message", { data: value })); }
    close() { this.readyState = 3; }
}
globalThis.WebSocket = Fixture;
const ticket = "a".repeat(43); // synthetic fixture value

async function connected() {
    const result = ControlClient.connect("ws://127.0.0.1:1234/", ticket, { allowLoopback: true });
    const socket = Fixture.last;
    socket.open();
    assert.deepEqual(socket.frames[0], { type: "Admit", ticket });
    socket.reply('{"type":"Admitted"}');
    return [await result, socket];
}

test("typed synthetic session and terminal cancellation", async () => {
    const [client, socket] = await connected();
    const warning = client.attempt("http://example.invalid/login");
    assert.equal(socket.frames[1].type, "Attempt");
    socket.reply('{"type":"Warning","url":"http://example.invalid/login"}');
    assert.equal(await warning, "http://example.invalid/login");
    await assert.rejects(client.confirm("different"));
    const confirmation = client.confirm("http://example.invalid/login");
    socket.reply('{"type":"AssertionAccepted"}');
    await confirmation;
    client.cancel();
    assert.equal(socket.frames.at(-1).type, "Cancel");
    assert.equal(socket.readyState, 3);
    await assert.rejects(client.attempt("http://example.invalid/"));
});

test("URL policy and ticket validation reject before opening a socket", () => {
    for (const url of ["ws://example.invalid/", "ws://localhost.evil.invalid/", "wss://user:pass@example.invalid/", "wss://example.invalid/?secret=x", "https://example.invalid/"]) {
        assert.throws(() => ControlClient.connect(url, ticket, { allowLoopback: true }));
    }
    assert.throws(() => ControlClient.connect("ws://127.0.0.1/", ticket));
    assert.throws(() => ControlClient.connect("wss://example.invalid/", "bad"));
});

test("invalid, unsolicited and oversized replies close and reject", async () => {
    for (const reply of ['{"type":"Warning","url":"x","extra":1}', "x".repeat(2049), '{"type":"Cancelled"}', new ArrayBuffer(4)]) {
        const [client, socket] = await connected();
        const pending = client.attempt("http://example.invalid/");
        socket.reply(reply);
        await assert.rejects(pending);
        assert.equal(socket.readyState, 3);
    }
});

test("abort during admission or request, logout and failed confirmation", async () => {
    const abort = new AbortController();
    const pending = ControlClient.connect("wss://example.invalid/", ticket, { signal: abort.signal });
    const socket = Fixture.last;
    abort.abort();
    await assert.rejects(pending);
    socket.open();
    assert.equal(socket.frames.length, 0);
    const [client, next] = await connected();
    const request = client.attempt("http://example.invalid/");
    client.logout();
    await assert.rejects(request);
    assert.equal(next.frames.at(-1).type, "Disconnect");
    assert.equal(next.readyState, 3);
});
