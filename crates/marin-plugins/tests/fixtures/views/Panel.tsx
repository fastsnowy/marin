import { host, mount, View, Text } from "nsh";
import { Marin } from "@marin/host";

const attached = Marin.attach(host.params.marin as string);
Marin.registerCommand({ id: "panel.ping", label: "ping" }, () =>
  Marin.notify(`${host.params.kind}/${host.params.view} attached=${attached}`),
);

mount(() => (
  <View>
    <Text>side</Text>
  </View>
));
