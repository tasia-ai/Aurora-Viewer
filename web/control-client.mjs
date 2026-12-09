// Browser-side typed control transport. This is not a login or consent authority.
const MAX_BYTES = 2048;
const MAX_CONTROLS = 12;
const encoder = new TextEncoder();
const bytes = value => encoder.encode(value).length;

function endpoint(value, allowLoopback) {
    if (typeof value !== "string" || value.length > MAX_BYTES) throw new Error("Invalid endpoint");
    let url;
    try { url = new URL(value); } catch { throw new Error("Invalid endpoint"); }
    if (url.username || url.password || value.includes("?") || value.includes("#")) throw new Error("Invalid endpoint");
    const local = url.hostname === "localhost" || url.hostname === "127.0.0.1" || url.hostname === "[::1]";
    if (url.protocol !== "wss:" && !(allowLoopback === true && local && url.protocol === "ws:")) {
        throw new Error("Endpoint transport is not allowed");
    }
    return url.href;
}

function bounded(value) {
    return typeof value === "string" && value.length > 0 && bytes(value) <= MAX_BYTES;
}

// Only cleartext HTTP destinations require this fixture's warning. Compare
// canonical URLs, not a broker-provided display label or an unparsed string.
function warningDestination(value) {
    if (!bounded(value) || /[\u0000-\u0020\u007f\\#]/u.test(value) || /%(?:0[0-9a-f]|1[0-9a-f]|20|7f)/iu.test(value) ||
        !/^https?:\/\/[^/?#@]+(?:[/?]|$)/iu.test(value)) throw new Error("Invalid warning destination");
    let url;
    try { url = new URL(value); } catch { throw new Error("Invalid warning destination"); }
    if (!["http:", "https:"].includes(url.protocol) || !url.hostname || url.username || url.password ||
        url.hash || url.port === "0" || !bounded(url.href)) {
        throw new Error("Invalid warning destination");
    }
    return url.href;
}

export class ReauthenticationRequiredError extends Error {
    constructor() { super("Control budget exhausted; reauthentication required"); this.name = "ReauthenticationRequiredError"; }
}

function parseReply(data) {
    if (typeof data !== "string" || data.length > MAX_BYTES || bytes(data) > MAX_BYTES) throw new Error("Invalid reply");
    let value;
    try { value = JSON.parse(data); } catch { throw new Error("Invalid reply"); }
    if (!value || Array.isArray(value) || typeof value !== "object") throw new Error("Invalid reply");
    const keys = Object.keys(value).sort().join(",");
    if (keys === "type" && ["Admitted", "AssertionAccepted", "Cancelled"].includes(value.type)) return value;
    if (keys === "type,url" && ["Warning", "Prepared"].includes(value.type) && bounded(value.url)) return value;
    throw new Error("Invalid reply");
}

export class ControlClient {
    #socket;
    #pending = null;
    #closed = false;
    #state = "connecting";
    #count = 0;
    #warning = null;
    #generation = 0;
    #abortCleanup = () => {};
    #clearTicket = () => {};
    #onClose = () => {};

    // The ticket is used once in the first frame, never put in a URL, event,
    // log, or persistent storage. JS strings cannot be securely erased.
    static connect(url, ticket, { allowLoopback = false, signal, timeoutMs = 2000, onClose = () => {} } = {}) {
        const address = endpoint(url, allowLoopback);
        if (typeof ticket !== "string" || !/^[A-Za-z0-9_-]{43}$/.test(ticket)) throw new Error("Invalid ticket");
        if (!Number.isInteger(timeoutMs) || timeoutMs < 1 || timeoutMs > 30000) throw new Error("Invalid timeout");
        if (signal?.aborted) throw new Error("Cancelled");
        const client = new ControlClient();
        client.#onClose = onClose;
        client.#clearTicket = () => { ticket = null; };
        let socket;
        try { socket = new WebSocket(address); } catch { throw new Error("Connection failed"); }
        client.#socket = socket;
        const abort = () => client.close();
        signal?.addEventListener("abort", abort, { once: true });
        client.#abortCleanup = () => signal?.removeEventListener("abort", abort);
        socket.addEventListener("message", event => client.#receive(event.data));
        socket.addEventListener("close", () => client.#finish());
        socket.addEventListener("error", () => client.#finish());
        const generation = client.#generation;
        const admission = new Promise((resolve, reject) => {
            client.#pending = { expected: "Admitted", resolve, reject,
                timer: setTimeout(() => client.#finish(), timeoutMs) };
            socket.addEventListener("open", () => {
                if (client.#closed) return;
                try { client.#send({ type: "Admit", ticket }); } catch { client.#finish(); }
                client.#clearTicket();
            }, { once: true });
        });
        return (async () => {
            await admission;
            client.#checkGeneration(generation);
            client.#state = "ready";
            return client;
        })();
    }

    #send(message) {
        const frame = JSON.stringify(message);
        if (bytes(frame) > MAX_BYTES || this.#socket.readyState !== WebSocket.OPEN) throw new Error("Cannot send");
        this.#socket.send(frame);
    }

    #receive(data) {
        try {
            const reply = parseReply(data);
            if (!this.#pending || reply.type !== this.#pending.expected) throw new Error("Unexpected reply");
            const pending = this.#pending;
            this.#pending = null;
            clearTimeout(pending.timer);
            pending.resolve(reply);
        } catch { this.#finish(); }
    }

    #finish() {
        if (this.#closed) return;
        this.#closed = true;
        this.#generation++;
        this.#state = "closed";
        this.#warning = null;
        this.#clearTicket();
        this.#abortCleanup();
        if (this.#pending) {
            clearTimeout(this.#pending.timer);
            this.#pending.reject(new Error("Control connection closed"));
            this.#pending = null;
        }
        try { this.#socket.close(); } catch { /* already closed */ }
        try { this.#onClose(); } catch { /* observer cannot break cleanup */ }
    }

    #request(message, expected) {
        if (this.#closed || this.#pending) return Promise.reject(new Error("Control unavailable"));
        if (this.#count >= MAX_CONTROLS) {
            this.#finish();
            return Promise.reject(new ReauthenticationRequiredError());
        }
        this.#count++;
        return new Promise((resolve, reject) => {
            this.#pending = { expected, resolve, reject, timer: setTimeout(() => this.#finish(), 2000) };
            try { this.#send(message); } catch { this.#finish(); }
        });
    }

    #checkGeneration(generation) {
        if (this.#closed || generation !== this.#generation) throw new Error("Control connection closed");
    }

    async attempt(url) {
        if (this.#state !== "ready" || !bounded(url)) throw new Error("Invalid attempt");
        const intended = warningDestination(url);
        const generation = this.#generation;
        this.#state = "busy";
        const secure = new URL(intended).protocol === "https:";
        const reply = await this.#request({ type: "Attempt", url: intended }, secure ? "Prepared" : "Warning");
        this.#checkGeneration(generation);
        let received;
        try { received = warningDestination(reply.url); } catch { this.#finish(); throw new Error("Invalid warning destination"); }
        // The displayed and confirmed bytes must be the canonical request,
        // not an equivalent but visually deceptive serialization.
        if (received !== intended || reply.url !== intended) {
            this.#finish();
            throw new Error("Warning destination mismatch");
        }
        this.#warning = secure ? null : reply.url;
        this.#state = secure ? "prepared" : "warning";
        return secure ? null : reply.url;
    }

    async confirm(displayed) {
        if (this.#state !== "warning" || displayed !== this.#warning) throw new Error("Warning mismatch");
        const generation = this.#generation;
        this.#state = "busy";
        await this.#request({ type: "Confirm", displayed }, "AssertionAccepted");
        this.#checkGeneration(generation);
        this.#warning = null;
        this.#state = "ready";
        // This is only an untrusted browser assertion, not consent or login.
    }

    // Cancellation and logout are terminal even when the server does not reply.
    cancel() {
        if (!this.#closed && !this.#pending && this.#state !== "connecting") {
            try { this.#send({ type: "Cancel" }); } catch { /* close anyway */ }
        }
        this.#finish();
    }
    logout() {
        if (!this.#closed && this.#socket.readyState === WebSocket.OPEN) {
            try { this.#send({ type: "Disconnect" }); } catch { /* close anyway */ }
        }
        this.#finish();
    }
    close() { this.#finish(); }
}
