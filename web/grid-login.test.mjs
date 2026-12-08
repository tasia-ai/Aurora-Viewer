import { test } from "node:test";
import assert from "node:assert/strict";
import { gridUri, httpConsentApplies, installGridLogin } from "./grid-login.mjs";

test("grid URIs accept HTTP and HTTPS without embedded credentials", () => {
  assert.equal(gridUri(" http://grid.example:8002/ "), "http://grid.example:8002/");
  assert.equal(gridUri("https://grid.example/login"), "https://grid.example/login");
  for (const value of ["", "/relative", "ftp://grid.example", "http://user:pass@grid.example", "https://grid.example/#x"]) {
    assert.equal(gridUri(value), null);
  }
});

test("editing or selecting a grid revokes the transient HTTP acknowledgement", () => {
  const element = () => ({
    value: "", checked: false, hidden: false, textContent: "", listeners: {},
    addEventListener(type, fn) { this.listeners[type] = fn; },
    append() {},
    fire(type) { this.listeners[type](); },
  });
  const fields = Object.fromEntries(["#grid-saved", "#grid-uri", "#grid-http-consent",
    "#grid-http-warning", "#grid-uri-status"].map((id) => [id, element()]));
  const root = element();
  root.querySelector = (id) => fields[id];
  installGridLogin(root, []);
  const uri = fields["#grid-uri"];
  const consent = fields["#grid-http-consent"];
  uri.value = "http://grid.example/login";
  uri.fire("input");
  assert.equal(fields["#grid-http-warning"].hidden, false);
  consent.checked = true;
  consent.fire("change");
  assert.equal(consent.checked, true);
  uri.value = "http://other.example/login";
  uri.fire("input");
  assert.equal(consent.checked, false);
  fields["#grid-saved"].value = "https://grid.example/login";
  fields["#grid-saved"].fire("change");
  assert.equal(fields["#grid-http-warning"].hidden, true);
  assert.equal(consent.checked, false);
  let prevented = false;
  root.listeners.submit({ preventDefault() { prevented = true; } });
  assert.equal(prevented, true);
});

test("HTTP acknowledgement is scoped to the complete grid URI", () => {
  assert.equal(httpConsentApplies("http://grid.example/a", "http://grid.example/a"), true);
  assert.equal(httpConsentApplies("http://grid.example/b", "http://grid.example/a"), false);
  assert.equal(httpConsentApplies("https://grid.example/a", "https://grid.example/a"), false);
  assert.equal(httpConsentApplies("not a URI", null), false);
});
