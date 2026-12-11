import { Marin } from "@marin/host";

Marin.on("message", (data) => Marin.notify(`main got ${JSON.stringify(data)}`));
Marin.registerCommand({ id: "main.ready", label: "ready" }, () => {});
Marin.registerCommand({ id: "main.filter", label: "filter" }, () => Marin.setFilters([{ name: "color", params: { brightness: 10 } }]));
