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

Marin.registerCommand({ id: "report", label: "report" }, () => {
  Marin.notify(JSON.stringify({ players, lastPosition, recordings }));
});
