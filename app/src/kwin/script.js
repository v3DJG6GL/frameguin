// Run by KWin, with `frameguin` declared before it by kwin.rs: the app's
// `pid`, the main window's `title`, the bus name, path and interface it
// listens on, and the `spot` the user left the window at or null.

function report(method, ...values) {
    callDBus(frameguin.service, frameguin.path, frameguin.interface, method, ...values.map(String));
}

// First, so that a KWin too old for the rest fails without the app waiting.
report("Ready");

// An output is named after its connector, and a dock's changes with the port
// it is plugged into.
function monitor(screen) {
    return [screen.manufacturer, screen.model, screen.serialNumber].join(" ").trim();
}

function screenOf(spot) {
    const same = workspace.screens.filter((screen) => monitor(screen) === spot.monitor);
    return same.find((screen) => screen.name === spot.output) || same[0];
}

// The start wins where the window is the larger, its header being there.
function held(at, length, start, room) {
    return Math.max(start, Math.min(at, start + room - length));
}

function place(window) {
    if (!window.moveable || window.maximizeMode || window.tile) {
        return;
    }
    const spot = frameguin.spot;
    if (spot) {
        const screen = screenOf(spot) || window.output;
        const free = workspace.clientArea(KWin.PlacementArea, screen, workspace.currentDesktop);
        const { width, height } = window;
        window.frameGeometry = {
            x: held(screen.geometry.x + spot.x, width, free.x, free.width),
            y: held(screen.geometry.y + spot.y, height, free.y, free.height),
            width,
            height,
        };
    }
}

// `maximizeMode` follows only once the app has redrawn, after a drag to the
// screen's edge has ended.
function watch(window) {
    let maximized = window.maximizeMode;
    let from = null;
    window.maximizedAboutToChange.connect((mode) => {
        maximized = mode;
    });
    window.interactiveMoveResizeStarted.connect(() => {
        from = { x: window.x, y: window.y };
    });
    window.interactiveMoveResizeFinished.connect(() => {
        const moved = from && (window.x !== from.x || window.y !== from.y);
        if (moved && !maximized && !window.tile && !window.fullScreen) {
            const screen = window.output;
            report("Moved", screen.name, monitor(screen),
                window.x - screen.geometry.x, window.y - screen.geometry.y);
        }
    });
}

function isMain(window) {
    return window.pid === frameguin.pid && window.normalWindow && !window.transient
        && (window.captionNormal || window.caption) === frameguin.title;
}

workspace.stackingOrder.filter(isMain).forEach(watch);
// Emitted before the window's first frame is drawn, so it is never seen
// anywhere else. KWin has told the app where the pointer is on it by then and
// corrects that only once the pointer moves.
workspace.windowAdded.connect((window) => {
    if (isMain(window)) {
        place(window);
        watch(window);
    }
});
