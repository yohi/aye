import assert from 'node:assert/strict';
import {test} from 'node:test';
import {decodeFrame, panelGeometry, Poller} from '../gnome/aye-desktop@yohi.github.io/snapshot.js';

const row = {label: 'CPU', value: '0.0%', detail: false, meter: 0, history: []};
const frame = {
    version: 1, width: 328, generated_monotonic_ms: 9000, freshness: 'LIVE',
    alert_counts: '0 CRIT · 0 WARN', alert: null,
    sections: [{title: 'SYSTEM', rows: [row]}],
};
const bytes = value => new TextEncoder().encode(JSON.stringify(value));

test('frames preserve observed zero and stale wording', () => {
    assert.deepEqual(decodeFrame(bytes(frame), 10000), frame);
    const stale = {...frame, freshness: 'STALE',
        sections: [{title: 'SYSTEM', rows: [{...row, value: 'Stale', meter: null}]}]};
    assert.deepEqual(decodeFrame(bytes(stale), 10000), stale);
});

test('invalid, oversized, future and expired frames cannot be rendered', () => {
    for (const value of [
        {...frame, version: 2}, {...frame, width: 100000}, {...frame, alert: ['INFO', 'x']},
        {...frame, sections: [{title: 'SYSTEM', rows: [{...row, meter: '0'}]}]},
    ])
        assert.throws(() => decodeFrame(bytes(value), 10000));
    assert.throws(() => decodeFrame(bytes(frame), 8999), /Stale/);
    assert.throws(() => decodeFrame(bytes(frame), 15001), /Stale/);
    assert.throws(() => decodeFrame(new Uint8Array(32769), 10000));
});

test('a small monitor or one with a negative origin keeps the panel within its work area', () => {
    assert.deepEqual(panelGeometry({x: -1024, y: 24, width: 1024, height: 500}, 328),
        {x: -342, y: 38, width: 328, height: 472});
    assert.deepEqual(panelGeometry({x: 0, y: 0, width: 250, height: 290}, 420),
        {x: 14, y: 14, width: 222, height: 262});
    assert.equal(panelGeometry(null, 328), null);
});

test('stop cancels the only in-flight read, and late results do not update a restarted panel', async () => {
    const calls = [];
    const updates = [];
    const poller = new Poller(signal => new Promise(resolve => calls.push({signal, resolve})),
        (value, status) => updates.push([value, status]), () => ({cancelled: false, cancel() { this.cancelled = true; }}));
    const first = poller.tick();
    await poller.tick();
    assert.equal(calls.length, 1);
    poller.stop();
    assert.equal(calls[0].signal.cancelled, true);
    const second = poller.tick();
    calls[0].resolve(frame);
    await first;
    assert.deepEqual(updates, []);
    calls[1].resolve(frame);
    await second;
    assert.deepEqual(updates, [[frame, 'LIVE']]);
});

test('no backend is unavailable; losing a working backend hides old values as stale', async () => {
    const updates = [];
    const sequence = [null, frame, null];
    const poller = new Poller(async () => {
        const next = sequence.shift();
        if (!next)
            throw new Error('unavailable');
        return next;
    }, (value, status) => updates.push([value, status]), () => ({cancel() {}}));
    for (let i = 0; i < 3; i++)
        await poller.tick();
    assert.deepEqual(updates, [[null, 'UNAVAILABLE'], [frame, 'LIVE'], [null, 'STALE']]);
});

test('consecutive failures eventually stop connection attempts until the panel is shown again', async () => {
    let attempts = 0;
    const poller = new Poller(async () => {
        attempts++;
        throw new Error('unavailable');
    }, () => {}, () => ({cancel() {}}));
    for (let i = 0; i < 100; i++)
        await poller.tick();
    assert.equal(attempts, 6);
    poller.stop();
    await poller.tick();
    assert.equal(attempts, 7);
});
