import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Meta from 'gi://Meta';
import Pango from 'gi://Pango';
import St from 'gi://St';
import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';

import {readSnapshot} from './connection.js';
import {panelGeometry, Poller} from './snapshot.js';

const PANEL_HEIGHT = 720;
const DEFAULT_WIDTH = 328;

function label(text, style = '') {
    const actor = new St.Label({text, style_class: style, reactive: false, can_focus: false});
    actor.clutter_text.set_ellipsize(Pango.EllipsizeMode.END);
    return actor;
}

function pair(left, right, style = '') {
    const row = new St.BoxLayout({style_class: 'aye-row', reactive: false});
    const leftActor = label(left, style);
    leftActor.x_expand = true;
    row.add_child(leftActor);
    row.add_child(label(right, 'aye-value'));
    return row;
}

function graph(samples) {
    const peak = Math.max(1, ...samples);
    return samples.map(sample => sample === null ? '·' : '▁▂▃▄▅▆▇█'[Math.round(sample / peak * 7)])
        .join('');
}

export default class AyeDesktop extends Extension {
    #panel = null;
    #group = null;
    #poller = null;
    #timer = 0;
    #signals = [];
    #overview = false;
    #frame = null;
    #status = 'UNAVAILABLE';
    #drawn = '';

    enable() {
        if (this.#panel)
            return;
        // Checked against Shell/Mutter 50.1. Do not fall back to a top-level
        // Shell actor: Mutter restacks other children of the window group.
        const group = Main.layoutManager._backgroundGroup;
        if (!(group instanceof Meta.BackgroundGroup) || group.get_parent() !== global.window_group)
            throw new Error('Aye Desktop: the GNOME wallpaper group is unavailable');
        try {
            this.#group = group;
            this.#overview = Main.overview.visible;
            this.#panel = new St.BoxLayout({
                orientation: Clutter.Orientation.VERTICAL,
                style_class: 'aye-gnome-panel',
                reactive: false,
                can_focus: false,
                clip_to_allocation: true,
                visible: false,
            });
            group.add_child(this.#panel);
            this.#poller = new Poller(readSnapshot, (frame, status) => {
                this.#frame = frame;
                this.#status = status;
                this.#render();
            }, () => new Gio.Cancellable());
            this.#connect(Main.sessionMode, 'updated', () => this.#sync());
            this.#connect(Main.overview, 'showing', () => {
                this.#overview = true;
                this.#sync();
            });
            this.#connect(Main.overview, 'hidden', () => {
                this.#overview = false;
                this.#sync();
            });
            this.#connect(Main.layoutManager, 'monitors-changed', () => this.#sync());
            this.#connect(global.display, 'workareas-changed', () => this.#sync());
            this.#connect(global.workspace_manager, 'active-workspace-changed', () => this.#sync());
            this.#timer = GLib.timeout_add_seconds(GLib.PRIORITY_DEFAULT, 2, () => {
                this.#sync();
                return GLib.SOURCE_CONTINUE;
            });
            this.#sync();
        } catch (error) {
            this.disable();
            throw error;
        }
    }

    disable() {
        if (this.#timer)
            GLib.Source.remove(this.#timer);
        this.#timer = 0;
        for (const [origin, id] of this.#signals)
            origin.disconnect(id);
        this.#signals = [];
        this.#poller?.stop();
        this.#poller = null;
        this.#panel?.destroy();
        this.#panel = null;
        this.#group = null;
        this.#reset();
    }

    #connect(origin, name, callback) {
        this.#signals.push([origin, origin.connect(name, callback)]);
    }

    #reset() {
        this.#frame = null;
        this.#status = 'UNAVAILABLE';
        this.#drawn = '';
    }

    #workArea() {
        const {sessionMode, layoutManager} = Main;
        if (!sessionMode.hasWindows || sessionMode.isLocked || sessionMode.isGreeter ||
            this.#overview || this.#group.get_parent() !== global.window_group ||
            this.#panel.get_parent() !== this.#group || layoutManager.primaryIndex < 0)
            return null;
        return layoutManager.getWorkAreaForMonitor(layoutManager.primaryIndex);
    }

    #sync() {
        if (this.#render()) {
            const poller = this.#poller;
            poller.tick().catch(error => {
                if (this.#poller === poller) {
                    this.disable();
                    logError(error, 'Aye Desktop rendering failed');
                }
            });
        }
    }

    #render() {
        const geometry = panelGeometry(this.#workArea(), this.#frame?.width ?? DEFAULT_WIDTH);
        if (!geometry) {
            this.#panel.hide();
            this.#poller.stop();
            this.#panel.destroy_all_children();
            this.#reset();
            return false;
        }
        const {x, y, width, height} = geometry;
        const f = this.#frame;
        const state = JSON.stringify([geometry, this.#status, this.#poller.paused, f?.alert_counts, f?.alert, f?.sections]);
        if (this.#drawn !== state) {
            this.#panel.set_position(x, y);
            this.#panel.set_width(width);
            this.#panel.destroy_all_children();
            this.#fill(width, Math.min(height, PANEL_HEIGHT));
            this.#drawn = state;
        }
        this.#panel.show();
        return true;
    }

    #fill(width, height) {
        let used = 24; // matches the vertical padding in stylesheet.css
        let omitted = false;
        const add = (actor, pixels) => {
            actor.set_height(pixels);
            this.#panel.add_child(actor);
            used += pixels;
        };
        add(pair('Aye', this.#status, 'aye-title'), 28);
        if (!this.#frame) {
            const hint = this.#status === 'STALE' ? 'Waiting for a fresh snapshot' :
                'Start aye desktop --backend gnome';
            add(label(this.#poller.paused ? 'Retry by opening and closing Overview' : hint, 'aye-muted'), 22);
            this.#panel.set_height(used);
            return;
        }
        add(label(this.#frame.alert_counts, 'aye-heading'), 21);
        if (this.#frame.alert) {
            const [severity, summary] = this.#frame.alert;
            add(label(summary, severity === 'CRIT' ? 'aye-critical' : 'aye-warning'), 21);
        }
        for (const section of this.#frame.sections) {
            if (used + 58 > height) {
                omitted = true;
                break;
            }
            add(label(section.title, 'aye-heading'), 23);
            for (const row of section.rows) {
                const hasGraph = row.history.some(sample => sample !== null);
                const pixels = 18 + (row.detail || hasGraph ? 16 : 0) + (row.meter !== null ? 4 : 0);
                if (used + pixels + 20 > height) {
                    omitted = true;
                    break;
                }
                if (row.detail) {
                    add(label(row.label), 18);
                    add(label(row.value, 'aye-muted'), 16);
                } else {
                    add(pair(row.label, row.value, 'aye-muted'), 18);
                }
                if (row.meter !== null) {
                    const track = new St.BoxLayout({style_class: 'aye-track', reactive: false});
                    const fill = new St.BoxLayout({style_class: 'aye-meter', reactive: false});
                    fill.set_width(Math.max(0, width - 28) * Math.min(100, Math.max(0, row.meter)) / 100);
                    track.add_child(fill);
                    add(track, 4);
                }
                if (hasGraph)
                    add(label(graph(row.history), 'aye-sparkline'), 16);
            }
            if (omitted)
                break;
        }
        if (omitted && used + 20 <= height)
            add(label('More in aye tui', 'aye-muted'), 20);
        this.#panel.set_height(Math.min(used, height));
    }
}
