import { Marin } from "@marin/host";

let players = 0;
let lastPosition = -1;
const recordings: number[] = [];

Marin.on("state", (state) => {
  const until = Date.now() + 2;
  while (Date.now() < until) {}
  players++;
  lastPosition = state.positionMs ?? -1;
});

Marin.on("recordingStopped", (recording) => {
  recordings.push(recording.durationMs ?? -1);
});

// A notice holds 512 characters: the report sums the recordings up rather than listing them.
Marin.registerCommand({ id: "report", label: "report" }, () => {
  const inOrder = recordings.every((r, i) => i === 0 || recordings[i - 1] < r);
  Marin.notify(JSON.stringify({ players, lastPosition, recordings: recordings.length, inOrder }));
});
