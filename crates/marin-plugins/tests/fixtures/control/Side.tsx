import { host, mount, Text } from "nsh";
import { Marin } from "@marin/host";

Marin.attach(host.params.marin as string);

mount(() => <Text>side</Text>);
