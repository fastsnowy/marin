import { Marin, type SettingValues } from "@marin/host";
import { filtersOf, toneOf } from "./tone";

const apply = (settings: SettingValues) => Marin.setFilters(filtersOf(toneOf(settings)));
apply(Marin.settings());
Marin.on("settings", apply);
