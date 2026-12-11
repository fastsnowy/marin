import { Marin } from "@marin/host";

Marin.provideEnricher(async (program) => {
  try {
    await fetch(program.name);
    return { extra: { fetched: "yes" } };
  } catch (e: any) {
    return { extra: { code: e.code, permission: e.permission } };
  }
});

Marin.on("tuned", (service) => {
  if (service.name === "spin") for (;;) {}
  if (service.name === "long") Marin.notify("x".repeat(2000), "warn");
  else Marin.notify(`pong ${service.name}`);
});
