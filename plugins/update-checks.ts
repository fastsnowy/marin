import { Marin } from "@marin/host";

Marin.installUpdate().then((restarting): boolean => restarting);
// @ts-expect-error installUpdate resolves whether marin restarts
Marin.installUpdate().then((restarting): string => restarting);
// @ts-expect-error installUpdate takes no arguments
Marin.installUpdate("0.2.0");
