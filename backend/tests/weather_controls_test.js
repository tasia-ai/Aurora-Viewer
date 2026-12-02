'use strict';
// Run with node backend/tests/weather_controls_test.js <php executable>.
// Exercise the real inline editor with a minimal DOM, without network or a grid.
const fs = require('fs');
const path = require('path');
const vm = require('vm');
const child = require('child_process');
const root = path.resolve(__dirname, '../..');
const html = fs.readFileSync(path.join(root, 'backend/public/viewer/weather/admin.html'), 'utf8');
const script = html.match(/<script>([\s\S]*?)<\/script>/)[1];
new vm.Script(script); // Also checks all of the panel's inline JavaScript.
const store = path.join(root, 'backend/private/weather/store.php').replace(/\\/g, '/');
const php = process.argv[2] || 'php';
const settings = JSON.parse(child.execFileSync(php, ['-r',
  `require '${store.replace(/'/g, "\\'")}'; echo json_encode(tasia_weather_default_settings());`
], {encoding: 'utf8'}));
class Element {
  constructor(tag) { this.tag = tag; this.children = []; this.events = {}; this.value = ''; }
  append(...children) { this.children.push(...children); }
  replaceChildren(...children) { this.children = children; }
  addEventListener(name, fn) { this.events[name] = fn; }
}
const elements = {weatherControls: new Element('div'), profileSettings: new Element('textarea')};
const errors = [];
const context = {
  $: id => elements[id],
  node: (tag, text) => { const e = new Element(tag); e.textContent = text; return e; },
  note: message => errors.push(message),
};
vm.createContext(context);
const start = script.indexOf('  const weatherFields = [');
const end = script.indexOf('  function showProfile()', start);
if (start < 0 || end < 0) throw new Error('editor not found');
vm.runInContext(script.slice(start, end), context);
elements.profileSettings.value = JSON.stringify(settings);
context.renderWeatherControls(settings);
const fields = vm.runInContext('weatherFields.flatMap(([, fields]) => fields.map(([key]) => key))', context);
const assert = (condition, message) => { if (!condition) throw new Error(message); };
vm.runInContext(script.slice(script.indexOf('  function idOk('), script.indexOf('  async function api(')), context);
vm.runInContext(script.slice(script.indexOf('  function normalizeKey('), script.indexOf('  function profileDocument(')), context);
const uuid = 'abcdefab-1234-5678-90ab-abcdefabcdef';
assert(context.parcelOk(' ' + uuid.toUpperCase() + ' '), 'parcel UUID accepted');
assert(context.normalizeKey('parcel', ' ' + uuid.toUpperCase() + ' ') === uuid, 'parcel UUID normalized');
assert(context.normalizeKey('parcel', uuid + ':0007') === uuid + ':7', 'legacy parcel normalized');
assert(!context.parcelOk('00000000-0000-0000-0000-000000000000'), 'nil parcel UUID rejected');
assert(!context.parcelOk('not-a-uuid'), 'invalid parcel UUID rejected');
assert(JSON.stringify([...fields].sort()) === JSON.stringify(Object.keys(settings).sort()), 'all schema fields have exactly one control');
function control(id) {
  for (const card of elements.weatherControls.children) {
    for (const row of card.children.slice(1)) {
      if (row.children[1].id === 'weather-' + id) return row.children[1];
    }
  }
  throw new Error('missing control ' + id);
}
assert(control('amount').step === 'any', 'sliders accept fractional values');
control('amount').value = '0.25';
control('amount').events.change();
let draft = JSON.parse(elements.profileSettings.value);
assert(draft.amount === 0.25 && draft.fog_colour[0] === settings.fog_colour[0], 'editing retains unrelated precision');
control('wind_min').value = '0.8';
control('wind_min').events.change();
draft = JSON.parse(elements.profileSettings.value);
assert(draft.wind_max === 0.8, 'lulls move gusts up');
control('fog_colour').value = '0.1, 0.2, 0.3';
control('fog_colour').events.change();
draft = JSON.parse(elements.profileSettings.value);
assert(draft.fog_colour.join(',') === '0.1,0.2,0.3', 'color triplet updates');
const before = elements.profileSettings.value;
control('fog_colour').value = '1, nope, 0';
control('fog_colour').events.change();
assert(elements.profileSettings.value === before && errors.length === 1, 'invalid color preserves draft');
console.log('weather controls: syntax, schema coverage and draft checks passed');
