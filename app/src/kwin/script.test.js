// Runs script.js on a stand-in for KWin: node --test app/src/kwin/script.test.js

const assert = require("node:assert/strict");
const { readFileSync } = require("node:fs");
const { join } = require("node:path");
const { test } = require("node:test");
const vm = require("node:vm");

const SCRIPT = readFileSync(join(__dirname, "script.js"), "utf8");
const PANEL = 40;

const laptop = { name: "eDP-1", model: "Panel", geometry: { x: 0, y: 0, width: 1600, height: 1000 } };
const desk = { name: "DP-3", model: "Desk", geometry: { x: 1600, y: -200, width: 2000, height: 1200 } };
const panel = { dock: true, frameGeometry: { x: 0, y: 960, width: 1600, height: PANEL } };
const ON_ICON = { x: 1400, y: 980 };

function signal() {
    const heard = [];
    return { connect: (hear) => heard.push(hear), emit: (value) => heard.forEach((hear) => hear(value)) };
}

function opened(properties) {
    const window = {
        pid: 7, caption: "Frameguin", normalWindow: true, moveable: true, move: true, maximizeMode: 0,
        tile: null,
        output: laptop, x: 595, y: 230, width: 410, height: 500,
        maximizedAboutToChange: signal(),
        interactiveMoveResizeStarted: signal(),
        interactiveMoveResizeFinished: signal(),
        set frameGeometry(to) {
            Object.assign(this, to);
        },
        ...properties,
    };
    return window;
}

function kwin({ spot = null, fromIcon = false, pointer = { x: 5, y: 5 }, screens = [laptop, desk], windows = [] }) {
    const reports = [];
    const workspace = {
        screens, cursorPos: pointer, stackingOrder: [panel, ...windows], windowAdded: signal(),
        clientArea: (_, { geometry }) => ({ ...geometry, height: geometry.height - PANEL }),
    };
    vm.runInNewContext(SCRIPT, {
        workspace, KWin: {}, callDBus: (...call) => reports.push(call.slice(3)),
        frameguin: { pid: 7, title: "Frameguin", spot, fromIcon },
    });
    return { reports, add: (window) => workspace.windowAdded.emit(window) };
}

function place(session, properties) {
    const window = opened(properties);
    kwin(session).add(window);
    return [window.x, window.y];
}

const UNTOUCHED = [595, 230];
const at = (x, y, screen = laptop) => ({ output: screen.name, monitor: screen.model, x, y });

test("a window opens where it was left, on the output it was left on", () => {
    assert.deepEqual(place({ spot: at(100, 50) }), [100, 50]);
    assert.deepEqual(place({ spot: at(100, 50, desk) }), [1700, -150]);
});

test("a remembered spot wins over the icon", () => {
    assert.deepEqual(place({ spot: at(100, 50), fromIcon: true, pointer: ON_ICON }), [100, 50]);
});

test("a monitor is known on another connector", () => {
    const moved = { ...desk, name: "DP-9" };
    assert.deepEqual(place({ spot: at(100, 50, desk), screens: [laptop, moved] }), [1700, -150]);
});

test("one of two alike is told by its connector", () => {
    const twin = { ...desk, name: "DP-4", geometry: { ...desk.geometry, x: 3600 } };
    assert.deepEqual(place({ spot: at(100, 50, twin), screens: [laptop, desk, twin] }), [3700, -150]);
});

test("a spot on a monitor that is gone moves to the one in use", () => {
    assert.deepEqual(place({ spot: at(1500, 50, desk), screens: [laptop] }), [1190, 50]);
});

test("a spot off the free area is held inside it", () => {
    assert.deepEqual(place({ spot: at(-5000, 90000) }), [0, 460]);
    assert.deepEqual(place({ spot: at(5000, -90000) }), [1190, 0]);
});

test("a window larger than the free area keeps its header on screen", () => {
    assert.deepEqual(place({ spot: at(50, 50) }, { width: 1700, height: 1100 }), [0, 0]);
});

test("with nothing remembered a click on the icon opens beside it", () => {
    assert.deepEqual(place({ fromIcon: true, pointer: ON_ICON }), [1190, 460]);
    assert.deepEqual(place({ fromIcon: true, pointer: { x: 800, y: 980 } }), [595, 460]);
});

test("with nothing remembered KWin places any other opening", () => {
    assert.deepEqual(place({ pointer: ON_ICON }), UNTOUCHED);
    assert.deepEqual(place({ fromIcon: true, pointer: { x: 800, y: 300 } }), UNTOUCHED);
});

test("only the main window is placed", () => {
    for (const other of [
        { pid: 8 }, { caption: "Readings" }, { transient: true }, { normalWindow: false },
        { moveable: false }, { maximizeMode: 3 }, { tile: {} },
    ]) {
        assert.deepEqual(place({ spot: at(100, 50) }, other), UNTOUCHED, JSON.stringify(other));
    }
});

function drag(window, to, before = () => {}) {
    window.interactiveMoveResizeStarted.emit();
    Object.assign(window, to);
    before();
    window.interactiveMoveResizeFinished.emit();
}

test("a finished drag is reported from its output's corner", () => {
    const window = opened({});
    const { reports, add } = kwin({});
    add(window);
    drag(window, { x: 1700, y: -100.5, output: desk });
    assert.deepEqual(reports, [["Ready"], ["Moved", "DP-3", "Desk", "100", "99.5"]]);
});

const FROM_THE_LEFT_EDGE = { x: 500, width: 505 };

test("a resize gives a window no spot", () => {
    const window = opened({ move: false });
    const { reports, add } = kwin({});
    add(window);
    drag(window, FROM_THE_LEFT_EDGE);
    assert.deepEqual(reports, [["Ready"]]);
});

test("a resize moves the spot a window has", () => {
    const window = opened({ move: false });
    const { reports, add } = kwin({ spot: at(100, 50) });
    add(window);
    drag(window, FROM_THE_LEFT_EDGE);
    assert.deepEqual(reports[1], ["Moved", "eDP-1", "Panel", "500", "50"]);
});

test("a resize after the first drag moves the spot the drag gave", () => {
    const window = opened({});
    const { reports, add } = kwin({});
    add(window);
    drag(window, { x: 600 });
    window.move = false;
    drag(window, FROM_THE_LEFT_EDGE);
    assert.deepEqual(reports[2], ["Moved", "eDP-1", "Panel", "500", "230"]);
});

test("a window already open is watched and left in place", () => {
    const window = opened({});
    const { reports } = kwin({ spot: at(100, 50), windows: [window] });
    assert.deepEqual([window.x, window.y], UNTOUCHED);
    drag(window, { x: 10 });
    assert.deepEqual(reports[1], ["Moved", "eDP-1", "Panel", "10", "230"]);
});

test("a drag that leaves the window nowhere of its own is not reported", () => {
    for (const [to, before] of [
        [{}],
        [{ x: 10, tile: {} }],
        [{ x: 10, fullScreen: true }],
        [{ x: 10 }, (window) => window.maximizedAboutToChange.emit(3)],
    ]) {
        const window = opened({});
        const { reports, add } = kwin({});
        add(window);
        drag(window, to, before && (() => before(window)));
        assert.deepEqual(reports, [["Ready"]]);
    }
});
