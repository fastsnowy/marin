import { Marin } from "@marin/host";

type Tune = { service: string };
type CommandEvent = { id: string };
type Program = { name?: string };

Marin.registerCommand("hello.greet", "あいさつする");

Marin.on("tune", (data) => {
  Marin.notify(`hello: ${(data as Tune).service} を選局しました`);
});

Marin.on("command", (data) => {
  if ((data as CommandEvent).id === "hello.greet") Marin.notify("こんにちは");
});

Marin.provideEnricher((program) => ({
  work: String((program as Program).name ?? "").replace(/【.*?】/g, "").trim(),
  tags: ["hello"],
}));

Marin.provideFrameProcessor((frame, width, height) => {
  const luma = width * height;
  for (let i = 0; i < luma; i++) frame[i] = 255 - frame[i];
  return frame;
});
