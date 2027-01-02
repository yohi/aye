import assert from 'node:assert/strict';
import {registerHooks} from 'node:module';
import {test} from 'node:test';

// Narrow Shell/GI doubles; a CUI test cannot assert compositor behavior.
class Signals {
    next = 0;
    signals = new Map();
    connect(name, callback) {
        const id = ++this.next;
        this.signals.set(id, {name, callback});
        return id;
    }
    disconnect(id) {
        assert(this.signals.delete(id));
    }
    emit(name) {
        for (const entry of this.signals.values()) {
            if (entry.name === name)
                entry.callback();
        }
    }
}

class Actor {
    children = [];
    constructor(properties = {}) {
        Object.assign(this, properties);
    }
    add_child(child) { this.children.push(child); child.parent = this; }
    get_parent() { return this.parent; }
    show() { this.visible = true; }
    hide() { this.visible = false; }
    set_position() {}
    set_size() {}
    set_width() {}
    set_height() {}
    destroy_all_children() {
        for (const child of [...this.children])
            child.destroy();
    }
    destroy() {
        this.destroy_all_children();
        this.parent.children = this.parent.children.filter(child => child !== this);
        this.parent = null;
    }
}
class Label extends Actor {
    clutter_text = {set_ellipsize() {}};
}
class BackgroundGroup extends Actor {}

const makeMain = () => ({
    layoutManager: Object.assign(new Signals(), {
        _backgroundGroup: new BackgroundGroup(),
        primaryIndex: 0,
        getWorkAreaForMonitor: () => ({x: 0, y: 30, width: 900, height: 600}),
    }),
    overview: new Signals(),
    sessionMode: Object.assign(new Signals(), {hasWindows: true, isLocked: false}),
});
const timers = new Map();
let timerId = 0;
globalThis.fixture = {
    Main: makeMain(),
    St: {BoxLayout: Actor, Label},
    Clutter: {Orientation: {VERTICAL: 1}, ActorAlign: {END: 1, START: 2}},
    Pango: {EllipsizeMode: {END: 1}},
    Meta: {BackgroundGroup},
    Gio: {Cancellable: class {cancel() {}}, Credentials: class {get_unix_user() { return 1000; }}},
    GLib: {
        getenv: () => null,
        timeout_add: (_priority, _ms, fn) => { timers.set(++timerId, fn); return timerId; },
        timeout_add_seconds: (_priority, _s, fn) => { timers.set(++timerId, fn); return timerId; },
        Source: {remove: id => assert(timers.delete(id))},
    },
};
globalThis.global = {
    window_group: new Actor(),
    display: new Signals(),
    workspace_manager: new Signals(),
};
global.window_group.add_child(fixture.Main.layoutManager._backgroundGroup);

const gnomeModules = new Set(['St', 'Clutter', 'Pango', 'Meta', 'Gio', 'GLib']);
registerHooks({resolve(url, context, nextResolve) {
    const name = url.slice('gi://'.length);
    const code = url === 'resource:///org/gnome/shell/ui/main.js'
        ? 'export const {layoutManager,overview,sessionMode}=globalThis.fixture.Main;'
        : url === 'resource:///org/gnome/shell/extensions/extension.js'
            ? 'export class Extension {}'
            : url.startsWith('gi://') && gnomeModules.has(name)
                ? `export default globalThis.fixture.${name};`
                : null;
    return code === null ? nextResolve(url, context) :
        {shortCircuit: true, url: `data:text/javascript,${encodeURIComponent(code)}`};
}});

test('only the wallpaper group owns the panel; overview, lock and disable hide or remove it', async () => {
    const {default: Extension} = await import('../gnome/aye-desktop@yohi.github.io/extension.js');
    const main = fixture.Main;
    const extension = new Extension();
    const group = main.layoutManager._backgroundGroup;
    const emit = () => main.sessionMode.emit('updated');
    extension.enable();
    const panel = group.children[0];
    assert.equal(group.children.length, 1);
    assert.equal(panel.reactive, false);
    assert.equal(panel.can_focus, false);
    assert.equal(panel.visible, true);
    main.overview.emit('showing');
    assert.equal(panel.visible, false);
    main.sessionMode.isLocked = true;
    emit();
    main.overview.emit('hidden');
    assert.equal(panel.visible, false);
    main.sessionMode.isLocked = false;
    emit();
    assert.equal(panel.visible, true);
    extension.disable();
    assert.equal(group.children.length, 0);
    assert.equal(timers.size, 0);
    for (const obj of [main.layoutManager, main.overview, main.sessionMode, global.display, global.workspace_manager])
        assert.equal(obj.signals.size, 0);
    extension.enable();
    assert.equal(group.children.length, 1);
    extension.disable();
    assert.equal(group.children.length, 0);
});

test('a wallpaper group outside the window group cannot get a dashboard', async () => {
    const {default: Extension} = await import('../gnome/aye-desktop@yohi.github.io/extension.js');
    const group = fixture.Main.layoutManager._backgroundGroup;
    group.parent = null;
    const extension = new Extension();
    assert.throws(() => extension.enable(), /wallpaper group is unavailable/);
    assert.equal(group.children.length, 0);
    assert.equal(timers.size, 0);
    group.parent = global.window_group;
});

test('a stalled read is cancelled at the deadline and its connection is closed', async () => {
    const {readSnapshot} = await import('../gnome/aye-desktop@yohi.github.io/connection.js');
    const runtime = '/run/user/1000';
    const originalGetenv = fixture.GLib.getenv;
    let closed = false;
    let enteredRead;
    const reading = new Promise(resolve => { enteredRead = resolve; });
    const cancellable = {cancel() { this.onCancel(); }};
    const stream = {
        read_bytes_async(_count, _priority, signal, callback) {
            signal.onCancel = () => callback(this, new Error('cancelled'));
            enteredRead();
        },
        read_bytes_finish(error) { throw error; },
    };
    const connection = {
        get_socket: () => ({get_credentials: () => ({get_unix_user: () => 1000})}),
        get_input_stream: () => stream,
        close_async(_priority, _signal, callback) { closed = true; callback(this); },
        close_finish() {},
    };
    fixture.GLib.getenv = () => runtime;
    fixture.mountInfo = '24 1 0:20 / / rw,relatime - ext4 /dev/test rw\n';
    fixture.GLib.build_filenamev = parts => parts.join('/');
    fixture.Gio.FileQueryInfoFlags = {NOFOLLOW_SYMLINKS: 1};
    fixture.Gio.File = {new_for_path: path => ({
        load_contents_async(_signal, callback) {
            callback(this, {});
        },
        load_contents_finish() {
            return [new TextEncoder().encode(fixture.mountInfo), null];
        },
        query_info_async(_attrs, flags, _priority, _signal, callback) {
            assert.equal(flags, 1);
            callback(this, {
                has_attribute: () => true,
                get_attribute_uint32: key => key === 'unix::uid' ? 1000 :
                    path === runtime ? 0o040700 : 0o140600,
            });
        },
        query_info_finish: result => result,
    })};
    fixture.Gio.UnixSocketAddress = class {};
    fixture.Gio.SocketClient = class {
        connect_async(_address, _signal, callback) { callback(this); }
        connect_finish() { return connection; }
    };
    try {
        const pending = readSnapshot(cancellable);
        await reading;
        assert.equal(timers.size, 1);
        const [[id, expire]] = timers;
        timers.delete(id);
        expire();
        await assert.rejects(pending, /cancelled/);
        assert.equal(closed, true);
        assert.equal(timers.size, 0);
    } finally {
        fixture.GLib.getenv = originalGetenv;
        delete fixture.mountInfo;
    }
});

test('unverified and remote runtime mounts are rejected before runtime or socket attributes and connect', async () => {
    const {readSnapshot} = await import('../gnome/aye-desktop@yohi.github.io/connection.js');
    const originalGetenv = fixture.GLib.getenv;
    const originalFile = fixture.Gio.File;
    const originalSocketClient = fixture.Gio.SocketClient;
    const originalTimeoutAdd = fixture.GLib.timeout_add;
    const originalSource = fixture.GLib.Source;
    const runtime = '/run/user/1000';
    fixture.GLib.getenv = () => runtime;
    let attrQueries = 0;
    let connections = 0;
    fixture.Gio.File = {new_for_path: path => ({
        load_contents_async(_signal, callback) {
            callback(this, {});
        },
        load_contents_finish() {
            return [new TextEncoder().encode(fixture.mountInfo), null];
        },
        query_info_async(_attrs, _flags, _priority, _signal, callback) {
            attrQueries++;
            callback(this, {});
        },
        query_info_finish() {
            return {
                has_attribute: () => true,
                get_attribute_uint32: key => key === 'unix::uid' ? 1000 :
                    path === runtime ? 0o040700 : 0o140600,
            };
        },
    })};
    fixture.Gio.SocketClient = class {
        connect_async(_address, _signal, callback) { connections++; callback(this, {}); }
        connect_finish() { throw new Error('mock connection rejected'); }
    };
    fixture.GLib.timeout_add = () => 1;
    fixture.GLib.Source = {remove() {}};
    const mountInfo = fsType => `24 1 0:20 / /run/user/1000 rw,nosuid - ${fsType} runtime rw\n`;
    try {
        for (const mountInfoText of [
            '',
            'not mountinfo\n',
            mountInfo('nfs4'),
            mountInfo('fuse.unknown'),
            `${mountInfo('tmpfs')}25 24 0:30 / /run rw - nfs4 server:/runtime rw\n`,
        ]) {
            fixture.mountInfo = mountInfoText;
            attrQueries = 0;
            connections = 0;
            await assert.rejects(readSnapshot({cancel() {}}));
            assert.equal(attrQueries, 0);
            assert.equal(connections, 0);
        }
    } finally {
        fixture.GLib.getenv = originalGetenv;
        fixture.Gio.File = originalFile;
        fixture.Gio.SocketClient = originalSocketClient;
        fixture.GLib.timeout_add = originalTimeoutAdd;
        fixture.GLib.Source = originalSource;
        delete fixture.mountInfo;
    }
});
