const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');
const path = require('node:path');
const dir = path.join(__dirname, '../website');
const read = file => fs.readFileSync(path.join(dir, file), 'utf8');

test('links and social cards resolve inside the static site', () => {
  const html = read('index.html');
  for (const [, url] of html.matchAll(/(?:src|href|content)="([^"]+)"/g)) {
    if (url.startsWith('#')) assert.ok(html.includes('id="' + url.slice(1) + '"'), url);
    if (/^[\w./-]+\.(js|png|svg|woff2|css)$/.test(url)) assert.ok(fs.existsSync(path.join(dir, url)), url);
  }
  for (const [file, width, height] of [['social.png',1280,640], ['ride-card.png',1200,630]]) {
    assert.ok(html.includes('https://oss.vicente.services/hammerhead-cli/' + file));
    const data = fs.readFileSync(path.join(dir, file));
    assert.equal(data.readUInt32BE(16), width);
    assert.equal(data.readUInt32BE(20), height);
  }
});

test('each ride uses map pixels, elevation, distance and ascent only', () => {
  const rides = vm.runInNewContext(read('rides.js') + '\nrides');
  assert.equal(rides.length, 2);
  for (const ride of rides) {
    assert.deepEqual(Object.keys(ride).sort(), ['map','north','peak','points']);
    assert.ok(fs.existsSync(path.join(dir, ride.map)));
    assert.equal(ride.points[ride.peak][2],Math.max(...ride.points.map(p=>p[2])));
    let distance = -1, ascent = 0, last = ride.points[0][2];
    for (const point of ride.points) {
      assert.equal(point.length, 5);
      const [x,y,alt,km,gain] = point;
      assert.ok(Number.isInteger(x) && x >= 0 && x <= 1200);
      assert.ok(Number.isInteger(y) && y >= 0 && y <= 520);
      assert.ok(Number.isInteger(alt) && alt > 0 && alt < 3000);
      assert.ok(km > distance && km <= 150);
      ascent += Math.max(0,alt-last);
      assert.equal(gain,ascent);
      last = alt;
      distance = km;
    }
  }
});

test('install path uses Homebrew for macOS with Cargo Git fallback and working copy control', async () => {
  const html = read('index.html');
  const readme = fs.readFileSync(path.join(__dirname, '../README.md'), 'utf8');
  const brewInstall = 'brew install vicentereig/tap/hammerhead';
  const brewUpgrade = 'brew upgrade vicentereig/tap/hammerhead';
  const versionCheck = 'hammerhead --version';
  const cargoGit = 'cargo install --git https://github.com/vicentereig/hammerhead-cli --locked';
  const releasesUrl = 'https://github.com/vicentereig/hammerhead-cli/releases';

  const commands = [...html.matchAll(/<div class="command"><code>([^<]+)<\/code><\/div>/g)].map(m => m[1]);
  assert.equal(commands[0], brewInstall);

  for (const [name, content] of [['website/index.html', html], ['README.md', readme]]) {
    assert.ok(content.includes(brewInstall), `${name} missing brew install`);
    assert.ok(content.includes(brewUpgrade), `${name} missing brew upgrade`);
    assert.ok(content.includes(versionCheck), `${name} missing version check`);
    assert.ok(content.includes(cargoGit), `${name} missing cargo git install`);
    assert.ok(content.includes(releasesUrl), `${name} missing releases link`);
    assert.match(content, /macOS \(Intel and Apple Silicon\)/, `${name} missing macOS arch note`);
  }

  const elements = new Map();
  const makeEl = () => ({
    attrs: {},
    style: { setProperty() {} },
    classList: {},
    innerHTML: '',
    textContent: '',
    hidden: false,
    children: [],
    setAttribute(k, v) { this.attrs[k] = String(v); },
    getAttribute(k) { return this.attrs[k]; },
    addEventListener() {},
    append(child) { this.children.push(child); },
    getBoundingClientRect() { return { left: 0, top: 0, width: 1200, height: 520 }; },
  });
  const srEl = makeEl();
  const commandBoxes = commands.map(text => {
    const code = makeEl();
    code.textContent = text;
    const box = makeEl();
    box.querySelector = sel => sel === 'code' ? code : null;
    return box;
  });
  const tabEls = [makeEl(), makeEl()];
  const copied = [];
  const context = {
    rides: vm.runInNewContext(read('rides.js') + '\nrides'),
    document: {
      getElementById(id) {
        if (!elements.has(id)) elements.set(id, makeEl());
        return elements.get(id);
      },
      querySelector(sel) { return sel === '.sr' ? srEl : null; },
      querySelectorAll(sel) {
        if (sel === '.switch button') return tabEls;
        if (sel === '.command') return commandBoxes;
        return [];
      },
      createElement() { return makeEl(); },
    },
    navigator: {
      clipboard: { async writeText(text) { copied.push(text); } },
    },
    window: { getSelection() { return { selectAllChildren() {} }; } },
    setTimeout: () => 0,
  };
  vm.runInNewContext(read('demo.js'), context);

  for (const [index, command] of commands.entries()) {
    if (command !== brewInstall && command !== cargoGit) continue;
    const [copyButton] = commandBoxes[index].children;
    assert.equal(copyButton.getAttribute('aria-label'), 'Copy ' + command);
    await copyButton.onclick();
    assert.equal(copied.pop(), command);
    assert.equal(srEl.textContent, 'Copied ' + command);
  }
  assert.ok(commands.includes(cargoGit));
});

test('header, footer and favicon share the Hammerhead CLI logo', () => {
  const html = read('index.html');
  for (const tag of ['header', 'footer']) {
    const section = html.split('<' + tag + '>')[1].split('</' + tag + '>')[0];
    assert.match(section, /<img [^>]*src="logo\.svg"[^>]*alt=""/);
  }
  assert.match(html, /<link rel="icon" [^>]*href="logo\.svg"/);
  assert.match(read('logo.svg'), /<svg [^>]*aria-label="hammerhead-cli"/);
});
