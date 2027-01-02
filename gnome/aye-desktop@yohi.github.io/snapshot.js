export const MAX_FRAME = 32 * 1024;
const MAX_AGE_MS = 6000;
const MAX_FAILURES = 6;
const INVALID = 'Invalid desktop snapshot';
const states = new Set(['LIVE', 'STARTING', 'LIMITED', 'STALE']);
const forbiddenText = /[\u0000-\u001f\u007f-\u009f\u2028-\u202e\u2066-\u2069]/u;
const validText = (s, limit = 400) =>
    typeof s === 'string' && s.length <= limit && !forbiddenText.test(s);

export class StaleFrame extends Error {}

export function decodeFrame(bytes, nowMonotonicMs) {
    if (bytes.length === 0 || bytes.length > MAX_FRAME)
        throw new Error(INVALID);
    const frame = JSON.parse(new TextDecoder('utf-8', {fatal: true}).decode(bytes));
    if (!frame || frame.version !== 1 || !Number.isInteger(frame.width) ||
        frame.width < 240 || frame.width > 420 || !states.has(frame.freshness) ||
        !Number.isSafeInteger(frame.generated_monotonic_ms) || frame.generated_monotonic_ms < 0 ||
        !validText(frame.alert_counts) || !validAlert(frame.alert) ||
        !Array.isArray(frame.sections) || frame.sections.length > 5 ||
        !frame.sections.every(validSection))
        throw new Error(INVALID);
    const age = nowMonotonicMs - frame.generated_monotonic_ms;
    if (age < 0 || age > MAX_AGE_MS)
        throw new StaleFrame('Stale desktop snapshot');
    return frame;
}

function validAlert(alert) {
    return alert === null || (Array.isArray(alert) && alert.length === 2 &&
        ['WARN', 'CRIT'].includes(alert[0]) && validText(alert[1]));
}

function validSection(section) {
    return section && validText(section.title, 40) &&
        Array.isArray(section.rows) && section.rows.length <= 12 &&
        section.rows.every(row => row && validText(row.label) && validText(row.value) &&
            typeof row.detail === 'boolean' &&
            (row.meter === null || Number.isFinite(row.meter)) &&
            Array.isArray(row.history) && row.history.length <= 12 &&
            row.history.every(sample => sample === null || (Number.isFinite(sample) && sample >= 0)));
}

export function panelGeometry(area, preferredWidth) {
    const margin = 14;
    if (!area || area.width < 148 || area.height < 108)
        return null;
    const width = Math.min(preferredWidth, area.width - 2 * margin);
    return {x: area.x + area.width - width - margin, y: area.y + margin,
        width, height: area.height - 2 * margin};
}

export class Poller {
    #request = null;
    #seenSnapshot = false;
    #failures = 0;
    #skipTicks = 0;

    constructor(read, update, createRequest) {
        this.read = read;
        this.update = update;
        this.createRequest = createRequest;
    }

    async tick() {
        if (this.#request || this.paused)
            return;
        if (this.#skipTicks > 0) {
            this.#skipTicks--;
            return;
        }
        const request = this.createRequest();
        this.#request = request;
        let frame = null;
        let status;
        try {
            frame = await this.read(request);
            status = frame.freshness;
        } catch (error) {
            status = this.#seenSnapshot || error instanceof StaleFrame ? 'STALE' : 'UNAVAILABLE';
        }
        if (this.#request !== request)
            return;
        this.#request = null;
        this.#seenSnapshot ||= frame !== null;
        this.#failures = frame === null ? this.#failures + 1 : 0;
        this.#skipTicks = this.#failures === 0 ? 0 : 2 ** (this.#failures - 1) - 1;
        this.update(frame, status);
    }

    get paused() {
        return this.#failures >= MAX_FAILURES;
    }

    stop() {
        const request = this.#request;
        this.#request = null;
        request?.cancel();
        this.#seenSnapshot = false;
        this.#failures = 0;
        this.#skipTicks = 0;
    }
}
