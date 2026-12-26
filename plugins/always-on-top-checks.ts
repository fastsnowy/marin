// TypeScript contract checks for floating marin's windows and a plugin's own above others.
import { Marin } from "@marin/host";

Marin.run({ type: "setAlwaysOnTop", window: "player", alwaysOnTop: true });
Marin.run({ type: "setAlwaysOnTop", window: "capture", alwaysOnTop: false });
Marin.run({ type: "setAlwaysOnTop", window: "settings", alwaysOnTop: true });
// @ts-expect-error the guide window has no pin
Marin.run({ type: "setAlwaysOnTop", window: "guide", alwaysOnTop: true });
// @ts-expect-error window is required
Marin.run({ type: "setAlwaysOnTop", alwaysOnTop: true });
// @ts-expect-error alwaysOnTop is a boolean
Marin.run({ type: "setAlwaysOnTop", window: "capture", alwaysOnTop: "yes" });

Marin.setWindowAlwaysOnTop("tone", true);
Marin.windowAlwaysOnTop("tone") satisfies boolean;
// @ts-expect-error alwaysOnTop is required
Marin.setWindowAlwaysOnTop("tone");

const state = Marin.state();
state.alwaysOnTop satisfies boolean;
if (state.capture) state.capture.alwaysOnTop satisfies boolean;
if (state.settingsWindow) state.settingsWindow.alwaysOnTop satisfies boolean;
