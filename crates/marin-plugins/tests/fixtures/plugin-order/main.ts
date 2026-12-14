import { Marin } from "@marin/host";

// The host's fake answers `dev.test.control`; a plugin reads the order back and moves itself
// first.
if (Marin.pluginOrder()[0] !== "dev.test.control") {
  throw new Error(`pluginOrder ${JSON.stringify(Marin.pluginOrder())}`);
}
Marin.run({ type: "setPluginOrder", order: ["dev.test.plugin-order", "dev.test.control"] });
