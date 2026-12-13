// Not a plugin: `tsc -p plugins` fails if any line marked @ts-expect-error stops being an error,
// so this file pins that the declarations of playing in a new window catch misuse.
import { Marin } from "@marin/host";

Marin.run({ type: "playRecording", source: "local", id: "C:/rec/a.ts", newWindow: true });
Marin.run({ type: "playRecording", source: "konomitv", id: "3", newWindow: false });
// @ts-expect-error newWindow is a boolean
Marin.run({ type: "playRecording", source: "konomitv", id: "3", newWindow: "yes" });
