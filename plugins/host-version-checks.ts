import { Marin } from "@marin/host";

const version: string = Marin.hostVersion();
version.split(".");
// @ts-expect-error hostVersion takes no arguments
Marin.hostVersion("extra");
