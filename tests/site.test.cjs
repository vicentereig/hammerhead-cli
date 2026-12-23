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
