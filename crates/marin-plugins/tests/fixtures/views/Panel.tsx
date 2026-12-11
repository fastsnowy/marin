import { host, mount, View, Text } from "nsh";
import { Marin } from "@marin/host";

const attached = Marin.attach(host.params.marin as string);
Marin.registerCommand({ id: "panel.ping", label: "ping" }, () =>
  Marin.notify(`${host.params.kind}/${host.params.view} attached=${attached}`),
);
Marin.on("message", (data) => Marin.notify(`panel got ${JSON.stringify(data)}`));
Marin.registerCommand({ id: "panel.post", label: "post" }, () => Marin.postMessage({ from: "panel" }));
Marin.registerCommand({ id: "panel.filter", label: "filter" }, () => Marin.setFilters([{ name: "color", params: { brightness: 20 } }]));

mount(() => (
  <View>
    <Text>side</Text>
  </View>
));
