import { strict as assert } from "node:assert";
import {
  resolveViewerauthBase,
  signInUrl,
  normalizeSession,
  errorText,
  gridNames,
} from "./account-lib.mjs";

const page = "https://viewer.example/asdf/index.html";

// The account service base.
assert.equal(resolveViewerauthBase("", "", page), "https://viewer.example/viewerauth/");
assert.equal(resolveViewerauthBase("https://api.example/viewerauth", "", page), "https://api.example/viewerauth/");
assert.equal(
  resolveViewerauthBase("https://api.example/viewerauth/", "?viewerauth=https%3A%2F%2Fauth.example%2Fviewerauth", page),
  "https://api.example/viewerauth/"
);
assert.equal(resolveViewerauthBase("javascript:alert(1)", "", page), "https://viewer.example/viewerauth/");
assert.equal(resolveViewerauthBase("/custom/", "", page), "https://viewer.example/custom/");
assert.equal(resolveViewerauthBase("", "?viewerauth=%2Frel%2F", page), "https://viewer.example/viewerauth/");
assert.equal(resolveViewerauthBase("http://api.example/viewerauth/", "", page), "https://viewer.example/viewerauth/");
assert.equal(resolveViewerauthBase("https://user:pass@api.example/", "", page), "https://viewer.example/viewerauth/");

// The account page URL carries the page to return to.
const signIn = signInUrl("https://api.example/viewerauth/", page);
assert.equal(signIn, "https://api.example/viewerauth/?return=https%3A%2F%2Fviewer.example%2Fasdf%2Findex.html");
assert.equal(new URL(signIn).searchParams.get("return"), page);

// A valid session payload is reduced to what the page displays.
assert.deepEqual(
  normalizeSession({
    user: { username: "alice", display_name: "Alice A." },
    csrf: "abc",
    data: { grids: [{ name: "Home", uri: "https://grid.example/" }, { name: "", uri: "x" }, null] },
  }),
  {
    username: "alice",
    displayName: "Alice A.",
    csrf: "abc",
    grids: [{ name: "Home", uri: "https://grid.example/" }],
  }
);
assert.deepEqual(
  normalizeSession({ user: { username: "bob" } }),
  { username: "bob", displayName: "bob", csrf: "", grids: [] }
);
assert.throws(() => normalizeSession(null), /invalid_session/);
assert.throws(() => normalizeSession({}), /invalid_session/);
assert.throws(() => normalizeSession({ user: { username: "" } }), /invalid_session/);

// Errors become short sentences, never internal codes.
assert.equal(errorText("invalid_credentials"), "Wrong account name or password.");
assert.equal(errorText("something_else"), "Something went wrong. Try again.");
assert.equal(errorText(undefined), "Something went wrong. Try again.");

assert.deepEqual(gridNames({ grids: [{ name: "Home" }, { name: "Office" }] }), ["Home", "Office"]);
assert.deepEqual(gridNames(null), []);

console.log("account: page helpers passed");
