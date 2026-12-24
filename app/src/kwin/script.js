// Run by KWin, with `frameguin` declared before it by kwin.rs: the app's
// `pid`, the main window's `title`, the bus name, path and interface it
// listens on, the `spot` the user left the window at or null, and whether a
// click on the tray icon is what `fromIcon` the window is being opened. They
// come in the text because a reply over the bus would arrive after the window
// is placed.

function report(method, ...values) {
    callDBus(frameguin.service, frameguin.path, frameguin.interface, method, ...values.map(String));
}

// First, so that a KWin too old for the rest fails without the app waiting.
report("Ready");

function holds(area, point) {
    return point.x >= area.x && point.x < area.x + area.width
        && point.y >= area.y && point.y < area.y + area.height;
}

// An output is named after its connector, and a dock's changes with the port
// it is plugged into.
function monitor(screen) {
    return [screen.manufacturer, screen.model, screen.serialNumber].join(" ").trim();
}

function screenOf(spot) {
    const same = workspace.screens.filter((screen) => monitor(screen) === spot.monitor);
    return same.find((screen) => screen.name === spot.output) || same[0];
}

// The click's own coordinates are no use: Plasma scales them for Xwayland by
// default. A pointer off the panel means a click made by touch or keyboard.
function clickedIcon() {
    const pointer = workspace.cursorPos;
    const onPanel = workspace.stackingOrder.some(
        (window) => (window.dock || window.appletPopup) && holds(window.frameGeometry, pointer));
    return frameguin.fromIcon && onPanel ? pointer : null;
}

const icon = clickedIcon();

// Centered on the icon, which leaves the window against the panel once it is
// held in the area the panels leave free.
function wanted(window) {
    const spot = frameguin.spot;
    if (spot) {
        const screen = screenOf(spot) || window.output;
        return { screen, x: screen.geometry.x + spot.x, y: screen.geometry.y + spot.y };
    }
    const screen = icon && workspace.screens.find((screen) => holds(screen.geometry, icon));
    return screen && { screen, x: icon.x - window.width / 2, y: icon.y - window.height / 2 };
}

// The start wins where the window is the larger, its header being there.
function held(at, length, start, room) {
    return Math.max(start, Math.min(at, start + room - length));
}

function place(window) {
    if (!window.moveable || window.maximizeMode || window.tile) {
        return;
    }
    const to = wanted(window);
    if (to) {
        const free = workspace.clientArea(KWin.PlacementArea, to.screen, workspace.currentDesktop);
        const { width, height } = window;
        window.frameGeometry = {
            x: held(to.x, width, free.x, free.width),
            y: held(to.y, height, free.y, free.height),
            width,
            height,
        };
    }
}

// `maximizeMode` follows only once the app has redrawn, after a drag to the
// screen's edge has ended.
function watch(window) {
    let maximized = window.maximizeMode;
    let kept = frameguin.spot !== null;
    let from = null;
    window.maximizedAboutToChange.connect((mode) => {
        maximized = mode;
    });
    // A resize moves the corner of a window that has a spot, but gives it none.
    window.interactiveMoveResizeStarted.connect(() => {
        from = window.move || kept ? { x: window.x, y: window.y } : null;
    });
    window.interactiveMoveResizeFinished.connect(() => {
        const moved = from && (window.x !== from.x || window.y !== from.y);
        if (moved && !maximized && !window.tile && !window.fullScreen) {
            const screen = window.output;
            report("Moved", screen.name, monitor(screen),
                window.x - screen.geometry.x, window.y - screen.geometry.y);
            kept = true;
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
