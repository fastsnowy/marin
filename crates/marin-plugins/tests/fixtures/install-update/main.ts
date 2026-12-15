import { Marin } from "@marin/host";

const restarting = await Marin.installUpdate();
Marin.notify(`restarting ${restarting}`);
