import { Marin } from "@marin/host";

Marin.provideEnricher(async (program) => {
  try {
    await fetch(String(program.url));
    return { fetched: true };
  } catch (e: any) {
    return { code: e.code, permission: e.permission };
  }
});

Marin.on("spin", () => {
  for (;;) {}
});

Marin.on("ping", (data) => Marin.notify(`pong ${data.n}`));
