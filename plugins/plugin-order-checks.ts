import { Marin } from "@marin/host";

Marin.run({ type: "setPluginOrder", order: Marin.pluginOrder() });
Marin.pluginOrder().map((id) => id.length);
// @ts-expect-error setPluginOrder takes the order
Marin.run({ type: "setPluginOrder" });
// @ts-expect-error the order is plugin ids
Marin.run({ type: "setPluginOrder", order: "dev.marin.hello" });
