// TypeScript contract checks for quick-capture and capture NLE commands/actions.
import { Marin } from "@marin/host";

// Valid built-in commands.
Marin.run({ type: "command", command: "quick-capture" });
Marin.run({ type: "command", command: "quick-copy" });
Marin.run({ type: "command", command: "capture-toggle-play" });
Marin.run({ type: "command", command: "capture-shuttle-back" });
Marin.run({ type: "command", command: "capture-shuttle-stop" });
Marin.run({ type: "command", command: "capture-shuttle-forward" });
Marin.run({ type: "command", command: "capture-zoom-in" });
Marin.run({ type: "command", command: "capture-zoom-out" });

// @ts-expect-error unknown quick command
Marin.run({ type: "command", command: "quick-save" });
// @ts-expect-error unknown capture zoom command
Marin.run({ type: "command", command: "capture-zoom-reset" });

// Valid quickCapture, setCaptureZoom, and setCaptureShuttle actions.
Marin.run({ type: "quickCapture" });
Marin.run({ type: "quickCapture", copyOnly: false });
Marin.run({ type: "quickCapture", copyOnly: true });
Marin.run({ type: "setCaptureZoom" });
Marin.run({ type: "setCaptureZoom", spanMs: null });
Marin.run({ type: "setCaptureZoom", spanMs: 5000 });
Marin.run({ type: "setCaptureShuttle", rate: 0 });
Marin.run({ type: "setCaptureShuttle", rate: 1 });
Marin.run({ type: "setCaptureShuttle", rate: -2 });

// @ts-expect-error copyOnly must be a boolean
Marin.run({ type: "quickCapture", copyOnly: "yes" });
// @ts-expect-error quickCapture rejects unknown fields
Marin.run({ type: "quickCapture", unknownField: true });
// @ts-expect-error spanMs must be number or null
Marin.run({ type: "setCaptureZoom", spanMs: "5000" });
// @ts-expect-error setCaptureZoom rejects unknown fields
Marin.run({ type: "setCaptureZoom", ms: 5000 });
// @ts-expect-error setCaptureShuttle requires rate
Marin.run({ type: "setCaptureShuttle" });
// @ts-expect-error rate must be a number
Marin.run({ type: "setCaptureShuttle", rate: "1" });

const sel = Marin.state().capture;
if (sel) {
  sel.shuttleRate satisfies number;
  sel.zoomSpanMs satisfies number | null | undefined;
}
