import { Marin } from "@marin/host";

const shown: void = Marin.revealPath(`${String(Marin.settings().logos)}/a.lgd`);
void shown;

// @ts-expect-error revealPath takes a path string
Marin.revealPath(1);
