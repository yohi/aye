import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import {decodeFrame, MAX_FRAME} from './snapshot.js';

const ATTRS = 'unix::uid,unix::mode';
const SOCKET = 'aye-gnome.sock';
const DEADLINE_MS = 1200;
const LOCAL_FILESYSTEMS = new Set([
    'ext2', 'ext3', 'ext4', 'xfs', 'btrfs', 'zfs', 'f2fs', 'vfat', 'exfat',
    'ntfs', 'ntfs3', 'tmpfs',
]);

function mountPath(field) {
    if (/\\(?!040|011|012|134)/.test(field))
        return null;
    return field.replace(/\\([0-7]{3})/g, (_escape, digits) =>
        String.fromCharCode(Number.parseInt(digits, 8)));
}

function localRuntimePath(runtime, contents) {
    const mountInfo = new TextDecoder().decode(contents);
    const normalizedRuntime = `/${runtime.split('/').filter(part => part && part !== '.').join('/')}`;
    let matched = false;
    for (const line of mountInfo.split('\n')) {
        if (!line)
            continue;
        const fields = line.split(' ');
        const separator = fields.indexOf('-', 6);
        if (separator < 0 || fields.length <= separator + 1 || !fields[4])
            return false;
        const mount = mountPath(fields[4]);
        if (mount === null)
            return false;
        const contains = mount === '/' || normalizedRuntime === mount ||
            normalizedRuntime.startsWith(`${mount}/`);
        if (!contains)
            continue;
        matched = true;
        if (!LOCAL_FILESYSTEMS.has(fields[separator + 1]))
            return false;
    }
    return matched;
}

function readMountInfo(cancellable) {
    const file = Gio.File.new_for_path('/proc/self/mountinfo');
    return new Promise((resolve, reject) => {
        file.load_contents_async(cancellable, (source, result) => {
            try {
                resolve(source.load_contents_finish(result)[0]);
            } catch (error) {
                reject(error);
            }
        });
    });
}

function query(path, cancellable) {
    const file = Gio.File.new_for_path(path);
    return new Promise((resolve, reject) => {
        file.query_info_async(ATTRS, Gio.FileQueryInfoFlags.NOFOLLOW_SYMLINKS,
            GLib.PRIORITY_DEFAULT, cancellable, (source, result) => {
                try {
                    resolve(source.query_info_finish(result));
                } catch (error) {
                    reject(error);
                }
            });
    });
}

function connect(path, cancellable) {
    const address = new Gio.UnixSocketAddress({path});
    const client = new Gio.SocketClient({enable_proxy: false, timeout: 1});
    return new Promise((resolve, reject) => {
        client.connect_async(address, cancellable, (source, result) => {
            try {
                resolve(source.connect_finish(result));
            } catch (error) {
                reject(error);
            }
        });
    });
}

function read(input, count, cancellable) {
    return new Promise((resolve, reject) => {
        input.read_bytes_async(count, GLib.PRIORITY_DEFAULT, cancellable, (source, result) => {
            try {
                resolve(source.read_bytes_finish(result).get_data());
            } catch (error) {
                reject(error);
            }
        });
    });
}

function check(info, uid, mode) {
    return info.has_attribute('unix::uid') &&
        info.get_attribute_uint32('unix::uid') === uid &&
        info.get_attribute_uint32('unix::mode') === mode;
}

export async function readSnapshot(cancellable) {
    const runtime = GLib.getenv('XDG_RUNTIME_DIR');
    if (!runtime?.startsWith('/') || runtime.split('/').includes('..'))
        throw new Error('Missing desktop runtime directory');
    const path = GLib.build_filenamev([runtime, SOCKET]);
    if (new TextEncoder().encode(path).length >= 108)
        throw new Error('Desktop socket name is too long');
    const uid = new Gio.Credentials().get_unix_user();
    let deadline = GLib.timeout_add(GLib.PRIORITY_DEFAULT, DEADLINE_MS, () => {
        deadline = 0;
        cancellable.cancel();
        return GLib.SOURCE_REMOVE;
    });
    let connection;
    try {
        if (!localRuntimePath(runtime, await readMountInfo(cancellable)))
            throw new Error('Unsafe desktop runtime directory');
        if (!check(await query(runtime, cancellable), uid, 0o040700) ||
            !check(await query(path, cancellable), uid, 0o140600))
            throw new Error('Unsafe desktop socket');
        connection = await connect(path, cancellable);
        if (connection.get_socket().get_credentials().get_unix_user() !== uid)
            throw new Error('Wrong desktop socket owner');
        const input = connection.get_input_stream();
        const bytes = new Uint8Array(MAX_FRAME + 1);
        let offset = 0;
        while (offset <= MAX_FRAME) {
            const chunk = await read(input, Math.min(8192, bytes.length - offset), cancellable);
            if (chunk.length === 0)
                return decodeFrame(bytes.subarray(0, offset), Math.floor(GLib.get_monotonic_time() / 1000));
            bytes.set(chunk, offset);
            offset += chunk.length;
        }
        throw new Error('Desktop snapshot exceeds its size limit');
    } finally {
        if (deadline)
            GLib.Source.remove(deadline);
        connection?.close_async(GLib.PRIORITY_DEFAULT, null, (source, result) => {
            try {
                source.close_finish(result);
            } catch {
                // Nothing in Shell depends on an already-closed peer.
            }
        });
    }
}
