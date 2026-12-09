import { Marin } from "@marin/host";

Marin.provideEnricher(async (program) => {
  try {
    await fetch(program.name);
    return { extra: { fetched: "yes" } };
  } catch (e: any) {
    return { extra: { code: e.code, permission: e.permission } };
  }
});

Marin.on("tune", (tune) => {
  if (tune.service === "spin") for (;;) {}
  if (tune.service === "long") Marin.notify("x".repeat(2000), "warn");
  else Marin.notify(`pong ${tune.service}`);
});
